//! Local, bounded diagnostics. Only fixed labels and numeric observations
//! cross into this view. Never format an event, model, tab, or error here.
use std::{
    collections::VecDeque,
    fmt,
    time::{Duration, Instant},
};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use opencode_core::AgentEvent;
use ratatui::{
    layout::{Rect, Size},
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

// The local channel gets a passive readout, never the full rail override.
// The latter is an explicit action that also changes pointer availability.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum StartupBar {
    #[default]
    Pending,
    Off,
    Local {
        shown: bool,
    },
}

#[derive(Debug)]
struct Entry {
    sequence: u64,
    elapsed: Option<Duration>,
    label: &'static str,
}

#[derive(Debug, Default)]
pub(super) struct Monitor {
    pub(super) panel: bool,
    bar: StartupBar,
    pub(super) startup_started: Option<Instant>,
    pub(super) startup_elapsed: Option<Duration>,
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

// Include the trailing gap before right-aligned activity.
pub(super) const LOCAL_LABEL_SPACE: usize = "  DEBUG UI".len() + 1;

impl Monitor {
    /// The interactive terminal supplies the inherited value once. Neither
    /// configuration reloads nor opening a chat can re-enable a hidden bar.
    pub(super) fn startup_bar(&mut self, channel: Option<&std::ffi::OsStr>) {
        if self.bar == StartupBar::Pending {
            self.bar = if !self.panel && channel == Some(std::ffi::OsStr::new("local")) {
                StartupBar::Local { shown: false }
            } else {
                StartupBar::Off
            };
        }
    }

    fn toggle_panel(&mut self) {
        // Only a visible automatic badge can be dismissed. On a narrow
        // screen the first manual request must still open the full panel.
        self.panel = !self.panel && !matches!(self.bar, StartupBar::Local { shown: true });
        self.bar = StartupBar::Off;
    }

    pub(super) fn mark_local_bar(&mut self, visible: bool) {
        if let StartupBar::Local { shown } = &mut self.bar {
            *shown = visible;
        }
    }

    pub(super) fn local_bar(&self) -> bool {
        !self.panel && matches!(self.bar, StartupBar::Local { .. })
    }

    pub(super) fn local_label(&self, available: usize) -> Option<String> {
        if !self.local_bar() || available < 8 {
            return None;
        }
        // No placeholders or extra redraws while awaiting the first paint.
        let mut label = if available >= LOCAL_LABEL_SPACE {
            "  DEBUG UI"
        } else {
            "  DEBUG"
        }
        .to_owned();
        if let Some(elapsed) = self.paint {
            let sample = format!(" {}ms", elapsed.as_millis());
            if label.len() + sample.len() < available {
                label.push_str(&sample);
            }
        }
        Some(label)
    }

    pub(super) fn reset_session(&mut self) {
        *self = Self {
            panel: self.panel,
            bar: self.bar,
            ..Self::default()
        };
        self.mark_local_bar(false);
    }

    pub(super) fn painted(&mut self, elapsed: Duration) {
        self.frames = self.frames.saturating_add(1);
        self.paint = Some(elapsed);
    }

    /// Freeze elapsed time through the first successful private host paint.
    /// Exactly one follow-up draw can publish it, with no timer while idle.
    pub(super) fn finish_startup(&mut self) -> bool {
        let Some(start) = self.startup_started.take() else {
            return false;
        };
        self.startup_elapsed = Some(start.elapsed());
        true
    }

