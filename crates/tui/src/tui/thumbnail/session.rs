//! Session previews use only retained sent bytes and already displayed tool
//! results. Each frame admits at most one decode. Removed, hidden or stale
//! rows immediately lose their cached pixels and pending selection.

use super::Thumbnail;
use crate::tui::{
    media::Source,
    state::{stash::Stamp, AppState, ToolStatus, TranscriptEntry},
};
use opencode_core::image::{
    ALLOWED_IMAGE_TYPES, MAX_ENCODED_TOOL_IMAGE_LEN, MAX_TOOL_RESULT_IMAGES,
};
use std::{
    fmt,
    path::PathBuf,
    sync::{Arc, Weak},
};
use uuid::Uuid;

// Tool bytes are retained for exact revalidation, at most four bounded
// images. User bytes are already shared with the bounded media history.
pub(in crate::tui) const MAX_VISIBLE: usize = MAX_TOOL_RESULT_IMAGES;

enum Bytes<'a> {
    Shared(&'a Arc<str>),
    Tool(&'a str),
}

impl Bytes<'_> {
    fn matches(&self, cached: &Arc<str>) -> bool {
        match self {
            Self::Shared(data) => Arc::ptr_eq(data, cached),
            Self::Tool(data) => *data == cached.as_ref(),
        }
    }

    fn retain(self) -> Arc<str> {
        match self {
            Self::Shared(data) => data.clone(),
            Self::Tool(data) => Arc::from(data),
        }
    }
}

fn admitted(state: &AppState, source: Source) -> Option<(&'static str, Bytes<'_>)> {
    match source {
        Source::User(entry)
            if matches!(
                state.transcript.get(entry),
                Some(TranscriptEntry::User { .. })
            ) =>
        {
            let (mime, data) = state.media_history.sent_image(entry)?;
            Some((mime, Bytes::Shared(data)))
        }
        Source::Tool(entry, index)
            if !state.view.hide_tool_details && index < MAX_TOOL_RESULT_IMAGES =>
        {
            let TranscriptEntry::Tool(card) = state.transcript.get(entry)? else {
                return None;
            };
            if !card.expanded || card.status != ToolStatus::Completed {
                return None;
            }
            let image = card.images.get(index)?;
            let mime = ALLOWED_IMAGE_TYPES
                .iter()
                .copied()
                .find(|mime| *mime == image.media_type)?;
            (!image.data.is_empty() && image.data.len() <= MAX_ENCODED_TOOL_IMAGE_LEN)
                .then_some((mime, Bytes::Tool(&image.data)))
        }
        _ => None,
    }
}

impl AppState {
    pub(in crate::tui) fn session_image_layout(&self) -> bool {
        self.view.session_images
            && self.mini_replay.is_none()
            && !self.monochrome()
            && self.worker_parent.is_none()
    }

    pub(in crate::tui) fn can_show_session_images(&self) -> bool {
        self.session_image_layout()
            && self.tab_idle()
            && self.overlay.is_none()
            && !self.leader_pending()
            && !self.composer.rejected_setup
    }

    pub(in crate::tui) fn session_image_available(&self, source: Source) -> bool {
        admitted(self, source).is_some()
    }
}

pub(in crate::tui) enum Status {
    Pending(Uuid),
    Ready(Arc<Thumbnail>),
    Unavailable,
}

struct Entry {
    source: Source,
    mime: &'static str,
    data: Arc<str>,
    status: Status,
}

impl Entry {
    fn matches(&self, state: &AppState) -> bool {
        admitted(state, self.source)
            .is_some_and(|(mime, data)| self.mime == mime && data.matches(&self.data))
    }
}

pub(in crate::tui) struct SessionImages {
    session: Uuid,
    workspace: PathBuf,
    epoch: u64,
    pub(in crate::tui) visible: Vec<Source>,
    entries: Vec<Entry>,
}

impl fmt::Debug for SessionImages {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionImages")
            .field("cached", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl SessionImages {
    pub(in crate::tui) fn new(state: &AppState, session: Uuid) -> Self {
        Self {
            session,
            workspace: state.workspace_root.clone(),
            epoch: state.transcript_epoch,
            visible: Vec::new(),
            entries: Vec::new(),
        }
    }

    pub(in crate::tui) fn current(&self, state: &AppState) -> bool {
        state.session_id == Some(self.session)
            && self.workspace == state.workspace_root
            && self.epoch == state.transcript_epoch
            && state.can_show_session_images()
    }

    pub(in crate::tui) fn preview(&self, state: &AppState, source: Source) -> Option<&Status> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.source == source && entry.matches(state))?;
        Some(&entry.status)
    }

    pub(in crate::tui) fn retain(&mut self, state: &AppState) {
        self.entries
            .retain(|entry| self.visible.contains(&entry.source) && entry.matches(state));
    }

