//! Local, bounded diagnostics. Only fixed labels and numeric observations
//! cross into this view. Never format an event, model, tab, or error here.
use std::{
    collections::VecDeque,
    fmt,
    time::{Duration, Instant},
};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::AgentEvent;
use ratatui::{
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
    Frame,
};
use uuid::Uuid;

use super::{
    markdown::truncate_display,
    state::{AppState, Effect, NoticeKind, Overlay},
    theme::Theme,
};

const CAPACITY: usize = 80;

#[derive(Debug)]
struct Entry {
    sequence: u64,
    elapsed: Option<Duration>,
    label: &'static str,
}

#[derive(Debug, Default)]
pub(super) struct Monitor {
    pub(super) panel: bool,
    frames: u64,
    paint: Option<Duration>,
    started: Option<Instant>,
    first_response: Option<Duration>,
    duration: Option<Duration>,
    jobs: u64,
    calls: u64,
    failures: u64,
    cancellations: u64,
    retries: u64,
    sequence: u64,
    history: VecDeque<Entry>,
}

impl Monitor {
    pub(super) fn reset_session(&mut self) {
        *self = Self {
            panel: self.panel,
            ..Self::default()
        };
    }

    pub(super) fn painted(&mut self, elapsed: Duration) {
        self.frames = self.frames.saturating_add(1);
        self.paint = Some(elapsed);
    }

    pub(super) fn start(&mut self) {
        self.started = Some(Instant::now());
        self.duration = None;
        self.first_response = None;
        self.jobs = self.jobs.saturating_add(1);
        self.record("Job started");
    }

    pub(super) fn finish(&mut self) {
        if let Some(started) = self.started.take() {
            self.duration = Some(started.elapsed());
        }
    }

    fn record(&mut self, label: &'static str) {
        self.sequence = self.sequence.saturating_add(1);
        if self.history.len() == CAPACITY {
            self.history.pop_front();
        }
        self.history.push_back(Entry {
            sequence: self.sequence,
            elapsed: self.started.map(|start| start.elapsed()),
            label,
        });
    }

    // Called only after the reducer has matched the active session. Do not
    // retain payloads, identifiers or deltas, even for a single frame.
    pub(super) fn observe(&mut self, event: &AgentEvent) {
        use AgentEvent::*;
        if self.first_response.is_none()
            && matches!(
                event,
                TextDelta { .. }
                    | ReasoningDelta { .. }
                    | ToolCallStarted { .. }
                    | StepFinished { .. }
            )
        {
            if let Some(start) = self.started {
                self.first_response = Some(start.elapsed());
                self.record("First response");
            }
        }
        let label = match event {
            ToolCallStarted { .. } => {
                self.calls = self.calls.saturating_add(1);
                "Tool started"
            }
            ToolCallCompleted {
                is_error: true,
                cancelled: true,
                ..
            } => {
                self.cancellations = self.cancellations.saturating_add(1);
                "Tool cancelled"
            }
            ToolCallCompleted { is_error: true, .. } => {
                self.failures = self.failures.saturating_add(1);
                "Tool failed"
            }
            ToolCallCompleted { .. } => "Tool completed",
            ProviderRetry { .. } => {
                self.retries = self.retries.saturating_add(1);
                "Provider retry"
            }
            PermissionRequested { .. } => "Approval requested",
            ContextCompacted { .. } => "Context compacted",
            StepFinished { .. } => "Step finished",
            TurnFinished { .. } => "Turn finished",
            Error { fatal: true, .. } => "Turn error",
            Error { .. } => "Warning",
            _ => return,
        };
        self.record(label);
    }
}

#[derive(Default, Clone, PartialEq, Eq)]
pub(super) struct Layout {
    offset: usize,
    page: usize,
    limit: usize,
    sequence: u64,
    // This is built only from the allowlisted overview below.
    summary: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct View {
    owner: Uuid,
    console: bool,
    layout: Layout,
    ticket: Option<Uuid>,
    status: Option<&'static str>,
}

impl fmt::Debug for View {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DebugView")
            .field("console", &self.console)
            .finish_non_exhaustive()
    }
}

