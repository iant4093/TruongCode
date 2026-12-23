//! No provider call, project transition or configuration write is made
//! from search. The ordinary picker still owns those transitions.
use super::{excerpt_host, Background, Host, Overlay, SessionRecord, Uuid};
use crate::tui::{
    editor, find,
    saved_search::{
        locate,
        scan::{Access, Answer, Request},
        DENIED, STALE,
    },
};
use std::sync::{atomic::AtomicBool, Arc};

pub(super) struct Reply {
    id: Uuid,
    revision: (i64, u64),
    watch: super::SqliteRepository,
    access: Access,
    owner: SessionRecord,
    width: usize,
    protected: editor::ProtectedValues,
    result: Result<Answer, &'static str>,
}

fn safe_title(row: &SessionRecord, guard: &editor::ProtectedValues) -> bool {
    row.title.len() <= 4096
        && row.model_id.len() <= 1024
        && row.title.chars().all(find::safe_character)
        && !row
            .title
            .split_whitespace()
            .any(crate::tui::saved_search::scan::private_word)
        && !editor::sensitive_line(&row.title)
        && !guard.contains_diff_value(&row.title)
}

impl Host {
    fn search_access(&self) -> Access {
        Access {
            base: self.runtime.permission_requester.clone(),
            agent: self.runner.config().permission_requester.clone(),
        }
    }

