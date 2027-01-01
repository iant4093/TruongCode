//! Reserve a running slot without displacing a finished job until the
//! replacement actually starts. Shutdown and publication use the same lock.
use super::{
    remove_entry_logs, BackgroundShells, KillReason, ShellEntry, ShellRegistryError,
    MAX_SHELLS_PER_SESSION,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Weak,
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Default)]
pub(super) struct Registry {
    pub(super) entries: HashMap<Uuid, Vec<Arc<ShellEntry>>>,
    starting: Vec<Weak<Pending>>,
    closing: Vec<Weak<Scope>>,
}

#[derive(Debug)]
pub(super) enum Scope {
    All,
    Sessions(HashSet<Uuid>),
    Workspace(PathBuf),
}

impl Scope {
    fn contains(&self, session: Uuid, workspace: &Path) -> bool {
        match self {
            Self::All => true,
            Self::Sessions(ids) => ids.contains(&session),
            Self::Workspace(root) => root == workspace,
        }
    }
}

#[derive(Debug)]
pub(super) struct Pending {
    session: Uuid,
    root: PathBuf,
    withdrawn: AtomicBool,
    finished: CancellationToken,
}

/// A capacity reservation scoped to one registry, session and workspace.
/// Keep it through startup, including cleanup of an unregistered child.
/// Dropping the handle abandons a launch without changing any stored job.
#[must_use]
pub struct ShellStart<'a> {
    owner: &'a BackgroundShells,
    claim: Arc<Pending>,
}

impl Drop for ShellStart<'_> {
    fn drop(&mut self) {
        self.claim.finished.cancel();
    }
}

impl ShellStart<'_> {
    /// Recheck immediately before spawning. Registration repeats this
    /// check under the same lock as session and workspace shutdown.
    pub fn is_cancelled(&self) -> bool {
        self.claim.withdrawn.load(Ordering::Acquire)
    }

    /// Transfer the slot exactly once. On rejection the caller still
    /// owns the process and is responsible for killing and reaping it.
    pub fn register(&self, entry: Arc<ShellEntry>) -> Result<(), ShellRegistryError> {
        self.owner.install(entry, Some(&self.claim))
    }
}

fn full() -> ShellRegistryError {
    ShellRegistryError::TooManyRunning {
        limit: MAX_SHELLS_PER_SESSION,
    }
}

impl Registry {
    pub(super) fn check_capacity(&mut self, id: Uuid) -> Result<(), ShellRegistryError> {
        self.starting.retain(|slot| slot.strong_count() > 0);
        let starting = self
            .starting
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|slot| slot.session == id)
            .count();
        let running = self
            .entries
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|entry| entry.status().is_running())
            .count();
        if starting + running >= MAX_SHELLS_PER_SESSION {
            return Err(full());
        }
        Ok(())
    }

    pub(super) fn make_room(
        &mut self,
        id: Uuid,
    ) -> Result<Option<Arc<ShellEntry>>, ShellRegistryError> {
        let entries = self.entries.entry(id).or_default();
        if entries.len() < MAX_SHELLS_PER_SESSION {
            return Ok(None);
        }
        let index = entries
            .iter()
            .position(|entry| entry.status().is_finished())
            .ok_or_else(full)?;
        Ok(Some(entries.remove(index)))
    }

    pub(super) fn admit(
        &mut self,
        id: Uuid,
        workspace: &Path,
        claim: Option<&Arc<Pending>>,
    ) -> Result<(), ShellRegistryError> {
        self.closing.retain(|s| s.strong_count() > 0);
        if self
            .closing
            .iter()
            .filter_map(Weak::upgrade)
            .any(|s| s.contains(id, workspace))
        {
            return Err(ShellRegistryError::LaunchClosed);
        }
        let Some(claim) = claim else {
            return self.check_capacity(id);
        };
        if claim.session != id || claim.root != workspace || claim.withdrawn.load(Ordering::Acquire)
        {
            return Err(ShellRegistryError::LaunchClosed);
        }
        let key = Arc::downgrade(claim);
        let index = self
            .starting
            .iter()
            .position(|slot| Weak::ptr_eq(slot, &key))
            .ok_or(ShellRegistryError::LaunchClosed)?;
        self.starting.swap_remove(index);
        Ok(())
    }

    pub(super) fn withdraw(&self, scope: &Scope) -> Vec<CancellationToken> {
        self.starting
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|slot| scope.contains(slot.session, &slot.root))
            .map(|slot| {
                slot.withdrawn.store(true, Ordering::Release);
                slot.finished.clone()
            })
            .collect()
    }
}

