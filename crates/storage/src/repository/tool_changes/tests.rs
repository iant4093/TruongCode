use super::*;
use crate::history::redo::Recovery;
use crate::repository::NewSession;
use opencode_core::SnapshotRecord;
use serde_json::json;

const ROOT: &str = "/work";
const DIFF: &str =
    "--- a/hello.txt\n+++ b/hello.txt\n@@ -1 +1 @@\n-previous version\n+replacement\n";

fn new_chat(repo: &SqliteRepository) -> SessionRecord {
    repo.create_session(&NewSession::new(ROOT, "test")).unwrap()
}

fn call(repo: &SqliteRepository, id: Uuid, name: &str, subject: &str) -> (Message, Message) {
    let assistant = Message::new(
        id,
        Role::Assistant,
        vec![
            MessagePart::text("working"),
            MessagePart::tool_call("again", name, json!({"path":"hello.txt"})),
        ],
        2,
    );
    let result = Message::new(
        id,
        Role::Tool,
        vec![MessagePart::tool_result("again", name, "ok", false, false)],
        3,
    );
    repo.append_message(&assistant).unwrap();
    if !subject.is_empty() {
        repo.insert_snapshot(&SnapshotRecord {
            id: Uuid::new_v4(),
            session_id: id,
            message_id: assistant.id,
            files: vec![subject.into()],
            git_tree_oid: "a".repeat(40),
            created_at: 2,
        })
        .unwrap();
    }
    (assistant, result)
}

fn save(repo: &SqliteRepository, session: &SessionRecord, diff: &str) -> (Message, Message) {
    let (a, r) = call(repo, session.id, "write", "hello.txt");
    permitted(repo, session)
        .save_tool_message(&a, &r, &[(0, diff)])
        .unwrap();
    (a, r)
}

fn displayed(repo: &SqliteRepository, id: Uuid) -> Vec<SavedToolChange> {
    let owner = repo.get_session(id).unwrap().unwrap();
    repo.saved_tool_changes(&owner, &repo.load_messages(id).unwrap(), (3, 4))
        .unwrap()
}

fn size(repo: &SqliteRepository) -> i64 {
    repo.lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM tool_changes", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn reopening_keeps_only_exact_adjacent_visible_edits_even_when_ids_repeat() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.db");
    let repo = SqliteRepository::open(&file).unwrap();
    let session = new_chat(&repo);
    let (a, r) = save(&repo, &session, DIFF);
    let patch = DIFF.replace("replacement", "second");
    let (a2, r2) = save(&repo, &session, &patch);
    let id = session.id;
    drop(repo);
    let repo = SqliteRepository::open(&file).unwrap();
    let rows = repo.load_messages(id).unwrap();
    assert_eq!(rows, [a.clone(), r.clone(), a2.clone(), r2.clone()]);
    let owner = repo.get_session(id).unwrap().unwrap();
    let changes = repo.saved_tool_changes(&owner, &rows, (3, 4)).unwrap();
    assert_eq!(changes.len(), 2);
    assert!(repo
        .saved_tool_changes(&owner, &rows, (3, 5))
        .unwrap()
        .is_empty());
    for (call, result, body) in [(&a, &r, DIFF), (&a2, &r2, patch.as_str())] {
        let hit = changes
            .iter()
            .find(|item| item.message_id == call.id)
            .unwrap();
        assert_eq!(hit.call_id, "again");
        assert_eq!(hit.name, "write");
        assert_eq!(hit.result_id, result.id);
        assert_eq!(hit.paths, ["hello.txt"]);
        assert_eq!(hit.diff, body);
    }
    assert_eq!(
        repo.saved_tool_changes(&owner, &rows[1..], (3, 4))
            .unwrap()
            .len(),
        1
    );
    assert!(repo
        .saved_tool_changes(&owner, &rows[1..3], (3, 4))
        .unwrap()
        .is_empty());
    assert!(repo
        .saved_tool_changes(&owner, &[a, r2], (3, 4))
        .unwrap()
        .is_empty());
    let mut changed = a2.clone();
    changed.parts[1] = MessagePart::tool_call("again", "write", json!({"path":"other"}));
    assert!(repo
        .saved_tool_changes(&owner, &[changed, rows[3].clone()], (3, 4))
        .unwrap()
        .is_empty());
    let fork = repo.fork_session_copy(&owner, "copy", None, false).unwrap();
    assert!(displayed(&repo, fork.session.id).is_empty());
    assert_eq!(size(&repo), 2);
    repo.save_message(&r).unwrap();
    assert_eq!(size(&repo), 1);
    repo.save_message(&a2).unwrap();
    assert_eq!(size(&repo), 0);
}