    fn saved_owner(&self, id: Uuid) -> Result<SessionRecord, &'static str> {
        let panel = self.state.current_saved_search().ok_or(STALE)?;
        if self.active_job.is_some()
            || self.active_excerpt.is_some()
            || self.handoff_wait.is_some()
            || self.runner.is_cancelled()
            || panel
                .pending
                .as_ref()
                .is_none_or(|pending| pending.id != id)
            || self.options.mini_replay != panel.scope.replay
        {
            return Err(STALE);
        }
        let row = self.prompt_owner(self.session_id).ok_or(STALE)?;
        let Overlay::Sessions {
            sessions, archived, ..
        } = &self.state.overlay
        else {
            return Err(STALE);
        };
        if !sessions.contains(&row) || archived.contains(&row.id) || !self.live_owner_matches(&row)
        {
            return Err(STALE);
        }
        if !self.search_access().permits(row.id) {
            return Err(DENIED);
        }
        Ok(row)
    }

    fn search_request(&self, id: Uuid) -> Result<Request, &'static str> {
        let owner = self.saved_owner(id)?;
        let panel = self.state.current_saved_search().ok_or(STALE)?;
        let Overlay::Sessions {
            sessions, archived, ..
        } = &self.state.overlay
        else {
            return Err(STALE);
        };
        let protected = excerpt_host::reference_protection(&self.runtime, &self.secret_store)
            .map_err(|_| DENIED)?;
        let access = self.search_access();
        let eligible = |row: &SessionRecord| {
            row.workspace_path == owner.workspace_path
                && row.parent_id.is_none()
                && !archived.contains(&row.id)
                && !self.live_tabs.contains_key(&row.id)
                && safe_title(row, &protected)
                && access.permits(row.id)
        };
        let selection = panel.hits.get(panel.selected).cloned();
        let rows = if let Some(hit) = &selection {
            if !sessions.contains(&hit.owner) || !eligible(&hit.owner) {
                return Err(STALE);
            }
            Vec::new()
        } else {
            sessions
                .iter()
                .filter(|row| {
                    row.parent_id.is_none()
                        && row.workspace_path == owner.workspace_path
                        && !archived.contains(&row.id)
                })
                .take(500)
                .filter(|row| eligible(row))
                .cloned()
                .collect()
        };
        Ok(Request {
            path: self.runtime.db_path.clone(),
            owner,
            scope: panel.scope.clone(),
            width: self.state.transcript_width,
            rows,
            query: panel.query.clone(),
            selection,
            access,
            cancelled: panel.pending.as_ref().ok_or(STALE)?.cancelled.clone(),
            protected,
        })
    }

    fn saved_error(&mut self, id: Uuid, status: &'static str) {
        if let Some(panel) = &mut self.state.saved_search {
            if panel.pending.as_ref().is_some_and(|job| job.id == id) {
                panel.reset(status);
            }
        }
    }

    pub(super) fn search_saved(&mut self, id: Uuid) {
        let permit = match Arc::clone(&self.saved_slot).try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                return self.saved_error(
                    id,
                    "Finishing the previous search. Press Enter to try again.",
                )
            }
        };
        let request = match self.search_request(id) {
            Ok(request) => request,
            Err(error) => return self.saved_error(id, error),
        };
        let watch = self.runtime.repository.clone();
        let Ok(revision) = watch.saved_search_revision() else {
            return self.saved_error(id, STALE);
        };
        let sender = self.bg_tx.clone();
        tokio::task::spawn_blocking(move || {
            let result = request.run();
            drop(permit);
            let _ = sender.send(Background::SavedSearch(Box::new(Reply {
                id,
                watch,
                revision,
                access: request.access,
                owner: request.owner,
                width: request.width,
                protected: request.protected,
                result,
            })));
        });
    }

    // Recheck the original session and all visible result owners together.
    // Reading only metadata here keeps the terminal out of the body scan.
    fn saved_rows_valid<'a>(&self, rows: impl Iterator<Item = &'a SessionRecord>) -> bool {
        let access = self.search_access();
        let expected: std::collections::HashMap<_, _> = rows.map(|row| (row.id, row)).collect();
        let ids: Vec<_> = expected.keys().copied().collect();
        self.runtime
            .repository
            .search_session_rows(
                Some(&self.runtime.workspace_key),
                Some(&ids),
                &AtomicBool::new(false),
            )
            .is_ok_and(|current| {
                current.len() == expected.len()
                    && current.iter().all(|(row, archive)| {
                        archive != &Some(true)
                            && expected.get(&row.id).copied() == Some(row)
                            && access.permits(row.id)
                            && !self.live_tabs.contains_key(&row.id)
                    })
            })
    }

    pub(super) fn finish_saved(&mut self, reply: Reply) {
        let id = reply.id;
        let access = self.search_access();
        if !self.runtime.repository.same_connection(&reply.watch)
            || !Arc::ptr_eq(&reply.access.base, &access.base)
            || !Arc::ptr_eq(&reply.access.agent, &access.agent)
            || self.saved_owner(id).as_ref() != Ok(&reply.owner)
            || self.state.transcript_width != reply.width
            || excerpt_host::reference_protection(&self.runtime, &self.secret_store).as_ref()
                != Ok(&reply.protected)
        {
            return self.saved_error(id, STALE);
        }
        let Some(panel) = self.state.current_saved_search() else {
            return;
        };
        let query = panel.query.clone();
        match reply.result {
            Err(error) => self.saved_error(id, error),
            Ok(Answer::Matches { mut hits, limited }) => {
                hits.retain(|hit| {
                    hit.owner.id != self.session_id || locate(&self.state, hit, &query).is_some()
                });
                if !self.saved_rows_valid(
                    std::iter::once(&reply.owner).chain(hits.iter().map(|hit| &hit.owner)),
                ) || reply.watch.saved_search_revision().ok() != Some(reply.revision)
                {
                    return self.saved_error(id, STALE);
                }
                if let Some(panel) = &mut self.state.saved_search {
                    panel.reset(match (hits.is_empty(), limited) {
                        (true, true) => "No matches within the search limit.",
                        (true, false) => "No matching visible text in this project.",
                        (false, true) => "Showing recent matches within search limits.",
                        (false, false) => "",
                    });
                    panel.hits = hits;
                }
            }
            Ok(Answer::Checked { messages }) => {
                let Some(hit) = panel.hits.get(panel.selected).cloned() else {
                    return self.saved_error(id, STALE);
                };
                if !self.saved_rows_valid([&reply.owner, &hit.owner].into_iter())
                    || reply.watch.saved_search_revision().ok() != Some(reply.revision)
                {
                    return self.saved_error(id, STALE);
                }
                if hit.owner.id != self.session_id {
                    // Only adopt a compatible, idle, ordinary primary chat.
                    // No model switch, stale profile cleanup or live-tab transfer.
                    let compatible = self.active_agent.is_none()
                        && self.live_tabs.is_empty()
                        && self.state.tabs.accepts_chat(&hit.owner)
                        && self.idle_tab_target(&hit.owner);
                    let Some(messages) = messages.filter(|_| compatible) else {
                        if let Some(panel) = &mut self.state.saved_search {
                            panel.pending = None;
                            panel.detail = true;
                            panel.painted = false;
                        }
                        return;
                    };
                    self.remember_tab_update();
                    self.cancel_active_work();
                    self.restore_variant();
                    self.adopt_primary_chat(&hit.owner, &messages, None);
                    self.protect_tab_titles();
                }
                if let Some((index, focus)) = locate(&self.state, &hit, &query) {
                    self.state.close_overlay();
                    self.state.jump_to_entry(index);
                    self.state.find_focus = Some(focus);
                    self.state.history_barrier = true;
                    self.state.suppress_repeat = true;
                } else {
                    self.saved_error(id, STALE);
                }
            }
        }
    }
}
