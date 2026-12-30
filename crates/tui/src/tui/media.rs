//! Media comes from the displayed transcript or the in-memory staged files.
//! Never look up a filename, load omitted history, or reopen an attachment.
pub(super) mod animation;
pub(super) mod audio;
pub(super) mod detail;
pub(super) mod pip;
mod pointer;
pub(super) mod strip;
mod view;
pub(super) use view::ImageView;

use std::{collections::BTreeMap, fmt, sync::Arc};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::{
    agent::UserAttachment,
    image::{MAX_ENCODED_TOOL_IMAGE_LEN, MAX_TOOL_RESULT_IMAGES},
};
use opencode_storage::session_media::{VisibleImage, VisibleRecording};
use ratatui::layout::{Rect, Size};
use uuid::Uuid;

use super::{
    state::{AppState, Effect, NoticeKind, Overlay, ToolStatus, TranscriptEntry},
    thumbnail::{Thumbnail, MAX_ENCODED},
};

const HISTORY_ITEMS: usize = 128;
const HISTORY_ENCODED: usize = 24 * 1024 * 1024;

/// The indexes below refer to the current session only, never a filesystem
/// path or a provider-supplied URI.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Source {
    Staged(usize),
    User(usize),
    Tool(usize, usize),
}

#[derive(Clone, PartialEq)]
pub(super) struct Item {
    pub(super) source: Source,
    pub(super) name: String,
    pub(super) mime: &'static str,
    pub(super) bytes: Option<usize>,
    /// Set only while replaying a visible, persisted user message.
    pub(super) recording: Option<VisibleRecording>,
}

impl Item {
    fn new(source: Source, name: Option<&str>, mime: &str, data: &str, pdf: bool) -> Self {
        let mime = match (pdf, mime) {
            (true, "application/pdf") => "application/pdf",
            (false, "image/png") => "image/png",
            (false, "image/jpeg") => "image/jpeg",
            (false, "image/gif") => "image/gif",
            (false, "image/webp") => "image/webp",
            _ => "unknown",
        };
        let fallback = if pdf { "document.pdf" } else { "image" };
        let name = safe_name(name).unwrap_or_else(|| fallback.to_owned());
        // Payloads are padded base64 when admitted. Do not decode PDFs or
        // iterate over all payloads to open a list of names and sizes.
        let bytes = (!data.is_empty() && data.len().is_multiple_of(4)).then(|| {
            data.len() / 4 * 3
                - usize::from(data.ends_with('='))
                - usize::from(data.ends_with("=="))
        });
        Self {
            source,
            name,
            mime,
            bytes,
            recording: None,
        }
    }

    fn recording(source: Source, name: Option<&str>, mime: &str, data: &str) -> Self {
        let label = opencode_core::recording::sanitize_recording_name(mime, name);
        let mut item = Self::new(source, Some(&label), "", data, false);
        // Never expose a provider-supplied MIME or treat audio/video bytes
        // as a thumbnail, even for corrupt historical records.
        item.mime = [
            "audio/wav",
            "audio/mpeg",
            "audio/mp4",
            "audio/ogg",
            "audio/flac",
            "audio/webm",
            "video/mp4",
            "video/quicktime",
            "video/webm",
        ]
        .into_iter()
        .find(|known| *known == mime)
        .unwrap_or("unknown");
        item
    }

    pub(super) fn staged(index: usize, file: &UserAttachment) -> Self {
        let source = Source::Staged(index);
        match file {
            UserAttachment::Image(image) => Self::new(
                source,
                image.name.as_deref(),
                &image.media_type,
                &image.data,
                false,
            ),
            UserAttachment::Recording(file) => {
                Self::recording(source, file.name.as_deref(), &file.media_type, &file.data)
            }
            UserAttachment::Document(pdf) => Self::new(
                source,
                pdf.name.as_deref(),
                &pdf.media_type,
                &pdf.data,
                true,
            ),
        }
    }
}

