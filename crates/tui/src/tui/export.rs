//! Readable, local exports are a projection of the current view, never a
//! database backup. In particular Mini must not pull omitted history back in.
use std::{fmt, path::PathBuf, sync::Arc};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde::Serialize;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    editor::ProtectedValues,
    state::{AppState, Effect, NoticeKind, Overlay, TranscriptEntry},
};

pub(super) mod file;
pub(super) mod location;
pub(super) use location::Location;

const MAX_BYTES: usize = 1024 * 1024;
const MAX_ENTRIES: usize = 10_000;
const NAME_LIMIT: usize = 64;
const LARGE: &str = "This view exceeds 1 MiB or 10,000 entries. Choose a shorter view.";
const UNSAFE: &str = "This view contains a saved credential or inline media. Nothing was written.";
const INPUT: &str = "Use letters, digits, - or _ only, up to 64 bytes. Omit the extension.";
pub(super) const STALE: &str = "The chat or folder changed. Reopen export to review it again.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Open {
        slash: bool,
    },
    /// An explicit external destination. Typed variants carry their input
    /// identity. Key bindings never consume a composer draft.
    OpenAt(Preset, Option<Uuid>),
    ChangeLocation(Uuid, bool),
    Review(Uuid),
    Save(Uuid),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Project,
    Temporary,
}

