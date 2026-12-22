//! Session previews use only retained sent bytes and already displayed tool
//! results. Each frame admits at most one decode. Removed, hidden or stale
//! rows immediately lose their cached pixels and pending selection.

use super::Thumbnail;
use crate::tui::{
    media::Source,
    state::{AppState, ToolStatus, TranscriptEntry},
};
use opencode_core::image::{
    ALLOWED_IMAGE_TYPES, MAX_ENCODED_TOOL_IMAGE_LEN, MAX_TOOL_RESULT_IMAGES,
};
use std::{fmt, path::PathBuf, sync::Arc};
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
    Ready(Thumbnail),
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
            entry.status = preview.map_or(Status::Unavailable, Status::Ready);
        }
    }
}
