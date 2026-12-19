//! The LSP event is scoped to a session and file, not a particular tool
//! call. Keep a bounded live view, never infer a call from timing or read
//! source files to reconstruct diagnostics from persisted messages.
use std::{collections::VecDeque, fmt, path::Path};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::{DiagnosticSeverity as Severity, LspDiagnostic};
use uuid::Uuid;

use super::state::{AppState, NoticeKind, Overlay};

const FILE_LIMIT: usize = 32;
const ROW_LIMIT: usize = 16;
const SCAN_LIMIT: usize = 256;
const PATH_LIMIT: usize = 2048;
const QUERY_LIMIT: usize = 128;
const MESSAGE_LIMIT: usize = 320;

fn unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Windows canonicalization may add a verbatim prefix. Never strip a
/// device prefix into a seemingly harmless relative path.
fn normalize(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > PATH_LIMIT || raw.chars().any(unsafe_char) {
        return None;
    }
    let path = raw.replace('\\', "/");
    if let Some(unc) = path.strip_prefix("//?/UNC/") {
        return Some(format!("//{unc}"));
    }
    if let Some(drive) = path.strip_prefix("//?/") {
        if drive
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
            && drive.get(1..3) == Some(":/")
        {
            return Some(drive.to_owned());
        }
        return None;
    }
    (!path.starts_with("//./")).then_some(path)
}

/// Compare by complete components, without accessing the filesystem.
fn relative_name(root: &Path, raw: &str) -> Option<String> {
    let root = normalize(root.to_str()?)?;
    let root = root.trim_end_matches('/');
    let path = normalize(raw)?;
    let relative = if path.starts_with('/') || path.as_bytes().get(1) == Some(&b':') {
        let prefix = path.get(..root.len())?;
        let windows =
            cfg!(windows) || root.as_bytes().get(1) == Some(&b':') || root.starts_with("//");
        let matches = if windows {
            prefix.eq_ignore_ascii_case(root)
        } else {
            prefix == root
        };
        if !matches {
            return None;
        }
        path.get(root.len()..)?.strip_prefix('/')?
    } else {
        &path
    };
    let relative = relative.strip_prefix("./").unwrap_or(relative);
    if relative.contains(':')
        || relative
            .split('/')
            .any(|component| matches!(component, "" | "." | ".."))
    {
        return None;
    }
    Some(relative.to_owned())
}

/// Server text can contain a compiler command, absolute paths, line breaks or
/// terminal escapes. Bound the input before inspecting it. Stop at a path
/// rather than risk revealing its continuation after a space or quote.
fn clean(text: &str, limit: usize) -> String {
    let mut result = String::new();
    let mut boundary = true;
    for (i, c) in text.chars().enumerate() {
        if i == limit {
            result.push('…');
            break;
        }
        if matches!(c, '/' | '\\') && (boundary || result.ends_with("..")) {
            result.push_str("[path omitted]");
            break;
        }
        boundary = !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.');
        if c.is_whitespace() || unsafe_char(c) {
            if !result.is_empty() && !result.ends_with(' ') {
                result.push(' ');
            }
        } else {
            result.push(c);
        }
    }
    result.trim_end().to_owned()
}

pub(super) fn label(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "Error",
        Severity::Warning => "Warning",
        Severity::Information => "Info",
        Severity::Hint => "Hint",
    }
}

