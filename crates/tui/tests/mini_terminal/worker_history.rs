use super::*;

#[test]
fn worker_history_palette_opens_only_explicit_private_text_and_preserves_parent_in_both_layouts() {
    use opencode_core::MessagePart;
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let mut term = Pty::launch_mode(root.path(), "http://127.0.0.1:1", &[mode], None, None);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            root.path().join("project"),
        );
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let chat = db.list_sessions().unwrap().remove(0);
        let worker = db
            .create_session(
                &NewSession::new(chat.workspace_path, "fixture")
                    .with_parent_id(chat.id)
                    .with_title("HIDDEN_WORKER_NAME"),
            )
            .unwrap();
        db.append_message(&Message::new(
            worker.id,
            Role::Assistant,
            vec![
                MessagePart::reasoning("HIDDEN_THOUGHT", None),
                MessagePart::text("WORKER_FINDING 東京"),
                MessagePart::tool_call("action", "read", serde_json::json!({"path":"HIDDEN_PATH"})),
            ],
            1000,
        ))
        .unwrap();
        let id = worker.id.to_string();
        term.send(b"KEEP_PARENT_DRAFT");
        screen.wait(&mut term, &["KEEP_PARENT_DRAFT"]);
        term.send(b"\x10");
        screen.wait(&mut term, &["Commands ·"]);
        term.send(b"view subagents");
        screen.wait(&mut term, &["view subagents▌", "Browse worker activity"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["Selected", &id, "Tab  Details"],
            &["HIDDEN_", "WORKER_FINDING"],
        );
        term.send(b"\t");
        screen.check(
            &mut term,
            &["Worker details", "T Transcript", &id],
            &["HIDDEN_", "WORKER_FINDING"],
        );
        term.send(b"t");
        screen.check(
            &mut term,
            &["Worker transcript", "WORKER_FINDING 東京", "Tool requested"],
            &["HIDDEN_"],
        );
        db.append_message(&Message::text(
            worker.id,
            Role::Assistant,
            "REFRESHED_FINDING",
            1001,
        ))
        .unwrap();
        term.send(b"\x1b[15~");
        screen.check(
            &mut term,
            &["Worker transcript", "REFRESHED_FINDING"],
            &["HIDDEN_"],
        );
        term.send(b"\x1b");
        screen.check(&mut term, &["Worker details", &id], &["REFRESHED_FINDING"]);
        term.send(b"\x1b");
        screen.wait(&mut term, &["Selected"]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["KEEP_PARENT_DRAFT", "RECENT_REPLY"],
            &["Selected", "WORKER_FINDING"],
        );
        term.shutdown();
        assert_eq!(db.load_messages(chat.id).unwrap().len(), 4);
        let public = Pty::primary(&term.bytes);
        for private in [
            "WORKER_FINDING",
            "HIDDEN_",
            "KEEP_PARENT_DRAFT",
            "REFRESHED_FINDING",
            &id,
        ] {
            assert!(!public.contains(private));
        }
    }
}
