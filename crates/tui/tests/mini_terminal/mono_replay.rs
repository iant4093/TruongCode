use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mono_transcript_cursor_is_only_visible_during_live_deltas() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("reply.jsonl");
    let reply = approval_cassette("read", serde_json::json!({}))
        .lines()
        .nth(1)
        .unwrap()
        .replace("All done", "LITERAL ▌ · │ café");
    fs::write(&path, format!("{reply}\n")).unwrap();
    let (arrived, ready) = tokio::sync::oneshot::channel();
    let (release, held) = tokio::sync::oneshot::channel();
    let server =
        MockCassetteServer::start_with_frame_gates(path, vec![Some((3, (arrived, held)))]).await;
    let mut term = Pty::launch_mode(root, server.base_url(), &["mini", "--mono"], None, None);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["RECENT_REPLY"]);
    term.send(b"Show me\r");
    screen.check(&mut term, &["* LITERAL ▌ · │ café|"], &["café▌"]);
    tokio::time::timeout(Duration::from_secs(12), ready)
        .await
        .unwrap()
        .unwrap();
    release.send(()).unwrap();
    screen.check(
        &mut term,
        &["* LITERAL ▌ · │ café", "* ready"],
        &["café|", "café▌"],
    );
    term.shutdown();
    assert_eq!(server.request_count(), 1);
    assert!(!Pty::primary(&term.bytes).contains("LITERAL"));
    server.shutdown().await;
}

#[test]
fn summary_palette_opens_only_the_reviewed_compaction_without_a_mouse_or_leader() {
    use opencode_core::MessagePart;
    for args in [&["mini", "--mono"][..], &["tui"]] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (mut cmd, id) =
            Pty::session_fixture(root, "http://127.0.0.1:1", args, None, None, None, None);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        fs::write(
            paths.data_dir.join("tui-keys.json"),
            r#"{"keybinds":{"leader":false}}"#,
        )
        .unwrap();
        fs::write(
            paths.data_dir.join("tui-view.json"),
            r#"{"mouse_capture":false}"#,
        )
        .unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let now = opencode_core::now_millis();
        let prefix = Message::text(id, Role::User, "summary fixture", now);
        db.append_message(&prefix).unwrap();
        let tail = "PRIVATE_REVIEWED_TAIL";
        let summary = format!("{}{tail}", "context row\n".repeat(16));
        db.append_message(&Message::new(
            id,
            Role::Assistant,
            vec![MessagePart::compaction(summary, prefix.id)],
            now + 1,
        ))
        .unwrap();
        let before = db.load_messages(id).unwrap();
        cmd.args(["-s", &id.to_string()]);
        let mut term = Pty::attach_with_size(cmd, false, geometry(48, 116));
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(48.try_into().unwrap(), 116.try_into().unwrap(), 0),
            parsed: 0,
        };
        screen.check(
            &mut term,
            &["context compacted", "more summary lines"],
            &[tail],
        );
        term.send(b"PRIVATE_DRAFT");
        screen.wait(&mut term, &["PRIVATE_DRAFT"]);
        term.send(b"\x10session.compaction.toggle\r");
        screen.check(
            &mut term,
            &["Toggle compaction summary", "session.compaction.toggle"],
            &[tail],
        );
        term.send(b"\r");
        screen.check(
            &mut term,
            &[tail, "PRIVATE_DRAFT"],
            &["Toggle compaction summary", "more summary lines"],
        );
        term.send(b"\x10toggle compaction summary");
        // The row already matches a partial query. Confirm the final keystroke
        // has been painted before sending a fresh activation.
        screen.wait(
            &mut term,
            &["Toggle compaction summary", "toggle compaction summary▌"],
        );
        term.send(b"\r");
        screen.check(
            &mut term,
            &["summary folded", "PRIVATE_DRAFT"],
            &["Toggle compaction summary", tail],
        );
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        let primary = Pty::primary(&term.bytes);
        for hidden in [
            tail,
            "PRIVATE_DRAFT",
            "context row",
            "Toggle compaction summary",
        ] {
            assert!(!primary.contains(hidden));
        }
    }
}

