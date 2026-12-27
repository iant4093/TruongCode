//! Per-chat task display. Server IDs never enter the view, and raw labels
//! live only as borrows until they pass the host's credential checks.
use super::{
    completions::{BuiltinCommand, SlashCommandKind},
    editor::{sensitive_line, ProtectedValues},
    palette::unsafe_character,
    state::{AppState, NoticeKind, Overlay},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use opencode_core::{secret_redaction::Redactor, TodoItem, TodoStatus};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashSet, path::PathBuf};
use uuid::Uuid;

const MAX_ROWS: usize = 256;
const MAX_LABEL: usize = 1024;
const HIDDEN: &str = "[label hidden]";

// The runner appends a raw Markdown task list to the summary for the next
// model. Never copy that machine-generated suffix (including IDs) into a
// visible transcript. Ordinary summaries are unchanged.
pub(super) fn display_summary(raw: &str) -> String {
    let marker = format!("\n\n{}\n- [", opencode_core::agent::TODO_SECTION_HEADING);
    for (at, _) in raw.match_indices(&marker) {
        let tail = &raw[at + marker.len()..];
        if ["pending] ", "in_progress] ", "completed] ", "cancelled] "]
            .iter()
            .any(|status| tail.starts_with(status))
            && tail.contains(" (id: ")
        {
            return format!(
                "{}\n\nTask list omitted. Review tasks in Ctrl+P.",
                &raw[..at]
            );
        }
    }
    raw.to_owned()
}

/// A task write describes the list at that point in the conversation.
/// Keep only generated counts. The checked task view owns the current
/// labels and can change independently of this historical receipt.
#[derive(Clone, PartialEq)]
pub(super) struct Receipt {
    session: Uuid,
    workspace: PathBuf,
    summary: Box<str>,
    short: usize,
}

impl Receipt {
    pub(super) fn capture(
        state: &AppState,
        session: Uuid,
        call: &str,
        args: &Value,
    ) -> Option<Box<Self>> {
        if state.session_id != Some(session)
            || session.is_nil()
            || state.worker_parent.is_some()
            || call.len() > opencode_core::agent::MAX_TOOL_IDENTITY_BYTES
            || call.trim().is_empty()
        {
            return None;
        }
        let tasks = opencode_core::agent::parse_todo_list(args).ok()?;
        let counts = super::sidebar::TaskCounts::from_list(&tasks);
        let mut summary = if tasks.is_empty() {
            "0 tasks".to_owned()
        } else {
            format!("{}/{} done", counts.completed, tasks.len())
        };
        let short = summary.len();
        for (number, label) in [
            (counts.active, "active"),
            (counts.pending, "pending"),
            (counts.cancelled, "cancelled"),
        ] {
            if number > 0 {
                summary.push_str(&format!(", {number} {label}"));
            }
        }
        Some(Box::new(Self {
            session,
            workspace: state.workspace_root.clone(),
            summary: summary.into_boxed_str(),
            short,
        }))
    }

    pub(super) fn label(&self, state: &AppState, room: usize) -> Option<&str> {
        if state.session_id != Some(self.session)
            || state.workspace_root != self.workspace
            || state.tabs.find(self.session).is_none()
            || state.worker_parent.is_some()
            || state.view.hide_tool_details
            || state.quiet_mini()
            || room < self.short
        {
            return None;
        }
        // ASCII only. Never split a number or imply omitted statuses are zero.
        if self.summary.len() <= room {
            Some(&self.summary)
        } else {
            self.summary.get(..self.short)
        }
    }
}

#[derive(Debug)]
pub(super) struct Scope {
    session: Uuid,
    workspace: PathBuf,
    limited: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Layout {
    pub(super) offset: usize,
    pub(super) page: usize,
    pub(super) limit: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub(super) session: Uuid,
    pub(super) layout: Layout,
}

impl View {
    pub(super) fn scroll(&mut self, delta: isize) {
        self.layout.offset = self
            .layout
            .offset
            .saturating_add_signed(delta)
            .min(self.layout.limit);
    }
}

struct Guard<'a> {
    protected: &'a ProtectedValues,
    redactor: Redactor,
}

impl<'a> Guard<'a> {
    fn new(protected: &'a ProtectedValues) -> Self {
        Self {
            protected,
            redactor: protected.output_redactor(),
        }
    }

    fn private(&self, raw: &str) -> bool {
        self.protected.contains_diff_value(raw)
            || (self.redactor.is_active() && self.redactor.redact(raw) != raw)
    }

    fn safe(&self, raw: &str) -> bool {
        raw.len() <= MAX_LABEL
            && !raw.trim().is_empty()
            && !raw.chars().any(|ch| {
                unsafe_character(ch)
                    || matches!(
                        ch,
                        '\u{00ad}' | '\u{200b}'..='\u{200f}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fffd}'
                    )
            })
            && !sensitive_line(raw)
            && !self.private(raw)
    }
}

impl AppState {
    pub(super) fn native_todos(&self) -> bool {
        self.commands
            .iter()
            .any(|c| c.kind == SlashCommandKind::Builtin(BuiltinCommand::Todos))
    }

    pub(super) fn reset_todos(&mut self) {
        self.retire_task_labels();
        self.todos.clear();
        self.todo_scope = None;
    }