impl View {
    pub(super) fn rendered(&mut self, layout: Layout) {
        if self.layout != layout {
            self.ticket = None;
        }
        self.layout = layout;
    }

    pub(super) fn disarm(&mut self) {
        self.layout.summary = None;
        self.ticket = None;
        self.status = None;
    }

    pub(super) fn scroll(&mut self, delta: isize) {
        self.disarm();
        self.layout.offset = self
            .layout
            .offset
            .saturating_add_signed(delta)
            .min(self.layout.limit);
    }
}

impl AppState {
    pub(super) fn open_debug(&mut self, arg: &str, slash: bool) -> Vec<Effect> {
        self.suppress_repeat = true;
        let Some(owner) = self.session_id else {
            return Vec::new();
        };
        if self.overlay.is_modal() || !self.prompt_available() {
            return Vec::new();
        }
        let panel = arg.eq_ignore_ascii_case("panel");
        let console = arg.eq_ignore_ascii_case("console");
        if !arg.is_empty() && !panel && !console {
            self.push_notice(
                NoticeKind::Warning,
                "Use /debug, /debug panel or /debug console.",
            );
            return Vec::new();
        }
        if slash {
            let text = self.composer.text();
            let Some(body) = text.strip_prefix('/') else {
                return Vec::new();
            };
            let (_, tail) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
            if self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
                || text.chars().any(char::is_control)
                || tail.trim() != arg
            {
                self.push_notice(
                    NoticeKind::Warning,
                    "Draft kept. Use Ctrl+P to view debug info.",
                );
                return Vec::new();
            }
            self.composer.clear();
        }
        if panel {
            self.debug.panel = !self.debug.panel;
            self.refresh_completion_overlay();
        } else {
            self.overlay = Overlay::Debug(Box::new(View {
                owner,
                console,
                layout: Layout::default(),
                ticket: None,
                status: None,
            }));
        }
        Vec::new()
    }

    pub(super) fn debug_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.code == KeyCode::Esc
            || (key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            self.close_overlay();
            self.refresh_completion_overlay();
            self.suppress_repeat = true;
            return Vec::new();
        }
        let available = self.prompt_available();
        let Overlay::Debug(view) = &mut self.overlay else {
            return Vec::new();
        };
        if !available || self.session_id != Some(view.owner) {
            view.disarm();
            return Vec::new();
        }
        let pressed = key.kind == KeyEventKind::Press;
        if pressed
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('y' | 'Y'))
            && !view.console
            && view.layout.summary.is_some()
        {
            self.suppress_repeat = true;
            let ticket = Uuid::new_v4();
            view.ticket = Some(ticket);
            return vec![Effect::CopyDebug(ticket)];
        }
        view.disarm();
        if !key.modifiers.is_empty() {
            return Vec::new();
        }
        match key.code {
            KeyCode::Up => view.scroll(-1),
            KeyCode::Down => view.scroll(1),
            KeyCode::PageUp => view.scroll(-(view.layout.page as isize)),
            KeyCode::PageDown => view.scroll(view.layout.page as isize),
            KeyCode::Home => view.layout.offset = 0,
            KeyCode::End => view.layout.offset = view.layout.limit,
            KeyCode::Tab if pressed => {
                view.console = !view.console;
                view.layout = Layout::default();
            }
            KeyCode::Char('p') if pressed => self.debug.panel = !self.debug.panel,
            KeyCode::Delete if view.console && pressed => {
                self.debug.history.clear();
                view.layout = Layout::default();
            }
            _ => {}
        }
        Vec::new()
    }

    pub(super) fn take_debug_summary(&mut self, ticket: Uuid) -> Option<String> {
        if !self.prompt_available() {
            return None;
        }
        let Overlay::Debug(view) = &mut self.overlay else {
            return None;
        };
        if view.console || self.session_id != Some(view.owner) || view.ticket != Some(ticket) {
            return None;
        }
        view.ticket = None;
        view.layout.summary.take()
    }

    pub(super) async fn copy_debug(&mut self, ticket: Uuid) {
        let Some(text) = self.take_debug_summary(ticket) else {
            return;
        };
        let status = super::clipboard::send(&text)
            .await
            .unwrap_or("Clipboard unavailable.");
        if let Overlay::Debug(view) = &mut self.overlay {
            view.status = Some(status);
        }
    }
}

