//! Only a native completed conversation can supply text. Opening a saved
//! copy gives the current document a fresh, expiring follow-up receipt.
//! All actions here are local. None is a send approval.

use super::*;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Key {
    id: Uuid,
    revision: Uuid,
}

impl From<SideThreadKey> for Key {
    fn from(key: SideThreadKey) -> Self {
        Self {
            id: key.id,
            revision: key.revision,
        }
    }
}
impl From<Key> for SideThreadKey {
    fn from(key: Key) -> Self {
        Self {
            id: key.id,
            revision: key.revision,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Summary {
    key: Key,
    count: usize,
    updated_at: i64,
    first_question: Option<String>,
}

#[derive(Serialize)]
struct Exchange {
    question: String,
    answer: String,
}

#[derive(Serialize)]
pub(crate) struct Opened {
    key: Key,
    session_id: Uuid,
    review_id: Uuid,
    exchanges: Vec<Exchange>,
}

impl Conversation {
    fn check_local(&self, ctx: &Checked) -> Check<()> {
        let source = &self.source;
        if source.directory != ctx.directory
            || !source.directory.is_current()
            || source.route != ctx.route
            || source.auth != ctx.auth
            || source.rules != ctx.rules
            || source.rates != ctx.rates
            || (self.slot.owner.turn.is_none() || self.slot.settled.is_some())
                && self.slot.settled.unwrap_or(source.revision) != ctx.revision
        {
            return Err(STALE);
        }
        ctx.guard.check_thread(&source.history)
    }
}

impl AppRuntime {
    /// Reserve the same dialog slot as a paid review. A pending send, a
    /// closing document or a stale follow-up cannot be displaced by a read.
    async fn local_aside<T: Send + 'static>(
        self: &Arc<Self>,
        target: Target,
        request: Uuid,
        thread: Option<ThreadRequest>,
        action: impl FnOnce(&Self, &mut Inner, Slot, &Runtime, Checked) -> Check<T> + Send + 'static,
    ) -> Result<T, String> {
        let window = self.review_window.load(Ordering::Acquire);
        let read = {
            let mut state = self.inner.lock().await;
            if state.aside.is_some()
                || state.goal_review.is_some()
                || matches!(thread, Some(ThreadRequest::New {}))
            {
                return Err(BUSY.into());
            }
            let runtime = state.runtime.clone().ok_or(STALE)?;
            let runner = state.runner.clone().ok_or(STALE)?;
            let session = target.chat.session_id.ok_or(STALE)?;
            let owner = Arc::new(Owner {
                window,
                request,
                nonce: Uuid::new_v4(),
                thread,
                target,
                session,
                runtime: Arc::downgrade(&runtime),
                runner: Arc::downgrade(&runner),
                turn: state.displayed_turn_id(),
            });
            state.aside = Some(Slot {
                owner: owner.clone(),
                phase: Phase::Preparing,
                settled: None,
            });
            if let Err(reason) = self.check_aside(&state, &owner) {
                state.aside = None;
                return Err(reason.into());
            }
            let active = state.running.get(&session).map(|job| job.runtime.clone());
            Read {
                owner,
                runtime,
                runner,
                active,
            }
        };
        let app = self.clone();
        tokio::task::spawn_blocking(move || {
            let checked = read.snapshot(false);
            // Recheck after blocking reads. Keep ownership through the short
            // final SQLite transaction; SQL also checks the live parent and
            // saved revision while holding the writer lock.
            let mut state = app.inner.blocking_lock();
            if !state
                .aside
                .as_ref()
                .is_some_and(|slot| Arc::ptr_eq(&slot.owner, &read.owner))
            {
                return Err(CANCELLED);
            }
            let current = app.check_aside(&state, &read.owner).map(|_| ());
            let slot = state.aside.take().ok_or(CANCELLED)?;
            current?;
            let ctx = checked?;
            let runtime = &read.runtime;
            if !ctx.directory.is_current()
                || read.owner.target.permission(runtime)? != ctx.rules
                || !runtime
                    .repository
                    .chat_window_review_matches(read.owner.session, ctx.revision)
                    .unwrap_or(false)
            {
                return Err(STALE);
            }
            if let Some(job) = state.running.get(&read.owner.session) {
                read.owner.target.permission(&job.runtime)?;
            }
            if read.owner.thread.is_some() {
                let memory = state.aside_history.as_ref().ok_or(STALE)?;
                memory.check_local(&ctx)?;
                if let Some(key) = memory.saved {
                    ctx.guard.load_thread(&runtime.repository, &ctx.row, key)?;
                }
            }
            action(&app, &mut state, slot, runtime, ctx)
        })
        .await
        .map_err(|_| STALE)?
        .map_err(str::to_owned)
    }

    pub(crate) async fn list_aside_threads(
        self: &Arc<Self>,
        target: Target,
    ) -> Result<Vec<Summary>, String> {
        self.local_aside(target, Uuid::new_v4(), None, |_, _, _, runtime, ctx| {
            let rows = ctx.guard.side_threads(&runtime.repository, &ctx.row)?;
            Ok(rows
                .into_iter()
                .map(|row| Summary {
                    key: row.key.into(),
                    updated_at: row.updated_at,
                    count: row.count,
                    first_question: row.first_question.map(|label| label.to_string()),
                })
                .collect())
        })
        .await
    }

    pub(crate) async fn open_aside_thread(
        self: &Arc<Self>,
        request_id: Uuid,
        target: Target,
        key: Key,
    ) -> Result<Opened, String> {
        self.local_aside(
            target,
            request_id,
            None,
            move |app, state, slot, runtime, ctx| {
                if state
                    .aside_history
                    .as_ref()
                    .is_some_and(|memory| memory.owns(state))
                {
                    return Err(BUSY);
                }
                let history = ctx
                    .guard
                    .load_thread(&runtime.repository, &ctx.row, key.into())?;
                let exchanges = history
                    .pairs()
                    .map(|(q, a)| Exchange {
                        question: q.to_owned(),
                        answer: a.to_owned(),
                    })
                    .collect();
                let response = Opened {
                    session_id: slot.owner.session,
                    review_id: slot.owner.nonce,
                    key,
                    exchanges,
                };
                let source = Arc::new(Source {
                    history,
                    directory: ctx.directory,
                    route: ctx.route,
                    auth: ctx.auth,
                    rules: ctx.rules,
                    rates: ctx.rates,
                    revision: ctx.revision,
                });
                app.remember_aside(state, slot, source, Some(key.into()), false);
                Ok(response)
            },
        )
        .await
    }

    pub(crate) async fn save_aside_thread(
        self: &Arc<Self>,
        target: Target,
        source: ThreadRequest,
        previous: Option<Key>,
    ) -> Result<Key, String> {
        self.local_aside(
            target,
            Uuid::new_v4(),
            Some(source),
            move |_, state, _, runtime, ctx| {
                let memory = state.aside_history.as_mut().ok_or(STALE)?;
                if !memory.dirty || memory.saved != previous.map(Into::into) {
                    return Err(STALE);
                }
                let key = ctx.guard.save_thread(
                    &runtime.repository,
                    &ctx.row,
                    memory.saved,
                    &memory.source.history,
                )?;
                memory.saved = Some(key);
                memory.dirty = false;
                Ok(key.into())
            },
        )
        .await
    }

    pub(crate) async fn delete_aside_thread(
        self: &Arc<Self>,
        target: Target,
        key: Key,
    ) -> Result<(), String> {
        self.local_aside(
            target,
            Uuid::new_v4(),
            None,
            move |_, state, _, runtime, ctx| {
                runtime
                    .repository
                    .delete_side_thread(&ctx.row, key.into())
                    .map_err(|_| STALE)?;
                if state
                    .aside_history
                    .as_ref()
                    .is_some_and(|memory| memory.saved == Some(key.into()))
                {
                    state.forget_aside();
                }
                Ok(())
            },
        )
        .await
    }

    pub(crate) async fn aside_handoff(
        self: &Arc<Self>,
        target: Target,
        source: ThreadRequest,
    ) -> Result<String, String> {
        self.local_aside(
            target,
            Uuid::new_v4(),
            Some(source),
            |_, state, _, _, ctx| {
                let memory = state.aside_history.as_ref().ok_or(STALE)?;
                ctx.guard
                    .side_handoff(&memory.source.history)
                    .map(|text| text.to_string())
            },
        )
        .await
    }
}