fn priority(severity: Severity) -> u8 {
    match severity {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Information => 2,
        Severity::Hint => 3,
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Issue {
    pub(super) severity: Severity,
    pub(super) line: u32,
    pub(super) column: u32,
    pub(super) source: String,
    pub(super) code: String,
    pub(super) message: String,
}

impl Issue {
    fn new(root: &Path, file: &str, data: &LspDiagnostic) -> Option<Self> {
        if data.path.as_os_str().len() > PATH_LIMIT
            || relative_name(root, data.path.to_str()?)? != file
            || data.line == 0
            || data.column == 0
        {
            return None;
        }
        let message = clean(&data.message, MESSAGE_LIMIT);
        if message.is_empty() {
            return None;
        }
        // LspDiagnostic already uses user-facing one-based coordinates.
        Some(Self {
            severity: data.severity,
            line: data.line,
            column: data.column,
            source: clean(data.source.as_deref().unwrap_or(""), 48),
            code: clean(data.code.as_deref().unwrap_or(""), 48),
            message,
        })
    }

    pub(super) fn location(&self, path: &str) -> String {
        format!("{path}:{}:{}", self.line, self.column)
    }

    pub(super) fn heading(&self) -> String {
        [
            label(self.severity),
            self.source.as_str(),
            self.code.as_str(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
    }

    pub(super) fn full_text(&self, path: &str) -> String {
        format!(
            "{}\n{}\n\n{}",
            self.heading(),
            self.location(path),
            self.message
        )
    }
}

struct Report {
    path: String,
    rows: Vec<Issue>,
    limited: bool,
}

#[derive(Default)]
pub(super) struct Problems {
    files: VecDeque<Report>,
    evicted: bool,
}

impl fmt::Debug for Problems {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Problems")
            .field("files", &self.files.len())
            .finish_non_exhaustive()
    }
}

impl Problems {
    pub(super) fn limited(&self) -> bool {
        self.evicted || self.files.iter().any(|file| file.limited)
    }

    pub(super) fn get(&self, key: (usize, usize)) -> Option<(&str, &Issue)> {
        let report = self.files.get(key.0)?;
        Some((&report.path, report.rows.get(key.1)?))
    }
}

/// Only indexes into the live file reports are held by the modal.
#[derive(Clone, PartialEq)]
pub struct DiagnosticsMenu {
    pub(super) query: String,
    pub(super) severity: Option<Severity>,
    pub(super) matches: Vec<(usize, usize)>,
    pub(super) selected: usize,
    pub(super) expanded: bool,
    pub(super) offset: usize,
    pub(super) page: usize,
    pub(super) width: usize,
    pub(super) invalid_query: bool,
}

impl fmt::Debug for DiagnosticsMenu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiagnosticsMenu")
            .field("matches", &self.matches.len())
            .finish_non_exhaustive()
    }
}

impl DiagnosticsMenu {
    pub(super) fn current<'a>(&self, reports: &'a Problems) -> Option<(&'a str, &'a Issue)> {
        reports.get(*self.matches.get(self.selected)?)
    }

    fn filter(&mut self, reports: &Problems, previous: Option<(String, Issue)>) {
        let query = self.query.to_lowercase();
        let mut terms = query.split_whitespace().collect::<Vec<_>>();
        terms.sort_unstable();
        terms.dedup();
        self.matches.clear();
        for (index, report) in reports.files.iter().enumerate() {
            for (row, issue) in report.rows.iter().enumerate() {
                if self
                    .severity
                    .is_some_and(|severity| severity != issue.severity)
                {
                    continue;
                }
                if !terms.is_empty() {
                    let text = issue.full_text(&report.path).to_lowercase();
                    if !terms.iter().all(|term| text.contains(*term)) {
                        continue;
                    }
                }
                self.matches.push((index, row));
            }
        }
        self.matches
            .sort_by_key(|&(file, row)| priority(reports.files[file].rows[row].severity));
        let preserved = previous.and_then(|(path, previous)| {
            self.matches.iter().position(|&key| {
                reports
                    .get(key)
                    .is_some_and(|(file, issue)| file == path && *issue == previous)
            })
        });
        self.selected =
            preserved.unwrap_or_else(|| self.selected.min(self.matches.len().saturating_sub(1)));
        self.expanded &= preserved.is_some();
        if !self.expanded {
            self.offset = 0;
        }
    }

    pub(super) fn select(&mut self, selected: usize) {
        self.selected = selected;
        self.offset = 0;
        self.invalid_query = false;
    }

    fn cycle(&mut self) {
        self.severity = match self.severity {
            None => Some(Severity::Error),
            Some(Severity::Error) => Some(Severity::Warning),
            Some(Severity::Warning) => Some(Severity::Information),
            Some(Severity::Information) => Some(Severity::Hint),
            Some(Severity::Hint) => None,
        };
    }
}

impl AppState {
    pub(super) fn reset_diagnostics(&mut self) {
        self.diagnostics.clear();
        self.problems = Problems::default();
        if matches!(self.overlay, Overlay::Diagnostics(_)) {
            self.close_overlay();
        }
    }