fn version() -> &'static str {
    let value = crate::cli::CLI_VERSION;
    if value.len() <= 32
        && value.split('.').count() == 3
        && value
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        value
    } else {
        env!("CARGO_PKG_VERSION")
    }
}

fn duration(value: Option<Duration>) -> String {
    value.map_or_else(|| "—".into(), |d| format!("{} ms", d.as_millis()))
}

fn activity(state: &AppState) -> &'static str {
    if state.cancelling {
        "cancelling"
    } else if state.retrying.is_some() {
        "retrying"
    } else if state.busy {
        "running"
    } else {
        "idle"
    }
}

fn enabled(value: bool) -> &'static str {
    if value {
        "on"
    } else {
        "off"
    }
}

fn paint(monitor: &Monitor) -> String {
    monitor
        .paint
        .map_or_else(|| "—".into(), |d| format!("{} µs", d.as_micros()))
}

// Shared by the renderer and explicit copy action. The only dynamic strings
// below are numeric formatting and static labels selected from typed state.
fn overview(state: &AppState, area: Rect) -> Vec<(&'static str, String)> {
    let monitor = &state.debug;
    let usage = &state.tokens;
    let elapsed = monitor
        .started
        .map(|start| start.elapsed())
        .or(monitor.duration);
    vec![
        ("Version", version().into()),
        (
            "Terminal",
            format!("{} × {} cells", area.width, area.height),
        ),
        (
            "Last paint",
            format!("{} · {} frames", paint(monitor), monitor.frames),
        ),
        (
            "Adapter",
            state
                .ready_adapter()
                .map_or_else(|| "unbound".into(), |kind| format!("{kind} ready")),
        ),
        (
            "Catalog",
            format!(
                "{} providers · {} models",
                state.usage.providers,
                state.catalog_models.len()
            ),
        ),
        (
            "Session",
            if state.worker_parent.is_some() {
                "worker"
            } else {
                "primary"
            }
            .into(),
        ),
        ("Open tabs", state.tabs.open.len().to_string()),
        ("Activity", activity(state).into()),
        ("Jobs", monitor.jobs.to_string()),
        ("First response", duration(monitor.first_response)),
        ("Job duration", duration(elapsed)),
        (
            "Tool calls",
            if monitor.cancellations > 0 {
                format!(
                    "{} started · {} failed · {} cancelled",
                    monitor.calls, monitor.failures, monitor.cancellations
                )
            } else {
                format!("{} started · {} failed", monitor.calls, monitor.failures)
            },
        ),
        ("Retries", monitor.retries.to_string()),
        ("Steps", usage.steps.to_string()),
        (
            "Tokens",
            format!("{} in · {} out", usage.input_tokens, usage.output_tokens),
        ),
        (
            "Cache tokens",
            format!(
                "{} read · {} written",
                usage.cache_read_tokens, usage.cache_write_tokens
            ),
        ),
        ("Animations", enabled(state.view.animations).into()),
        ("Debug panel", enabled(monitor.panel).into()),
        (
            "Console",
            format!("{} / {CAPACITY} entries", monitor.history.len()),
        ),
    ]
}

