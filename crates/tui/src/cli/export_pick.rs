//! Active workspace selection. All interactive UI goes to the alternate screen on
//! stderr. A choice is a candidate for revalidation, never an export grant.
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use opencode_core::agent::TaskTextCheck;
use opencode_storage::repository::{ExportCandidates, ExportReader};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame,
};
use std::{
    io::{self, IsTerminal},
    ops::ControlFlow,
};
use zeroize::Zeroizing;

use super::{
    format_utc_millis, runtime, short_id, wizard, CliError, ConfigPaths, ExportArgs, SessionRecord,
};
use crate::tui::{sensitive_line, theme::Theme};

const HIDDEN: &str = "(private title)";
const UNAVAILABLE: &str = "Cannot open the local session list. Nothing exported.";
const STALE: &str = "The selected chat or workspace changed. Run export --pick again.";
const LIMIT: usize = 96;

/// A script needs an actual export. Only the implicit console picker may
/// finish successfully without producing a payload.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Required,
    BareConsole,
}

pub(super) enum Choice {
    Empty,
    Cancelled,
    Selected(ExportReader, SessionRecord),
}

fn checked_title<'a>(title: &'a str, check: &TaskTextCheck) -> &'a str {
    if !safe(title, check) {
        return HIDDEN;
    }
    if title.trim().is_empty() {
        "(untitled)"
    } else {
        title.trim()
    }
}

pub(super) fn label<'a>(paths: &ConfigPaths, title: &'a str) -> &'a str {
    runtime::reference_text_check(paths).map_or(HIDDEN, |check| checked_title(title, &check))
}

fn safe(text: &str, check: &TaskTextCheck) -> bool {
    !text.chars().any(|ch| {
        crate::reference::lines::unsafe_character(ch)
            || matches!(ch, '\u{00ad}' | '\u{2060}'..='\u{206f}' | '\u{fffd}')
    }) && !sensitive_line(text)
        && check(text)
}

// Retain the directory, never a database transaction, across a user's
// choice. Both metadata and payload use read-only, migration-free snapshots.
struct Candidates {
    directory: crate::worktrees::WorkspaceDirectory,
    path: std::path::PathBuf,
    selection: ExportCandidates,
}

impl Candidates {
    fn read(paths: &ConfigPaths, workspace: &str, mode: Mode) -> Result<Option<Self>, CliError> {
        let unavailable = || CliError::Message(UNAVAILABLE.into());
        let path = super::session::history_path(paths)?;
        let data = path.parent().ok_or_else(unavailable)?;
        // try_exists follows links. The console must still check the
        // ancestors of an apparently absent database for dangling links.
        let directory = if data.try_exists().map_err(|_| unavailable())? {
            Some(crate::worktrees::WorkspaceDirectory::open(data).map_err(|_| unavailable())?)
        } else if mode == Mode::Required {
            return Ok(None);
        } else {
            None
        };
        let selection = ExportCandidates::read(&path, workspace).map_err(|_| unavailable())?;
        let Some(directory) = directory else {
            if selection.is_some() || data.try_exists().map_err(|_| unavailable())? {
                return Err(unavailable());
            }
            return Ok(None);
        };
        if !directory.is_current() {
            return Err(unavailable());
        }
        let Some(selection) = selection.filter(|list| !list.rows().is_empty()) else {
            return Ok(None);
        };
        Ok(Some(Self {
            directory,
            path,
            selection,
        }))
    }

    fn reviewed(&self, workspace: &str, selected: &SessionRecord) -> Option<ExportReader> {
        if !self.directory.is_current() {
            return None;
        }
        let snapshot = self
            .selection
            .reviewed(&self.path, workspace, selected)
            .ok()??;
        self.directory.is_current().then_some(snapshot)
    }
}

pub(super) fn latest(
    paths: &ConfigPaths,
    workspace: &str,
) -> Result<(ExportReader, SessionRecord), CliError> {
    const EMPTY: &str = "no sessions in this workspace available for export. Pass a session ID or start an active chat.";
    let choices = Candidates::read(paths, workspace, Mode::Required)?
        .ok_or_else(|| CliError::Message(EMPTY.into()))?;
    let changed = || CliError::Message("The chat or workspace changed. Run export again.".into());
    let selected = choices.selection.rows().first().ok_or_else(changed)?;
    if runtime::current_workspace_root()? != paths.workspace_root {
        return Err(changed());
    }
    let repository = choices.reviewed(workspace, selected).ok_or_else(changed)?;
    Ok((repository, selected.clone()))
}

