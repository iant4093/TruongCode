//! A live runner can outlast its tab, a project move and even deletion.
//! Bind every operation to the reviewed chat, not just its reusable UUID.

mod generation;
mod title_review;
mod turn_review;

use super::{
    insert_session_row, load_messages_on, save_message_on, select_session, session_info,
    session_record, NewSession, SessionRecord, SqliteRepository,
};
use crate::{auxiliary, native_compaction};
use opencode_core::{
    agent::{
        AgentError, AuxiliaryKind, AuxiliaryTotals, AuxiliaryUsage, CompactionCommit,
        CompactionWrite, MessageStore, NativeCheckpoint, SessionInfo, SessionSpec,
    },
    AgentMode, Message,
};
use rusqlite::{Transaction, TransactionBehavior};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

// A primary may start a worker, which may start one Explore worker.
const MAX_DEPTH: usize = 2;

#[derive(Clone, Copy, PartialEq)]
struct Owner {
    parent: Option<Uuid>,
    created: i64,
}

impl From<&SessionRecord> for Owner {
    fn from(row: &SessionRecord) -> Self {
        Self {
            parent: row.parent_id,
            created: row.created_at,
        }
    }
}

/// A private, short-lived review of a complete native patch and all its
/// workspace-relative subjects. Never called while holding a database lock.
pub type ChangeGuard = Box<dyn Fn(&[&str], &str) -> bool + Send + Sync>;
type LoadGuard = (
    (u64, u64),
    Box<dyn Fn() -> Option<ChangeGuard> + Send + Sync>,
);

struct RunnerStore {
    change_guard: Option<Arc<LoadGuard>>,
    repository: SqliteRepository,
    workspace: String,
    anchor: Uuid,
    // Never shared across independent runners. Take the database lock first.
    owners: Arc<Mutex<HashMap<Uuid, Owner>>>,
    turn: Option<Arc<turn_review::Review>>,
    title_reviews: Mutex<HashMap<Uuid, title_review::Receipt>>,
    auxiliary_totals: Arc<Mutex<AuxiliaryTotals>>,
}

const CHAT_CHANGED: &str = "The chat changed. Open it again.";
const HISTORY_UNREADABLE: &str =
    "Cannot read local chat history. Check the database and its SQLite files.";

/// Whether the message is one of the fixed recovery hints that may be
/// exposed verbatim by a machine-readable client.
pub fn is_runner_recovery_hint(message: &str) -> bool {
    matches!(message, CHAT_CHANGED | HISTORY_UNREADABLE)
}

fn changed() -> AgentError {
    AgentError::Storage(CHAT_CHANGED.into())
}

fn storage<T>(_: T) -> AgentError {
    // Errors from SQLite can include paths and text from the database.
    // The runner publishes this value to every listener before returning.
    AgentError::Storage("The local session history could not be read or saved.".into())
}

impl SqliteRepository {
    /// Bind a runner and its delegated tools to the chat selected at launch.
    /// The runtime supplies its own normalized workspace independently of the
    /// stored record. A mismatched or unavailable owner fails closed on use.
    pub fn runner_store(&self, expected: &SessionRecord, workspace: &str) -> Arc<dyn MessageStore> {
        self.bound_runner(expected, workspace, None)
    }

    /// Opt into local display previews only with a fresh, fail-closed
    /// permission and credential check. Other stores save messages only.
    pub fn runner_store_with_changes(
        &self,
        expected: &SessionRecord,
        workspace: &str,
        identity: (u64, u64),
        load: impl Fn() -> Option<ChangeGuard> + Send + Sync + 'static,
    ) -> Arc<dyn MessageStore> {
        self.bound_runner(expected, workspace, Some((identity, Box::new(load))))
    }

    fn bound_runner(
        &self,
        expected: &SessionRecord,
        workspace: &str,
        change_guard: Option<LoadGuard>,
    ) -> Arc<dyn MessageStore> {
        let owners = self.runner_owners(expected, workspace).unwrap_or_default();
        Arc::new(RunnerStore {
            change_guard: change_guard.map(Arc::new),
            repository: self.clone(),
            workspace: workspace.to_owned(),
            anchor: expected.id,
            owners: Arc::new(Mutex::new(owners)),
            turn: None,
            title_reviews: Mutex::new(HashMap::new()),
            auxiliary_totals: Arc::default(),
        })
    }