impl Preset {
    pub(super) fn location(self) -> Location {
        match self {
            Self::Project => Location::Project,
            Self::Temporary => Location::Temporary(Uuid::new_v4()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    Markdown,
    Plain,
    Json,
    Roles,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Row {
    Format,
    Location,
    Sanitize,
}

impl Format {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Markdown => "Markdown",
            Self::Plain => "Plain text",
            Self::Json => "Readable JSON",
            Self::Roles => "Sanitized JSON",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::Plain => "txt",
            Self::Json | Self::Roles => "json",
        }
    }

    pub(super) fn json(self) -> bool {
        matches!(self, Self::Json | Self::Roles)
    }

    fn cycle(self, reverse: bool) -> Self {
        match (self, reverse) {
            (Self::Roles, _) => Self::Roles,
            (Self::Markdown, false) | (Self::Json, true) => Self::Plain,
            (Self::Plain, false) | (Self::Markdown, true) => Self::Json,
            _ => Self::Markdown,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Document {
    pub(super) text: Arc<str>,
    pub(super) prompts: usize,
    pub(super) replies: usize,
    // Two different conversations can yield identical sanitized bytes.
    // Recheck the original review without retaining a second copy of the text.
    reviewed_source: Option<blake3::Hash>,
}

#[derive(Serialize)]
struct Entry {
    role: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    text: String,
}

#[derive(Serialize)]
struct Transcript {
    format: &'static str,
    entries: Vec<Entry>,
}

/// Visibility of the active chat only. A tool and its assistant text can be
/// separated by a review cutoff or the start of a bounded excerpt. Compute
/// the quiet mask on the whole loaded view before slicing it.
pub(super) struct VisibleText<'a> {
    state: &'a AppState,
    hidden: std::collections::HashSet<Uuid>,
}

impl<'a> VisibleText<'a> {
    pub(super) fn new(state: &'a AppState) -> Self {
        let hidden = if state.quiet_mini() {
            super::mini::quiet::hidden(state, 0, state.transcript.len())
        } else {
            Default::default()
        };
        Self { state, hidden }
    }

    pub(super) fn part(&self, index: usize) -> Option<(&'static str, &'a str)> {
        let entry = self.state.transcript.get(index)?;
        if self.state.prompt_folded(index)
            || self.state.media_history.contains(index)
            || matches!(entry, TranscriptEntry::Assistant { message_id, .. } if self.hidden.contains(message_id))
        {
            return None;
        }
        text_part(entry)
    }
}

pub(super) fn synthetic_prompt(text: &str) -> bool {
    // The terminal presents sent files as generated prompt rows.
    // Skip even old labels evicted from the thumbnail cache.
    let value = text.trim();
    let attachment = matches!(
        value,
        "[image]" | "[PDF]" | "[audio]" | "[video]" | "[recording]"
    ) || (["[image: ", "[PDF: ", "[audio: ", "[video: ", "[recording: "]
        .iter()
        .any(|prefix| value.starts_with(prefix))
        && value.ends_with(']'));
    attachment || opencode_core::agent::contains_background_result(value)
}

fn text_part(entry: &TranscriptEntry) -> Option<(&'static str, &str)> {
    match entry {
        TranscriptEntry::User { text } => {
            if synthetic_prompt(text) {
                return None;
            }
            Some(("user", text))
        }
        TranscriptEntry::Assistant { text, .. } => Some(("assistant", text)),
        // Never serialize the terminal state. This explicitly excludes
        // thinking, notices, shell output, summaries, tools and their blobs.
        _ => None,
    }
}

fn unsafe_character(ch: char) -> bool {
    ch.is_control() || matches!(ch, '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Headings and JSON quoting separate text that was contiguous before a
/// continuation. Check the selected fragments in order, both exactly and
/// with transport whitespace trimmed. Inputs are already bounded and clean.
pub(super) fn protected_fragments<'a>(
    protected: &ProtectedValues,
    parts: impl Iterator<Item = &'a str> + Clone,
) -> bool {
    let mut bytes = 0;
    for part in parts.clone() {
        if part.len() > MAX_BYTES - bytes {
            return true;
        }
        bytes += part.len();
    }
    let mut raw = Zeroizing::new(String::with_capacity(bytes));
    let mut trimmed = Zeroizing::new(String::with_capacity(bytes));
    for part in parts {
        raw.push_str(part);
        trimmed.push_str(part.trim());
    }
    protected.contains_diff_value(&raw)
        || (trimmed != raw && protected.contains_diff_value(&trimmed))
}

enum Source {
    View,
    Saved,
}

pub(super) fn document(
    state: &AppState,
    format: Format,
    protected: &ProtectedValues,
) -> Result<Document, &'static str> {
    if state.transcript.len() > MAX_ENTRIES {
        return Err(LARGE);
    }
    let visible = VisibleText::new(state);
    render_document(
        Source::View,
        (0..state.transcript.len()).filter_map(|index| visible.part(index)),
        format,
        protected,
    )
}

pub(super) fn saved_markdown(
    history: &opencode_storage::repository::ChatWindowHistory,
    protected: &ProtectedValues,
) -> Result<Arc<str>, &'static str> {
    use opencode_core::Role;
    if history.truncated
        || history.messages.len() > MAX_ENTRIES
        || history.messages.iter().any(|m| m.clipped)
    {
        return Err("The full transcript is too large to save as Markdown.");
    }
    let lines = history.messages.iter().filter_map(|message| {
        let role = match message.role {
            Role::Assistant => "assistant",
            Role::User if !opencode_core::agent::contains_background_result(&message.text) => {
                "user"
            }
            _ => return None,
        };
        Some((role, message.text.as_str()))
    });
    render_document(Source::Saved, lines, Format::Markdown, protected).map(|doc| doc.text)
}

fn render_document<'a>(
    source: Source,
    lines: impl Iterator<Item = (&'static str, &'a str)>,
    format: Format,
    protected: &ProtectedValues,
) -> Result<Document, &'static str> {
    let mut total = 0;
    let mut prompts = 0;
    let mut entries = Vec::new();
    let mut reviewed = (format == Format::Roles).then(blake3::Hasher::new);
    for (role, raw) in lines {
        total += raw.len();
        if total > MAX_BYTES {
            return Err(LARGE);
        }
        if let Some(hasher) = &mut reviewed {
            if !raw
                .chars()
                .any(|c| !c.is_whitespace() && !unsafe_character(c))
            {
                continue;
            }
            hasher
                .update(role.as_bytes())
                .update(&raw.len().to_le_bytes())
                .update(raw.as_bytes());
            prompts += usize::from(role == "user");
            entries.push(Entry {
                role,
                text: String::new(),
            });
            continue;
        }
        let mut text = raw.replace("\r\n", "\n").replace('\r', "\n");
        text.retain(|c| matches!(c, '\n' | '\t') || !unsafe_character(c));
        if text.trim().is_empty() {
            continue;
        }
        if protected.contains(raw)
            || protected.contains(&text)
            || text.to_ascii_lowercase().contains(";base64,")
        {
            return Err(UNSAFE);
        }
        prompts += usize::from(role == "user");
        entries.push(Entry { role, text });
    }
    if entries.is_empty() {
        return Err("No visible prompts or replies to export.");
    }
    if format != Format::Roles
        && matches!(source, Source::View)
        && protected_fragments(protected, entries.iter().map(|entry| entry.text.as_str()))
    {
        return Err(UNSAFE);
    }
    let replies = entries.len() - prompts;
    let mut text = String::new();
    match format {
        Format::Json | Format::Roles => {
            // Distinct envelope: a text transcript cannot be imported as a
            // complete native conversation with provider or tool metadata.
            text = serde_json::to_string_pretty(&Transcript {
                format: if format == Format::Roles {
                    "truongcode_visible_roles_v1"
                } else {
                    "truongcode_visible_transcript_v1"
                },
                entries,
            })
            .map_err(|_| "Could not format this transcript.")?;
            text.push('\n');
        }
        Format::Markdown | Format::Plain => {
            let markdown = format == Format::Markdown;
            if markdown {
                text.push_str("# TruongCode transcript\n");
            }
            for entry in entries {
                if !text.is_empty() {
                    text.push('\n');
                }
                if markdown {
                    text.push_str("## ");
                }
                text.push_str(if entry.role == "user" {
                    "You\n\n"
                } else {
                    "Assistant\n\n"
                });
                // Indented code blocks keep arbitrary model text literal.
                // A chat must not embed remote images, HTML or fake headings.
                for line in entry.text.split('\n') {
                    if markdown {
                        text.push_str("    ");
                    }
                    text.push_str(line);
                    text.push('\n');
                    if text.len() > MAX_BYTES {
                        return Err(LARGE);
                    }
                }
            }
        }
    }
    if text.len() > MAX_BYTES {
        return Err(LARGE);
    }
    if protected.contains(&text) {
        return Err(UNSAFE);
    }
    Ok(Document {
        reviewed_source: reviewed.map(|hasher| hasher.finalize()),
        text: text.into(),
        prompts,
        replies,
    })
}

fn valid_input(value: &str) -> bool {
    value.len() <= NAME_LIMIT
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
}

fn valid_name(value: &str) -> bool {
    if !valid_input(value) || !value.chars().any(char::is_alphanumeric) {
        return false;
    }
    // Keep Windows device names and their alternate digit spellings out
    // of destinations even on systems that permit them as ordinary files.
    let upper = value.to_ascii_uppercase();
    !matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !["COM", "LPT"].iter().any(|&prefix| {
            upper.strip_prefix(prefix).is_some_and(|suffix| {
                suffix.chars().count() == 1 && suffix.starts_with(char::is_numeric)
            })
        })
}

fn suggested() -> String {
    format!("chat-{}", Uuid::new_v4().simple())
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Phase {
    Options,
    Review(Document),
    Saved,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Dialog {
    pub(super) session: Uuid,
    pub(super) destination: file::Destination,
    pub(super) row: Row,
    // Put Temporary next to the requested first choice, and keep the
    // third folder accessible in either order.
    pub(super) project_first: bool,
    pub(super) format: Format,
    pub(super) stem: String,
    pub(super) replace: bool,
    pub(super) phase: Phase,
    pub(super) screen: Option<ratatui::layout::Size>,
    pub(super) focused: bool,
    pub(super) saved: Option<file::Saved>,
    pub(super) copy_note: Option<&'static str>,
    pub(super) armed: Option<Action>,
    pub(super) error: Option<&'static str>,
    pub(super) command: Option<String>,
}

impl fmt::Debug for Dialog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Export").finish_non_exhaustive()
    }
}

impl Dialog {
    pub(super) fn new(
        session: Uuid,
        destination: file::Destination,
        command: Option<String>,
    ) -> Self {
        Self {
            session,
            destination,
            row: Row::Format,
            project_first: false,
            command,
            format: Format::Markdown,
            stem: suggested(),
            replace: true,
            phase: Phase::Options,
            screen: None,
            focused: true,
            saved: None,
            copy_note: None,
            armed: None,
            error: None,
        }
    }