pub(super) fn safe_name(name: Option<&str>) -> Option<String> {
    let name: String = name?
        .rsplit(['/', '\\'])
        .next()?
        .chars()
        .filter(|ch| {
            !ch.is_control() && !matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(120)
        .collect();
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

struct Sent {
    item: Item,
    data: Option<Arc<str>>,
    saved: Option<VisibleImage>,
    caption: Option<Caption>,
}

// A display hint only. Compare admitted parts once, never their labels
// alone, and never scan image data on the drawing path.
struct Caption {
    session: Uuid,
    message: Uuid,
    ordinal: usize,
    repeated: bool,
}

impl Caption {
    fn capture(message: &opencode_core::Message, ordinal: usize) -> Option<Self> {
        let part = message.parts.get(ordinal)?;
        let opencode_core::MessagePart::Image { name, .. } = part else {
            return None;
        };
        if let Some(name) = name {
            if safe_name(Some(name)).as_ref() != Some(name)
                || name.contains(['[', ']', '×'])
                || name.chars().any(super::palette::unsafe_character)
            {
                return None;
            }
        }
        Some(Self {
            session: message.session_id,
            message: message.id,
            ordinal,
            repeated: ordinal.checked_sub(1).and_then(|i| message.parts.get(i)) == Some(part),
        })
    }
}

/// Only user-image payloads need a separate cache. Tool cards already own
/// their snapshots. Keep metadata when an older preview exceeds the budget.
#[derive(Default)]
pub(super) struct MediaHistory {
    items: BTreeMap<usize, Sent>,
    retained: usize,
}

impl fmt::Debug for MediaHistory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaHistory")
            .field("count", &self.items.len())
            .finish_non_exhaustive()
    }
}

impl MediaHistory {
    pub(super) fn contains(&self, entry: usize) -> bool {
        self.items.contains_key(&entry)
    }

    /// Presentation only. Never treat a typed bracketed label or a reused
    /// transcript position as a media part. No payload decoding or I/O.
    pub(super) fn is_caption(&self, entry: usize, text: &str) -> bool {
        let Some(sent) = self.items.get(&entry) else {
            return false;
        };
        let item = &sent.item;
        let kind = match item.mime {
            "application/pdf" => "PDF",
            mime if mime.starts_with("image/") => "image",
            mime => match opencode_core::recording::recording_kind(mime) {
                Some(k) => k,
                None => return false,
            },
        };
        let Some(label) = text
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .and_then(|s| s.strip_prefix(kind))
        else {
            return false;
        };
        if label.is_empty() {
            return matches!(
                (kind, item.name.as_str()),
                ("image", "image") | ("PDF", "document.pdf")
            );
        }
        label.strip_prefix(": ") == Some(item.name.as_str())
    }

    pub(super) fn sent_image(&self, entry: usize) -> Option<(&'static str, &Arc<str>)> {
        let sent = self.items.get(&entry)?;
        Some((sent.item.mime, sent.data.as_ref()?))
    }

    pub(super) fn record(
        &mut self,
        entry: usize,
        name: Option<&str>,
        mime: &str,
        data: &str,
        pdf: bool,
    ) {
        self.remember(
            entry,
            Item::new(Source::User(entry), name, mime, data, pdf),
            data,
        );
    }

    pub(super) fn record_recording(
        &mut self,
        entry: usize,
        name: Option<&str>,
        mime: &str,
        data: &str,
    ) {
        self.remember(
            entry,
            Item::recording(Source::User(entry), name, mime, data),
            "",
        );
    }

    fn remember(&mut self, entry: usize, item: Item, data: &str) {
        let eligible =
            item.mime.starts_with("image/") && !data.is_empty() && data.len() <= MAX_ENCODED;
        if let Some(old) = self.items.remove(&entry).and_then(|row| row.data) {
            self.retained -= old.len();
        }
        if self.items.len() >= HISTORY_ITEMS {
            if let Some(old) = self.items.pop_first().and_then(|(_, row)| row.data) {
                self.retained -= old.len();
            }
        }
        let data = eligible.then(|| {
            self.trim_payloads(HISTORY_ENCODED.saturating_sub(data.len()));
            self.retained += data.len();
            Arc::from(data)
        });
        self.items.insert(
            entry,
            Sent {
                item,
                data,
                saved: None,
                caption: None,
            },
        );
    }

    // A refused prompt never created durable attachment rows. Remove
    // only its optimistic captions before those positions can be reused.
    pub(super) fn forget_unsent(&mut self, entries: std::ops::Range<usize>) {
        for index in entries {
            if let Some(data) = self.items.remove(&index).and_then(|item| item.data) {
                self.retained -= data.len();
            }
        }
    }

    pub(super) fn trim_payloads(&mut self, limit: usize) {
        for row in self.items.values_mut() {
            if self.retained <= limit {
                break;
            }
            if let Some(old) = row.data.take() {
                self.retained -= old.len();
            }
        }
    }

    // Only the replay loop can bind a stored attachment. Staged items,
    // hidden history and provider-supplied tool images cannot opt in.
    pub(super) fn bind(&mut self, entry: usize, message: &opencode_core::Message, ordinal: usize) {
        if let Some(sent) = self.items.get_mut(&entry) {
            if sent.data.is_some() {
                sent.saved = VisibleImage::capture(message, ordinal);
                sent.caption = sent
                    .saved
                    .as_ref()
                    .and_then(|_| Caption::capture(message, ordinal));
            } else if matches!(sent.item.mime, "video/mp4" | "video/quicktime") {
                sent.item.recording = VisibleRecording::index(message, ordinal);
            }
        }
    }

    pub(super) fn record_file(&mut self, entry: usize, file: &UserAttachment) {
        match file {
            UserAttachment::Image(image) => self.record(
                entry,
                image.name.as_deref(),
                &image.media_type,
                &image.data,
                false,
            ),
            UserAttachment::Recording(file) => {
                self.record_recording(entry, file.name.as_deref(), &file.media_type, &file.data)
            }
            UserAttachment::Document(pdf) => {
                self.record(entry, pdf.name.as_deref(), &pdf.media_type, &pdf.data, true)
            }
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) enum Preview {
    Pending,
    Metadata,
    Ready(Arc<Thumbnail>),
}

#[derive(Clone, PartialEq)]
struct Removal {
    approval: Uuid,
    original: Arc<UserAttachment>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Panel {
    Details,
    Keys,
}

impl Panel {
    fn shortcut(key: KeyEvent) -> Option<Self> {
        if key.kind != KeyEventKind::Press || !(key.modifiers - KeyModifiers::SHIFT).is_empty() {
            return None;
        }
        match key.code {
            KeyCode::Char('i' | 'I') => Some(Self::Details),
            KeyCode::Char('?') => Some(Self::Keys),
            KeyCode::Char('/') if key.modifiers == KeyModifiers::SHIFT => Some(Self::Keys),
            _ => None,
        }
    }
}

/// Only the last visible page can scroll. No labels, pixels or payloads.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct PanelFrame {
    pub(super) screen: Size,
    pub(super) dock: bool,
    pub(super) dialog: Rect,
    pub(super) page: usize,
    pub(super) last: usize,
    pub(super) strip: Option<strip::Strip>,
}

/// Modal metadata is safe to clone. Never expose the current pixels or
/// staged file snapshot via the normal diagnostics for TUI state.
#[derive(Clone, PartialEq)]
pub struct MediaViewer {
    pub(super) session: Uuid,
    pub(super) selection: Uuid,
    opened_epoch: u64,
    staged_batch: Uuid,
    pub(super) rows: Vec<Item>,
    pub(super) selected: usize,
    pub(super) preview: Preview,
    pub(super) motion: animation::Motion,
    pub(super) detail: detail::Detail,
    pub(super) recording_revision: Option<((i64, u64), std::time::Instant)>,
    pub(super) view: ImageView,
    pub(super) pointer: pointer::Pointer,
    pub(super) panel: Option<Panel>,
    pub(super) panel_top: usize,
    pub(super) frame: Option<PanelFrame>,
    removing: Option<Removal>,
    pub(super) confirmation_visible: bool,
}

impl fmt::Debug for MediaViewer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaViewer")
            .field("count", &self.rows.len())
            .finish_non_exhaustive()
    }
}

impl MediaViewer {
    pub(super) fn invalidate_frame(&mut self) {
        self.detail = Default::default();
        self.motion.pause();
        self.frame = None;
        self.view.painted = None;
        self.pointer.clear();
        self.cancel_remove();
    }

    fn show_panel(&mut self, panel: Option<Panel>) {
        self.invalidate_frame();
        self.panel = panel;
        self.panel_top = 0;
    }

    fn scroll_panel(&mut self, key: KeyCode) -> bool {
        let Some(frame) = self.frame else {
            return false;
        };
        let before = self.panel_top;
        self.panel_top = match key {
            KeyCode::Home => 0,
            KeyCode::End => frame.last,
            KeyCode::Up => before.saturating_sub(1),
            KeyCode::Down => before.saturating_add(1),
            KeyCode::PageUp => before.saturating_sub(frame.page),
            KeyCode::PageDown => before.saturating_add(frame.page),
            _ => return false,
        }
        .min(frame.last);
        self.panel_top != before
    }

    pub(super) fn item(&self) -> Option<&Item> {
        self.rows.get(self.selected)
    }

    pub(super) fn removing(&self) -> bool {
        self.removing.is_some()
    }

    pub(super) fn select(&mut self, index: usize) {
        if self.panel.is_some() {
            return;
        }
        self.cancel_remove();
        if self.selected == index || index >= self.rows.len() {
            return;
        }
        self.selected = index;
        self.selection = Uuid::new_v4();
        self.detail = Default::default();
        self.motion = animation::Motion::default();
        self.recording_revision = None;
        self.preview = Preview::Pending;
        self.view = ImageView::default();
        self.frame = None;
        self.pointer.clear();
    }

    pub(super) fn cancel_remove(&mut self) {
        self.removing = None;
        self.confirmation_visible = false;
    }

    fn review_removal(&mut self, index: usize, file: &UserAttachment) -> bool {
        if self.item() != Some(&Item::staged(index, file)) || self.selected != index {
            return false;
        }
        self.detail = Default::default();
        self.motion.pause();
        self.confirmation_visible = false;
        self.removing = Some(Removal {
            approval: Uuid::new_v4(),
            original: Arc::new(file.clone()),
        });
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MediaAction {
    Open {
        slash: bool,
    },
    OpenDraft {
        epoch: u64,
        batch: Uuid,
    },
    ReviewStaged {
        index: usize,
        batch: Uuid,
        forward: bool,
    },
    Preview,
    Remove(Uuid),
}

impl AppState {
    /// Coalesce only a fully retained run belonging to one visible
    /// message. Preview cells and gallery ordinals remain one per part.
    pub(super) fn repeated_image_caption(
        &self,
        entry: usize,
        text: &str,
        width: usize,
    ) -> Option<(String, usize)> {
        if self.view.session_images || self.worker_parent.is_some() {
            return None;
        }
        let first = self.media_history.items.get(&entry)?;
        let image = first.caption.as_ref()?;
        if image.repeated
            || self.session_id != Some(image.session)
            || first.data.is_none()
            || (text != "[image]"
                && text
                    .strip_prefix("[image: ")
                    .and_then(|label| label.strip_suffix(']'))
                    != Some(first.item.name.as_str()))
        {
            return None;
        }
        let mut count = 1;
        for (&index, sent) in self.media_history.items.range(entry..).skip(1) {
            let Some(next) = sent.caption.as_ref() else {
                break;
            };
            if index != entry + count
                || !next.repeated
                || next.message != image.message
                || next.session != image.session
                || next.ordinal != image.ordinal + count
            {
                break;
            }
            if sent.data.is_none()
                || self.prompt_folded(index)
                || !matches!(self.transcript.get(index),Some(TranscriptEntry::User{text:caption}) if caption==text)
            {
                return None;
            }
            count += 1;
        }
        if count == 1 {
            return None;
        }
        let caption = format!("{text} ×{count}");
        (ratatui::text::Span::raw(&caption).width() + 2 <= width).then_some((caption, count))
    }

    pub(super) fn media_command_present(&self) -> bool {
        use super::completions::{BuiltinCommand, SlashCommandKind};
        self.commands.iter().any(|command| {
            command.name == BuiltinCommand::Media.name()
                && command.kind == SlashCommandKind::Builtin(BuiltinCommand::Media)
        })
    }

    pub(super) fn request_media(&mut self, slash: bool) -> Vec<Effect> {
        self.suppress_repeat = true;
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        if !self.tab_idle() || self.overlay.is_modal() {
            self.push_notice(
                NoticeKind::Warning,
                "Wait for the current turn to finish before viewing attachments.",
            );
            return Vec::new();
        }
        vec![Effect::Media {
            session,
            action: MediaAction::Open { slash },
        }]
    }

    pub(super) fn request_draft_media(&mut self) -> Vec<Effect> {
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        if self.worker_parent.is_some() || !self.overlay.is_none() || !self.has_files() {
            return Vec::new();
        }
        if !self.tab_idle() {
            self.push_notice(
                NoticeKind::Warning,
                "Wait for the current turn to finish before viewing attachments.",
            );
            return Vec::new();
        }
        self.suppress_repeat = true;
        vec![Effect::Media {
            session,
            action: MediaAction::OpenDraft {
                epoch: self.transcript_epoch,
                batch: self.pending_files.batch_id(),
            },
        }]
    }

    /// A deferred draft shortcut never falls back to sent or returned media,
    /// including after the last file is removed from the open gallery.
    pub(super) fn open_draft_media(&mut self, session: Uuid, epoch: u64, batch: Uuid) {
        if self.session_id == Some(session)
            && self.transcript_epoch == epoch
            && self.pending_files.batch_id() == batch
            && self.overlay.is_none()
            && self.worker_parent.is_none()
            && self.tab_idle()
            && self.has_files()
        {
            self.show_media(session, self.draft_media_items(), None);
        }
    }

    fn draft_media_items(&self) -> Vec<Item> {
        let mut rows = Vec::new();
        if self.worker_parent.is_none() {
            rows.extend(
                self.pending_files
                    .iter()
                    .enumerate()
                    .map(|(index, file)| Item::staged(index, file)),
            );
        }
        rows
    }

    fn media_items(&self) -> Vec<Item> {
        let mut rows = self.draft_media_items();
        let first_saved = rows.len();
        for (entry, message) in self.transcript.iter().enumerate().rev() {
            if rows.len() - first_saved >= HISTORY_ITEMS {
                break;
            }
            match message {
                TranscriptEntry::User { .. } => {
                    if let Some(sent) = self.media_history.items.get(&entry) {
                        rows.push(sent.item.clone());
                    }
                }
                TranscriptEntry::Tool(card)
                    if !self.view.hide_tool_details
                        && card.expanded
                        && card.status != ToolStatus::Running =>
                {
                    for (index, image) in card
                        .images
                        .iter()
                        .take(MAX_TOOL_RESULT_IMAGES)
                        .enumerate()
                        .rev()
                    {
                        if rows.len() - first_saved >= HISTORY_ITEMS {
                            break;
                        }
                        rows.push(Item::new(
                            Source::Tool(entry, index),
                            image.name.as_deref(),
                            &image.media_type,
                            &image.data,
                            false,
                        ));
                    }
                }
                _ => {}
            }
        }
        rows[first_saved..].reverse();
        rows
    }

    pub(super) fn open_media(&mut self, session: Uuid, slash: bool) {
        self.open_media_at(session, slash, None);
    }

    pub(super) fn open_media_at(
        &mut self,
        session: Uuid,
        slash: bool,
        clicked: Option<(Source, Arc<Thumbnail>)>,
    ) {
        if self.overlay.is_modal() {
            return;
        }
        if slash {
            if self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
                || !self.composer.text().starts_with('/')
            {
                let message = if let Some(key) = self.session_media_key() {
                    format!("Use {key} to keep editing this prompt.")
                } else if self.media_command_present() {
                    "Use Ctrl+P and choose Browse attachments to keep editing this prompt.".into()
                } else {
                    "Gallery unavailable. Kept this draft.".into()
                };
                self.push_notice(NoticeKind::Warning, message);
                return;
            }
            self.composer.clear();
            self.close_overlay();
        }
        self.show_media(session, self.media_items(), clicked);
    }

    fn show_media(
        &mut self,
        session: Uuid,
        rows: Vec<Item>,
        clicked: Option<(Source, Arc<Thumbnail>)>,
    ) {
        if rows.is_empty() {
            self.push_notice(
                NoticeKind::Info,
                "No visible attachments. Stage an image, PDF, audio or video with /attach.",
            );
            return;
        }
        let (selected, preview) = if let Some((source, image)) = clicked {
            let Some(index) = rows
                .iter()
                .position(|row| row.source == source && row.mime.starts_with("image/"))
            else {
                // Never fall through to the default item if this one has
                // left the gallery's bounded visible history.
                return;
            };
            (index, Preview::Ready(image))
        } else if matches!(rows[0].source, Source::Staged(_)) {
            (0, Preview::Pending)
        } else {
            (rows.len() - 1, Preview::Pending)
        };
        self.overlay = Overlay::Media(MediaViewer {
            session,
            selection: Uuid::new_v4(),
            opened_epoch: self.transcript_epoch,
            staged_batch: self.pending_files.batch_id(),
            rows,
            selected,
            preview,
            motion: animation::Motion::default(),
            detail: Default::default(),
            recording_revision: None,
            view: ImageView::default(),
            pointer: pointer::Pointer::default(),
            panel: None,
            panel_top: 0,
            frame: None,
            removing: None,
            confirmation_visible: false,
        });
    }

    pub(super) fn preview_source(&self, item: &Item) -> Option<Arc<str>> {
        if !item.mime.starts_with("image/") {
            return None;
        }
        match item.source {
            Source::Staged(index) => {
                let file = self.pending_files.iter().nth(index)?;
                let UserAttachment::Image(image) = file else {
                    return None;
                };
                (image.data.len() <= MAX_ENCODED && *item == Item::staged(index, file))
                    .then(|| Arc::from(image.data.as_str()))
            }
            Source::User(entry) => {
                let sent = self.media_history.items.get(&entry)?;
                if sent.item != *item {
                    return None;
                }
                sent.data.clone()
            }
            Source::Tool(entry, index) => {
                let TranscriptEntry::Tool(card) = self.transcript.get(entry)? else {
                    return None;
                };
                let image = card.images.get(index)?;
                (card.expanded
                    && !self.view.hide_tool_details
                    && image.media_type == item.mime
                    && image.data.len() <= MAX_ENCODED_TOOL_IMAGE_LEN)
                    .then(|| Arc::from(image.data.as_str()))
            }
        }
    }

    pub(super) fn saved_recording(&self, item: &Item) -> Option<VisibleRecording> {
        let Source::User(entry) = item.source else {
            return None;
        };
        let Overlay::Media(menu) = &self.overlay else {
            return None;
        };
        let sent = self.media_history.items.get(&entry)?;
        if sent.item != *item
            || Some(menu.session) != self.session_id
            || menu.item() != Some(item)
            || !matches!(
                self.transcript.get(entry),
                Some(TranscriptEntry::User { .. })
            )
        {
            return None;
        }
        sent.item.recording.clone()
    }

    /// No automatic inline preview uses this fallback. The requested item
    /// must still be the selected, displayed image in the manual gallery.
    pub(super) fn saved_preview(&self, item: &Item) -> Option<VisibleImage> {
        let Source::User(entry) = item.source else {
            return None;
        };
        let Overlay::Media(menu) = &self.overlay else {
            return None;
        };
        let sent = self.media_history.items.get(&entry)?;
        if sent.data.is_some()
            || sent.item != *item
            || !item.mime.starts_with("image/")
            || Some(menu.session) != self.session_id
            || menu.item() != Some(item)
            || !matches!(
                self.transcript.get(entry),
                Some(TranscriptEntry::User { .. })
            )
        {
            return None;
        }
        sent.saved.clone()
    }

    pub(super) fn close_media(&mut self) {
        self.close_overlay();
        self.suppress_repeat = true;
        self.refresh_completion_overlay();
    }

    pub(super) fn review_staged_removal(&mut self, session: Uuid, index: usize, batch: Uuid) {
        if self.pending_files.batch_id() != batch
            || self.pending_files.iter().len() <= index
            || !self.overlay.is_none()
            || self.worker_parent.is_some()
        {
            return;
        }
        self.open_media(session, false);
        if let Overlay::Media(menu) = &mut self.overlay {
            menu.select(index);
            if self
                .pending_files
                .iter()
                .nth(index)
                .is_some_and(|file| menu.review_removal(index, file))
            {
                self.suppress_repeat = true;
            } else {
                self.close_media();
            }
        }
    }

    pub(super) fn remove_media(&mut self, approval: Uuid) {
        let Overlay::Media(menu) = &mut self.overlay else {
            return;
        };
        if !menu.confirmation_visible
            || menu
                .removing
                .as_ref()
                .is_none_or(|removal| removal.approval != approval)
        {
            return;
        }
        let Some(approval) = menu.removing.take() else {
            return;
        };
        menu.confirmation_visible = false;
        let Some(Source::Staged(index)) = menu.item().map(|row| row.source) else {
            return;
        };
        if menu.selected != index
            || self.session_id != Some(menu.session)
            || self.pending_files.batch_id() != menu.staged_batch
            || self.worker_parent.is_some()
            || self.pending_files.iter().nth(index) != Some(approval.original.as_ref())
        {
            self.close_media();
            self.push_notice(
                NoticeKind::Warning,
                "The staged files changed. Reopen the browser to review them.",
            );
            return;
        }
        if self.pending_files.remove(index) {
            menu.staged_batch = self.pending_files.batch_id();
            menu.rows.remove(index);
            if menu.rows.is_empty() {
                self.close_media();
                return;
            }
            for (position, row) in menu.rows.iter_mut().enumerate() {
                if matches!(row.source, Source::Staged(_)) {
                    row.source = Source::Staged(position);
                }
            }
            menu.selected = index.min(menu.rows.len() - 1);
            menu.selection = Uuid::new_v4();
            menu.detail = Default::default();
            menu.motion = animation::Motion::default();
            menu.recording_revision = None;
            menu.preview = Preview::Pending;
            menu.view = ImageView::default();
            menu.frame = None;
            menu.pointer.clear();
        }
    }

    pub(super) fn handle_media_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let available = self.media_visible();
        let Overlay::Media(menu) = &mut self.overlay else {
            return Vec::new();
        };
        let session = menu.session;
        let plain = key.modifiers.is_empty();
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let press = key.kind == KeyEventKind::Press;
        let cancel = ctrl && matches!(key.code, KeyCode::Char('c' | 'C'));
        if let Some(panel) = Panel::shortcut(key).filter(|_| !menu.removing()) {
            if available && menu.frame.is_some() {
                menu.show_panel((menu.panel != Some(panel)).then_some(panel));
                self.suppress_repeat = true;
            }
        } else if menu.panel.is_some() {
            if press
                && (cancel
                    || (plain
                        && matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q'))))
            {
                menu.show_panel(None);
                self.suppress_repeat = true;
            } else if plain && available {
                menu.scroll_panel(key.code);
            }
        } else if cancel {
            self.close_media();
        } else if (plain && key.code == KeyCode::Delete)
            || (ctrl && matches!(key.code, KeyCode::Char('d' | 'D')))
        {
            if !press || self.worker_parent.is_some() {
                return Vec::new();
            }
            if let Some(removal) = &menu.removing {
                if menu.confirmation_visible {
                    self.suppress_repeat = true;
                    return vec![Effect::Media {
                        session,
                        action: MediaAction::Remove(removal.approval),
                    }];
                }
            } else if let Some(Source::Staged(index)) = menu.item().map(|row| row.source) {
                if let Some(file) = self.pending_files.iter().nth(index) {
                    menu.review_removal(index, file);
                }
            }
        } else if menu.removing() {
            menu.cancel_remove();
            self.suppress_repeat = true;
            // An inline removal did not request a decoder. Only prepare
            // the approved staged snapshot when returning to the gallery.
            if available && matches!(menu.preview, Preview::Pending) {
                return vec![Effect::Media {
                    session,
                    action: MediaAction::Preview,
                }];
            }
        } else if menu.view.handle(key, &menu.preview) {
            menu.detail = Default::default();
            return Vec::new();
        } else if plain {
            let last = menu.rows.len().saturating_sub(1);
            let target = match key.code {
                KeyCode::Esc | KeyCode::Enter if press => {
                    self.close_media();
                    return Vec::new();
                }
                KeyCode::Home => 0,
                KeyCode::End => last,
                KeyCode::Left | KeyCode::Up | KeyCode::Char('[') | KeyCode::PageUp => {
                    menu.selected.checked_sub(1).unwrap_or(last)
                }
                KeyCode::Right | KeyCode::Down | KeyCode::Char(']') | KeyCode::PageDown => {
                    if menu.selected == last {
                        0
                    } else {
                        menu.selected + 1
                    }
                }
                _ => return Vec::new(),
            };
            if target == menu.selected {
                return Vec::new();
            }
            menu.select(target);
            return vec![Effect::Media {
                session,
                action: MediaAction::Preview,
            }];
        }
        Vec::new()
    }
}
