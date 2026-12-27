use super::*;
use std::{collections::BTreeMap, ffi::OsString, fs};

fn history(env: &CliEnv) -> Option<BTreeMap<OsString, Vec<u8>>> {
    let file = env.db_path();
    let root = file.parent().unwrap();
    root.exists().then(|| {
        fs::read_dir(root)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name(), fs::read(entry.path()).unwrap())
            })
            .collect()
    })
}

async fn rejected(env: &CliEnv, session: Uuid, foreign: bool) {
    let id = session.to_string();
    let before = history(env);
    for args in [
        &["review", "--json"][..],
        &["review", &id, "--json"],
        &["artifact", "list", "--session", &id, "--json"],
        &["artifact", "show", "something", "--session", &id],
    ] {
        let output = env.run(args, &[]).await;
        let err = stderr_of(&output);
        assert_eq!(output.status.code(), Some(1), "{args:?} {output:?}");
        assert!(output.stdout.is_empty() && !err.is_empty(), "{args:?}");
        assert!(!err.contains("never-display"), "{args:?} {err}");
        if foreign && args[0] == "review" && args[1] == id {
            assert!(err.contains("belongs to a different workspace"), "{err}");
        }
        assert_eq!(history(env), before, "{args:?}");
        assert!(!env.state_home.join("opencode-rs").exists(), "{args:?}");
    }
}

#[tokio::test]
async fn review_and_artifacts_leave_missing_foreign_linked_and_detached_storage_untouched() {
    for case in [
        "missing",
        "detached",
        "unrelated",
        "linked",
        "another workspace",
        "invalid",
    ] {
        let env = CliEnv::new();
        let path = env.db_path();
        if case != "missing" {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        let mut session = Uuid::new_v4();
        match case {
            "missing" => {}
            "detached" => {
                fs::write(path.with_file_name("opencode.db-wal"), "never-display").unwrap()
            }
            "unrelated" => rusqlite::Connection::open(path)
                .unwrap()
                .execute_batch(
                    "CREATE TABLE important(v TEXT);INSERT INTO important VALUES('never-display')",
                )
                .unwrap(),
            "linked" => {
                session = env.seed_session("never-display", TEST_MODEL).id;
                fs::hard_link(path, env.root.path().join("original.db")).unwrap();
            }
            "another workspace" => {
                session = env
                    .seed_session_in(
                        "never-display",
                        TEST_MODEL,
                        "/never-display/secret-workspace",
                    )
                    .id;
            }
            "invalid" => {
                session = env.seed_session("never-display", TEST_MODEL).id;
                rusqlite::Connection::open(path).unwrap().execute_batch("PRAGMA ignore_check_constraints=ON;UPDATE sessions SET mode='never-display'").unwrap();
            }
            _ => unreachable!(),
        }
        rejected(&env, session, case == "another workspace").await;
    }
}

#[tokio::test]
async fn session_review_prefers_local_history_with_snapshots_and_sees_live_wal_without_migrating() {
    let env = CliEnv::new();
    let repo = env.open_repository();
    let local = env.seed_session("local", TEST_MODEL);
    env.write_workspace_file("note.txt", "before\n");
    env.seed_snapshot(local.id, &["note.txt"]).await;
    env.write_workspace_file("note.txt", "after\n");
    let other = env.seed_session_in("other", TEST_MODEL, "/other");
    repo.insert_snapshot(&SnapshotRecord {
        id: Uuid::new_v4(),
        session_id: other.id,
        message_id: Uuid::new_v4(),
        git_tree_oid: "never-display".into(),
        files: vec!["absent.txt".into()],
        created_at: 99,
    })
    .unwrap();
    let empty = env.seed_session("empty", TEST_MODEL);
    assert!(env.db_path().with_file_name("opencode.db-wal").is_file());
    let implicit = env.run_json(&["review", "--json"], &[]).await;
    assert_eq!(implicit["session_id"], local.id.to_string());
    assert_eq!(implicit["files"][0]["path"], "note.txt");
    assert!(!implicit.to_string().contains("never-display"));
    let named = env
        .run_json(&["review", &empty.id.to_string(), "--json"], &[])
        .await;
    assert_eq!(named["session_id"], empty.id.to_string());
    assert_eq!(named["files"], json!([]));
    drop(repo);
    let closed = history(&env);
    assert!(!env.db_path().with_file_name("opencode.db-wal").exists());
    let again = env
        .run_json(&["review", &local.id.to_string(), "--json"], &[])
        .await;
    assert_eq!(again, implicit);
    let list = env
        .run_json(
            &[
                "artifact",
                "list",
                "--session",
                &local.id.to_string(),
                "--json",
            ],
            &[],
        )
        .await;
    assert_eq!(list, json!([]));
    assert_eq!(history(&env), closed);
    assert!(!env.state_home.join("opencode-rs/debug.log").exists());
}
