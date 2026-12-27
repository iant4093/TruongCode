use super::*;

fn saved(root: &Path, mode: &str) -> (Command, SqliteRepository, uuid::Uuid) {
    let (cmd, old) =
        Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
    let paths =
        ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    (cmd, db, old)
}

#[test]
fn terminal_continue_opens_the_newest_active_root_chat_without_mutating_a_newer_worker_or_archive()
{
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut cmd, db, old) = saved(dir.path(), mode);
        let base = db.get_session(old).unwrap().unwrap();
        let add = |data: NewSession, answer: &str, time: i64| {
            let session = db.create_session(&data).unwrap();
            db.append_message(&Message::text(session.id, Role::Assistant, answer, time))
                .unwrap();
            session.id
        };
        let next = || NewSession::new(&base.workspace_path, "fixture");
        let stamp = base.updated_at + 100;
        let active = add(next().with_title("Write docs"), "ACTIVE_ROOT_ANSWER", stamp);
        let worker = add(
            next().with_title("private worker").with_parent_id(active),
            "WORKER_ANSWER",
            stamp + 1,
        );
        let archive = add(
            next().with_title("private archive"),
            "ARCHIVED_ANSWER",
            stamp + 2,
        );
        db.set_session_archived(archive, true).unwrap();
        let ids = [old, active, worker, archive];
        let before = ids.map(|id| db.load_messages(id).unwrap());
        cmd.arg("--continue");
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.check(
            &mut term,
            &["ACTIVE_ROOT_ANSWER", "fixture"],
            &["WORKER_ANSWER", "ARCHIVED_ANSWER", "RECENT_REPLY"],
        );
        term.shutdown();
        assert_eq!(db.list_sessions().unwrap().len(), 4);
        assert_eq!(ids.map(|id| db.load_messages(id).unwrap()), before);
        assert_eq!(db.session_archives().unwrap().get(&archive), Some(&true));
        assert!(!Pty::primary(&term.bytes).contains("ACTIVE_ROOT_ANSWER"));
    }
}

#[test]
fn terminal_session_fork_opens_a_copy_and_keeps_both_ids_off_the_primary_screen() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut cmd, db, old) = saved(dir.path(), mode);
        let before = db.load_messages(old).unwrap();
        cmd.args(["--session", &old.to_string(), "--fork"]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(
            &mut term,
            &[
                "RECENT_REPLY",
                "Fork created. This chat has its own history.",
            ],
        );
        term.shutdown();
        let sessions = db.list_sessions().unwrap();
        assert_eq!(sessions.len(), 2);
        let child = sessions.iter().find(|s| s.id != old).unwrap();
        assert_eq!(child.title, "private_title (fork)");
        let cloned = db.load_messages(child.id).unwrap();
        assert_eq!(before.len(), cloned.len());
        for (prior, copied) in before.iter().zip(&cloned) {
            assert_eq!(prior.parts, copied.parts);
            assert_eq!(prior.role, copied.role);
            assert_ne!(prior.id, copied.id);
            assert_eq!(copied.session_id, child.id);
        }
        assert_eq!(db.load_messages(old).unwrap(), before);
        let outside = Pty::primary(&term.bytes);
        for value in [
            "Forked session",
            "Fork created",
            "private_title",
            "RECENT_REPLY",
            &old.to_string(),
            &child.id.to_string(),
        ] {
            assert!(!outside.contains(value));
        }
    }
}

#[test]
fn terminal_missing_saved_model_is_explained_privately_but_an_invalid_explicit_model_stops_at_launch(
) {
    for mode in ["tui", "mini"] {
        for explicit in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let (mut cmd, db, old) = saved(dir.path(), mode);
            let missing = "missing-private-model";
            db.update_session_model(old, missing).unwrap();
            let before = db.load_messages(old).unwrap();
            cmd.args(["--session", &old.to_string()]);
            if explicit {
                cmd.args(["--model", missing]);
            }
            let mut term = Pty::attach(cmd, false);
            if explicit {
                wait_for_export_exit(&mut term, 1);
                let text = String::from_utf8_lossy(&term.bytes);
                assert!(!text.contains(ENTER));
                assert!(text.contains("error:") && text.contains(missing), "{text}");
                assert_eq!(db.get_session(old).unwrap().unwrap().model_id, missing);
            } else {
                let mut screen = WorkbenchScreen::new();
                screen.wait(
                    &mut term,
                    &[
                        "RECENT_REPLY",
                        "fixture",
                        "The saved model",
                        "missing-private-model",
                        "no longer available",
                    ],
                );
                term.shutdown();
                assert_eq!(db.get_session(old).unwrap().unwrap().model_id, "fixture");
                assert!(!Pty::primary(&term.bytes).contains(missing));
            }
            assert_eq!(db.list_sessions().unwrap().len(), 1);
            assert_eq!(db.load_messages(old).unwrap(), before);
        }
    }
}

#[test]
fn terminal_ambiguous_provider_does_not_open_or_fork_saved_history() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut cmd, db, id) = saved(dir.path(), mode);
        let path = dir.path().join("models.toml");
        let mut models = fs::read_to_string(&path).unwrap();
        models.push_str(
            r#"[[providers]]
id="anthropic"
kind="anthropic"
base_url="http://127.0.0.1:1/private-route"
api_key_env="PRIVATE_AUTH"
"#,
        );
        fs::write(path, models).unwrap();
        let before = db.list_sessions().unwrap();
        let messages = db.load_messages(id).unwrap();
        cmd.args(["--session", &id.to_string(), "--fork"]);
        let mut term = Pty::attach(cmd, false);
        wait_for_export_exit(&mut term, 1);
        let text = String::from_utf8_lossy(&term.bytes);
        assert!(text.contains("Ambiguous provider ID"), "{text}");
        for private in [
            ENTER,
            "PRIVATE_AUTH",
            "private-route",
            "RECENT_REPLY",
            "private_title",
        ] {
            assert!(!text.contains(private));
        }
        assert_eq!(db.list_sessions().unwrap(), before);
        assert_eq!(db.load_messages(id).unwrap(), messages);
    }
}

