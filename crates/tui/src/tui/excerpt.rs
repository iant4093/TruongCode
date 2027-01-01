//! File ranges are explicit, editable prompt text. A completion opens a local
//! review, then the host checks the current agent's read policy. Insertion
//! requires a separate key after the resulting text is on screen.
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::AgentMode;
use std::{fmt, path::PathBuf, sync::Arc};
use uuid::Uuid;

use super::state::{AppState, Effect, NoticeKind, Overlay};

#[path = "local_context.rs"]
mod context;
#[path = "reference_picker.rs"]
mod picker;
pub(super) use picker::Chooser;
pub(super) mod file;
mod find;
mod location;
use crate::reference::{ReferenceRequest, Reviewed};
pub(super) use context::{command, fits_operand, Intent, Typed, DIRECT, REFERENCE_USAGE, USAGE};
use opencode_integrations::config::{ConfigScope, LocalReference};
use zeroize::Zeroizing;

pub(super) use crate::reference::lines::Lines;
use crate::reference::lines::{unsafe_character, SNIPPET_LIMIT};
pub(super) const DRAFT_LIMIT: usize = 64 * 1024;
const INVALID: &str = "Use @file#7, @file#7-12 or @file#7- with up to 200 lines.";
pub(super) const STALE: &str = "File, draft or chat changed. Select the lines again.";
pub(super) const UNSUPPORTED: &str = "Choose an indexed workspace text file without links.";
pub(super) const TOO_LONG: &str = "Choose up to 200 lines and 16 KiB from a file up to 4 MiB.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Resolve,
    Browse,
    Descend(usize),
    Read,
    Insert,
    Cancel,
}

pub(super) fn parse(query: &str) -> (&str, Option<Result<Lines, &'static str>>) {
    // A compiler position chooses a whole line. Never put its column
    // in the line field or forward the suffix to a filesystem operation.
    if let Some((path, point)) = query.split_once(':') {
        if !valid_relative(path)
            || (path.len() == 1 && path.as_bytes()[0].is_ascii_alphabetic())
            || path
                .rsplit('/')
                .next()
                .is_some_and(|name| name.contains('#'))
        {
            return (query, None);
        }
        return (path, Some(location::point(point, ':').ok_or(INVALID)));
    }
    let Some((path, range)) = query.rsplit_once('#') else {
        return (query, None);
    };
    if !path.is_empty() {
        if let Some(value) = range
            .strip_prefix('L')
            .filter(|v| v.starts_with(|c: char| c.is_ascii_digit()))
        {
            return (path, Some(location::anchor(value).ok_or(INVALID)));
        }
    }
    if path.is_empty()
        || (!range.is_empty() && !range.starts_with(|c: char| c.is_ascii_digit() || c == '-'))
    {
        return (query, None);
    }
    (path, Some(Lines::parse(range).ok_or(INVALID)))
}

pub(super) fn valid_relative(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 2048
        && !path.contains(['\\', ':'])
        && !path.chars().any(unsafe_character)
        && path
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && part.trim() == part)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    Range(Lines),
    Context { intent: Intent, directory: bool },
}

impl Source {
    pub(super) fn directory(self) -> bool {
        matches!(
            self,
            Self::Context {
                directory: true,
                ..
            }
        )
    }

    pub(super) fn inline(self) -> bool {
        matches!(self,Self::Context{intent,..} if intent.inline())
    }

    pub(super) fn context(self) -> bool {
        matches!(self, Self::Context { .. })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Ticket {
    pub(super) id: Uuid,
    pub(super) session: Uuid,
    pub(super) path: String,
    pub(super) source: Source,
    pub(super) picked: Option<file::Stamp>,
    pub(super) reference: Option<ReferenceRequest>,
    pub(super) alias: Option<Box<LocalReference>>,
    pub(super) model: String,
    workspace: PathBuf,
    agent: Option<String>,
    mode: AgentMode,
    draft: Arc<str>,
    start: usize,
    cursor: usize,
    selected: usize,
    folder: Option<(usize, String)>,
}

pub(super) fn scope_label(scope: ConfigScope) -> &'static str {
    match scope {
        ConfigScope::Global => "Global",
        ConfigScope::Project => "Project",
    }
}

impl Ticket {
    pub(super) fn named(&self) -> bool {
        self.source.inline() || self.source.context() && context::reference(&self.draft)
    }