    fn runner_owners(
        &self,
        expected: &SessionRecord,
        workspace: &str,
    ) -> Option<HashMap<Uuid, Owner>> {
        if expected.workspace_path != workspace {
            return None;
        }
        let mut owners = HashMap::from([(expected.id, Owner::from(expected))]);
        // A standalone command can start directly on an existing child.
        // Pin its parent chain without granting access to those transcripts.
        if expected.parent_id.is_some() {
            let mut db = self.lock().ok()?;
            let tx = db.transaction().ok()?;
            let mut next = expected.parent_id;
            while let Some(id) = next {
                if owners.len() > MAX_DEPTH || owners.contains_key(&id) {
                    return None;
                }
                let parent = select_session(&tx, id).ok()??;
                if parent.workspace_path != workspace {
                    return None;
                }
                owners.insert(id, Owner::from(&parent));
                next = parent.parent_id;
            }
            tx.commit().ok()?;
        }
        Some(owners)
    }
}

enum Access<'a> {
    Read,
    // The subagent tool loads a previously authorized worker before resuming.
    // Only this read can enroll a child of an already enrolled parent.
    History,
    Write,
    // A title request already in flight owns a separate receipt. Its
    // charge survives a rewind of the source on this same chat.
    DetachedTitle,
    Create(&'a SessionRecord),
}

