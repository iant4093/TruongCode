use super::*;
use std::{collections::BTreeMap, fs};

fn files(env: &CliEnv) -> BTreeMap<std::ffi::OsString, Vec<u8>> {
    let root = env.db_path();
    fs::read_dir(root.parent().unwrap())
        .unwrap()
        .map(|item| {
            let entry = item.unwrap();
            (entry.file_name(), fs::read(entry.path()).unwrap())
        })
        .collect()
}

fn no_log(env: &CliEnv) {
    assert!(!env.state_home.join("opencode-rs/debug.log").exists());
}

async fn rejected(env: &CliEnv) {
    let before = files(env);
    for args in [&["doctor", "--json"][..], &["doctor"]] {
        let result = env.run(args, &[]).await;
        let text = stdout_of(&result);
        assert_eq!(result.status.code(), Some(1), "{text}");
        assert!(result.stderr.is_empty(), "{result:?}");
        assert!(!text.contains("do-not-report"), "{text}");
        assert!(text.contains("Could not verify local history"), "{text}");
        if args.len() == 2 {
            let report: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(report["ok"], false);
            assert_eq!(report["counts"]["sessions"], Value::Null);
            assert_eq!(report["counts"]["snapshots"], Value::Null);
            assert!(report["checks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|check| check["level"] == "error" && check["name"] == "database"));
        }
        assert_eq!(files(env), before);
        no_log(env);
    }
}

#[tokio::test]
async fn doctor_missing_history_is_healthy_and_only_explicit_logging_creates_a_file() {
    let env = CliEnv::new();
    let report = env.run_json(&["doctor", "--json"], &[]).await;
    assert_eq!(report["ok"], true);
    assert_eq!(report["paths"]["database_exists"], false);
    assert_eq!(report["counts"]["sessions"], 0);
    assert_eq!(report["counts"]["snapshots"], 0);
    assert!(!env.db_path().parent().unwrap().exists());
    no_log(&env);
    let explicit = env
        .run_json(&["--log-level", "info", "doctor", "--json"], &[])
        .await;
    assert_eq!(explicit, report);
    assert!(env.state_home.join("opencode-rs/debug.log").is_file());
    assert!(!env.db_path().parent().unwrap().exists());
}

#[tokio::test]
async fn doctor_reads_live_and_closed_history_without_new_sidecars_or_session_details() {
    let env = CliEnv::new();
    let repo = env.open_repository();
    let one = env.seed_session("do-not-report first", TEST_MODEL);
    let two = env.seed_session_in("do-not-report second", TEST_MODEL, "/other/workspace");
    for owner in [one.id, two.id, one.id] {
        repo.insert_snapshot(&SnapshotRecord {
            id: Uuid::new_v4(),
            session_id: owner,
            message_id: Uuid::new_v4(),
            git_tree_oid: "a".repeat(40),
            files: vec!["do-not-report.txt".into()],
            created_at: 42,
        })
        .unwrap();
    }
    assert!(env.db_path().with_file_name("opencode.db-wal").is_file());
    let active = env.run_json(&["doctor", "--json"], &[]).await;
    assert_eq!(active["counts"]["sessions"], 2);
    assert_eq!(active["counts"]["snapshots"], 3);
    assert!(!active.to_string().contains("do-not-report"));
    drop(repo);
    let before = files(&env);
    assert!(!env.db_path().with_file_name("opencode.db-wal").exists());
    let closed = env.run_json(&["doctor", "--json"], &[]).await;
    assert_eq!(active, closed);
    assert_eq!(files(&env), before);
    no_log(&env);
}

#[tokio::test]
async fn doctor_preserves_unrelated_linked_invalid_and_detached_profiles_without_printing_stored_values(
) {
    for case in [
        "unrelated",
        "linked",
        "invalid-session",
        "invalid-snapshot",
        "missing-shm",
        "detached",
    ] {
        let env = CliEnv::new();
        let path = env.db_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        match case {
            "unrelated" => rusqlite::Connection::open(path)
                .unwrap()
                .execute_batch(
                    "CREATE TABLE unrelated(v TEXT);INSERT INTO unrelated VALUES ('do-not-report')",
                )
                .unwrap(),
            "linked" => {
                drop(env.open_repository());
                fs::hard_link(path, env.root.path().join("original.db")).unwrap();
            }
            "invalid-session" => {
                env.seed_session("do-not-report", TEST_MODEL);
                rusqlite::Connection::open(path).unwrap().execute_batch("PRAGMA ignore_check_constraints=ON;UPDATE sessions SET mode='do-not-report'").unwrap();
            }
            "invalid-snapshot" => {
                let owner = env.seed_session("do-not-report", TEST_MODEL);
                rusqlite::Connection::open(path).unwrap().execute("INSERT INTO snapshots (id,session_id,message_id,git_tree_oid,files_json,created_at) VALUES (?1,?2,?3,'opaque','do-not-report',0)", [Uuid::new_v4().to_string(),owner.id.to_string(),Uuid::new_v4().to_string()]).unwrap();
            }
            "missing-shm" | "detached" => {
                if case == "missing-shm" {
                    drop(env.open_repository());
                }
                fs::write(path.with_file_name("opencode.db-wal"), b"do-not-report").unwrap();
            }
            _ => unreachable!(),
        }
        rejected(&env).await;
    }
}

#[tokio::test]
async fn doctor_reports_the_broken_layer_and_agent_notice_counts_without_reprinting_values() {
    let env = CliEnv::new();
    env.write_workspace_file("opencode.toml", "[permissions]\nedit = \"do-not-report\"\n");
    env.write_workspace_file(
        ".opencode/agents/local.md",
        "---\nmode: do-not-report\n---\nbody\n",
    );
    for args in [&["doctor", "--json"][..], &["doctor"]] {
        let result = env.run(args, &[]).await;
        let text = stdout_of(&result);
        assert_eq!(result.status.code(), Some(1), "{text}");
        assert!(
            text.contains("project opencode.toml") && text.contains("1 loader notice"),
            "{text}"
        );
        assert!(
            !text.contains("do-not-report") && result.stderr.is_empty(),
            "{result:?}"
        );
        no_log(&env);
        assert!(!env.db_path().exists());
    }
}