impl BackgroundShells {
    /// Reserve one running slot before preparing a background process.
    /// No command, log, completion or job is visible until registration.
    pub fn reserve_start(
        &self,
        session: Uuid,
        workspace: &Path,
    ) -> Result<ShellStart<'_>, ShellRegistryError> {
        let mut registry = self.lock();
        registry.admit(session, workspace, None)?;
        let claim = Arc::new(Pending {
            session,
            root: workspace.to_owned(),
            withdrawn: AtomicBool::new(false),
            finished: CancellationToken::new(),
        });
        registry.starting.push(Arc::downgrade(&claim));
        Ok(ShellStart { owner: self, claim })
    }

    pub(super) async fn shutdown(&self, scope: Scope, grace: Duration) -> usize {
        // The weak closing marker also expires if a shutdown future is
        // cancelled. Never forget a new running job while draining an old one.
        let scope = Arc::new(scope);
        let (entries, starts) = {
            let mut registry = self.lock();
            registry.closing.retain(|s| s.strong_count() > 0);
            registry.closing.push(Arc::downgrade(&scope));
            let starts = registry.withdraw(&scope);
            let entries = registry
                .entries
                .values()
                .flatten()
                .filter(|entry| scope.contains(entry.session_id(), entry.workspace_root()))
                .cloned()
                .collect::<Vec<_>>();
            (entries, starts)
        };
        let running = entries
            .iter()
            .filter(|entry| entry.status().is_running())
            .collect::<Vec<_>>();
        for entry in &running {
            entry.request_kill(KillReason::Killed);
        }
        let _ = tokio::time::timeout(grace, async {
            for entry in &running {
                entry.wait_for_completion().await;
            }
            for start in starts {
                start.cancelled().await;
            }
        })
        .await;
        self.lock().entries.retain(|_, jobs| {
            jobs.retain(|entry| !scope.contains(entry.session_id(), entry.workspace_root()));
            !jobs.is_empty()
        });
        remove_entry_logs(&entries);
        running.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::background_shells::{ShellCompletion, ShellStatus};

    fn entry(id: Uuid, root: &Path) -> Arc<ShellEntry> {
        Arc::new(ShellEntry::new(id, root, "test", None))
    }

    fn finish(job: &ShellEntry) {
        job.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: job.started_at() + 1,
        });
    }

    #[test]
    fn a_reserved_slot_cannot_be_taken_by_a_handoff_or_reused() {
        let registry = BackgroundShells::new();
        let root = Path::new("/workspace");
        let id = Uuid::new_v4();
        let mut slots = (0..MAX_SHELLS_PER_SESSION)
            .map(|_| registry.reserve_start(id, root).unwrap())
            .collect::<Vec<_>>();
        assert!(registry.is_empty(id));
        assert!(registry.running_notification_ids().is_empty());
        assert_eq!(registry.ensure_capacity(id), Err(full()));
        let job = entry(id, root);
        let mut notices = registry.subscribe_completions();
        assert_eq!(registry.register(job.clone()), Err(full()));
        finish(&job);
        assert!(
            notices.try_recv().is_err(),
            "a rejected handoff cannot emit"
        );
        let start = slots.pop().unwrap();
        assert_eq!(
            start.register(entry(id, Path::new("/other"))),
            Err(ShellRegistryError::LaunchClosed)
        );
        assert_eq!(
            start.register(entry(Uuid::new_v4(), root)),
            Err(ShellRegistryError::LaunchClosed)
        );
        start.register(entry(id, root)).unwrap();
        assert_eq!(
            start.register(entry(id, root)),
            Err(ShellRegistryError::LaunchClosed)
        );
        assert!(registry.reserve_start(id, root).is_err());
        assert!(registry.reserve_start(Uuid::new_v4(), root).is_ok());
        drop(slots.pop());
        registry.register(entry(id, root)).unwrap();
        for slot in slots {
            slot.register(entry(id, root)).unwrap();
        }
        assert_eq!(registry.len(id), MAX_SHELLS_PER_SESSION);
        assert_eq!(registry.register(entry(id, root)), Err(full()));
    }

    #[test]
    fn simultaneous_starts_get_one_winner_for_the_last_slot() {
        let owner = BackgroundShells::new();
        let id = Uuid::new_v4();
        let root = Path::new("/workspace");
        for _ in 1..MAX_SHELLS_PER_SESSION {
            owner.register(entry(id, root)).unwrap();
        }
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            let attempts = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        let slot = owner.reserve_start(id, root);
                        barrier.wait();
                        match slot {
                            Ok(slot) => {
                                slot.register(entry(id, root)).unwrap();
                                1
                            }
                            Err(error) => {
                                assert_eq!(error, full());
                                0
                            }
                        }
                    })
                })
                .collect::<Vec<_>>();
            assert_eq!(
                attempts
                    .into_iter()
                    .map(|thread| thread.join().unwrap())
                    .sum::<usize>(),
                1
            );
        });
        assert_eq!(owner.len(id), MAX_SHELLS_PER_SESSION);
    }

    #[tokio::test(start_paused = true)]
    async fn closing_a_session_drains_startup_and_refuses_late_handoffs() {
        let owner = BackgroundShells::new();
        let id = Uuid::new_v4();
        let root = Path::new("/workspace");
        let start = owner.reserve_start(id, root).unwrap();
        let old = entry(id, root);
        owner.register(old.clone()).unwrap();
        let closing = owner.shutdown_session(id, Duration::from_secs(10));
        tokio::pin!(closing);
        assert!(futures::poll!(&mut closing).is_pending());
        assert!(start.is_cancelled());
        assert_eq!(old.kill_reason(), Some(KillReason::Killed));
        assert!(matches!(
            owner.reserve_start(id, root),
            Err(ShellRegistryError::LaunchClosed)
        ));
        assert_eq!(
            start.register(entry(id, root)),
            Err(ShellRegistryError::LaunchClosed)
        );
        assert_eq!(
            owner.register(entry(id, root)),
            Err(ShellRegistryError::LaunchClosed)
        );
        let other = Uuid::new_v4();
        owner.register(entry(other, root)).unwrap();
        finish(&old);
        assert!(
            futures::poll!(&mut closing).is_pending(),
            "unregistered child still draining"
        );
        drop(start);
        assert_eq!(closing.await, 1);
        assert!(owner.is_empty(id));
        assert_eq!(owner.len(other), 1);
        owner
            .reserve_start(id, root)
            .unwrap()
            .register(entry(id, root))
            .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn stale_starts_never_reopen_after_shutdown_is_dropped_or_times_out() {
        let owner = BackgroundShells::new();
        let root = Path::new("/workspace");
        let elsewhere = Path::new("/elsewhere");
        let id = Uuid::new_v4();
        let slot = owner.reserve_start(id, root).unwrap();
        let independent = owner.reserve_start(id, elsewhere).unwrap();
        {
            let shutdown = owner.shutdown_workspace(root, Duration::from_secs(10));
            tokio::pin!(shutdown);
            assert!(futures::poll!(&mut shutdown).is_pending());
            assert!(!independent.is_cancelled());
            assert!(slot.is_cancelled());
        }
        assert_eq!(
            slot.register(entry(id, root)),
            Err(ShellRegistryError::LaunchClosed)
        );
        let resumed = owner.reserve_start(id, root).unwrap();
        assert_eq!(owner.shutdown_all(Duration::from_millis(1)).await, 0);
        assert!(independent.is_cancelled() && resumed.is_cancelled());
        assert_eq!(
            resumed.register(entry(id, root)),
            Err(ShellRegistryError::LaunchClosed)
        );
        assert_eq!(
            independent.register(entry(id, elsewhere)),
            Err(ShellRegistryError::LaunchClosed)
        );
        owner.register(entry(id, root)).unwrap();
        assert_eq!(owner.len(id), 1);
    }
}
