//! The session manager ranks pinned primary chats by the order in which
//! the user pinned them. Filtering still controls membership, and unpinned
//! matches keep their normal order. Archived pins return on restore.
use super::{filter_session_indices, AppState, Effect, Overlay, SessionAction, SessionRecord};
use crate::tui::workspace::DirectoryId;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

pub(in crate::tui) const INVALID: &str = "Session pins unavailable. Press F5 to retry.";
pub(in crate::tui) const STALE: &str = "The session or project changed. Press F5 to refresh.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::tui) struct Scope {
    pub project: DirectoryId,
    pub store: DirectoryId,
    pub workspace: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::tui) struct Intent {
    ticket: Uuid,
    pub owner: Uuid,
    pub owner_created: i64,
    pub target: Uuid,
    pub created_at: i64,
    pub updated_at: i64,
    pub enabled: bool,
    pub scope: Scope,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pins {
    scope: Option<Scope>,
    rank: HashMap<(Uuid, i64), usize>,
    pending: Option<Intent>,
}

impl Pins {
    pub(in crate::tui) fn new(scope: Scope, keys: impl Iterator<Item = (Uuid, i64)>) -> Self {
        Self {
            scope: Some(scope),
            rank: keys.enumerate().map(|(i, key)| (key, i)).collect(),
            pending: None,
        }
    }

    pub(in crate::tui) fn disarm(&mut self) {
        self.pending = None;
    }

    fn position(&self, row: &SessionRecord, archived: &HashSet<Uuid>) -> Option<usize> {
        if row.parent_id.is_some() || archived.contains(&row.id) {
            return None;
        }
        self.rank.get(&(row.id, row.created_at)).copied()
    }

    pub(super) fn matches(
        &self,
        sessions: &[SessionRecord],
        archived: &HashSet<Uuid>,
        query: &str,
    ) -> Vec<usize> {
        // A full session ID is an exact lookup, including after refresh and
        // reorder. A chat titled with that ID must never take its place.
        if query.len() == 36 {
            if let Ok(id) = Uuid::parse_str(query) {
                return sessions
                    .iter()
                    .position(|row| row.id == id)
                    .into_iter()
                    .collect();
            }
        }
        let mut order = filter_session_indices(sessions, query);
        if !self.rank.is_empty() {
            order.sort_by_key(|&index| {
                self.position(&sessions[index], archived)
                    .unwrap_or(usize::MAX)
            });
        }
        order
    }
}

impl AppState {
    pub(in crate::tui) fn session_pinned(&self, row: &SessionRecord) -> bool {
        matches!(&self.overlay, Overlay::Sessions { pins, archived, .. }
            if pins.position(row, archived).is_some())
    }

    pub(in crate::tui) fn set_session_pins(&mut self, next: Pins, preserve: bool) {
        let Overlay::Sessions {
            sessions,
            archived,
            matches,
            pins,
            selected,
            query,
            ..
        } = &mut self.overlay
        else {
            return;
        };
        let focus = matches.get(*selected).copied();
        *matches = next.matches(sessions, archived, query);
        **pins = next;
        *selected = if preserve {
            focus
                .and_then(|index| matches.iter().position(|&i| i == index))
                .unwrap_or(0)
        } else {
            0
        };
    }

    pub(in crate::tui) fn request_session_pin(&mut self) -> Vec<Effect> {
        self.suppress_repeat = true;
        let Some(owner) = self.session_id else {
            return vec![];
        };
        if !self.tab_idle() || self.worker_parent.is_some() {
            self.sessions_refresh_failed("Pin sessions from an idle primary chat.".into());
            return vec![];
        }
        let Overlay::Sessions {
            sessions,
            archived,
            pins,
            matches,
            selected,
            action: SessionAction::Browse,
            error,
            ..
        } = &mut self.overlay
        else {
            return vec![];
        };
        let Some(row) = matches
            .get(*selected)
            .and_then(|&index| sessions.get(index))
        else {
            return vec![];
        };
        pins.pending = None;
        if row.parent_id.is_some() {
            *error = Some("Only top-level chats can be pinned.".into());
            return vec![];
        }
        if archived.contains(&row.id) {
            *error = Some("Restore an archived chat before pinning it.".into());
            return vec![];
        }
        let Some(scope) = pins.scope.clone() else {
            *error = Some(INVALID.into());
            return vec![];
        };
        let Some(owner_created) = sessions
            .iter()
            .find(|row| row.id == owner && row.parent_id.is_none())
            .map(|row| row.created_at)
        else {
            *error = Some(STALE.into());
            return vec![];
        };
        let ticket = Uuid::new_v4();
        pins.pending = Some(Intent {
            ticket,
            owner,
            owner_created,
            target: row.id,
            created_at: row.created_at,
            updated_at: row.updated_at,
            enabled: pins.position(row, archived).is_none(),
            scope,
        });
        vec![Effect::SessionPin(ticket)]
    }

    pub(in crate::tui) fn take_session_pin(&mut self, ticket: Uuid) -> Option<Intent> {
        let Overlay::Sessions { pins, action, .. } = &mut self.overlay else {
            return None;
        };
        let pending = pins.pending.take()?;
        (pending.ticket == ticket && matches!(action, SessionAction::Browse)).then_some(pending)
    }
}