#[test]
fn no_automatic_preview_from_unconfirmed_changed_or_ambiguous_results() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let session = new_chat(&repo);
    let id = session.id;
    let store = permitted(&repo, &session);
    for case in [
        "no snapshot",
        "wrong path",
        "not native",
        "duplicate",
        "failed",
        "partial",
        "out of order",
        "replaced",
        "redacted path",
        "too large",
        "wrong index",
    ] {
        let name = if case == "not native" {
            "network"
        } else {
            "apply_patch"
        };
        let subject = match case {
            "no snapshot" => "",
            "wrong path" => "else.txt",
            _ => "hello.txt",
        };
        let (mut a, mut r) = call(&repo, id, name, subject);
        let mut body = DIFF.to_string();
        let mut ordinal = 0;
        match case {
            "duplicate" => r.parts.push(r.parts[0].clone()),
            "failed" | "partial" => {
                r.parts[0] = MessagePart::tool_result(
                    "again",
                    name,
                    "done",
                    case == "failed",
                    case == "partial",
                )
            }
            "out of order" => {
                repo.append_message(&Message::text(id, Role::System, "interrupted", 2))
                    .unwrap();
            }
            "replaced" => a.parts[1] = MessagePart::tool_call("again", name, json!({"other":true})),
            "redacted path" => body = DIFF.replace("hello.txt", "***"),
            "too large" => body = DIFF.replace("replacement", &"x".repeat(1024 * 1024)),
            "wrong index" => ordinal = 2,
            _ => {}
        }
        store
            .save_tool_message(&a, &r, &[(ordinal, &body)])
            .unwrap();
        assert_eq!(repo.load_messages(id).unwrap().last(), Some(&r));
        assert_eq!(size(&repo), 0, "{case}");
    }
    let (a, r) = call(&repo, id, "write", "hello.txt");
    store.save_message(&r).unwrap();
    assert_eq!(size(&repo), 0);
    assert_eq!(a.session_id, r.session_id);
}

#[test]
fn cache_failure_rolls_back_only_optional_changes_across_an_exact_undo_and_redo() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let owner = new_chat(&repo);
    let id = owner.id;
    repo.lock().unwrap().execute_batch("CREATE TRIGGER fail_preview BEFORE INSERT ON tool_changes BEGIN SELECT RAISE(ABORT,'busy'); END;").unwrap();
    let (_, previous) = save(&repo, &owner, DIFF);
    assert_eq!(size(&repo), 0);
    assert_eq!(repo.load_messages(id).unwrap().last(), Some(&previous));
    repo.lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_preview;")
        .unwrap();
    let user = Message::text(id, Role::User, "change it", 4);
    repo.append_message(&user).unwrap();
    save(&repo, &owner, DIFF);
    let owner = repo.get_session(id).unwrap().unwrap();
    assert_eq!(displayed(&repo, id).len(), 1);
    let review = repo.review_rewind(&owner, user.id).unwrap();
    let recovery = {
        let mut db = repo.lock().unwrap();
        let tx = db.transaction().unwrap();
        let (_, recovery) = Recovery::stage(&tx, &review).unwrap();
        tx.commit().unwrap();
        recovery
    };
    assert_eq!(size(&repo), 0);
    {
        let mut db = repo.lock().unwrap();
        let tx = db.transaction().unwrap();
        recovery.restore(&tx).unwrap();
        tx.commit().unwrap();
    }
    assert_eq!(displayed(&repo, id)[0].diff, DIFF);
    repo.delete_session(id).unwrap();
    assert_eq!(size(&repo), 0);
}

#[test]
fn stale_scope_archive_move_and_tampering_are_fail_closed() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let owner = new_chat(&repo);
    let id = owner.id;
    save(&repo, &owner, DIFF);
    let mut stale = repo.get_session(id).unwrap().unwrap();
    stale.created_at -= 1;
    assert!(repo
        .saved_tool_changes(&stale, &repo.load_messages(id).unwrap(), (3, 4))
        .unwrap()
        .is_empty());
    repo.set_session_archived(id, true).unwrap();
    assert!(displayed(&repo, id).is_empty());
    repo.set_session_archived(id, false).unwrap();
    assert_eq!(displayed(&repo, id).len(), 1);
    repo.lock()
        .unwrap()
        .execute(
            "UPDATE tool_changes SET body=replace(body,'replacement','changedtext')",
            [],
        )
        .unwrap();
    assert!(displayed(&repo, id).is_empty());
    repo.lock()
        .unwrap()
        .execute("UPDATE sessions SET workspace_path='/other'", [])
        .unwrap();
    assert_eq!(size(&repo), 0);
    let (a, r) = call(&repo, id, "edit", "hello.txt");
    assert!(repo
        .runner_store(&owner, ROOT)
        .save_tool_message(&a, &r, &[(0, DIFF)])
        .is_err());
    assert_ne!(repo.load_messages(id).unwrap().last(), Some(&r));
}