    pub(super) fn filename(&self) -> Result<String, &'static str> {
        if !valid_name(&self.stem) {
            return Err(INPUT);
        }
        Ok(format!("{}.{}", self.stem, self.format.extension()))
    }

    pub(super) fn shown_path(&self) -> PathBuf {
        self.destination
            .folder()
            .join(format!("{}.{}", self.stem, self.format.extension()))
    }

    pub(super) fn check_screen(&mut self, size: ratatui::layout::Size) {
        if self.screen != Some(size) {
            self.screen = None;
            self.armed = None;
        }
    }

    pub(super) fn reset(&mut self, error: Option<&'static str>) {
        self.screen = None;
        self.saved = None;
        self.copy_note = None;
        self.armed = None;
        self.phase = Phase::Options;
        self.error = error;
    }

    pub(super) fn paste(&mut self, value: &str) {
        if matches!(self.phase, Phase::Saved) {
            self.screen = None;
            return;
        }
        if matches!(self.phase, Phase::Review(_)) {
            self.reset(Some("Paste ignored. Check the filename and review again."));
            return;
        }
        self.reset(None);
        if !valid_input(value) || (!self.replace && self.stem.len() + value.len() > NAME_LIMIT) {
            self.error = Some(INPUT);
            return;
        }
        if self.replace {
            self.stem.clear();
        }
        self.replace = false;
        self.stem.push_str(value);
    }
}

