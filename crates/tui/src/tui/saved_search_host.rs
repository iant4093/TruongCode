//! No provider call, project transition or configuration write is made
//! from search. The ordinary picker still owns those transitions.
use super::{excerpt_host, Background, Host, Overlay, SessionRecord, Uuid};
use crate::tui::{
    editor, find,
    saved_search::{
        locate,
        scan::{Access, Answer, Request, Review},
        Cursor, Page, Step, Window, DENIED, STALE,
    },
};
use std::sync::{atomic::AtomicBool, Arc};

const CHAT_LIMIT: usize = 500;

pub(super) struct Reply {
    id: Uuid,
    review: Review,
    window: Window,
    current: Cursor,
    result: Result<Answer, &'static str>,
}

impl Review {
    fn matches(&self, previous: &Self) -> bool {
        self.watch.same_connection(&previous.watch)
            && self.path == previous.path
            && self.revision == previous.revision
            && self.owner == previous.owner
            && self.scope == previous.scope
            && self.query == previous.query
            && self.width == previous.width
            && self.protected == previous.protected
            && self.live == previous.live
            && self.rules == previous.rules
            && self.approvals == previous.approvals
            && Arc::ptr_eq(&self.access.base, &previous.access.base)
            && Arc::ptr_eq(&self.access.agent, &previous.access.agent)
    }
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