    pub(in crate::tui) fn next(
        &mut self,
        state: &AppState,
    ) -> Option<(Uuid, &'static str, Arc<str>)> {
        if self.entries.len() >= MAX_VISIBLE
            || self
                .entries
                .iter()
                .any(|entry| matches!(entry.status, Status::Pending(_)))
        {
            return None;
        }
        for &source in self.visible.iter().take(MAX_VISIBLE) {
            if self.entries.iter().any(|entry| entry.source == source) {
                continue;
            }
            let Some((mime, bytes)) = admitted(state, source) else {
                continue;
            };
            let data = bytes.retain();
            let ticket = Uuid::new_v4();
            self.entries.push(Entry {
                source,
                mime,
                data: data.clone(),
                status: Status::Pending(ticket),
            });
            return Some((ticket, mime, data));
        }
        None
    }

    pub(in crate::tui) fn pending(&self, selection: Uuid) -> bool {
        self.entries
            .iter()
            .any(|entry| matches!(entry.status, Status::Pending(id) if id == selection))
    }

    pub(in crate::tui) fn finish(
        &mut self,
        state: &AppState,
        selection: Uuid,
        preview: Option<Thumbnail>,
    ) {
        self.retain(state);
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| matches!(entry.status, Status::Pending(id) if id == selection))
        {
            entry.status =
                preview.map_or(Status::Unavailable, |image| Status::Ready(Arc::new(image)));
        }
    }
}

// The row, call and visible label can change even if two tools returned
// the same image. Bound retained text and never include it in Debug.
#[derive(PartialEq)]
enum Origin {
    // The stamp includes the pending batch id. It cannot resurrect
    // matching filenames or capture encoded image data or draft text.
    Staged {
        draft: Stamp,
        mode: opencode_core::AgentMode,
        agent: Option<String>,
        model: String,
    },
    User(String),
    Tool(Option<Uuid>, String, Option<String>),
}

fn origin(state: &AppState, source: Source) -> Option<Origin> {
    match source {
        Source::User(index) => {
            let TranscriptEntry::User { text } = state.transcript.get(index)? else {
                return None;
            };
            (text.len() <= 1024 && state.media_history.contains(index))
                .then(|| Origin::User(text.clone()))
        }
        Source::Tool(index, image) => {
            let TranscriptEntry::Tool(card) = state.transcript.get(index)? else {
                return None;
            };
            let name = &card.images.get(image)?.name;
            if card.is_error
                || card.call_id.len() > 1024
                || name.as_ref().is_some_and(|label| label.len() > 1024)
            {
                return None;
            }
            Some(Origin::Tool(
                card.message_id,
                card.call_id.clone(),
                name.clone(),
            ))
        }
        Source::Staged(index) => {
            state.staged_thumbnail(index)?;
            Some(Origin::Staged {
                draft: state.stash_stamp(),
                mode: state.mode,
                agent: state.active_agent.clone(),
                model: state.displayed_model().to_owned(),
            })
        }
    }
}

/// Exact cells that contain visible pixels on an unobscured frame. A hit
/// cannot retain an evicted thumbnail, and never reloads an attachment.
pub(in crate::tui) struct Painted {
    source: Source,
    pixels: Weak<Thumbnail>,
    origin: Origin,
    cells: Vec<(u16, u16)>,
}

impl Painted {
    pub(in crate::tui) fn new(
        state: &AppState,
        source: Source,
        image: &Arc<Thumbnail>,
        cells: Vec<(u16, u16)>,
    ) -> Option<Self> {
        if cells.is_empty() {
            return None;
        }
        Some(Self {
            source,
            pixels: Arc::downgrade(image),
            origin: origin(state, source)?,
            cells,
        })
    }

    pub(in crate::tui) fn contains(&self, point: (u16, u16)) -> bool {
        self.cells.contains(&point)
    }

    pub(in crate::tui) fn same(&self, other: &Self) -> bool {
        self.source == other.source
            && self.pixels.ptr_eq(&other.pixels)
            && self.origin == other.origin
            && self.cells == other.cells
    }

    pub(in crate::tui) fn current(&self, state: &AppState) -> Option<(Source, Arc<Thumbnail>)> {
        if self.origin != origin(state, self.source)? {
            return None;
        }
        let image = if let Source::Staged(index) = self.source {
            state.staged_thumbnail(index)?
        } else {
            let cache = state.session_images.as_ref()?;
            if !cache.current(state) || !cache.visible.contains(&self.source) {
                return None;
            }
            let Status::Ready(image) = cache.preview(state, self.source)? else {
                return None;
            };
            image
        };
        self.pixels
            .ptr_eq(&Arc::downgrade(image))
            .then(|| (self.source, image.clone()))
    }
}