pub(super) fn panel(frame: &mut Frame, area: Rect, state: &AppState, theme: &Theme) {
    let monitor = &state.debug;
    let size = frame.area();
    let line = format!(
        " DEBUG  {}×{} · {} · {} calls · {} · {} · /debug panel to hide",
        size.width,
        size.height,
        activity(state),
        monitor.calls,
        state.token_label(),
        paint(monitor)
    );
    frame.render_widget(
        Paragraph::new(line).style(Style::new().bg(theme.surface).fg(theme.accent)),
        area,
    );
}

pub(super) fn draw(frame: &mut Frame, state: &AppState) -> Option<Layout> {
    let Overlay::Debug(view) = &state.overlay else {
        return None;
    };
    if state.pending_permission.is_some()
        || state.pending_question.is_some()
        || state.pending_secret.is_some()
    {
        return None;
    }
    let area = frame.area();
    let theme = Theme::default();
    frame.render_widget(Clear, area);
    if state.session_id != Some(view.owner)
        || !state.prompt_available()
        || area.width < 36
        || area.height < 7
    {
        let hint = if area.width < 36 || area.height < 7 {
            "Resize to view debug info · Esc back"
        } else {
            "Debug view paused · Esc back"
        };
        frame.render_widget(Paragraph::new(hint).style(theme.base()), area);
        return Some(Layout::default());
    }
    let width = usize::from(area.width.saturating_sub(4));
    let title = if view.console {
        " Activity console "
    } else {
        " Debug info "
    };
    let block = Block::default()
        .style(theme.base())
        .borders(Borders::ALL)
        .border_style(theme.focus_border())
        .title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut summary = None;
    let mut rows = Vec::new();
    if view.console {
        for item in state.debug.history.iter().rev() {
            rows.push(Line::from(vec![
                Span::styled(format!(" {:>4}  ", item.sequence), theme.muted_style()),
                Span::styled(
                    format!("{:>9}  ", duration(item.elapsed)),
                    Style::new().fg(theme.secondary),
                ),
                Span::raw(item.label),
            ]));
        }
        if rows.is_empty() {
            rows.push(Line::styled(
                " No activity in this chat yet.",
                theme.muted_style(),
            ));
        }
    } else {
        let mut text = String::from("TruongCode diagnostics\n");
        for (label, value) in overview(state, area) {
            text.push_str(&format!("{label}  {value}\n"));
            rows.push(Line::from(vec![
                Span::styled(format!(" {label:<16}"), theme.muted_style()),
                Span::raw(value),
            ]));
        }
        summary = Some(text);
    }
    let page = usize::from(inner.height.saturating_sub(2));
    let limit = rows.len().saturating_sub(page);
    let sequence = state.debug.sequence;
    let mut offset = view.layout.offset;
    if view.console && offset > 0 {
        offset = offset.saturating_add(sequence.saturating_sub(view.layout.sequence) as usize);
    }
    offset = offset.min(limit);
    let info = if view.console {
        "Newest first · job elapsed time"
    } else {
        "Local summary · no chat content"
    };
    let range = format!(
        "{}–{} / {}",
        offset + 1,
        rows.len().min(offset + page),
        rows.len()
    );
    let mut lines = vec![Line::styled(
        format!(
            " {range}  {}",
            truncate_display(info, width.saturating_sub(range.len() + 2))
        ),
        Style::new().fg(theme.secondary),
    )];
    lines.extend(rows.into_iter().skip(offset).take(page));
    lines.resize(page + 1, Line::default());
    let hint = if view.console {
        "Tab overview · Del clear · Esc back"
    } else if width >= 65 {
        "Tab console · P panel · ↑↓ scroll · Ctrl+Y copy summary · Esc back"
    } else {
        "Tab console · Ctrl+Y copy · Esc"
    };
    lines.push(Line::styled(
        format!(" {}", view.status.unwrap_or(hint)),
        Style::new().fg(theme.accent),
    ));
    frame.render_widget(Paragraph::new(lines), inner);
    Some(Layout {
        offset,
        page,
        limit,
        sequence,
        summary,
    })
}