    pub(super) fn current_todos(&self) -> &[TodoItem] {
        if self.todo_scope.as_ref().is_some_and(|scope| {
            self.session_id == Some(scope.session) && self.workspace_root == scope.workspace
        }) {
            &self.todos
        } else {
            &[]
        }
    }

    pub(super) fn todos_limited(&self) -> bool {
        !self.current_todos().is_empty()
            && self.todo_scope.as_ref().is_some_and(|scope| scope.limited)
    }

    pub(super) fn update_todos(
        &mut self,
        session: Uuid,
        rows: &[TodoItem],
        protected: Option<&ProtectedValues>,
    ) {
        self.install_todos(
            session,
            rows.len(),
            rows.iter().map(|task| (task.content.as_str(), task.status)),
            protected,
        );
    }

    // Only a successful, paired tool call inside the actual replay window
    // reaches this function. A malformed replacement invalidates old tasks.
    pub(super) fn restore_todos(
        &mut self,
        session: Uuid,
        args: &Value,
        protected: Option<&ProtectedValues>,
    ) {
        self.reset_todos();
        let Some(rows) = args.get("todos").and_then(Value::as_array) else {
            return;
        };
        let mut ids = HashSet::new();
        let mut tasks = Vec::new();
        for row in rows.iter().take(MAX_ROWS) {
            // The native tool accepts omitted IDs and creates them. IDs
            // from stored or imported calls are never used for rendering.
            if let Some(raw) = row.get("id") {
                let Some(id) = raw.as_str() else {
                    return;
                };
                if id.trim().is_empty() || !ids.insert(id) {
                    return;
                }
            }
            let Some(content) = row.get("content").and_then(Value::as_str) else {
                return;
            };
            let Some(status) = row
                .get("status")
                .and_then(|s| TodoStatus::deserialize(s).ok())
            else {
                return;
            };
            tasks.push((content, status));
        }
        self.install_todos(session, rows.len(), tasks.into_iter(), protected);
    }

    fn install_todos<'a>(
        &mut self,
        session: Uuid,
        total: usize,
        rows: impl Iterator<Item = (&'a str, TodoStatus)>,
        protected: Option<&ProtectedValues>,
    ) {
        let guard = protected.map(Guard::new);
        self.retire_task_labels();
        self.todo_scope = Some(Scope {
            session,
            workspace: self.workspace_root.clone(),
            limited: total > MAX_ROWS,
        });
        self.todos = rows
            .take(MAX_ROWS)
            .enumerate()
            .map(|(i, (label, status))| {
                let label = if guard.as_ref().is_some_and(|g| g.safe(label)) {
                    label.trim()
                } else {
                    HIDDEN
                };
                TodoItem {
                    id: (i + 1).to_string(),
                    content: label.to_owned(),
                    status,
                }
            })
            .collect();
        self.check_boundaries(guard.as_ref());
    }

    // Recheck on entry in case credentials changed after the last task event.
    pub(super) fn recheck_todos(&mut self, protected: Option<&ProtectedValues>) {
        let guard = protected.map(Guard::new);
        for row in &mut self.todos {
            if !guard.as_ref().is_some_and(|g| g.safe(&row.content)) {
                HIDDEN.clone_into(&mut row.content);
            }
        }
        self.check_boundaries(guard.as_ref());
    }

    fn check_boundaries(&mut self, guard: Option<&Guard<'_>>) {
        let Some(guard) = guard else { return };
        if self.todos.len() < 2 {
            return;
        }
        // Even individually safe strings may be pieces of one saved value.
        let labels: Vec<_> = self.todos.iter().map(|row| row.content.as_str()).collect();
        if guard.private(&labels.concat()) || guard.private(&labels.join("\n")) {
            for task in &mut self.todos {
                HIDDEN.clone_into(&mut task.content);
            }
        }
    }

    pub(super) fn open_todos(&mut self, slash: bool) {
        let Some(session) = self.session_id else {
            return;
        };
        if !self.prompt_available() || self.overlay.is_modal() {
            return;
        }
        self.suppress_repeat = true;
        if slash {
            let draft = self.composer.text();
            if !self.native_todos()
                || self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
                || draft.chars().any(unsafe_character)
                || !draft.trim().starts_with('/')
                || draft.trim().contains(char::is_whitespace)
            {
                self.push_notice(
                    NoticeKind::Warning,
                    "Use /todos without arguments or Ctrl+P to review tasks and keep this draft.",
                );
                self.refresh_completion_overlay();
                return;
            }
            self.composer.clear();
        }
        self.reset_interrupt();
        self.overlay = Overlay::Todos(View {
            session,
            layout: Layout::default(),
        });
    }

    pub(super) fn handle_todo_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc
            || (key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            self.close_overlay();
            self.suppress_repeat = true;
            self.refresh_completion_overlay();
            return;
        }
        if !key.modifiers.is_empty() || !self.prompt_available() {
            return;
        }
        let Overlay::Todos(view) = &mut self.overlay else {
            return;
        };
        let page = view.layout.page as isize;
        match key.code {
            KeyCode::Up => view.scroll(-1),
            KeyCode::Down => view.scroll(1),
            KeyCode::PageUp => view.scroll(-page),
            KeyCode::PageDown => view.scroll(page),
            KeyCode::Home => view.layout.offset = 0,
            KeyCode::End => view.layout.offset = view.layout.limit,
            _ => {}
        }
    }
}