pub(super) fn interactive() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

pub(super) fn choose(
    paths: &ConfigPaths,
    workspace: &str,
    args: &ExportArgs,
    mode: Mode,
) -> Result<Choice, CliError> {
    if args.session.is_some() || args.session_flag.is_some() {
        return Err(CliError::Message("Use --pick without a session ID.".into()));
    }
    if !interactive() {
        return Err(CliError::Message(
            "--pick needs interactive stdin and stderr. Pass a session ID to export in a script."
                .into(),
        ));
    }

    let Some(choices) = Candidates::read(paths, workspace, mode)? else {
        return Ok(Choice::Empty);
    };
    let check = runtime::reference_text_check(paths)
        .ok_or_else(|| CliError::Message(UNAVAILABLE.into()))?;
    let mut picker = Picker::new(
        choices.selection.rows(),
        check,
        args.sanitize,
        args.output.is_some(),
    );
    picker.recordings = args.include_recordings;
    picker.portable = args.to_opencode;
    let Some(index) =
        wizard::screen::interact(&mut picker, draw, Picker::handle).map_err(|_| {
            CliError::Message("The export picker could not continue. Nothing exported.".into())
        })?
    else {
        return Ok(Choice::Cancelled);
    };

    let changed = || CliError::Message(STALE.into());
    let selected = choices.selection.rows().get(index).ok_or_else(changed)?;
    let fresh = runtime::reference_text_check(paths).ok_or_else(changed)?;
    if runtime::current_workspace_root().map_err(|_| changed())? != paths.workspace_root
        || checked_title(&selected.title, &fresh) != picker.labels[index]
    {
        return Err(changed());
    }
    if !args.sanitize
        && args.output.is_none()
        && io::stdout().is_terminal()
        && !safe(&selected.title, &fresh)
    {
        return Err(CliError::Message(
            "Private title. Choose --sanitize or export to a local file with -o.".into(),
        ));
    }
    let reviewed = choices.reviewed(workspace, selected).ok_or_else(changed)?;
    Ok(Choice::Selected(reviewed, selected.clone()))
}

struct Picker<'a> {
    rows: &'a [SessionRecord],
    labels: Vec<&'a str>,
    check: TaskTextCheck,
    query: Zeroizing<String>,
    matches: Vec<usize>,
    selected: usize,
    page: usize,
    painted: Option<usize>,
    invalid: bool,
    sanitize: bool,
    file: bool,
    recordings: bool,
    portable: bool,
}

impl<'a> Picker<'a> {
    fn new(rows: &'a [SessionRecord], check: TaskTextCheck, sanitize: bool, file: bool) -> Self {
        Self {
            rows,
            labels: rows
                .iter()
                .map(|row| checked_title(&row.title, &check))
                .collect(),
            check,
            query: Zeroizing::new(String::new()),
            matches: (0..rows.len()).collect(),
            selected: 0,
            page: 1,
            painted: None,
            invalid: false,
            sanitize,
            file,
            recordings: false,
            portable: false,
        }
    }

