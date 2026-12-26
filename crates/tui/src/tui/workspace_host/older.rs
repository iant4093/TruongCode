//! Explicit, cancellable title and directory search past the recent window.
//! There is no message query, hydration, or project configuration adoption.
use super::*;
use crate::tui::{
    saved_search::scan::{private_word, Access},
    sessions::ChatFilter,
    workspace::matches_chat_text,
};
use opencode_storage::repository::{PrimaryChatCursor, SqliteRepository};
use std::sync::Arc;

// Each press inspects at most 1,024 primary entries (archives included),
// with one index lookahead per batch.
// Stop at the first matching 64-row batch so even a broad query stays small.
const MAX_BATCHES: usize = 16;
const UNAVAILABLE: &str = "Older chats unavailable or changed. Press F5 to refresh.";

struct Request {
    repo: SqliteRepository,
    access: Access,
    guard: super::super::Guard,
    cursor: PrimaryChatCursor,
    query: String,
    listed: HashSet<Uuid>,
}

struct Batch {
    records: Vec<SessionRecord>,
    identities: HashMap<Uuid, DirectoryId>,
    next: Option<PrimaryChatCursor>,
}

pub(in crate::tui::app) struct OlderReply {
    ticket: Uuid,
    request: Request,
    result: Result<Batch>,
}

impl Request {
    fn scan(&self, active: impl Fn() -> bool) -> Result<Batch> {
        let filter = ChatFilter::parse(&self.query).ok_or(STALE)?;
        let text = filter.text.to_lowercase();
        let mut batch = Batch {
            records: Vec::new(),
            identities: HashMap::new(),
            next: Some(self.cursor.clone()),
        };
        for _ in 0..MAX_BATCHES {
            let Some(cursor) = &batch.next else { break };
            if !active() {
                return Err(STALE);
            }
            let (rows, next) = self.repo.older_primary_chats(cursor).map_err(|_| STORAGE)?;
            batch.next = next;
            for record in rows {
                if !active() {
                    return Err(STALE);
                }
                if self.listed.contains(&record.id)
                    || !self.access.permits(record.id)
                    || !filter.matches_project(&record)
                    || !self.guard.automatic(&record.title)
                    || !self.guard.safe(&record.workspace_path)
                    || record.title.split_whitespace().any(private_word)
                {
                    continue;
                }
                let (label, title) = chats::labels(&record);
                if !matches_chat_text(
                    &text,
                    &label,
                    &title,
                    Path::new(&record.workspace_path),
                    Some(record.id),
                ) {
                    continue;
                }
                let Some(identity) = chats::directory(&record.workspace_path) else {
                    continue;
                };
                batch.identities.insert(record.id, identity);
                batch.records.push(record);
            }
            if !batch.records.is_empty() {
                break;
            }
        }
        Ok(batch)
    }
}

impl Host {
    pub(in crate::tui::app) fn older_selection_current(&self, menu: &WorkspaceMenu) -> bool {
        let Some(page) = menu.older_selection() else {
            return true;
        };
        let Some(chat) = menu.selection().and_then(|row| row.target.chat.as_ref()) else {
            return false;
        };
        self.runtime
            .repository
            .primary_chat_cursor_current(&page.initial)
            && super::super::Guard::new(&self.runtime, &self.secret_store).is_ok_and(|guard| {
                guard.automatic(&chat.destination.title)
                    && guard.safe(&chat.destination.workspace_path)
            })
    }

    fn older_owner(&self, menu: &WorkspaceMenu, cursor: &PrimaryChatCursor) -> bool {
        let Some(page) = menu.older.as_ref() else {
            return false;
        };
        let repo = &self.runtime.repository;
        let config = self.runner.config();
        self.state.can_change_session_scope()
            && self.subtask.is_none()
            && self.history_input_ready()
            && self.permits_mention_target(self.session_id)
            && config.session_id == self.session_id
            && config.workspace_root == self.runtime.workspace_root
            && self.runner.mode() == self.state.mode
            && self.state.mode == page.source.mode
            && self.state.model_id == page.source.model_id
            && page.source.workspace_path == self.runtime.workspace_key
            && self
                .state
                .tabs
                .find(self.session_id)
                .is_some_and(|tab| tab.owns(&page.source))
            && repo
                .try_primary_chat_pair(
                    self.session_id,
                    self.active_agent.as_deref(),
                    self.session_id,
                )
                .is_ok_and(|pair| pair.is_some_and(|(source, _)| source == page.source))
            && repo.primary_chat_cursor_current(cursor)
    }