impl AppState {
    pub(super) fn export_intent(&self) -> Option<(Preset, Uuid)> {
        let id = self.direct_command_id()?;
        if self.has_files()
            || self.composer.has_recall_draft()
            || self.composer.selection().is_some()
        {
            return None;
        }
        let draft = self.composer.text();
        if draft.contains(char::is_control)
            || self.native_prompt_command(&draft)
                != Some(super::completions::BuiltinCommand::Export)
        {
            return None;
        }
        let (verb, arg) = draft.split_once(' ')?;
        if !verb.eq_ignore_ascii_case("/export") {
            return None;
        }
        let arg = arg.trim_matches(' ');
        if arg.eq_ignore_ascii_case("project") {
            Some((Preset::Project, id))
        } else if arg.eq_ignore_ascii_case("temp") {
            Some((Preset::Temporary, id))
        } else {
            None
        }
    }

    pub(super) fn typed_export(&mut self) -> Vec<Effect> {
        if self
            .composer
            .text()
            .trim_end_matches(' ')
            .eq_ignore_ascii_case("/export")
        {
            return self.request_export(true);
        }
        let Some((preset, id)) = self.export_intent() else {
            self.push_notice(
                NoticeKind::Warning,
                "Type /export project or /export temp directly. Use Ctrl+X X to keep a draft.",
            );
            return Vec::new();
        };
        self.open_export(Action::OpenAt(preset, Some(id)))
    }

    pub(super) fn request_export(&mut self, slash: bool) -> Vec<Effect> {
        self.open_export(Action::Open { slash })
    }

    pub(super) fn open_export(&mut self, action: Action) -> Vec<Effect> {
        self.suppress_repeat = true;
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        if !self.workspace_idle(session) {
            self.push_notice(NoticeKind::Warning, "Export from an idle primary chat.");
            return Vec::new();
        }
        if matches!(action, Action::Open { slash: true })
            && (self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
                || self.composer.chars().iter().any(|ch| ch.is_control()))
        {
            self.push_notice(
                NoticeKind::Warning,
                "Use Ctrl+X X to export while keeping this draft.",
            );
            self.refresh_completion_overlay();
            return Vec::new();
        }
        vec![Effect::Export { session, action }]
    }