    fn filter(&mut self, text: Zeroizing<String>) {
        if text.len() > LIMIT * 4 || text.chars().count() > LIMIT || !safe(&text, &self.check) {
            self.invalid = true;
            return;
        }
        self.invalid = false;
        let previous = self.matches.get(self.selected).copied();
        self.query = text;
        let query = self.query.to_lowercase();
        self.matches = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                let label = self.labels[index];
                (row.id.to_string().contains(&query)
                    || (label != HIDDEN && label.to_lowercase().contains(&query)))
                .then_some(index)
            })
            .collect();
        self.selected = self
            .matches
            .iter()
            .position(|&row| Some(row) == previous)
            .unwrap_or(0);
    }

    fn handle(&mut self, event: Event) -> ControlFlow<Option<usize>> {
        let painted = self.painted.take();
        if let Event::Paste(text) = event {
            let text = Zeroizing::new(text);
            if text.len() > LIMIT * 4 {
                self.invalid = true;
            } else {
                let mut next = self.query.clone();
                next.push_str(&text);
                self.filter(next);
            }
            return ControlFlow::Continue(());
        }
        let Event::Key(key) = event else {
            return ControlFlow::Continue(());
        };
        if key.kind == KeyEventKind::Release {
            return ControlFlow::Continue(());
        }
        if key.code == KeyCode::Esc
            || key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            return ControlFlow::Break(None);
        }
        if key.modifiers == KeyModifiers::CONTROL && matches!(key.code, KeyCode::Char('u' | 'U')) {
            self.filter(Zeroizing::new(String::new()));
            return ControlFlow::Continue(());
        }
        if !(key.modifiers - KeyModifiers::SHIFT).is_empty() {
            return ControlFlow::Continue(());
        }
        let end = self.matches.len().saturating_sub(1);
        match key.code {
            KeyCode::Enter if key.kind == KeyEventKind::Press && key.modifiers.is_empty() => {
                if let Some(index) =
                    painted.filter(|i| Some(i) == self.matches.get(self.selected) && !self.invalid)
                {
                    return ControlFlow::Break(Some(index));
                }
            }
            KeyCode::Home => self.selected = 0,
            KeyCode::End => self.selected = end,
            KeyCode::Down => {
                self.selected = if self.selected < end {
                    self.selected + 1
                } else {
                    0
                }
            }
            KeyCode::Up => self.selected = self.selected.checked_sub(1).unwrap_or(end),
            KeyCode::PageUp => self.selected = self.selected.saturating_sub(self.page),
            KeyCode::PageDown => self.selected = (self.selected + self.page).min(end),
            KeyCode::Backspace => {
                let mut next = self.query.clone();
                next.pop();
                self.filter(next);
            }
            KeyCode::Char(ch) => {
                let mut next = self.query.clone();
                next.push(ch);
                self.filter(next);
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }
}