    fn older_request(&self, session: Uuid, ticket: Uuid) -> Result<Request> {
        let Overlay::Workspaces(menu) = &self.state.overlay else {
            return Err(STALE);
        };
        let cursor = menu
            .older
            .as_ref()
            .and_then(|page| page.next.as_ref())
            .ok_or(STALE)?;
        if session != self.session_id
            || menu.requested != Some(ticket)
            || !menu.older_available()
            || !self.older_owner(menu, cursor)
        {
            return Err(STALE);
        }
        Ok(Request {
            repo: self.runtime.repository.clone(),
            access: Access {
                base: self.runtime.permission_requester.clone(),
                agent: self.runner.config().permission_requester.clone(),
            },
            guard: super::super::Guard::new(&self.runtime, &self.secret_store)?,
            cursor: cursor.clone(),
            query: menu.query.clone(),
            listed: menu
                .rows
                .iter()
                .filter_map(|row| row.target.session)
                .collect(),
        })
    }

    pub(super) fn start_older_chats(&mut self, session: Uuid, ticket: Uuid) {
        let request = self.older_request(session, ticket);
        let Overlay::Workspaces(menu) = &mut self.state.overlay else {
            return;
        };
        if !menu.list.is_chats() || menu.requested != Some(ticket) {
            return;
        }
        menu.requested = None;
        let (Ok(request), Ok(permit)) = (request, self.saved_slot.clone().try_acquire_owned())
        else {
            menu.reject_older(UNAVAILABLE);
            return;
        };
        let cancel = Arc::downgrade(menu.inspecting.insert(Arc::new(ticket)));
        let sender = self.bg_tx.clone();
        let token = self.runner.cancel_token();
        tokio::task::spawn_blocking(move || {
            let result = request.scan(|| cancel.strong_count() != 0 && !token.is_cancelled());
            drop(permit);
            if cancel.strong_count() != 0 {
                let _ = sender.send(super::super::Background::OlderChats(Box::new(OlderReply {
                    ticket,
                    request,
                    result,
                })));
            }
        });
    }

    fn checked_older(
        &self,
        reply: OlderReply,
    ) -> Result<(Vec<WorkspaceRow>, Option<PrimaryChatCursor>)> {
        let request = reply.request;
        let batch = reply.result?;
        let Overlay::Workspaces(menu) = &self.state.overlay else {
            return Err(STALE);
        };
        let page = menu.older.as_ref().ok_or(STALE)?;
        if menu.query != request.query
            || !menu.older_available()
            || page.next.as_ref() != Some(&request.cursor)
            || !request.repo.same_connection(&self.runtime.repository)
            || !Arc::ptr_eq(&request.access.base, &self.runtime.permission_requester)
            || !Arc::ptr_eq(
                &request.access.agent,
                &self.runner.config().permission_requester,
            )
            || !self.older_owner(menu, &request.cursor)
            || self.runner.is_cancelled()
            || super::super::Guard::new(&self.runtime, &self.secret_store)? != request.guard
            || !batch
                .records
                .iter()
                .all(|row| request.access.permits(row.id))
        {
            return Err(STALE);
        }
        let mut rows = self.chat_choices(page.source.clone(), batch.records, None)?;
        rows.retain(|row| {
            row.target
                .session
                .is_some_and(|id| batch.identities.get(&id) == Some(&row.target.identity))
        });
        if !request.repo.primary_chat_cursor_current(&request.cursor) {
            return Err(STALE);
        }
        Ok((rows, batch.next))
    }

    pub(in crate::tui::app) fn finish_older_chats(&mut self, reply: OlderReply) {
        let Overlay::Workspaces(menu) = &self.state.overlay else {
            return;
        };
        if !menu.list.is_chats() || menu.inspecting.as_deref() != Some(&reply.ticket) {
            return;
        }
        let checked = self.checked_older(reply);
        let Overlay::Workspaces(menu) = &mut self.state.overlay else {
            return;
        };
        self.state.tabs.picker = None;
        match checked {
            Ok((rows, next)) => {
                menu.show_older(rows, next);
                self.state.await_picker_frame();
            }
            Err(_) => menu.reject_older(UNAVAILABLE),
        }
    }
}
