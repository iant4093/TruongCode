use opencode_core::background_shells::{
    BackgroundShells, KillReason, ShellCompletion, ShellEntry, ShellRegistryError, ShellStatus,
};
use std::sync::Arc;
use uuid::Uuid;

#[test]
fn workdir_claims_are_atomic_scoped_and_independent_of_shell_history() {
    let temp = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let checkout = temp.join("app");
    let nested = checkout.join("src");
    let sibling = temp.join("app-other");
    let registry = BackgroundShells::new();
    let pending = registry.claim_workdir(&nested).unwrap();
    assert!(registry.reserve_worktree_removal(&checkout).is_none());
    let sibling_claim = registry.claim_workdir(&sibling).unwrap();
    drop(pending);
    let reservation = registry.reserve_worktree_removal(&checkout).unwrap();
    assert!(registry.reserve_worktree_removal(&nested).is_none());
    assert!(registry.reserve_worktree_removal(temp.as_path()).is_none());
    assert!(registry.claim_workdir(&checkout).is_none());
    assert!(registry.claim_workdir(&nested).is_none());
    assert!(registry.claim_workdir(&sibling).is_some());
    let session = Uuid::new_v4();
    let entry =
        Arc::new(ShellEntry::new(session, temp.as_path(), "hidden", None).with_workdir(&nested));
    assert_eq!(
        registry.register(entry.clone()),
        Err(ShellRegistryError::WorktreeBusy)
    );
    assert!(registry.is_empty(session));
    drop(reservation);
    registry.register(entry.clone()).unwrap();
    assert_eq!(entry.workspace_root(), temp.as_path());
    assert!(registry.find(session, temp.as_path(), entry.id()).is_some());
    assert!(registry.find(session, &nested, entry.id()).is_none());
    assert!(registry.reserve_worktree_removal(&checkout).is_none());
    assert_eq!(entry.kill_reason(), None);
    entry.request_kill(KillReason::Killed);
    assert!(registry.reserve_worktree_removal(&checkout).is_none());
    entry.finish(ShellCompletion {
        status: ShellStatus::Exited,
        exit_code: Some(0),
        signal: None,
        completed_at: entry.started_at() + 1,
    });
    assert!(registry.reserve_worktree_removal(&checkout).is_some());
    assert_eq!(registry.len(session), 1);
    assert!(!entry.notice_claimed());
    assert!(registry.reserve_worktree_removal(&sibling).is_none());
    drop(sibling_claim);
    assert!(registry.reserve_worktree_removal(&sibling).is_some());
}
