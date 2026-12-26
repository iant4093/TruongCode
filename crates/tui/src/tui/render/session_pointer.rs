//! Local session hits belong to the filter and displayed window. Keep no
//! copies of the filter, labels or draft in the shared picker gesture.
use crate::tui::{
    sessions,
    state::{AppState, Overlay},
};
use opencode_storage::repository::SessionRecord;
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
};
use uuid::Uuid;

pub(super) fn eligible(state: &AppState, row: &SessionRecord) -> bool {
    !row.id.is_nil()
        && row.parent_id.is_none()
        && !state.session_is_archived(row.id)
        && row.model_id == state.model_id
        && row.mode != opencode_core::AgentMode::Explore
        && row.title.len() <= 4096
        && sessions::plain_filter(&row.title, 4096)
        && sessions::plain_filter(&row.model_id, 4096)
        && state.tabs.accepts_chat(row)
}

pub(super) fn stamp(state: &AppState, visible: Range<usize>) -> Option<u64> {
    let Overlay::Sessions {
        sessions,
        query,
        selected,
        matches,
        error: None,
        ..
    } = &state.overlay
    else {
        return None;
    };
    if !state.view.mouse_capture
        || !state.can_change_session_scope()
        || state.local_scope.is_some()
        || state.saved_search.is_some()
        || state.leader_at.is_some()
        || state.selection.active()
        || state.active_agent.is_some()
        || !state.tabs.running.is_empty()
        || state.picker_barrier
        || state.clipboard_barrier
        || state.history_barrier
        || !sessions::transferable_query(query)
        || sessions::chat_literal_id(query).is_some()
        || Uuid::parse_str(query.trim()).is_ok()
        || !visible.contains(selected)
    {
        return None;
    }
    let owner = state.tabs.find(state.session_id?)?.remembered()?;
    let mut stamp = DefaultHasher::new();
    owner.id.hash(&mut stamp);
    owner.created.hash(&mut stamp);
    state.workspace_root.hash(&mut stamp);
    state.transcript_epoch.hash(&mut stamp);
    state.mode.as_str().hash(&mut stamp);
    state.model_id.hash(&mut stamp);
    state.mini_replay.hash(&mut stamp);
    query.hash(&mut stamp);
    selected.hash(&mut stamp);
    sessions.len().hash(&mut stamp);
    matches.len().hash(&mut stamp);
    visible.start.hash(&mut stamp);
    for &index in matches.get(visible)? {
        let row = sessions.get(index)?;
        index.hash(&mut stamp);
        row.id.hash(&mut stamp);
        row.parent_id.hash(&mut stamp);
        row.title.hash(&mut stamp);
        row.model_id.hash(&mut stamp);
        row.workspace_path.hash(&mut stamp);
        row.mode.as_str().hash(&mut stamp);
        row.created_at.hash(&mut stamp);
        row.updated_at.hash(&mut stamp);
        // A completion can change the label and its footprint between
        // mouse-down and release, even while the list stays open.
        state
            .tabs
            .find(row.id)
            .filter(|tab| tab.owns(row))
            .and_then(|tab| tab.unread_kind)
            .hash(&mut stamp);
        state.session_pinned(row).hash(&mut stamp);
        state.session_is_archived(row.id).hash(&mut stamp);
        eligible(state, row).hash(&mut stamp);
    }
    Some(stamp.finish())
}