fn draw(frame: &mut Frame, picker: &mut Picker<'_>, mono: bool) {
    picker.painted = None;
    let screen = frame.area();
    if screen.width < 48 || screen.height < 8 {
        frame.render_widget(
            Paragraph::new("Enlarge to 48 × 8 to export. Esc cancels.").wrap(Wrap { trim: true }),
            screen,
        );
        return;
    }
    let theme = Theme::default();
    let (base, muted, accent, highlight) = if mono {
        let plain = Style::default();
        (
            plain,
            plain,
            plain.add_modifier(Modifier::BOLD),
            plain.add_modifier(Modifier::REVERSED),
        )
    } else {
        let base = theme.base();
        (
            base,
            theme.muted_style(),
            base.fg(theme.accent).add_modifier(Modifier::BOLD),
            base.bg(theme.selection_bg).add_modifier(Modifier::BOLD),
        )
    };
    let width = screen.width.min(106);
    let height = screen.height.min(17);
    let panel = Rect::new(
        (screen.width - width) / 2,
        (screen.height - height) / 2,
        width,
        height,
    );
    let border = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(" TruongCode · Export session ", accent))
        .style(base);
    let area = border.inner(panel);
    frame.render_widget(border, panel);
    let line = |y: u16| Rect::new(area.x, area.y + y, area.width, 1);
    let detail = if picker.recordings {
        "Full JSON including recording bytes"
    } else if picker.portable && picker.sanitize {
        "OpenCode redacted chat"
    } else if picker.portable {
        "OpenCode title and chat text"
    } else if picker.sanitize {
        "Summary without text"
    } else {
        "Full JSON including text and files"
    };
    let output = if picker.file { "file" } else { "stdout" };
    frame.render_widget(
        Paragraph::new(format!("{detail} → {output}")).style(muted),
        line(0),
    );
    let mut query = picker.query.as_str();
    let limit = usize::from(area.width - 10);
    while Span::raw(query).width() > limit {
        let Some((start, _)) = query.char_indices().nth(1) else {
            break;
        };
        query = &query[start..];
    }
    let filter = if query.len() == picker.query.len() {
        "Filter  "
    } else {
        "Filter …"
    };
    let search = Line::from(vec![
        Span::styled(filter, accent),
        Span::styled(query, base),
    ]);
    let cursor = search.width() as u16;
    frame.render_widget(Paragraph::new(search), line(1));
    frame.set_cursor_position((area.x + cursor, area.y + 1));
    picker.page = usize::from(area.height - 5);
    let count = picker.matches.len();
    let start = picker
        .selected
        .saturating_sub(picker.page / 2)
        .min(count.saturating_sub(picker.page));
    for (i, &index) in picker
        .matches
        .iter()
        .enumerate()
        .skip(start)
        .take(picker.page)
    {
        let row = &picker.rows[index];
        let active = i == picker.selected;
        let prefix = if active { "› " } else { "  " };
        let updated = if area.width >= 72 {
            format!("  {}", format_utc_millis(row.updated_at))
        } else {
            String::new()
        };
        let text = format!(
            "{prefix}{}{updated}  {}",
            short_id(row.id),
            picker.labels[index]
        );
        frame.render_widget(
            Paragraph::new(text).style(if active { highlight } else { base }),
            line((i - start) as u16 + 2),
        );
    }
    let hint = if picker.invalid {
        "Filter rejected · Ctrl+U Clear · Esc Cancel"
    } else if let Some(&index) = picker.matches.get(picker.selected) {
        let identity = format!(
            "{}/{} · {}",
            picker.selected + 1,
            count,
            picker.rows[index].id
        );
        if Span::raw(&identity).width() <= usize::from(area.width) {
            frame.render_widget(Paragraph::new(identity).style(muted), line(area.height - 3));
            picker.painted = Some(index);
        }
        "↑↓ Move · Enter Export · Esc Cancel"
    } else {
        "No matches · Ctrl+U Clear · Esc Cancel"
    };
    frame.render_widget(
        Paragraph::new("Type a title or session ID · Ctrl+U Clear").style(muted),
        line(area.height - 2),
    );
    frame.render_widget(Paragraph::new(hint).style(accent), line(area.height - 1));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;
    use opencode_storage::repository::{NewSession, SqliteRepository};
    use ratatui::{backend::TestBackend, Terminal};

    #[cfg(unix)]
    #[test]
    fn identical_rows_in_a_replaced_history_directory_do_not_inherit_export_selection() {
        let root = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_roots(
            root.path().join("cfg"),
            root.path().join("data"),
            root.path(),
        );
        let path = runtime::database_path(&paths);
        let db = SqliteRepository::open(&path).unwrap();
        let selected = db.create_session(&NewSession::new("here", "test")).unwrap();
        drop(db);
        let choices = Candidates::read(&paths, "here", Mode::Required)
            .unwrap()
            .unwrap();
        assert_eq!(choices.selection.rows(), std::slice::from_ref(&selected));
        let old = root.path().join("old");
        std::fs::rename(&paths.data_dir, &old).unwrap();
        std::fs::create_dir(&paths.data_dir).unwrap();
        std::fs::copy(old.join(runtime::DB_FILENAME), &path).unwrap();
        assert!(choices.reviewed("here", &selected).is_none());
        let current = Candidates::read(&paths, "here", Mode::Required)
            .unwrap()
            .unwrap();
        assert!(current.reviewed("here", &selected).is_some());
    }

    fn rows(names: &[&str]) -> Vec<SessionRecord> {
        let db = SqliteRepository::open_in_memory().unwrap();
        names
            .iter()
            .map(|name| {
                db.create_session(&NewSession::new("root", "M").with_title(*name))
                    .unwrap()
            })
            .collect()
    }

    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }
    fn control(ch: char) -> Event {
        Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL))
    }
    fn paint(menu: &mut Picker<'_>, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, menu, true)).unwrap();
        let mut screen = String::new();
        for row in terminal
            .backend()
            .buffer()
            .content()
            .chunks(usize::from(width))
        {
            let mut skip = 0;
            for cell in row {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                screen.push_str(cell.symbol());
                skip = Span::raw(cell.symbol()).width().saturating_sub(1);
            }
            screen.push('\n');
        }
        screen
    }

    #[test]
    fn picker_filters_only_displayable_titles_and_ids() {
        let chats = rows(&[
            "Réseau 東京",
            "Auth control-value",
            "api-key=accidental",
            "ghost\u{202e}spoof",
            "hidden\u{1b}]0;injected\u{7}",
            "",
        ]);
        let mut menu = Picker::new(
            &chats,
            Box::new(|s| !s.contains("control-value")),
            false,
            false,
        );
        let shown = paint(&mut menu, 106, 21);
        for expected in [
            "Réseau 東京",
            HIDDEN,
            "(untitled)",
            "Enter Export",
            "Full JSON",
            "stdout",
        ] {
            assert!(shown.contains(expected), "{shown}");
        }
        for hidden in ["Auth", "control-value", "accidental", "ghost", "injected"] {
            assert!(!shown.contains(hidden), "{shown}");
        }
        assert!(menu.handle(Event::Paste("ghost".into())).is_continue());
        assert!(paint(&mut menu, 90, 16).contains("No matches"));
        assert!(menu.handle(key(KeyCode::Enter)).is_continue());
        assert!(menu.handle(control('u')).is_continue());
        assert!(menu.handle(Event::Paste("réSEAU 東".into())).is_continue());
        assert_eq!(menu.matches, [0]);
        assert!(menu.handle(control('u')).is_continue());
        assert!(menu
            .handle(Event::Paste(chats[2].id.to_string()))
            .is_continue());
        assert_eq!(menu.matches, [2]);
        assert!(paint(&mut menu, 90, 16).contains(HIDDEN));
        assert_eq!(
            menu.handle(key(KeyCode::Enter)),
            ControlFlow::Break(Some(2))
        );
    }

    #[test]
    fn recording_picker_requires_visible_full_disclosure_and_selection() {
        let chats = rows(&["visible"]);
        let mut menu = Picker::new(&chats, Box::new(|_| true), false, true);
        menu.recordings = true;
        assert!(menu.handle(key(KeyCode::Enter)).is_continue());
        assert!(!paint(&mut menu, 40, 7).contains("visible"));
        assert!(menu.handle(key(KeyCode::Enter)).is_continue());
        let shown = paint(&mut menu, 48, 8);
        assert!(
            shown.contains("Full JSON including recording bytes → file")
                && shown.contains("visible"),
            "{shown}"
        );
        assert_eq!(
            menu.handle(key(KeyCode::Enter)),
            ControlFlow::Break(Some(0))
        );
    }

    #[test]
    fn picker_requires_a_painted_selection_and_blocks_paste_bindings_and_repeats() {
        let chats = rows(&["one", "two", "three", "four"]);
        let mut menu = Picker::new(&chats, Box::new(|s| !s.contains("saved-value")), true, true);
        assert!(menu.handle(key(KeyCode::Enter)).is_continue());
        let frame = paint(&mut menu, 48, 8);
        assert!(frame.contains("Summary without text") && frame.contains("file"));
        assert!(menu.handle(key(KeyCode::Up)).is_continue());
        assert_eq!(menu.selected, 3);
        assert!(menu.handle(key(KeyCode::Enter)).is_continue());
        let frame = paint(&mut menu, 48, 8);
        assert!(frame.contains(&chats[3].id.to_string()) && frame.contains("four"));
        assert!(menu.handle(key(KeyCode::PageUp)).is_continue());
        assert_eq!(menu.selected, 2);
        paint(&mut menu, 90, 15);
        let mut enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        enter.kind = KeyEventKind::Repeat;
        assert!(menu.handle(Event::Key(enter)).is_continue());
        paint(&mut menu, 90, 15);
        assert!(menu.handle(Event::Resize(44, 6)).is_continue());
        assert!(menu.handle(key(KeyCode::Enter)).is_continue());
        let narrow = paint(&mut menu, 44, 6);
        assert!(narrow.contains("Enlarge") && !narrow.contains("three"));
        assert!(menu.handle(key(KeyCode::Enter)).is_continue());
        for unsafe_text in [
            "saved-value",
            "password=x",
            "\r",
            "x\u{1b}[1~",
            &"A".repeat(LIMIT + 1),
        ] {
            paint(&mut menu, 82, 12);
            assert!(menu.handle(Event::Paste(unsafe_text.into())).is_continue());
            let screen = paint(&mut menu, 82, 12);
            assert!(screen.contains("Filter rejected") && !screen.contains(unsafe_text));
            assert!(!screen.contains("Enter Export"));
            assert!(menu.handle(key(KeyCode::Enter)).is_continue());
            assert!(menu.handle(control('u')).is_continue());
        }
        assert_eq!(menu.handle(key(KeyCode::Esc)), ControlFlow::Break(None));
        assert_eq!(menu.handle(control('c')), ControlFlow::Break(None));
        paint(&mut menu, 48, 8);
        assert_eq!(
            menu.handle(key(KeyCode::Enter)),
            ControlFlow::Break(Some(2))
        );
    }
}