impl RunnerStore {
    // The invalidation triggers run on every writer, including other
    // processes. Check the revision and save in one immediate transaction.
    fn commit_compaction(
        &self,
        id: Uuid,
        revision: Uuid,
        write: impl FnOnce(&Transaction<'_>) -> Result<(), AgentError>,
    ) -> Result<(), AgentError> {
        self.with_session(id, Access::Write, |tx, _| {
            if super::current_revision(tx, id).map_err(storage)? != Some(revision) {
                return Err(changed());
            }
            write(tx)
        })
    }

    fn with_session<T>(
        &self,
        id: Uuid,
        access: Access<'_>,
        run: impl FnOnce(&Transaction<'_>, SessionRecord) -> Result<T, AgentError>,
    ) -> Result<T, AgentError> {
        let mut db = self.repository.lock().map_err(storage)?;
        let behavior = match access {
            Access::Read | Access::History => TransactionBehavior::Deferred,
            Access::Create(_) | Access::Write | Access::DetachedTitle => {
                TransactionBehavior::Immediate
            }
        };
        let tx = db.transaction_with_behavior(behavior).map_err(storage)?;
        if let Some(turn) = &self.turn {
            let already_requested = matches!(access, Access::DetachedTitle)
                && id == self.anchor
                && id == turn.session
                && self
                    .title_reviews
                    .lock()
                    .map_err(|_| changed())?
                    .contains_key(&id);
            if !already_requested {
                turn.check(&tx)?;
            }
        }
        let mut owners = self.owners.lock().map_err(|_| changed())?;
        let checked = |id| {
            select_session(&tx, id)
                .ok()
                .flatten()
                .filter(|row| row.workspace_path == self.workspace)
                .ok_or_else(changed)
        };
        let row = checked(id)?;
        // Enrollment is shared by the whole runner. A live worker can
        // address itself and open its direct child, never a sibling,
        // ancestor, or a new worker on behalf of a different parent.
        if let Some(turn) = &self.turn {
            if id != turn.session
                && (row.parent_id != Some(turn.session) || matches!(access, Access::Create(_)))
            {
                return Err(changed());
            }
        }
        let owner = Owner::from(&row);
        let mut enroll = None;
        match owners.get(&id) {
            Some(known) if *known == owner => {}
            None if matches!(access, Access::History)
                && id != self.anchor
                && owner.parent.is_some() =>
            {
                enroll = Some((id, owner));
            }
            _ => return Err(changed()),
        }
        let mut reaches_anchor = id == self.anchor;
        let mut depth = 0;
        let mut next = row.parent_id;
        while let Some(parent_id) = next {
            if depth >= MAX_DEPTH {
                return Err(changed());
            }
            let parent = checked(parent_id)?;
            if owners.get(&parent_id) != Some(&Owner::from(&parent)) {
                return Err(changed());
            }
            depth += 1;
            reaches_anchor |= parent_id == self.anchor;
            next = parent.parent_id;
        }
        if !reaches_anchor {
            return Err(changed());
        }
        if let Access::Create(child) = access {
            if depth >= MAX_DEPTH
                || child.workspace_path != self.workspace
                || child.parent_id != Some(id)
            {
                return Err(changed());
            }
            enroll = Some((child.id, Owner::from(child)));
        }
        let result = run(&tx, row)?;
        tx.commit().map_err(storage)?;
        if let Some((id, identity)) = enroll {
            owners.insert(id, identity);
        }
        Ok(result)
    }

    fn bind_turn(
        &self,
        session: Uuid,
        prompt: Option<&Message>,
    ) -> Result<Option<Arc<dyn MessageStore>>, AgentError> {
        let turn = turn_review::Review::new(&self.repository, session, self.turn.clone());
        let access = if prompt.is_some() {
            Access::Write
        } else {
            Access::Read
        };
        self.with_session(session, access, |tx, row| {
            // A bound view may only start its own direct child. A fresh
            // root or standalone worker still starts on an idle view.
            if self
                .turn
                .as_ref()
                .is_some_and(|parent| row.parent_id != Some(parent.session))
            {
                return Err(changed());
            }
            if let Some(prompt) = prompt {
                turn.capture(tx, prompt)?;
            }
            Ok(())
        })?;
        Ok(Some(Arc::new(Self {
            repository: self.repository.clone(),
            anchor: self.anchor,
            workspace: self.workspace.clone(),
            owners: Arc::clone(&self.owners),
            change_guard: self.change_guard.clone(),
            turn: Some(Arc::new(turn)),
            auxiliary_totals: Arc::clone(&self.auxiliary_totals),
            title_reviews: Mutex::new(HashMap::new()),
        })))
    }
}

impl MessageStore for RunnerStore {
    fn bind_submitted_turn(
        &self,
        prompt: &Message,
    ) -> Result<Option<Arc<dyn MessageStore>>, AgentError> {
        self.bind_turn(prompt.session_id, Some(prompt))
    }

    fn bind_background_turn(
        &self,
        session_id: Uuid,
    ) -> Result<Option<Arc<dyn MessageStore>>, AgentError> {
        self.bind_turn(session_id, None)
    }

    fn check_submitted_turn(&self) -> Result<(), AgentError> {
        let Some(turn) = &self.turn else {
            return Ok(());
        };
        self.with_session(turn.session, Access::Read, |_, _| Ok(()))
    }

    fn load_messages(&self, id: Uuid) -> Result<Vec<Message>, AgentError> {
        self.with_session(id, Access::History, |tx, _| {
            // The runner publishes this diagnostic verbatim on the event
            // bus. Keep malformed row values out of every renderer.
            load_messages_on(tx, id).map_err(|_| AgentError::Storage(HISTORY_UNREADABLE.into()))
        })
    }

    fn load_generation_history(&self, id: Uuid) -> Result<Vec<Message>, AgentError> {
        self.with_session(id, Access::History, |tx, _| {
            generation::load(tx, id).map_err(|_| AgentError::Storage(HISTORY_UNREADABLE.into()))
        })
    }

    fn load_title_history(&self, id: Uuid) -> Result<Vec<Message>, AgentError> {
        self.with_session(id, Access::History, |tx, _| {
            title_review::preview_rows(tx, id)
                .map_err(|_| AgentError::Storage(HISTORY_UNREADABLE.into()))
        })
    }

    fn save_message(&self, message: &Message) -> Result<(), AgentError> {
        self.with_session(message.session_id, Access::Write, |tx, _| {
            save_message_on(tx, message).map_err(storage)?;
            // Steers and job notices are independently rewindable. Protect
            // only this turn's own new inputs, never a peer or compaction.
            if let Some(turn) = &self.turn {
                if turn.session == message.session_id && crate::history::starts_turn(message) {
                    turn.capture(tx, message)?;
                }
            }
            Ok(())
        })
    }

    fn begin_compaction(&self, id: Uuid) -> Result<Option<CompactionCommit<'_>>, AgentError> {
        if id != self.anchor {
            return Err(changed());
        }
        let created = self.with_session(id, Access::Read, |_, row| Ok(row.created_at))?;
        let revision = self
            .repository
            .review_chat_revision(id, &self.workspace, created)
            .map_err(storage)?
            .ok_or_else(changed)?;

        Ok(Some(Box::new(move |output| match output {
            CompactionWrite::Native(checkpoint) if checkpoint.boundary.session_id == id => {
                let bytes = native_compaction::encode(checkpoint)?;
                self.commit_compaction(id, revision, |tx| {
                    native_compaction::save_on(tx, checkpoint, &bytes)
                })
            }
            CompactionWrite::Summary(message)
                if message.session_id == id
                    && message.role == opencode_core::Role::User
                    && matches!(
                        message.parts.as_slice(),
                        [opencode_core::MessagePart::Compaction { .. }]
                    ) =>
            {
                self.commit_compaction(id, revision, |tx| {
                    save_message_on(tx, message).map(|_| ()).map_err(storage)
                })
            }
            _ => Err(changed()),
        })))
    }

    fn record_prompt_failure(
        &self,
        prompt: &Message,
        failure: opencode_core::agent::PromptFailure,
    ) {
        if prompt.session_id != self.anchor {
            return;
        }
        // Only this optional annotation can be lost. Neither table errors
        // nor a concurrent change of owner replace the provider's result.
        let _ = self.with_session(prompt.session_id, Access::Write, |tx, row| {
            super::prompt_failure::record(tx, &row, prompt, failure).map_err(storage)
        });
    }

    fn save_tool_message(
        &self,
        assistant: &Message,
        result: &Message,
        diffs: &[(usize, &str)],
    ) -> Result<(), AgentError> {
        let Some((identity, check)) = self
            .change_guard
            .as_deref()
            .filter(|_| result.session_id == self.anchor && assistant.session_id == self.anchor)
            .and_then(|(identity, load)| Some((*identity, load()?)))
        else {
            return self.save_message(result);
        };
        let allowed = super::tool_changes::filter(&check, diffs);
        self.with_session(result.session_id, Access::Write, |tx, row| {
            save_message_on(tx, result).map_err(storage)?;
            super::tool_changes::capture(tx, &row, assistant, result, &allowed, identity)
                .map_err(storage)
        })
    }

    fn session_title(&self, id: Uuid) -> Result<Option<String>, AgentError> {
        let (title, writable) = self.with_session(id, Access::Read, |tx, row| {
            let writable = !tx.is_readonly(rusqlite::MAIN_DB).map_err(storage)?;
            Ok((row.title, writable))
        })?;
        if !title.trim().is_empty() || !writable {
            return Ok(Some(title));
        }
        // The runner checks once before dispatching its automatic title.
        // Recheck ownership and blankness under the writer lock. A second
        // read on this runner may not renew a vetoed attempt.
        self.with_session(id, Access::Write, |tx, row| {
            if row.title.trim().is_empty() {
                let mut reviews = self.title_reviews.lock().map_err(|_| changed())?;
                if let std::collections::hash_map::Entry::Vacant(slot) = reviews.entry(id) {
                    slot.insert(title_review::Receipt::capture(tx, id).map_err(storage)?);
                }
            }
            Ok(Some(row.title))
        })
    }

    fn update_session_title(&self, id: Uuid, title: &str) -> Result<(), AgentError> {
        self.with_session(id, Access::Write, |tx, row| {
            SqliteRepository::update_fields_on(tx, row, Some(title.to_owned()), None, None)
                .map(|_| ())
                .map_err(storage)
        })
    }

    fn set_generated_title_if_blank(
        &self,
        id: Uuid,
        title: &str,
    ) -> Result<Option<i64>, AgentError> {
        self.with_session(id, Access::DetachedTitle, |tx, row| {
            if !row.title.trim().is_empty() {
                return Ok(None);
            }
            if let Some(review) = self.title_reviews.lock().map_err(|_| changed())?.get(&id) {
                if !review.accepts_title(tx, id).map_err(storage)? {
                    return Ok(None);
                }
            }
            SqliteRepository::apply_title(tx, row, title)
                .map(|row| row.map(|r| r.updated_at))
                .map_err(storage)
        })
    }

    fn update_session_mode(&self, id: Uuid, mode: AgentMode) -> Result<(), AgentError> {
        self.with_session(id, Access::Write, |tx, row| {
            SqliteRepository::update_fields_on(tx, row, None, Some(mode), None)
                .map(|_| ())
                .map_err(storage)
        })
    }

    fn create_session(&self, spec: &SessionSpec) -> Result<SessionInfo, AgentError> {
        let parent = spec.parent_id.ok_or_else(changed)?;
        let row = session_record(
            &NewSession::new(spec.workspace_path.clone(), spec.model_id.clone())
                .with_title(spec.title.clone())
                .with_mode(spec.mode)
                .with_parent_id(parent),
        );
        self.with_session(parent, Access::Create(&row), |tx, _| {
            insert_session_row(tx, &row).map_err(storage)
        })?;
        Ok(session_info(row))
    }

    fn record_auxiliary_usage(&self, row: &AuxiliaryUsage) -> Result<(), AgentError> {
        let access = if row.kind == AuxiliaryKind::Title {
            Access::DetachedTitle
        } else {
            Access::Write
        };
        let result = self.with_session(row.session_id, access, |tx, _| {
            if row.kind == AuxiliaryKind::Title {
                if let Some(review) = self
                    .title_reviews
                    .lock()
                    .map_err(|_| changed())?
                    .get(&row.session_id)
                {
                    if !review.owns_charge(tx, row.session_id).map_err(storage)? {
                        return Err(changed());
                    }
                }
            }
            auxiliary::record_new(tx, row).map_err(storage)
        });
        // Count after commit, outside the repository lock. Failed writes
        // leave the known charges intact and the total visibly incomplete.
        if let Ok(mut totals) = self.auxiliary_totals.lock() {
            match &result {
                Ok(true) => totals.include(self.anchor, row),
                Ok(false) => {}
                Err(_) => totals.incomplete = true,
            }
        }
        result.map(|_| ())
    }

    fn auxiliary_totals(&self) -> AuxiliaryTotals {
        self.auxiliary_totals
            .lock()
            .map(|t| *t)
            .unwrap_or_else(|_| AuxiliaryTotals {
                incomplete: true,
                ..Default::default()
            })
    }

    fn supports_native_compaction(&self) -> bool {
        let id = self.turn.as_ref().map_or(self.anchor, |turn| turn.session);
        self.with_session(id, Access::Read, |tx, _| {
            tx.is_readonly(rusqlite::MAIN_DB)
                .map(|readonly| !readonly)
                .map_err(storage)
        })
        .unwrap_or(false)
    }

    fn native_checkpoint(&self, id: Uuid) -> Result<Option<NativeCheckpoint>, AgentError> {
        self.with_session(id, Access::Read, |tx, _| native_compaction::load_on(tx, id))
    }

    fn save_native_checkpoint(&self, row: &NativeCheckpoint) -> Result<(), AgentError> {
        let bytes = native_compaction::encode(row)?;
        self.with_session(row.boundary.session_id, Access::Write, |tx, _| {
            native_compaction::save_on(tx, row, &bytes)
        })
    }

    fn discard_native_checkpoint(&self, session_id: Uuid, id: Uuid) -> Result<(), AgentError> {
        self.with_session(session_id, Access::Write, |tx, _| {
            native_compaction::discard_on(tx, session_id, id)
        })
    }
}