#[test]
fn opening_history_reclaims_only_expired_tool_outputs_and_previews() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("history.db");
    let repo = SqliteRepository::open(&path).unwrap();
    let old = new_chat(&repo);
    let current = new_chat(&repo);
    let (a, _) = save(&repo, &old, DIFF);
    let (b, _) = save(&repo, &current, DIFF);
    let expired = repo
        .cache_output(ROOT, old.id, a.id, "expired")
        .unwrap()
        .unwrap();
    let kept = repo
        .cache_output(ROOT, current.id, b.id, "current")
        .unwrap()
        .unwrap();
    assert_eq!(size(&repo), 2);
    {
        let db = repo.lock().unwrap();
        assert_eq!(
            db.execute(
                "UPDATE tool_changes SET created_at=0 WHERE owner=?1",
                [old.id.to_string()]
            )
            .unwrap(),
            1
        );
        assert_eq!(
            db.execute(
                "UPDATE tool_output_cache SET created_at=0 WHERE id=?1",
                [expired.to_string()]
            )
            .unwrap(),
            1
        );
    }
    let before = repo.load_messages(old.id).unwrap();
    drop(repo);
    let reopened = SqliteRepository::open(path).unwrap();
    assert_eq!(size(&reopened), 1);
    assert_eq!(displayed(&reopened, current.id).len(), 1);
    assert_eq!(
        reopened
            .cached_output(ROOT, current.id, kept)
            .unwrap()
            .as_deref(),
        Some("current")
    );
    let rows: i64 = reopened
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM tool_output_cache", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(rows, 1);
    assert_eq!(reopened.load_messages(old.id).unwrap(), before);
}

#[test]
fn old_or_over_budget_patches_expire_without_deleting_chat_content() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let owner = new_chat(&repo);
    for _ in 0..=MAX_CHANGES {
        save(&repo, &owner, DIFF);
    }
    assert_eq!(size(&repo), MAX_CHANGES as i64);
    let other = new_chat(&repo);
    let body = DIFF.replace("replacement", &"z".repeat(970_000));
    for _ in 0..10 {
        save(&repo, &other, &body);
    }
    assert_eq!(displayed(&repo, other.id).len(), 8);
    assert_eq!(displayed(&repo, owner.id).len(), MAX_CHANGES);
    repo.lock()
        .unwrap()
        .execute(
            "UPDATE tool_changes SET created_at=?1",
            [now_millis() - TTL],
        )
        .unwrap();
    assert!(displayed(&repo, other.id).is_empty());
    save(&repo, &owner, DIFF);
    assert_eq!(size(&repo), 1);
    assert_eq!(repo.load_messages(other.id).unwrap().len(), 20);
}

fn permitted(
    repo: &SqliteRepository,
    session: &SessionRecord,
) -> std::sync::Arc<dyn opencode_core::agent::MessageStore> {
    repo.runner_store_with_changes(session, ROOT, (3, 4), || Some(Box::new(|_, _| true)))
}

#[test]
fn absent_or_denied_guard_never_caches_and_runs_outside_the_database_lock() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let owner = new_chat(&repo);
    let outer = repo.clone();
    let id = owner.id;
    for store in [
        repo.runner_store(&owner, ROOT),
        repo.runner_store_with_changes(&owner, ROOT, (3, 4), || None),
        repo.runner_store_with_changes(&owner, ROOT, (3, 4), move || {
            assert!(outer.get_session(id).unwrap().is_some());
            Some(Box::new(|subjects, body| {
                assert_eq!(subjects, ["hello.txt"]);
                assert_eq!(body, DIFF);
                false
            }))
        }),
    ] {
        let (a, r) = call(&repo, id, "edit", "hello.txt");
        store.save_tool_message(&a, &r, &[(0, DIFF)]).unwrap();
        assert_eq!(size(&repo), 0);
        assert_eq!(repo.load_messages(id).unwrap().last(), Some(&r));
    }
}

#[test]
fn delayed_review_checks_the_drawn_pair_and_reloads_only_surviving_proofs() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let session = new_chat(&repo);
    let (a, r) = save(&repo, &session, DIFF);
    let second = DIFF.replace("replacement", "newer");
    let (b, t) = save(&repo, &session, &second);
    let owner = repo.get_session(session.id).unwrap().unwrap();
    let first = SavedChangeKey::visible(&[a.clone(), r.clone()]);
    let get = |keys: &[SavedChangeKey]| repo.saved_changes_for_keys(&owner, keys, (3, 4)).unwrap();
    assert_eq!(first.len(), 1);
    let changes = get(&first);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].diff, DIFF);
    assert!(first[0].matches(&changes[0]));
    assert!(repo
        .saved_changes_for_keys(&owner, &first, (4, 3))
        .unwrap()
        .is_empty());
    assert!(get(&[first[0].clone(), first[0].clone()]).is_empty());
    assert!(get(&SavedChangeKey::visible(&[a.clone(), t.clone()])).is_empty());
    let mut wrong = r.clone();
    wrong.parts[0] = MessagePart::tool_result("again", "write", "different", false, false);
    assert!(get(&SavedChangeKey::visible(&[a.clone(), wrong])).is_empty());
    let second_key = SavedChangeKey::visible(&[b, t]);
    assert_eq!(get(&second_key)[0].diff, second);
    assert!(!first[0].matches(&get(&second_key)[0]));
    assert!(SavedChangeKey::visible(&[r]).is_empty());
    repo.lock()
        .unwrap()
        .execute("UPDATE tool_changes SET created_at=0", [])
        .unwrap();
    assert!(get(&first).is_empty());
    assert!(get(&second_key).is_empty());
}