    pub(super) fn update_diagnostics(
        &mut self,
        session: Uuid,
        path: &str,
        diagnostics: &[LspDiagnostic],
    ) {
        if self.session_id != Some(session) {
            return;
        }
        let Some(path) = relative_name(&self.workspace_root, path) else {
            return;
        };
        let previous = match &self.overlay {
            Overlay::Diagnostics(menu) => menu
                .current(&self.problems)
                .map(|(path, issue)| (path.to_owned(), issue.clone())),
            _ => None,
        };
        let files = &mut self.problems.files;
        files.retain(|report| report.path != path);
        self.diagnostics.remove(&path);
        let mut rows: Vec<_> = diagnostics
            .iter()
            .take(SCAN_LIMIT)
            .filter_map(|diagnostic| Issue::new(&self.workspace_root, &path, diagnostic))
            .collect();
        if !rows.is_empty() {
            if files.len() == FILE_LIMIT {
                if let Some(oldest) = files.pop_back() {
                    self.problems.evicted = true;
                    self.diagnostics.remove(&oldest.path);
                }
            }
            self.diagnostics.insert(path.clone(), rows.len());
            rows.sort_by_key(|issue| (priority(issue.severity), issue.line, issue.column));
            let limited = rows.len() > ROW_LIMIT || diagnostics.len() > SCAN_LIMIT;
            rows.truncate(ROW_LIMIT);
            files.push_front(Report {
                path,
                rows,
                limited,
            });
        }
        if let Overlay::Diagnostics(menu) = &mut self.overlay {
            menu.filter(&self.problems, previous);
        }
    }

    pub(super) fn open_diagnostics(&mut self, query: &str, slash: bool) {
        self.suppress_repeat = true;
        if self.session_id.is_none() || !self.prompt_available() || self.overlay.is_modal() {
            return;
        }
        if slash {
            if self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
                || query.len() > QUERY_LIMIT * 4
                || self.composer.chars().iter().any(|ch| unsafe_char(*ch))
                || query.chars().count() > QUERY_LIMIT
            {
                self.push_notice(NoticeKind::Warning, "Use Ctrl+X L to keep the draft, or enter a one-line filter up to 128 characters.");
                return;
            }
            self.composer.clear();
        }
        let mut menu = DiagnosticsMenu {
            query: query.to_owned(),
            severity: None,
            matches: Vec::new(),
            selected: 0,
            expanded: false,
            offset: 0,
            page: 8,
            width: 72,
            invalid_query: false,
        };
        menu.filter(&self.problems, None);
        self.overlay = Overlay::Diagnostics(menu);
    }

    pub(super) fn edit_diagnostic_query(&mut self, text: Option<&str>) {
        let Overlay::Diagnostics(menu) = &mut self.overlay else {
            return;
        };
        if menu.expanded {
            return;
        }
        if let Some(text) = text {
            if text.len() > QUERY_LIMIT * 4
                || text.chars().any(unsafe_char)
                || menu.query.chars().count() + text.chars().count() > QUERY_LIMIT
            {
                menu.invalid_query = true;
                return;
            }
            menu.query.push_str(text);
        } else {
            menu.query.pop();
        }
        menu.select(0);
        menu.filter(&self.problems, None);
    }

