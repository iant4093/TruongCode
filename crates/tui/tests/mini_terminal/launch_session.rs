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