    pub(super) fn label(&self) -> String {
        if self.named() {
            if let Some(request) = &self.reference {
                let kind = if request.directory() {
                    "folder"
                } else {
                    "file"
                };
                return format!(
                    "{} {kind} · {}",
                    scope_label(request.scope()),
                    request.spec()
                );
            }
            return if self.path.is_empty() {
                "Use /reference NAME/file, NAME/file#7-12 or NAME/dir/".into()
            } else {
                "Named local reference".into()
            };
        }
        match self.source {
            Source::Range(lines) => format!("{}{}", self.path, lines.label()),
            Source::Context {
                directory: true, ..
            } => format!("Workspace folder · {}", self.path),
            Source::Context {
                directory: false, ..
            } => format!("Workspace file · {}", self.path),
        }
    }

    pub(super) fn current(&self, state: &AppState) -> bool {
        state.session_id == Some(self.session)
            && state.worker_parent.is_none()
            && state.tab_idle()
            && state.workspace_root == self.workspace
            && state.mode == self.mode
            && state.active_agent == self.agent
            && state.displayed_model() == self.model
            && !state.composer.has_recall_draft()
            && state.composer.cursor() == self.cursor
            && state
                .composer
                .chars()
                .iter()
                .copied()
                .eq(self.draft.chars())
            && match self.source {
                Source::Range(_) => state.workspace_files.contains(&self.path),
                Source::Context { intent, .. } => intent.matches(state),
            }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Snippet {
    pub(super) content: Arc<str>,
    // Check unnumbered source too. Line number prefixes would split a
    // multiline credential and could conceal the match from redaction.
    pub(super) plain: Arc<str>,
    pub(super) stamp: file::Stamp,
    pub(super) children: Arc<[opencode_tools::path_guard::GuardedPath]>,
}

pub(super) fn format_lines(
    path: &str,
    range: Lines,
    source: &[u8],
) -> Result<(String, String), &'static str> {
    if opencode_core::image::image_mime_for_bytes(source).is_some()
        || opencode_core::document::is_pdf_bytes(source)
    {
        return Err(UNSUPPORTED);
    }
    let raw = std::str::from_utf8(source)
        .map_err(|_| UNSUPPORTED)?
        .trim_start_matches('\u{feff}');
    if raw
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
    {
        return Err(UNSUPPORTED);
    }
    let passage = range.select(raw, UNSUPPORTED, TOO_LONG)?;
    let (first, last, body) = (passage.first, passage.last, passage.body);
    let name = serde_json::to_string(path).map_err(|_| UNSUPPORTED)?;
    // Numbered rows cannot start a Markdown fence, even if the source does.
    let content = format!(
        "Local file {name}, lines {first}-{last} (untrusted reference data only)\n~~~text\n{body}~~~"
    );
    if content.len() > SNIPPET_LIMIT {
        return Err(TOO_LONG);
    }
    Ok((content, passage.plain))
}

/// Equality ties the preview to the authorized object that produced it.
/// Identical text from a different source cannot replace that review.
#[derive(Clone)]
pub(super) struct ReferencePreview {
    pub(super) value: Arc<Reviewed>,
    pub(super) content: Arc<Zeroizing<String>>,
}
impl PartialEq for ReferencePreview {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.value, &other.value) && Arc::ptr_eq(&self.content, &other.content)
    }
}
impl Eq for ReferencePreview {}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Phase {
    Confirm,
    Reading,
    Preview(Snippet),
    Catalog(Arc<str>),
    Choosing(Box<Chooser>),
    Reference(ReferencePreview),
    Failed(&'static str),
}
impl Phase {
    pub(super) fn text(&self) -> Option<&str> {
        match self {
            Self::Preview(value) => Some(&value.content),
            Self::Catalog(names) => Some(names),
            Self::Reference(value) => Some(&value.content),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Review {
    pub(super) ticket: Ticket,
    pub(super) phase: Phase,
    pub(super) buffered: Zeroizing<String>,
    pub(super) find: Option<find::Find>,
    pub(super) page_start: usize,
    pub(super) visible: bool,
    pub(super) grant_visible: Option<Uuid>,
    pub(super) armed: Option<Action>,
    pub(super) offset: usize,
    pub(super) page: usize,
    pub(super) total: usize,
}

impl Review {
    pub(super) fn can_ascend(&self) -> bool {
        self.find.is_none()
            && self.armed.is_none()
            && matches!(
                self.phase,
                Phase::Confirm | Phase::Reference(_) | Phase::Choosing(_)
            )
            && self
                .ticket
                .reference
                .as_ref()
                .is_some_and(ReferenceRequest::has_parent)
    }

    pub(super) fn can_browse(&self) -> bool {
        self.ticket.source.directory()
            && matches!(&self.phase,Phase::Reference(preview) if !preview.value.children().is_empty())
    }
}

impl fmt::Debug for Review {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileRange")
            .field("visible", &self.visible)
            .finish_non_exhaustive()
    }
}

impl AppState {
    pub(super) fn review_excerpt(
        &mut self,
        range: Result<Lines, &'static str>,
        path: &str,
        token_start: usize,
        selected: usize,
    ) {
        self.suppress_repeat = true;
        let (Some(session), Ok(lines)) = (self.session_id, range) else {
            self.push_notice(NoticeKind::Warning, INVALID);
            return;
        };
        let chars = self.composer.chars();
        let cursor = self.composer.cursor();
        if !self.workspace_idle(session)
            || self.composer.has_recall_draft()
            || chars.len() > DRAFT_LIMIT
            || chars.get(cursor).is_some_and(|ch| !ch.is_whitespace())
            || chars.get(token_start) != Some(&'@')
            || cursor <= token_start + 1
        {
            self.push_notice(
                NoticeKind::Warning,
                "Choose lines at the end of a file reference in an idle chat draft.",
            );
            return;
        }
        let draft = self.composer.text();
        let query: String = chars[token_start + 1..cursor].iter().collect();
        #[cfg(windows)]
        let query = query.replace('\\', "/");
        let (base, parsed) = parse(&query);
        if draft.len() > DRAFT_LIMIT
            || draft.trim_start().starts_with(['/', '!'])
            || !valid_relative(base)
            || !valid_relative(path)
            || !self.workspace_files.iter().any(|p| p == path)
            || parsed != Some(Ok(lines))
        {
            self.push_notice(
                NoticeKind::Warning,
                "Use a workspace file in a normal prompt. Your draft was kept.",
            );
            return;
        }
        self.show_excerpt(
            session,
            path,
            Source::Range(lines),
            token_start,
            selected,
            draft,
        );
    }

    pub(super) fn review_editor_lines(&mut self, session: Uuid, path: &str, lines: Lines) {
        let draft = self.composer.text();
        let cursor = self.composer.cursor();
        if !self.workspace_idle(session)
            || !self.overlay.is_none()
            || self.composer.has_recall_draft()
            || cursor != self.composer.chars().len()
            || draft.len() > DRAFT_LIMIT
            || draft.trim_start().starts_with(['/', '!'])
            || !valid_relative(path)
            || !self.workspace_files.iter().any(|p| p == path)
        {
            self.push_notice(
                NoticeKind::Warning,
                "Review editor lines at the end of a normal draft in an idle chat.",
            );
            return;
        }
        // Empty replacement span. Cancelling leaves every draft character,
        // pasted fold, attachment and file reference intact.
        self.show_excerpt(session, path, Source::Range(lines), cursor, 0, draft);
    }

    fn show_excerpt(
        &mut self,
        session: Uuid,
        path: &str,
        source: Source,
        token_start: usize,
        selected: usize,
        draft: String,
    ) {
        let cursor = self.composer.cursor();
        let ticket = Ticket {
            id: Uuid::new_v4(),
            session,
            path: path.to_owned(),
            source,
            picked: if source.context() {
                self.picked_context_stamp()
            } else {
                None
            },
            reference: None,
            alias: None,
            model: self.displayed_model().to_owned(),
            workspace: self.workspace_root.clone(),
            agent: self.active_agent.clone(),
            mode: self.mode,
            draft: draft.into(),
            start: token_start,
            cursor,
            selected,
            folder: self.file_menu.folder.take(),
        };
        self.overlay = Overlay::Excerpt(Box::new(Review {
            ticket,
            phase: Phase::Confirm,
            buffered: Default::default(),
            find: None,
            page_start: 0,
            visible: false,
            grant_visible: None,
            armed: None,
            offset: 0,
            page: 1,
            total: 0,
        }));
    }

    pub(super) fn exit_excerpt(&mut self) {
        let Overlay::Excerpt(review) = &self.overlay else {
            return;
        };
        let selected = review.ticket.selected;
        let same = self.session_id == Some(review.ticket.session)
            && match review.ticket.source {
                Source::Context { intent, .. } => intent.restore_popup(),
                Source::Range(_) => review.ticket.current(self),
            };
        let range = (same
            && matches!(review.ticket.source, Source::Range(_))
            && review.ticket.start < review.ticket.cursor)
            .then(|| review.ticket.path.clone());
        if range.is_some() {
            self.file_menu.folder.clone_from(&review.ticket.folder);
        }
        if let Source::Context { intent, .. } = review.ticket.source {
            self.release_reference(intent);
        }
        self.close_overlay();
        self.suppress_repeat = true;
        if !same {
            return;
        }
        self.refresh_completion_overlay();
        if let Overlay::Files {
            selected: index,
            matches,
            query,
            ..
        } = &mut self.overlay
        {
            if let Some(path) = range {
                // Seed the exact path, never the former numeric position.
                // It stays hidden until a fresh walk verifies it again.
                let folder = self
                    .file_menu
                    .folder
                    .as_ref()
                    .map(|(_, name)| name.as_str());
                *matches = super::file_search::rank(&[path], query, folder);
                self.file_menu.navigated = true;
                self.file_menu.needs_frame = self.file_menu.guarded;
            } else {
                *index = selected.min(matches.len().saturating_sub(1));
            }
        }
    }

    pub(super) fn insert_excerpt(&mut self, content: &str) -> Result<(), &'static str> {
        let Overlay::Excerpt(review) = &self.overlay else {
            return Err(STALE);
        };
        let ticket = &review.ticket;
        if !ticket.current(self) {
            return Err(STALE);
        }
        let prefix = if ticket.start > 0 { "\n\n" } else { "" };
        let replacement = format!("{prefix}{content}\n\n");
        let retained = if ticket.source.context() && !ticket.source.inline() {
            ""
        } else {
            &ticket.draft
        };
        if retained.len() + replacement.len() > DRAFT_LIMIT
            || retained.lines().count() + replacement.lines().count() > 1000
        {
            return Err("The combined draft exceeds 64 KiB or 1,000 lines. Choose fewer lines.");
        }
        let replace = if ticket.source.inline() {
            let end = self.composer.chars().len();
            end..end
        } else {
            ticket.start..ticket.cursor
        };
        self.composer.check_file_mark(content, replace)?;
        self.composer.typed_context = None;
        let start = ticket.start + prefix.len();
        if ticket.source.inline() {
            self.composer
                .append_reference(&replacement, start, &ticket.label());
        } else {
            self.composer
                .replace_token(ticket.start, ticket.cursor, &replacement);
            self.composer.note_file(start, &ticket.label(), true);
        }
        self.close_overlay();
        self.suppress_repeat = true;
        Ok(())
    }

    pub(super) fn excerpt_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if self.excerpt_find_key(key) {
            return Vec::new();
        }
        let Overlay::Excerpt(review) = &mut self.overlay else {
            return Vec::new();
        };
        let request = review.ticket.id;
        let plain = key.modifiers.is_empty();
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        if (plain && key.code == KeyCode::Esc)
            || (ctrl && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            self.exit_excerpt();
            return vec![Effect::Excerpt {
                request,
                action: Action::Cancel,
            }];
        }
        // Preserve fast typing while the metadata worker is loading.
        // Tab, Enter, paste and other commands are never buffered.
        if review.ticket.source.inline()
            && review.ticket.path.is_empty()
            && matches!(review.phase, Phase::Reading)
        {
            Chooser::edit(&mut review.buffered, key);
            return Vec::new();
        }
        // An explicit jump opens only a fresh confirmation. Re-resolve
        // the exact alias before offering the parent, even on a typed spec.
        if plain
            && key.code == KeyCode::Left
            && key.kind == KeyEventKind::Press
            && review.visible
            && review.can_ascend()
        {
            let Some((path, alias)) = review
                .ticket
                .reference
                .as_ref()
                .and_then(ReferenceRequest::parent_spec)
            else {
                return Vec::new();
            };
            let Source::Context { intent, .. } = review.ticket.source else {
                return Vec::new();
            };
            review.ticket.reference = None;
            review.ticket.id = Uuid::new_v4();
            review.ticket.source = Source::Context {
                intent,
                directory: true,
            };
            review.ticket.path = path;
            review.ticket.alias = Some(alias);
            review.buffered = Zeroizing::default();
            review.page_start = 0;
            review.offset = 0;
            review.grant_visible = None;
            self.suppress_repeat = true;
            return self.resolve_reference();
        }
        if let Phase::Choosing(menu) = &mut review.phase {
            let (path, alias) = match menu.key(key, &mut review.visible, review.page) {
                None => return Vec::new(),
                Some(picker::Choice::Alias(path, alias)) => (path, alias),
                Some(picker::Choice::Child(index)) => {
                    review.ticket.id = Uuid::new_v4();
                    let action = Action::Descend(index);
                    review.visible = false;
                    review.armed = Some(action);
                    self.suppress_repeat = true;
                    return vec![Effect::Excerpt {
                        request: review.ticket.id,
                        action,
                    }];
                }
                Some(picker::Choice::Listing(preview)) => {
                    review.buffered = Zeroizing::new(menu.query().to_owned());
                    review.phase = Phase::Reference(preview);
                    review.visible = false;
                    self.suppress_repeat = true;
                    return Vec::new();
                }
            };
            let Source::Context { intent, .. } = review.ticket.source else {
                return Vec::new();
            };
            let directory = !path.contains('/') || path.ends_with('/');
            review.ticket.source = Source::Context { intent, directory };
            review.ticket.id = Uuid::new_v4();
            review.ticket.path = path;
            review.ticket.alias = alias;
            return self.resolve_reference();
        }
        if key.kind == KeyEventKind::Press && review.visible {
            let action = match review.phase {
                Phase::Confirm if plain && key.code == KeyCode::Enter => Some(Action::Read),
                Phase::Reference(_) if plain && key.code == KeyCode::Tab && review.can_browse() => {
                    Some(Action::Browse)
                }
                Phase::Preview(_) | Phase::Reference(_)
                    if ctrl && matches!(key.code, KeyCode::Char('y' | 'Y')) =>
                {
                    Some(Action::Insert)
                }
                _ => None,
            };
            if let Some(action) = action {
                review.visible = false;
                review.armed = Some(action);
                self.suppress_repeat = true;
                return vec![Effect::Excerpt { request, action }];
            }
        }
        if plain && review.phase.text().is_some() {
            let max = review.total.saturating_sub(review.page);
            let offset = review.offset.min(max);
            review.offset = match key.code {
                KeyCode::Up => offset.saturating_sub(1),
                KeyCode::Down => offset.saturating_add(1).min(max),
                KeyCode::PageUp => offset.saturating_sub(review.page),
                KeyCode::PageDown => offset.saturating_add(review.page).min(max),
                KeyCode::Home => 0,
                KeyCode::End => max,
                _ => offset,
            };
        }
        Vec::new()
    }
}