    pub(super) fn start(&mut self) {
        self.startup_started = None;
        self.startup_elapsed = None;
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

// Geometry of the complete console rows in the most recent frame.
// The text itself comes only from the fixed labels in Monitor.
#[derive(Clone, PartialEq, Eq)]
struct ConsolePage {
    area: Rect,
    widths: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Selection {
    anchor: usize,
    edge: usize,
    pressed: Option<u16>,
}

impl Selection {
    fn rows(self) -> std::ops::RangeInclusive<usize> {
        self.anchor.min(self.edge)..=self.anchor.max(self.edge)
    }
}

impl ConsolePage {
    fn complete(&self, selection: Selection) -> bool {
        self.widths.get(selection.rows()).is_some_and(|widths| {
            widths
                .iter()
                .all(|&width| width <= usize::from(self.area.width))
        })
    }

    fn hit(&self, mouse: MouseEvent) -> Option<usize> {
        let row = usize::from(mouse.row.checked_sub(self.area.y)?);
        let column = usize::from(mouse.column.checked_sub(self.area.x)?);
        (column < *self.widths.get(row)? && column < usize::from(self.area.width)).then_some(row)
    }
}

#[derive(Default, Clone, PartialEq, Eq)]
pub(super) struct Layout {
    offset: usize,
    page: usize,
    limit: usize,
    sequence: u64,
    console: Option<ConsolePage>,
    // The plain copy key is offered only when the entire overview fits.
    overview_key: Option<Size>,
    // Built only from the allowlisted overview or selected activity rows.
    summary: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct View {
    owner: Uuid,
    console: bool,
    layout: Layout,
    selection: Option<Selection>,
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
        if self.layout.sequence != layout.sequence
            || self.layout.offset != layout.offset
            || self.layout.console != layout.console
        {
            self.selection = None;
        }
        self.layout = layout;
    }

    pub(super) fn disarm(&mut self) {
        self.set_selection(None);
        self.layout.console = None;
    }

    fn set_selection(&mut self, selection: Option<Selection>) {
        self.layout.summary = None;
        self.layout.overview_key = None;
        self.ticket = None;
        self.status = None;
        self.selection = selection.filter(|&selection| {
            self.layout
                .console
                .as_ref()
                .is_some_and(|page| page.complete(selection))
        });
    }

    fn extend(&mut self, down: bool) {
        let Some(last) = self
            .layout
            .console
            .as_ref()
            .and_then(|page| page.widths.len().checked_sub(1))
        else {
            self.disarm();
            return;
        };
        let next = match self.selection {
            Some(current) if current.pressed.is_none() => {
                let edge = if down {
                    current.edge.saturating_add(1).min(last)
                } else {
                    current.edge.saturating_sub(1)
                };
                Selection { edge, ..current }
            }
            _ => {
                let edge = if down { 0 } else { last };
                Selection {
                    anchor: edge,
                    edge,
                    pressed: None,
                }
            }
        };
        self.set_selection(Some(next));
    }

    fn point(&mut self, mouse: MouseEvent) {
        use MouseEventKind::*;
        let Some(edge) = self
            .layout
            .console
            .as_ref()
            .and_then(|page| page.hit(mouse))
        else {
            self.disarm();
            return;
        };
        let selection = match mouse.kind {
            Down(MouseButton::Left) => Some(Selection {
                anchor: edge,
                edge,
                pressed: Some(mouse.column),
            }),
            Drag(MouseButton::Left) | Up(MouseButton::Left) => self.selection.and_then(|current| {
                let column = current.pressed?;
                let release = matches!(mouse.kind, Up(_));
                if release && current.anchor == edge && column == mouse.column {
                    return None;
                }
                Some(Selection {
                    edge,
                    pressed: (!release).then_some(column),
                    ..current
                })
            }),
            _ => None,
        };
        self.set_selection(selection);
    }

    pub(super) fn awaiting_highlight(&self) -> bool {
        self.layout.summary.is_none()
            && (!self.console || self.selection.is_some_and(|mark| mark.pressed.is_none()))
    }

    pub(super) fn check_overview_size(&mut self, physical: Size) {
        if self
            .layout
            .overview_key
            .is_some_and(|shown| shown != physical)
        {
            self.disarm();
        }
    }

    fn can_copy(&self, sequence: u64) -> bool {
        self.layout.summary.is_some()
            && (!self.console
                || self.layout.sequence == sequence
                    && self.selection.is_some_and(|mark| mark.pressed.is_none()))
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
            self.debug.toggle_panel();
            self.refresh_completion_overlay();
        } else {
            self.overlay = Overlay::Debug(Box::new(View {
                owner,
                console,
                layout: Layout::default(),
                selection: None,
                ticket: None,
                status: None,
            }));
        }
        Vec::new()
    }

    pub(super) fn debug_input(&mut self, event: &Event, interrupted: bool) -> bool {
        let available = self.prompt_available();
        let Overlay::Debug(view) = &mut self.overlay else {
            return false;
        };
        if interrupted
            || !available
            || self.session_id != Some(view.owner)
            || view.console && view.layout.sequence != self.debug.sequence
        {
            view.disarm();
        }
        let Event::Mouse(mouse) = event else {
            return false;
        };
        if !view.console
            || matches!(
                mouse.kind,
                MouseEventKind::Moved | MouseEventKind::ScrollDown | MouseEventKind::ScrollUp
            )
        {
            return false;
        }
        if !mouse.modifiers.is_empty() || !self.view.mouse_capture {
            view.disarm();
        } else {
            view.point(*mouse);
        }
        true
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
        let overview_key = key.code == KeyCode::Char('c')
            && key.modifiers.is_empty()
            && !view.console
            && view.status.is_none()
            && view.layout.overview_key.is_some()
            && view.layout.sequence == self.debug.sequence
            && !self.directory_blurred;
        if overview_key
            || (key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('y' | 'Y')))
        {
            if !pressed || !view.can_copy(self.debug.sequence) || view.ticket.is_some() {
                return Vec::new();
            }
            self.suppress_repeat = true;
            let ticket = Uuid::new_v4();
            view.ticket = Some(ticket);
            return vec![Effect::CopyDebug(ticket)];
        }
        if view.console
            && key.modifiers == KeyModifiers::SHIFT
            && matches!(key.code, KeyCode::Up | KeyCode::Down)
            && view.layout.sequence == self.debug.sequence
        {
            view.extend(key.code == KeyCode::Down);
            return Vec::new();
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
            KeyCode::Char('p') if pressed => self.debug.toggle_panel(),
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
        if self.session_id != Some(view.owner)
            || view.ticket != Some(ticket)
            || !view.can_copy(self.debug.sequence)
        {
            return None;
        }
        let text = view.layout.summary.take();
        view.disarm();
        text
    }

    pub(super) async fn copy_debug(
        &mut self,
        ticket: Uuid,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) {
        let Some(text) = self.take_debug_summary(ticket) else {
            return;
        };
        let status = send(&text).await.unwrap_or("Clipboard unavailable.");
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
                Span::styled(
                    format!(" {:>4}  ", item.sequence),
                    Style::new().fg(theme.muted),
                ),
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
    const OVERVIEW_HINT: &str =
        "Tab console · P panel · ↑↓ scroll · Ctrl+Y copy summary (or c) · Esc";
    let overview_key = (!view.console
        && view.status.is_none()
        && limit == 0
        && Span::raw(OVERVIEW_HINT).width() <= width
        && rows.iter().all(|line| line.width() <= width))
    .then_some(area.as_size());
    let mut offset = view.layout.offset;
    if view.console && offset > 0 {
        offset = offset.saturating_add(sequence.saturating_sub(view.layout.sequence) as usize);
    }
    offset = offset.min(limit);
    let info = if view.console {
        "Newest first · job elapsed time"
    } else if overview_key.is_some() && width >= 82 {
        "Local summary · no chat content · Share this when reporting an issue"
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
    let console = (view.console && !state.debug.history.is_empty()).then(|| ConsolePage {
        area: Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 2),
        widths: lines[1..].iter().map(Line::width).collect(),
    });
    // Never transfer a highlight to a row that moved during a redraw.
    // Only the complete visible lines below the range label can be copied.
    let selected = view.selection.filter(|&mark| {
        view.layout.sequence == sequence
            && view.layout.offset == offset
            && view.layout.console == console
            && console.as_ref().is_some_and(|page| page.complete(mark))
    });
    if let Some(mark) = selected {
        let highlighted = &mut lines[1..][mark.rows()];
        if mark.pressed.is_none() {
            summary = Some(
                highlighted
                    .iter()
                    .map(|line| line.to_string().trim().to_owned())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        for row in highlighted {
            row.style = Style::new().bg(theme.selection_bg);
        }
    }
    lines.resize(page + 1, Line::default());
    let selected_hint;
    let hint = if let Some(mark) = selected {
        if mark.pressed.is_some() {
            "Release to select · Esc back"
        } else {
            selected_hint = format!("{} selected · Ctrl+Y copy · Esc", mark.rows().count());
            &selected_hint
        }
    } else if view.console && console.is_some() {
        if width >= 67 {
            "Shift+↑↓ or drag to select · Tab overview · Del clear · Esc back"
        } else {
            "Shift+↑↓ select · Tab · Del · Esc"
        }
    } else if view.console {
        "Tab overview · Del clear · Esc back"
    } else if overview_key.is_some() {
        OVERVIEW_HINT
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
        console,
        overview_key,
        summary,
    })
}