    fn saved_review(&self, id: Uuid) -> Result<Review, &'static str> {
        let owner = self.saved_owner(id)?;
        let panel = self.state.current_saved_search().ok_or(STALE)?;
        let watch = self.runtime.repository.clone();
        let revision = watch.saved_search_revision().map_err(|_| STALE)?;
        if !self.runtime.snapshot_manager.history_matches(&watch) {
            return Err(STALE);
        }
        Ok(Review {
            approvals: watch
                .review_approvals(&owner.workspace_path)
                .map_err(|_| STALE)?,
            rules: self.runtime.permission_engine.rules(),
            live: self.live_tabs.keys().copied().collect(),
            revision,
            watch,
            path: self.runtime.db_path.clone(),
            owner,
            scope: panel.scope.clone(),
            width: self.state.transcript_width,
            query: panel.query.clone(),
            access: self.search_access(),
            protected: excerpt_host::reference_protection(&self.runtime, &self.secret_store)
                .map_err(|_| DENIED)?,
        })
    }

    // Work only with the Sessions metadata already on screen. Ineligible
    // titles, denied chats and live tabs still consume their original slot.
    fn saved_window(&self, start: usize) -> Result<(Window, Vec<&SessionRecord>), &'static str> {
        let Overlay::Sessions {
            sessions,
            archived,
            error: None,
            ..
        } = &self.state.overlay
        else {
            return Err(STALE);
        };
        let root = |(_, row): &(usize, &SessionRecord)| {
            row.workspace_path == self.runtime.workspace_key
                && row.parent_id.is_none()
                && !archived.contains(&row.id)
        };
        let mut roots = sessions.iter().enumerate().skip(start).filter(root);
        let batch: Vec<_> = roots.by_ref().take(CHAT_LIMIT).collect();
        let edge = |(index, row): (usize, &SessionRecord)| (index, row.clone());
        let first = edge(*batch.first().ok_or(STALE)?);
        let newer = sessions[..first.0]
            .iter()
            .enumerate()
            .rev()
            .filter(root)
            .nth(CHAT_LIMIT - 1)
            .map(edge);
        let window = Window {
            roots: batch.iter().map(|(_, row)| row.id).collect(),
            first,
            last: edge(*batch.last().ok_or(STALE)?),
            newer,
            older: roots.next().map(edge),
        };
        Ok((window, batch.into_iter().map(|(_, row)| row).collect()))
    }

    fn window_current(&self, window: &Window) -> bool {
        self.saved_window(window.first.0)
            .is_ok_and(|(now, _)| &now == window)
    }

    fn search_request(&self, id: Uuid) -> Result<Request, &'static str> {
        let review = self.saved_review(id)?;
        let panel = self.state.current_saved_search().ok_or(STALE)?;
        let pending = panel.pending.as_ref().ok_or(STALE)?;
        let selection = panel.hits.get(panel.selected).cloned();
        let target = if pending.step == Step::Submit && selection.is_none() {
            None
        } else if let Some(page) = &panel.page {
            if !review.matches(&page.review) || !self.window_current(&page.window) {
                return Err(STALE);
            }
            Some(match pending.step {
                Step::Older => page.older.ok_or(STALE)?,
                Step::Newer => *page.newer.last().ok_or(STALE)?,
                Step::Submit => page.current,
            })
        } else if pending.step == Step::Submit {
            None
        } else {
            return Err(STALE);
        };
        let (window, batch) = self.saved_window(target.map_or(0, |cursor| cursor.start))?;
        let current = target.or_else(|| window.cursor(0, None)).ok_or(STALE)?;
        if current.start != window.first.0 || window.roots.get(current.slot) != Some(&current.root)
        {
            return Err(STALE);
        }
        let visible = |row: &SessionRecord| {
            !self.live_tabs.contains_key(&row.id)
                && safe_title(row, &review.protected)
                && review.access.permits(row.id)
        };
        let rows = if let Some(hit) = &selection {
            if pending.step != Step::Submit
                || !batch[current.slot..].contains(&&hit.owner)
                || !visible(&hit.owner)
            {
                return Err(STALE);
            }
            Vec::new()
        } else {
            let rows: Vec<_> = batch
                .into_iter()
                .enumerate()
                .skip(current.slot)
                .filter(|(_, row)| visible(row))
                .map(|(slot, row)| (slot, row.clone()))
                .collect();
            if current.after.is_some() && rows.first().is_none_or(|(slot, _)| *slot != current.slot)
            {
                return Err(STALE);
            }
            rows
        };
        Ok(Request {
            review,
            rows,
            window,
            current,
            selection,
            cancelled: pending.cancelled.clone(),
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
        let sender = self.bg_tx.clone();
        tokio::task::spawn_blocking(move || {
            let result = request.run();
            drop(permit);
            let _ = sender.send(Background::SavedSearch(Box::new(Reply {
                id,
                review: request.review,
                window: request.window,
                current: request.current,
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
        if !self
            .saved_review(id)
            .is_ok_and(|now| now.matches(&reply.review))
            || !self.window_current(&reply.window)
        {
            return self.saved_error(id, STALE);
        }
        let Some(panel) = self.state.current_saved_search() else {
            return;
        };
        let query = panel.query.clone();
        match reply.result {
            Err(error) => self.saved_error(id, error),
            Ok(Answer::Matches {
                mut hits,
                limited,
                older,
            }) => {
                hits.retain(|hit| {
                    hit.owner.id != self.session_id || locate(&self.state, hit, &query).is_some()
                });
                if !self.saved_rows_valid(
                    std::iter::once(&reply.review.owner).chain(hits.iter().map(|hit| &hit.owner)),
                ) || reply.review.watch.saved_search_revision().ok()
                    != Some(reply.review.revision)
                {
                    return self.saved_error(id, STALE);
                }
                if let Some(panel) = &mut self.state.saved_search {
                    // Rewinding reruns the same bounded scan. It must still
                    // lead to the page we came from, even within one chat.
                    let mut newer = Vec::new();
                    if let Some(page) = panel.page.take() {
                        match panel.pending.as_ref().map(|job| job.step) {
                            Some(Step::Older) => {
                                newer = page.newer;
                                newer.push(page.current);
                            }
                            Some(Step::Newer) => {
                                newer = page.newer;
                                if newer.pop() != Some(reply.current) || older != Some(page.current)
                                {
                                    return panel.reset(STALE);
                                }
                            }
                            _ => {}
                        }
                    }
                    panel.reset(match (hits.is_empty(), limited) {
                        (true, true) => "No matches within the search limit.",
                        (true, false) if !newer.is_empty() => "No matches in these older chats.",
                        (true, false) => "No matching visible text in this project.",
                        (false, true) => "Showing recent matches within search limits.",
                        (false, false) => "",
                    });
                    panel.hits = hits;
                    if older.is_some() || !newer.is_empty() {
                        panel.page = Some(Box::new(Page {
                            newer,
                            current: reply.current,
                            older,
                            window: reply.window,
                            review: reply.review,
                        }));
                    }
                }
            }
            Ok(Answer::Checked { messages }) => {
                let Some(hit) = panel.hits.get(panel.selected).cloned() else {
                    return self.saved_error(id, STALE);
                };
                if !self.saved_rows_valid([&reply.review.owner, &hit.owner].into_iter())
                    || reply.review.watch.saved_search_revision().ok()
                        != Some(reply.review.revision)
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