    pub(super) fn handle_diagnostic_key(&mut self, key: KeyEvent) {
        let Overlay::Diagnostics(menu) = &mut self.overlay else {
            return;
        };
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let plain = key.modifiers.is_empty();
        let press = key.kind == KeyEventKind::Press;
        if (ctrl && matches!(key.code, KeyCode::Char('c' | 'C')))
            || (plain && key.code == KeyCode::Esc && !menu.expanded)
        {
            self.close_overlay();
            self.suppress_repeat = true;
            self.refresh_completion_overlay();
            return;
        }
        if press && plain && matches!(key.code, KeyCode::Enter | KeyCode::Esc) {
            menu.expanded = !menu.expanded && !menu.matches.is_empty();
            menu.offset = 0;
            menu.invalid_query = false;
            self.suppress_repeat = true;
            return;
        }
        if menu.expanded {
            if !plain {
                return;
            }
            if let Some((path, issue)) = menu.current(&self.problems) {
                let rows = super::markdown::render_text_block(
                    &issue.full_text(path),
                    menu.width.max(1),
                    Default::default(),
                    &[],
                );
                let max = rows.len().saturating_sub(menu.page);
                let offset = menu.offset.min(max);
                menu.offset = match key.code {
                    KeyCode::Up => offset.saturating_sub(1),
                    KeyCode::Down => offset.saturating_add(1).min(max),
                    KeyCode::PageUp => offset.saturating_sub(menu.page),
                    KeyCode::PageDown => offset.saturating_add(menu.page).min(max),
                    KeyCode::Home => 0,
                    KeyCode::End => max,
                    _ => offset,
                };
            }
            return;
        }
        if plain {
            let last = menu.matches.len().saturating_sub(1);
            match key.code {
                KeyCode::Up => self.move_overlay_selection(-1),
                KeyCode::Down => self.move_overlay_selection(1),
                KeyCode::PageUp => menu.select(menu.selected.saturating_sub(menu.page)),
                KeyCode::PageDown => menu.select(menu.selected.saturating_add(menu.page).min(last)),
                KeyCode::Home => menu.select(0),
                KeyCode::End => menu.select(last),
                KeyCode::Tab if press => {
                    menu.cycle();
                    menu.select(0);
                    menu.filter(&self.problems, None);
                }
                KeyCode::Backspace => self.edit_diagnostic_query(None),
                KeyCode::Char(c) if !c.is_control() => {
                    self.edit_diagnostic_query(Some(&c.to_string()))
                }
                _ => {}
            }
        } else if let KeyCode::Char(c) = key.code {
            if key.modifiers == KeyModifiers::SHIFT && !c.is_control() {
                self.edit_diagnostic_query(Some(&c.to_string()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::AgentEvent;

    #[test]
    fn slash_search_does_not_discard_a_recalled_or_multiline_draft() {
        let mut state = AppState::new("/works");
        state.session_id = Some(Uuid::new_v4());
        state.composer.record_prompt("/diagnostics");
        state.composer.set_text("preserve this draft");
        assert!(state.composer.history_prev());
        state.open_diagnostics("", true);
        assert!(state.overlay.is_none());
        assert!(state.composer.history_next());
        assert_eq!(state.composer.text(), "preserve this draft");
        for text in [
            "/problems abc\nstill editing".to_owned(),
            format!("/problems {}", "界".repeat(QUERY_LIMIT + 1)),
        ] {
            state.composer.set_text(&text);
            assert!(state.typed_navigation().unwrap().is_empty());
            assert!(state.overlay.is_none());
            assert_eq!(state.composer.text(), text);
        }
    }

    #[test]
    fn relative_files_accept_native_and_verbatim_paths_without_exposing_foreign_roots() {
        for (root, path) in [
            ("/works", "/works/src/main.rs"),
            ("/works", "./src/main.rs"),
            (r"C:\works", r"\\?\c:\WORKS\src\main.rs"),
            (r"\\?\C:\works", "C:/works/src/main.rs"),
            (r"\\server\share", r"\\?\UNC\server\share\src\main.rs"),
            (r"\\?\UNC\server\share", "//server/share/src/main.rs"),
        ] {
            assert_eq!(
                relative_name(Path::new(root), path).as_deref(),
                Some("src/main.rs"),
                "{path}"
            );
        }
        for path in [
            "/works-old/src/main.rs",
            "/works/../main.rs",
            "src/./file",
            "/works//etc",
            r"..\foreign",
            r"\\?\foreign",
            r"\\.\pipe\main.rs",
            r"\\remote\main.rs",
            r"\\?\GLOBALROOT\Device\file",
            "file:///works/src/main.rs",
            "/Users/private",
            "main.rs:stream",
            "main.rs\u{1b}[0m",
            "main\u{202e}.rs",
            "C:main.rs",
        ] {
            assert_eq!(relative_name(Path::new("/works"), path), None, "{path}");
        }
        assert!(relative_name(Path::new("/works"), &"z".repeat(PATH_LIMIT + 1)).is_none());
    }

    #[test]
    fn display_fields_have_no_terminal_controls_or_absolute_path_suffixes() {
        let value = clean(
            "Mismatched\r\n  types \u{1b}[2J\u{202e} in '/Users/private directory/src'",
            MESSAGE_LIMIT,
        );
        assert!(value.starts_with("Mismatched types"));
        assert!(value.ends_with("[path omitted]"));
        assert!(!value.contains("private"));
        assert!(!value.chars().any(unsafe_char));
        for raw in [
            r"See C:\private\foo",
            "file:///private/file",
            "../private/file",
            r"\\remote\private\foo",
        ] {
            assert!(!clean(raw, 48).contains("private"));
        }
        let limit = clean(&"界".repeat(1_000_000), MESSAGE_LIMIT);
        assert_eq!(limit.chars().count(), MESSAGE_LIMIT + 1);
        assert!(limit.ends_with('…'));
    }

    #[test]
    fn updates_bound_scan_and_storage_prioritize_errors_and_evict_the_oldest_file() {
        let mut state = AppState::new("/works");
        let id = Uuid::new_v4();
        let row = LspDiagnostic {
            path: "src/main.rs".into(),
            line: 1,
            column: 8,
            severity: Severity::Hint,
            message: "private diagnostic".into(),
            code: None,
            source: None,
        };
        let mut many = vec![row.clone(); SCAN_LIMIT + 1];
        many[SCAN_LIMIT - 1].severity = Severity::Error;
        many[SCAN_LIMIT - 1].line = 50;
        many[SCAN_LIMIT].severity = Severity::Error;
        many[SCAN_LIMIT].line = 7;
        let event = AgentEvent::DiagnosticsUpdated {
            session_id: id,
            path: "/works/src/main.rs".into(),
            diagnostics: many,
        };
        state.apply_event(&event);
        assert!(state.diagnostics.is_empty());
        state.session_id = Some(id);
        state.apply_event(&event);
        assert_eq!(state.diagnostics.get("src/main.rs"), Some(&SCAN_LIMIT));
        let file = &state.problems.files[0];
        assert_eq!(file.rows.len(), ROW_LIMIT);
        assert!(file.limited);
        assert_eq!(file.rows[0].line, 50);
        assert_eq!(file.rows[1].severity, Severity::Hint);
        assert!(!format!("{:?}", state.problems).contains("private diagnostic"));
        for i in 0..FILE_LIMIT {
            let path = format!("next/{i}.rs");
            let data = LspDiagnostic {
                path: path.clone().into(),
                ..row.clone()
            };
            state.update_diagnostics(id, &path, &[data]);
        }
        assert_eq!(state.problems.files.len(), FILE_LIMIT);
        assert_eq!(state.diagnostics.len(), FILE_LIMIT);
        assert!(!state.diagnostics.contains_key("src/main.rs"));
        assert!(state.diagnostics.contains_key("next/0.rs"));
        state.update_diagnostics(id, "next/0.rs", &[]);
        assert!(!state.diagnostics.contains_key("next/0.rs"));
        assert_eq!(state.problems.files.len(), FILE_LIMIT - 1);
    }

    #[test]
    fn invalid_or_misrouted_rows_never_become_attached_to_the_reporting_file() {
        let mut state = AppState::new("/works");
        let id = Uuid::new_v4();
        state.session_id = Some(id);
        let row = LspDiagnostic {
            path: "/works/src/main.rs".into(),
            line: 1,
            column: 8,
            severity: Severity::Error,
            message: "Invalid token".into(),
            code: None,
            source: None,
        };
        state.update_diagnostics(
            id,
            "src/main.rs",
            &[
                LspDiagnostic {
                    path: "/works/src/other.rs".into(),
                    ..row.clone()
                },
                LspDiagnostic {
                    path: "/Users/foreign.rs".into(),
                    ..row.clone()
                },
                LspDiagnostic {
                    line: 0,
                    ..row.clone()
                },
                LspDiagnostic {
                    column: 0,
                    ..row.clone()
                },
                LspDiagnostic {
                    message: "\n".into(),
                    ..row.clone()
                },
                row,
            ],
        );
        assert_eq!(state.diagnostics.get("src/main.rs"), Some(&1));
        assert_eq!(
            state
                .problems
                .get((0, 0))
                .unwrap()
                .1
                .location("src/main.rs"),
            "src/main.rs:1:8"
        );
        state.update_diagnostics(Uuid::new_v4(), "src/main.rs", &[]);
        state.update_diagnostics(id, "/works/../src/main.rs", &[]);
        assert_eq!(state.diagnostics.get("src/main.rs"), Some(&1));
        state.update_diagnostics(id, "/works/src/main.rs", &[]);
        assert!(state.diagnostics.is_empty());
    }
}