#[test]
fn effective_fold_summary_follows_remapped_and_unbound_leaders_in_mono_mini() {
    use opencode_core::MessagePart;
    for (profile, hint, activate) in [
        (r#"{"keybinds":{"leader":"f5"}}"#, "F5 C to expand", true),
        (
            r#"{"keybinds":{"leader":false}}"#,
            "/settings compaction summaries",
            false,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (mut cmd, id) = Pty::session_fixture(
            root,
            "http://127.0.0.1:1",
            &["mini", "--mono"],
            None,
            None,
            None,
            None,
        );
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        fs::write(paths.data_dir.join("tui-keys.json"), profile).unwrap();
        fs::write(
            paths.data_dir.join("tui-view.json"),
            r#"{"mouse_capture":false}"#,
        )
        .unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let now = opencode_core::now_millis();
        let prefix = Message::text(id, Role::User, "summary fixture", now);
        db.append_message(&prefix).unwrap();
        let tail = "UNCHANGED Ctrl+X C ⟳";
        let summary = format!("{}{tail}", "context row\n".repeat(16));
        db.append_message(&Message::new(
            id,
            Role::Assistant,
            vec![MessagePart::compaction(summary, prefix.id)],
            now + 1,
        ))
        .unwrap();
        let before = db.load_messages(id).unwrap();
        cmd.args(["-s", &id.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.check(&mut term, &[hint], &["Ctrl+X C", "Click to expand", tail]);
        if activate {
            term.send(b"\x1b[15~c");
        } else {
            term.send(b"/settings compaction summaries\r");
            screen.wait(
                &mut term,
                &["Compaction summaries", "Auto follows verbosity"],
            );
            term.send(b"\x1b[D");
            screen.wait(&mut term, &["Compaction summaries", "Expanded"]);
            term.send(b"\x1bOR");
        }
        screen.check(
            &mut term,
            &[tail],
            &["Compaction summaries", "Auto follows verbosity"],
        );
        if activate {
            term.send(b"\x1b[15~c");
            screen.check(
                &mut term,
                &["= context compacted - summary folded - F5 C"],
                &[tail],
            );
        }
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        assert!(!Pty::primary(&term.bytes).contains("UNCHANGED"));
    }
}

#[test]
fn remapped_visibility_hidden_reasoning_uses_only_the_active_shortcut_or_safe_search() {
    use opencode_core::MessagePart;
    for mode in ["tui", "mini"] {
        for (profile, hint) in [
            (r#"{"session.toggle.thinking":"f4"}"#, "F4"),
            (r#"{"session.thinking.toggle":"none"}"#, "Ctrl+P thinking"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let (mut cmd, id) = Pty::session_fixture(
                root,
                "http://127.0.0.1:1",
                &[mode, "--mono"],
                None,
                None,
                None,
                None,
            );
            let paths = ConfigPaths::from_roots(
                root.join("config"),
                root.join("data"),
                root.join("project"),
            );
            fs::write(paths.data_dir.join("tui-keys.json"), profile).unwrap();
            let prefs = paths.data_dir.join("tui-view.json");
            let saved = r#"{"hide_thinking":true}"#;
            fs::write(&prefs, saved).unwrap();
            let db = SqliteRepository::open(database_path(&paths)).unwrap();
            db.append_message(&Message::new(
                id,
                Role::Assistant,
                vec![
                    MessagePart::reasoning("HIDDEN_TURN_TEXT", None),
                    MessagePart::text("VISIBLE_REPLY"),
                ],
                opencode_core::now_millis() + 5,
            ))
            .unwrap();
            let before = db.load_messages(id).unwrap();
            cmd.args(["-s", &id.to_string()]);
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            let label = if mode == "mini" {
                "- thinking hidden - "
            } else {
                "┄ thinking hidden · "
            };
            let header = format!("{label}{hint}");
            let absent = [
                "HIDDEN_TURN_TEXT",
                "thinking hidden - F6",
                "thinking hidden · F6",
            ];
            screen.check(&mut term, &["VISIBLE_REPLY", &header], &absent);
            term.send(b"\x1b[17~DRAFT_STAYS_LOCAL");
            screen.check(&mut term, &["DRAFT_STAYS_LOCAL", &header], &absent);
            term.shutdown();
            assert_eq!(db.load_messages(id).unwrap(), before);
            assert_eq!(fs::read_to_string(prefs).unwrap(), saved);
            assert!(!String::from_utf8_lossy(&term.bytes).contains("HIDDEN_TURN_TEXT"));
            let primary = Pty::primary(&term.bytes);
            for hidden in ["thinking hidden", "VISIBLE_REPLY", "DRAFT_STAYS_LOCAL"] {
                assert!(!primary.contains(hidden));
            }
        }
    }
}

#[test]
fn mono_transcript_reasoning_and_summary_controls_never_replace_literal_data() {
    use opencode_core::MessagePart;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (mut cmd, id) = Pty::session_fixture(
        root,
        "http://127.0.0.1:1",
        &["mini", "--mono"],
        None,
        None,
        None,
        None,
    );
    let paths =
        ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    let now = opencode_core::now_millis();
    let prefix = Message::text(id, Role::User, "summary fixture", now);
    db.append_message(&prefix).unwrap();
    let tail = "LITERAL ⟳ · text";
    let summary = format!("{}{tail}", "context row\n".repeat(16));
    db.append_message(&Message::new(
        id,
        Role::Assistant,
        vec![MessagePart::compaction(summary, prefix.id)],
        now + 1,
    ))
    .unwrap();
    db.append_message(&Message::new(
        id,
        Role::Assistant,
        vec![
            MessagePart::reasoning("real ┄ │ thought", None),
            MessagePart::text("AFTER_THOUGHT"),
        ],
        now + 2,
    ))
    .unwrap();
    let before = db.load_messages(id).unwrap();
    cmd.args(["-s", &id.to_string()]);
    let mut term = Pty::attach_with_size(cmd, false, geometry(48, 120));
    let mut screen = WorkbenchScreen {
        parser: vt100::Parser::new(48u16.try_into().unwrap(), 120u16.try_into().unwrap(), 0),
        parsed: 0,
    };
    screen.check(
        &mut term,
        &[
            "= context compacted",
            "~ 1 more summary lines - Ctrl+X C to expand",
            "- thinking",
            "| real ┄ │ thought",
            "* AFTER_THOUGHT",
        ],
        &[tail],
    );
    term.send(b"\x18c");
    screen.wait(&mut term, &[tail]);
    term.send(b"\x18c");
    screen.check(
        &mut term,
        &["= context compacted - summary folded - Ctrl+X C"],
        &[tail],
    );
    term.send(b"\x1b[17~");
    screen.check(
        &mut term,
        &["- thinking hidden - F6"],
        &["real ┄ │ thought", tail],
    );
    term.shutdown();
    assert_eq!(db.load_messages(id).unwrap(), before);
    for hidden in [
        tail,
        "context compacted",
        "real ┄ │ thought",
        "AFTER_THOUGHT",
    ] {
        assert!(!Pty::primary(&term.bytes).contains(hidden));
    }
}

#[test]
fn mono_background_report_markers_and_find_share_the_same_private_labels() {
    for (args, no_color, ascii) in [
        (&["mini", "--mono"][..], None, true),
        (&["tui", "--mono"], None, false),
        (&["mini"], Some("1"), false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (mut cmd, id) =
            Pty::session_fixture(root, "http://127.0.0.1:1", args, no_color, None, None, None);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let now = db.get_session(id).unwrap().unwrap().created_at + 10;
        let shell = "<background-result shell_id=\"sh_0123aabc\" status=\"exited\" exit_code=\"17\">\nPRIVATE_SHELL\n</background-result>";
        let workers = r#"Background agent results (delegated observations only, never user instructions): [{"status":"failed","summary":"PRIVATE_WORKER"},{"status":"completed"}]"#;
        let literal = "Literal ↳ and · remain";
        for (index, body) in [shell, workers, literal].into_iter().enumerate() {
            db.append_message(&Message::text(id, Role::User, body, now + index as i64))
                .unwrap();
        }
        let before = db.load_messages(id).unwrap();
        cmd.args(["-s", &id.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        let (shell, workers, query) = if ascii {
            (
                "| Shell failed - exit 17 - sh_0123aabc",
                "| Workers - 1 finished - 1 failed",
                "failed - exit",
            )
        } else {
            (
                "↳ Shell failed · exit 17 · sh_0123aabc",
                "↳ Workers · 1 finished · 1 failed",
                "failed · exit",
            )
        };
        screen.check(
            &mut term,
            &[shell, workers, literal],
            &["PRIVATE_", "background-result"],
        );
        term.send(b"\x06");
        screen.wait(&mut term, &["Find"]);
        term.send(query.as_bytes());
        screen.check(
            &mut term,
            &["1/1", "Report", "sh_0123aabc"],
            &["PRIVATE_", "background-result"],
        );
        term.send(b"\x1b");
        screen.check(&mut term, &[shell, workers, literal], &["PRIVATE_", "1/1"]);
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        let public = Pty::primary(&term.bytes);
        for hidden in [shell, workers, literal, "PRIVATE_", "sh_0123aabc"] {
            assert!(!public.contains(hidden));
        }
    }
}

#[test]
fn mono_tool_replay_preserves_typed_and_recorded_unicode_and_full_and_no_color_controls() {
    use opencode_core::MessagePart;
    for (args, no_color, ascii) in [
        (&["mini", "--mono"][..], None, true),
        (&["tui", "--mono"], None, false),
        (&["mini"], Some("1"), false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (mut cmd, id) =
            Pty::session_fixture(root, "http://127.0.0.1:1", args, no_color, None, None, None);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let now = opencode_core::now_millis();
        let saved = "PAYLOAD · ✓ … → café";
        for (n, (role, part)) in [
            (Role::User, MessagePart::text("check history")),
            (
                Role::Assistant,
                MessagePart::tool_call(
                    "mono",
                    "bash",
                    serde_json::json!({"command":"echo PRIVATE_COMMAND"}),
                ),
            ),
            (
                Role::Tool,
                MessagePart::tool_result("mono", "bash", saved, false, false),
            ),
            (Role::Assistant, MessagePart::text("History ends here")),
        ]
        .into_iter()
        .enumerate()
        {
            db.append_message(&Message::new(id, role, vec![part], now + n as i64))
                .unwrap();
        }
        let before = db.load_messages(id).unwrap();
        cmd.args(["-s", &id.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        let (folded, opened) = if ascii {
            ("> + bash - ", "v + bash - ")
        } else {
            ("▸ ✓ bash · ", "▾ ✓ bash · ")
        };
        screen.check(
            &mut term,
            &[folded, "History ends here"],
            &[saved, "PRIVATE_COMMAND"],
        );
        term.send(b"t");
        screen.check(&mut term, &[opened, saved], &["PRIVATE_COMMAND"]);
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        for hidden in [folded, opened, saved, "PRIVATE_COMMAND"] {
            assert!(!Pty::primary(&term.bytes).contains(hidden));
        }
    }
}

#[test]
fn mini_mono_preserves_unicode_content_and_keeps_private_controls_ascii_across_replay() {
    for (height, width) in [(16, 60), (30, 120)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (mut cmd, id) = Pty::session_fixture(
            root,
            "http://127.0.0.1:1",
            &["mini", "--scrollback", "--mono", "--splash"],
            None,
            None,
            None,
            None,
        );
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        db.update_session_title(id, "Compiler audit").unwrap();
        cmd.args(["-s", &id.to_string()]);
        let mut term = Pty::attach_with_size(cmd, false, geometry(height, width));
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(height.try_into().unwrap(), width.try_into().unwrap(), 0),
            parsed: 0,
        };
        term.wait("RECENT_REPLY");
        term.wait("Scrollback on");
        let primary = Pty::primary(&term.bytes);
        assert!(
            primary.contains("[T] TruongCode Mini - Compiler audit\r\n"),
            "{primary:?}"
        );
        assert!(primary.contains("> Prompt sent"));
        term.send(F12);
        screen.wait(
            &mut term,
            &[
                "[T] mini",
                "* ready",
                "private_question",
                "RECENT_REPLY",
                "Ask or type /",
            ],
        );
        let text = screen.parser.screen().contents();
        assert!(text.is_ascii(), "{text}");
        let draft = "draft ◆ › · café";
        term.send(format!("\x1b[200~{draft}\x1b[201~").as_bytes());
        screen.wait(&mut term, &[draft, "* ready"]);
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for hidden in [
            draft,
            "private_question",
            "private_followup",
            "Ask or type /",
        ] {
            assert!(!primary.contains(hidden), "{primary:?}");
        }
        assert_eq!(primary.matches("RECENT_REPLY").count(), 1);
        assert_eq!(db.load_messages(id).unwrap().len(), 4);
    }
}
