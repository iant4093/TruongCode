//! A viewport row count is relative to the tail. Save the source identity
//! instead so a longer or narrower replay can return to the same message.
use std::hash::{BuildHasher, RandomState};
use uuid::Uuid;

use crate::tui::{
    export::{synthetic_prompt, VisibleText},
    find::Focus,
    state::{AppState, TranscriptEntry},
};

pub(super) struct Place {
    hashes: RandomState,
    expanded: Option<Key>,
    view: Option<View>,
}

struct Key {
    id: Uuid,
    user: bool,
    stamp: u64,
    created: Option<i64>,
}

struct View {
    key: Key,
    line: usize,
    width: usize,
    selected: bool,
    focus: Option<Focus>,
}

fn identity(state: &AppState, index: usize) -> Option<(Uuid, bool)> {
    match state.transcript.get(index)? {
        TranscriptEntry::User { .. } => Some((*state.prompt_rows.get(&index)?, true)),
        TranscriptEntry::Assistant { message_id, .. } => Some((*message_id, false)),
        _ => None,
    }
}

fn unique_index(state: &AppState, id: Uuid) -> Option<usize> {
    let mut matches = (0..state.transcript.len())
        .filter(|&index| identity(state, index).is_some_and(|(other, _)| id == other));
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

impl Key {
    fn at(state: &AppState, index: usize, hashes: &RandomState) -> Option<Self> {
        let (id, user) = identity(state, index)?;
        if id.is_nil()
            || state.stream_assistant == Some(id)
            || state.media_history.contains(index)
            || state.partial_prompts.contains(&index)
        {
            return None;
        }
        let text = match &state.transcript[index] {
            TranscriptEntry::User { text } | TranscriptEntry::Assistant { text, .. } => text,
            _ => return None,
        };
        if text.is_empty()
            || text.len() > super::MAX_BOOKMARK_BYTES
            || (user && synthetic_prompt(text))
        {
            return None;
        }
        let created = state.prompt_times.get(&id).map(|&(_, time)| time);
        Some(Self {
            id,
            user,
            stamp: hashes.hash_one(text),
            created,
        })
    }

    fn capture(state: &AppState, index: usize, hashes: &RandomState) -> Option<Self> {
        let key = Self::at(state, index, hashes)?;
        (unique_index(state, key.id)? == index).then_some(key)
    }

    fn resolve(&self, state: &AppState, hashes: &RandomState) -> Option<usize> {
        let index = unique_index(state, self.id)?;
        let live = Self::at(state, index, hashes)?;
        (self.user == live.user
            && self.stamp == live.stamp
            && (self.created.is_none() || self.created == live.created))
            .then_some(index)
    }
}

impl View {
    fn capture(state: &AppState, hashes: &RandomState) -> Option<Self> {
        if state.follow_latest || state.selected_tool.is_some() {
            return None;
        }
        let index = state.navigation_cursor.or(state.viewport_entry)?;
        let key = Key::capture(state, index, hashes)?;
        VisibleText::new(state).part(index)?;
        let line = if state.pending_jump.is_none() && state.viewport_entry == Some(index) {
            state.viewport_line
        } else {
            0
        };
        let width = state.transcript_width;
        let focus = state
            .find_focus
            .as_ref()
            .filter(|focus| focus.resolve(state, width).is_some())
            .cloned();
        Some(Self {
            key,
            line,
            width,
            selected: state.navigation_cursor == Some(index),
            focus,
        })
    }
}

impl Place {
    pub(super) fn collapse_prompt(&mut self) {
        self.expanded = None;
    }

    pub(super) fn capture(state: &AppState) -> Option<Self> {
        if !state.bookmark_rows_valid
            || state.worker_parent.is_some()
            || (state.follow_latest && state.expanded_prompt.is_none())
        {
            return None;
        }
        let hashes = RandomState::new();
        let expanded = state
            .expanded_prompt
            .filter(|&(session, epoch, index)| {
                (session, epoch) == (state.session_id, state.transcript_epoch)
                    && state.long_prompt(index)
            })
            .and_then(|(_, _, index)| Key::capture(state, index, &hashes));
        let view = View::capture(state, &hashes);
        (expanded.is_some() || view.is_some()).then_some(Self {
            hashes,
            expanded,
            view,
        })
    }

    pub(super) fn restore(self, state: &mut AppState) {
        if !state.bookmark_rows_valid || state.worker_parent.is_some() {
            state.follow_latest();
            return;
        }
        if let Some(index) = self
            .expanded
            .and_then(|key| key.resolve(state, &self.hashes))
            .filter(|&index| state.long_prompt(index))
        {
            state.expanded_prompt = Some((state.session_id, state.transcript_epoch, index));
        }
        let Some(view) = self.view else { return };
        let Some(index) = view
            .key
            .resolve(state, &self.hashes)
            .filter(|&index| VisibleText::new(state).part(index).is_some())
        else {
            state.follow_latest();
            return;
        };
        state.follow_latest = false;
        state.pending_jump = None;
        state.navigation_cursor = view.selected.then_some(index);
        state.viewport_entry = Some(index);
        state.viewport_line = view.line;
        state.transcript_width = view.width;
        state.find_focus = view.focus.and_then(|focus| focus.rebind(state, index));
    }
}