    pub(super) fn export_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Overlay::Export(menu) = &mut self.overlay else {
            return Vec::new();
        };
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }
        let plain = key.modifiers.is_empty();
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        if (plain && key.code == KeyCode::Esc)
            || (ctrl && matches!(key.code, KeyCode::Char('c' | 'C')))
            || (plain && key.code == KeyCode::Enter && matches!(menu.phase, Phase::Saved))
        {
            self.close_overlay();
            self.suppress_repeat = true;
            self.refresh_completion_overlay();
            return Vec::new();
        }
        match menu.phase {
            Phase::Options => {
                if plain && matches!(key.code, KeyCode::Down | KeyCode::Up) {
                    menu.row = match (menu.row, key.code) {
                        (Row::Location | Row::Sanitize, KeyCode::Down) if menu.format.json() => {
                            Row::Sanitize
                        }
                        (Row::Sanitize, KeyCode::Up) | (_, KeyCode::Down) => Row::Location,
                        _ => Row::Format,
                    };
                    menu.screen = None;
                    menu.armed = None;
                    return Vec::new();
                }
                if menu.row == Row::Sanitize
                    && plain
                    && matches!(
                        key.code,
                        KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right
                    )
                {
                    if menu.screen.is_some() && menu.format.json() {
                        menu.format = match key.code {
                            KeyCode::Right => Format::Roles,
                            KeyCode::Left => Format::Json,
                            _ if menu.format == Format::Roles => Format::Json,
                            _ => Format::Roles,
                        };
                        menu.reset(None);
                    }
                    return Vec::new();
                }
                if menu.row == Row::Location
                    && plain
                    && matches!(
                        key.code,
                        KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right
                    )
                {
                    if menu.screen.is_some() {
                        let action =
                            Action::ChangeLocation(Uuid::new_v4(), key.code == KeyCode::Left);
                        menu.armed = Some(action);
                        menu.screen = None;
                        return vec![Effect::Export {
                            session: menu.session,
                            action,
                        }];
                    }
                    return Vec::new();
                }
                let reverse = (plain && key.code == KeyCode::Left)
                    || (key.modifiers == KeyModifiers::SHIFT
                        && matches!(key.code, KeyCode::BackTab | KeyCode::Tab));
                if reverse || plain && matches!(key.code, KeyCode::Tab | KeyCode::Right) {
                    if menu.format == Format::Roles {
                        menu.row = Row::Sanitize;
                        menu.reset(Some(
                            "Turn Sanitize off before switching to a format that includes text.",
                        ));
                        return Vec::new();
                    }
                    menu.row = Row::Format;
                    menu.format = menu.format.cycle(reverse);
                    menu.reset(None);
                } else if ctrl && matches!(key.code, KeyCode::Char('u' | 'U')) {
                    menu.stem = suggested();
                    menu.replace = true;
                    menu.reset(None);
                } else if plain && key.code == KeyCode::Backspace {
                    if menu.replace {
                        menu.stem.clear();
                    } else {
                        menu.stem.pop();
                    }
                    menu.replace = false;
                    menu.reset(None);
                } else if plain
                    && key.code == KeyCode::Enter
                    && menu.screen.is_some()
                    && menu.error != Some(INPUT)
                {
                    if let Err(message) = menu.filename() {
                        menu.reset(Some(message));
                        return Vec::new();
                    }
                    let action = Action::Review(Uuid::new_v4());
                    menu.armed = Some(action);
                    menu.screen = None;
                    return vec![Effect::Export {
                        session: menu.session,
                        action,
                    }];
                } else if plain || key.modifiers == KeyModifiers::SHIFT {
                    if let KeyCode::Char(ch) = key.code {
                        menu.paste(&ch.to_string());
                    }
                }
            }
            Phase::Review(_) => {
                if plain && key.code == KeyCode::Backspace {
                    menu.reset(None);
                } else if ctrl
                    && matches!(key.code, KeyCode::Char('y' | 'Y'))
                    && menu.screen.is_some()
                {
                    let action = Action::Save(Uuid::new_v4());
                    menu.armed = Some(action);
                    menu.screen = None;
                    return vec![Effect::Export {
                        session: menu.session,
                        action,
                    }];
                }
            }
            Phase::Saved => {}
        }
        Vec::new()
    }
}