#[test]
fn terminal_agent_preflight_precedes_onboarding_and_mcp_but_preserves_session_and_model_errors() {
    let missing = uuid::Uuid::new_v4().to_string();
    for (args, key, reason) in [
        (&["--agent", "absent"][..], false, "unknown agent"),
        (&["tui", "--agent", "helper"], true, "is a subagent"),
        (
            &["mini", "--continue", "--agent", "absent"],
            true,
            "unknown agent",
        ),
        (
            &["tui", "--agent", "absent", "--model", "missing-model"],
            false,
            "missing-model",
        ),
        (
            &["mini", "--agent", "absent", "--session", &missing],
            false,
            "was not found",
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let catalog = root.path().join("catalog.toml");
        fs::write(
            &catalog,
            r#"[[providers]]
id="anthropic"
kind="anthropic"
base_url="http://127.0.0.1:1"
api_key_env="FAKE_PTY_KEY"
[[models]]
id="fixture"
provider="anthropic"
context_window=200000
max_output=16384
"#,
        )
        .unwrap();
        let marker = root.path().join("mcp-started");
        fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
        fs::write(
            &paths.global_config,
            format!(
                r#"default_model = "fixture"
[mcp.servers.sentinel]
transport = "stdio"
command = "/bin/sh"
args = ["-c", 'printf started > "$1"', "probe", {}]
"#,
                serde_json::to_string(&marker).unwrap()
            ),
        )
        .unwrap();
        let agents = paths.workspace_root.join(".opencode/agents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(
            agents.join("helper.md"),
            "---\ndescription: Worker\nmode: subagent\n---\nWORKER ONLY\n",
        )
        .unwrap();
        let mut cmd = export_command(root.path(), &paths.workspace_root, args);
        cmd.env("OPENCODE_RS_MODELS", catalog);
        if key {
            cmd.env("FAKE_PTY_KEY", "synthetic-key");
        }
        let mut term = Pty::attach(cmd, false);
        wait_for_export_exit(&mut term, 1);
        let text = String::from_utf8_lossy(&term.bytes);
        assert!(text.contains(reason), "{args:?}: {text}");
        assert!(
            !text.contains(ENTER) && !text.contains("API key") && !text.contains("synthetic-key")
        );
        assert!(!marker.exists());
        assert!(!paths.data_dir.exists());
        assert!(!root.path().join("state").exists());
    }
}

#[test]
fn terminal_unreadable_assistant_content_is_private_during_open_and_fork() {
    for mode in ["tui", "mini"] {
        for fork in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let (mut cmd, db, old) = saved(root, mode);
            let sessions = db.list_sessions().unwrap();
            let before = db.load_messages(old).unwrap();
            let last = before.last().unwrap();
            assert_eq!(last.role, Role::Assistant);
            let paths = ConfigPaths::from_roots(
                root.join("config"),
                root.join("data"),
                root.join("project"),
            );
            let conn = rusqlite::Connection::open(database_path(&paths)).unwrap();
            assert_eq!(
                conn.execute(
                    "UPDATE messages SET role='PRIVATE_ROLE' WHERE id=?1",
                    [last.id.to_string()]
                )
                .unwrap(),
                1
            );
            if mode == "mini" {
                cmd.arg("--replay");
            }
            if fork {
                cmd.args(["-s", &old.to_string(), "--fork"]);
            } else {
                cmd.arg("--continue");
            }
            let mut term = Pty::attach(cmd, false);
            wait_for_export_exit(&mut term, 1);
            let output = String::from_utf8_lossy(&term.bytes);
            assert!(
                Pty::primary(&term.bytes).contains("Cannot open local session history"),
                "{output}"
            );
            for private in [
                "PRIVATE_ROLE",
                "messages.role",
                "private_question",
                "private_title",
                "RECENT_REPLY",
                &old.to_string(),
                &*root.to_string_lossy(),
            ] {
                assert!(!output.contains(private), "{output}");
            }
            assert_eq!(db.list_sessions().unwrap(), sessions);
            assert_eq!(
                conn.execute(
                    "UPDATE messages SET role='assistant' WHERE role='PRIVATE_ROLE'",
                    []
                )
                .unwrap(),
                1
            );
            assert_eq!(db.load_messages(old).unwrap(), before);
        }
    }
}

#[test]
fn terminal_plan_agent_reopens_in_read_only_mode_without_creating_another_chat() {
    for layout in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut cmd, db, old) = saved(dir.path(), layout);
        let before = db.load_messages(old).unwrap();
        cmd.args(["--continue", "--agent", "plan"]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY", "fixture"]);
        term.shutdown();
        assert_eq!(
            db.get_session(old).unwrap().unwrap().mode,
            opencode_core::AgentMode::Plan
        );
        assert!(db.get_session_agent(old).unwrap().is_none());
        assert_eq!(db.list_sessions().unwrap().len(), 1);
        assert_eq!(db.load_messages(old).unwrap(), before);
        assert!(!Pty::primary(&term.bytes).contains("RECENT_REPLY"));
    }
}
