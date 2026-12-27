use super::*;

struct QueueFixture {
    _root: tempfile::TempDir,
    server: MockCassetteServer,
    release: tokio::sync::oneshot::Sender<()>,
    keys: std::path::PathBuf,
    term: Pty,
    screen: WorkbenchScreen,
}

async fn held_queue_with_profile(mode: &str, profile: &str) -> QueueFixture {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let cassette = dir.join("queue-binding.jsonl");
    let answer = include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
        .lines()
        .nth(3)
        .unwrap();
    fs::write(&cassette, format!("{answer}\n{answer}\n")).unwrap();
    let (arrived, ready) = tokio::sync::oneshot::channel();
    let (release, held) = tokio::sync::oneshot::channel();
    let server = MockCassetteServer::start_with_gate(cassette, Some((arrived, held))).await;
    let cmd = Pty::fixture_command(dir, server.base_url(), &[mode], None, None, None, None);
    let paths = ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
    let keys = paths.data_dir.join("tui-keys.json");
    fs::write(&keys, profile).unwrap();
    let mut term = Pty::attach(cmd, false);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["RECENT_REPLY"]);
    term.send(b"hold this response\r");
    let deadline = Instant::now() + Duration::from_secs(10);
    while server.request_count() == 0 {
        term.pump();
        assert!(Instant::now() < deadline && term.child.try_wait().unwrap().is_none());
    }
    tokio::time::timeout(Duration::from_secs(10), ready)
        .await
        .unwrap()
        .unwrap();
    QueueFixture {
        _root: root,
        server,
        release,
        keys,
        term,
        screen,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_picker_respects_modal_shortcuts_and_disable_in_both_layouts() {
    for mode in ["tui", "mini"] {
        for (profile, undo, remove) in [
            (
                r#"{"keybinds":{"queued_prompt.undo":"f5","queued_prompt_delete":"ctrl+e"}}"#,
                b"\x1b[15~".as_slice(),
                b"\x05".as_slice(),
            ),
            (
                r#"{"keybinds":{"queued_prompt.undo":false,"queued_prompt.delete":[]}}"#,
                b"\r".as_slice(),
                b"\x1b[3~".as_slice(),
            ),
        ] {
            let QueueFixture {
                _root,
                server,
                release,
                keys,
                mut term,
                mut screen,
            } = held_queue_with_profile(mode, profile).await;
            term.send(b"PRIVATE_A\x11PRIVATE_B\x11\x18q");
            screen.wait(
                &mut term,
                &["Queued prompts", "2 paused", "PRIVATE_A", "PRIVATE_B"],
            );
            // Old Ctrl+U / Ctrl+D must not act or open a confirmation.
            term.send(b"\x15\x04\x04B");
            screen.check(
                &mut term,
                &["Queued prompts", "2 paused", "› B", "PRIVATE_B"],
                &["Del again"],
            );
            // A repeated removal in the first packet is never a review.
            term.send(&remove.repeat(2));
            screen.check(&mut term, &["2 paused", "Del again to remove"], &["Ctrl+D"]);
            if remove == b"\x05" {
                screen.wait(&mut term, &["Ctrl+E", "Del again to remove"]);
            }
            term.send(remove);
            screen.wait(
                &mut term,
                &["Queued prompts", "1 paused", "No matching prompts"],
            );
            term.send(b"\x7f");
            screen.wait(
                &mut term,
                &["Queued prompts", "Type to filter", "PRIVATE_A"],
            );
            term.send(undo);
            screen.check(&mut term, &["PRIVATE_A"], &["Queued prompts", "1 paused"]);
            term.send(b"_edited");
            screen.wait(&mut term, &["PRIVATE_A_edited"]);
            release.send(()).unwrap();
            screen.wait(
                &mut term,
                &[
                    if mode == "mini" {
                        "1 step"
                    } else {
                        "Turn complete"
                    },
                    "PRIVATE_A_edited",
                ],
            );
            term.shutdown();
            let requests = server.recorded_requests();
            assert_eq!(requests.len(), 1);
            assert!(!requests[0].body.contains("PRIVATE_"));
            assert!(!Pty::primary(&term.bytes).contains("PRIVATE_"));
            assert_eq!(fs::read_to_string(keys).unwrap(), profile);
            server.shutdown().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_queue_chord_controls_only_the_active_chat() {
    for mode in ["tui", "mini"] {
        for (profile, first, again) in [
            (
                r#"{"keybinds":{"prompt_queue":["<leader>j","f5"]}}"#,
                b"\x18j".as_slice(),
                b"\x1b[15~".as_slice(),
            ),
            (
                r#"{"keybinds":{"prompt.queue":"none"}}"#,
                b"\x11".as_slice(),
                b"\x1b[19~".as_slice(),
            ),
        ] {
            let QueueFixture {
                _root,
                server,
                release,
                keys,
                mut term,
                mut screen,
            } = held_queue_with_profile(mode, profile).await;
            // A replaced leader+Return is consumed, never an ordinary Return.
            term.send(b"PRIVATE_QUEUE\x18\r_edited");
            screen.check(&mut term, &["PRIVATE_QUEUE_edited"], &["1 queued"]);
            term.send(first);
            screen.wait(&mut term, &["1 queued", "PRIVATE_QUEUE_edited"]);
            // A shortcut in the same burst as restoration cannot spend the draft.
            let mut burst = vec![0x0b];
            burst.extend_from_slice(again);
            term.send(&burst);
            screen.check(
                &mut term,
                &["PRIVATE_QUEUE_edited"],
                &["1 queued", "1 paused"],
            );
            term.send(b"_fresh");
            screen.wait(&mut term, &["PRIVATE_QUEUE_edited_fresh"]);
            term.send(again);
            screen.wait(&mut term, &["1 queued", "PRIVATE_QUEUE_edited_fresh"]);
            term.send(b"\x18q");
            screen.wait(&mut term, &["Queued prompts", "PRIVATE_QUEUE_edited_fresh"]);
            term.send(b"\x1b");
            screen.check(&mut term, &["1 paused"], &["Queued prompts"]);
            release.send(()).unwrap();
            screen.wait(
                &mut term,
                &[
                    if mode == "mini" {
                        "1 step"
                    } else {
                        "Turn complete"
                    },
                    "1 paused",
                ],
            );
            term.shutdown();
            let requests = server.recorded_requests();
            assert_eq!(requests.len(), 1);
            assert!(!requests[0].body.contains("PRIVATE_QUEUE"));
            assert!(!Pty::primary(&term.bytes).contains("PRIVATE_QUEUE"));
            assert_eq!(fs::read_to_string(&keys).unwrap(), profile);
            server.shutdown().await;
        }
    }
}

#[test]
fn effective_fold_prompt_label_follows_the_chord_that_reveals_one_saved_prompt() {
    for mode in ["mini", "tui"] {
        for profile in [
            r#"{"keybinds":{"leader":"f11"}}"#,
            r#"{"keybinds":{"leader":false}}"#,
        ] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path();
            let cmd =
                Pty::fixture_command(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
            let paths =
                ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
            let keys = paths.data_dir.join("tui-keys.json");
            fs::write(&keys, profile).unwrap();
            fs::write(
                paths.data_dir.join("tui-view.json"),
                r#"{"fold_prompts":true}"#,
            )
            .unwrap();
            let db = SqliteRepository::open(database_path(&paths)).unwrap();
            let session = db.list_sessions().unwrap().pop().unwrap().id;
            let raw = "LONG Ctrl+X J · café\n".repeat(9);
            db.append_message(&Message::text(
                session,
                Role::User,
                raw,
                opencode_core::now_millis(),
            ))
            .unwrap();
            let before = db.load_messages(session).unwrap();
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.check(
                &mut term,
                &["Folded prompt", "bytes"],
                &["LONG", "Ctrl+X J"],
            );
            if profile.contains("f11") {
                screen.wait(&mut term, &["F11 J to show"]);
                term.send(b"draft untouched\x1b[23~j");
                screen.check(
                    &mut term,
                    &["LONG Ctrl+X J · café", "draft untouched"],
                    &["F11 J to show"],
                );
                term.send(b"\x1b[23~j");
                screen.check(
                    &mut term,
                    &["F11 J to show", "draft untouched"],
                    &["LONG", "Ctrl+X J"],
                );
            } else {
                term.send(b"/settings fold prompts\r");
                screen.check(
                    &mut term,
                    &["Fold prompts", "Hide sent prompts"],
                    &["Ctrl+X J", "LONG"],
                );
                term.send(b"\x1bOR");
                screen.check(
                    &mut term,
                    &["Folded prompt", "bytes"],
                    &["Hide sent prompts", "Ctrl+X J", "LONG"],
                );
            }
            term.shutdown();
            assert_eq!(db.load_messages(session).unwrap(), before);
            assert_eq!(fs::read_to_string(keys).unwrap(), profile);
            assert!(!Pty::primary(&term.bytes).contains("LONG"));
        }
    }
}

#[test]
fn stash_bindings_follow_custom_and_disabled_keys_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let cmd = Pty::fixture_command(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        let profile = r#"{"keybinds":{"prompt_stash":"f5","prompt.stash.pop":"<leader>r","prompt_stash_list":"f7"}}"#;
        fs::write(&keys, profile).unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let session = db.list_sessions().unwrap().pop().unwrap().id;
        let before = db.load_messages(session).unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"PRIVATE_STASH\x1b[20~ still here");
        screen.wait(&mut term, &["PRIVATE_STASH still here"]);
        term.send(b"\x1b[15~\x1b[20;2~\x1b[18~");
        screen.wait(&mut term, &["Memory", "PRIVATE_STASH still here", "/ Find"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["RECENT_REPLY"], &["PRIVATE_STASH", "/ Find"]);
        term.send(b"\x18r");
        screen.wait(&mut term, &["PRIVATE_STASH still here"]);
        term.send(b"\x10prompt.stash.pop");
        screen.check(
            &mut term,
            &["Restore latest stashed prompt", "Ctrl+X R"],
            &["Shift+F9"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["PRIVATE_STASH still here"],
            &["Restore latest stashed prompt"],
        );
        term.shutdown();
        assert_eq!(db.load_messages(session).unwrap(), before);
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        assert!(!Pty::primary(&term.bytes).contains("PRIVATE_STASH"));
        assert!(!String::from_utf8_lossy(&term.bytes).contains("\x1b]52;"));
    }
}

#[test]
fn message_action_id_jumps_to_the_last_question_and_adjacent_answers_in_both_layouts() {
    fn jump(term: &mut Pty, screen: &mut WorkbenchScreen, keyword: &str, title: &str) {
        term.send(format!("\x10{keyword}").as_bytes());
        screen.wait(term, &["Commands", &format!("{keyword}▌"), title]);
        term.send(b"\r");
    }
    fn row(screen: &WorkbenchScreen, target: &str) -> usize {
        screen
            .parser
            .screen()
            .contents()
            .lines()
            .position(|line| line.contains(target))
            .unwrap()
    }
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let args: &[&str] = if mode == "mini" {
            &["mini", "--replay-limit", "20"]
        } else {
            &["tui"]
        };
        let cmd = Pty::fixture_command(dir, "http://127.0.0.1:1", args, None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let session = db.list_sessions().unwrap().pop().unwrap();
        for i in 3..=8 {
            let time = session.created_at + i * 2;
            db.append_message(&Message::text(
                session.id,
                Role::User,
                format!("Question {i}"),
                time,
            ))
            .unwrap();
            db.append_message(&Message::text(
                session.id,
                Role::Assistant,
                format!("Answer {i} one.\n\nAnswer {i} two.\n\nAnswer {i} three."),
                time + 1,
            ))
            .unwrap();
        }
        let before = db.load_messages(session.id).unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["Answer 8 three."]);
        term.send(b"MESSAGE_DRAFT\x07");
        screen.check(
            &mut term,
            &["private_question", "MESSAGE_DRAFT", "Jump to latest"],
            &["Answer 8 three."],
        );
        let first = row(&screen, "private_question");
        jump(
            &mut term,
            &mut screen,
            "session.messages_last_user",
            "Jump to last user message",
        );
        screen.check(
            &mut term,
            &[
                "Question 8",
                "Answer 8 three.",
                "Jump to latest",
                "MESSAGE_DRAFT",
            ],
            &["Commands", "Answer 7 three."],
        );
        assert_eq!(row(&screen, "Question 8"), first);
        jump(
            &mut term,
            &mut screen,
            "Previous message",
            "Previous message",
        );
        screen.check(
            &mut term,
            &["Answer 7 one.", "Question 8"],
            &["Commands", "Question 7"],
        );
        jump(
            &mut term,
            &mut screen,
            "session.message.next",
            "Next message",
        );
        screen.check(&mut term, &["Question 8"], &["Commands", "Answer 7 three."]);
        jump(
            &mut term,
            &mut screen,
            "Previous user message",
            "Previous prompt",
        );
        screen.check(
            &mut term,
            &["Question 7", "Question 8"],
            &["Commands", "Answer 6 three."],
        );
        jump(
            &mut term,
            &mut screen,
            "session.message.user.next",
            "Next prompt",
        );
        screen.check(
            &mut term,
            &["Question 8", "MESSAGE_DRAFT"],
            &["Commands", "Answer 7 three."],
        );
        assert_eq!(row(&screen, "Question 8"), first);
        term.shutdown();
        assert_eq!(db.load_messages(session.id).unwrap(), before);
        let primary = Pty::primary(&term.bytes);
        for private in ["MESSAGE_DRAFT", "Question 8", "Answer 7", "session.message"] {
            assert!(!primary.contains(private));
        }
    }
}

#[test]
fn inspection_shortcut_for_latest_matches_the_remapped_keyboard_action_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let (mut command, session) =
            Pty::session_fixture(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        let profile = r#"{"keybinds":{"session.last":"f5"}}"#;
        fs::write(&keys, profile).unwrap();
        fs::write(
            paths.data_dir.join("tui-view.json"),
            r#"{"mouse_capture":false}"#,
        )
        .unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let at = db.get_session(session).unwrap().unwrap().created_at + 20;
        db.append_message(&Message::text(
            session,
            Role::Assistant,
            format!("SCROLL_START\n\n{}SCROLL_END", "scroll body\n\n".repeat(45)),
            at,
        ))
        .unwrap();
        let old = db.load_messages(session).unwrap();
        command.args(["-s", &session.to_string()]);
        let mut term = Pty::attach(command, false);
        let mut page = WorkbenchScreen::new();
        page.check(&mut term, &["SCROLL_END"], &["F5 latest", "SCROLL_START"]);
        term.send(b"hold draft\x1b[5~");
        page.check(
            &mut term,
            &["hold draft", "F5 latest"],
            &["SCROLL_END", "Ctrl+End latest", "Jump to latest"],
        );
        term.send(b"\x1b[15~");
        page.check(
            &mut term,
            &["SCROLL_END", "hold draft"],
            &["F5 latest", "SCROLL_START"],
        );
        term.shutdown();
        assert_eq!(db.load_messages(session).unwrap(), old);
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        let primary = Pty::primary(&term.bytes);
        for private in ["SCROLL_", "hold draft", "F5 latest"] {
            assert!(!primary.contains(private));
        }
    }
}

#[test]
fn motion_action_id_and_shortcut_navigate_the_private_transcript_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let args: &[&str] = if mode == "mini" {
            &["mini", "--replay-limit", "8"]
        } else {
            &["tui"]
        };
        let cmd = Pty::fixture_command(dir, "http://127.0.0.1:1", args, None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        let profile = r#"{"keybinds":{"session.half.page.up":"f5"}}"#;
        fs::write(&keys, profile).unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let session = db.list_sessions().unwrap().pop().unwrap();
        let reply = (1..=64)
            .map(|i| format!("MOTION_LINE_{i:02}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        db.append_message(&Message::text(
            session.id,
            Role::User,
            "MOTION_PROMPT",
            session.created_at + 5,
        ))
        .unwrap();
        db.append_message(&Message::text(
            session.id,
            Role::Assistant,
            reply,
            session.created_at + 6,
        ))
        .unwrap();
        let before = db.load_messages(session.id).unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.check(&mut term, &["MOTION_LINE_64"], &["private_question"]);
        term.send(b"MOTION_DRAFT");
        screen.wait(&mut term, &["MOTION_DRAFT"]);
        term.send(b"\x10session.half.page.u");
        screen.wait(
            &mut term,
            &["Commands", "session.half.page.u▌", "Half page up", "F5"],
        );
        assert!(screen
            .parser
            .screen()
            .contents()
            .lines()
            .any(|line| line.contains("Half page up") && line.contains("F5")));
        term.send(b"\r");
        screen.check(
            &mut term,
            &["Jump to latest", "MOTION_DRAFT"],
            &["Commands", "MOTION_LINE_64"],
        );
        term.send(b"\x10session.first");
        screen.wait(&mut term, &["Commands", "session.first▌", "First message"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["private_question", "MOTION_DRAFT"],
            &["Commands", "MOTION_LINE_64"],
        );
        for query in ["session.last", "last message"] {
            term.send(format!("\x10{query}").as_bytes());
            screen.wait(
                &mut term,
                &["Commands", &format!("{query}▌"), "Follow latest message"],
            );
            term.send(b"\r");
            screen.check(
                &mut term,
                &["MOTION_LINE_64", "MOTION_DRAFT"],
                &["Commands", "private_question", "Jump to latest"],
            );
            term.send(b"\x1b[15~");
            screen.check(
                &mut term,
                &["Jump to latest", "MOTION_DRAFT"],
                &["Commands", "MOTION_LINE_64"],
            );
        }
        term.shutdown();
        assert_eq!(db.load_messages(session.id).unwrap(), before);
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        let primary = Pty::primary(&term.bytes);
        for private in ["MOTION_", "session.half.page.", "private_question"] {
            assert!(!primary.contains(private));
        }
    }
}

#[test]
fn builtin_help_shortcut_f1_search_uses_current_labels_without_editing_or_running_anything() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let (mut cmd, id) = Pty::session_fixture(
            dir,
            "http://127.0.0.1:1",
            &[mode],
            Some("1"),
            None,
            None,
            None,
        );
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        let profile = r#"{"prompt.skills":"f4","settings.open":"none","session.find":"none"}"#;
        fs::write(&keys, profile).unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(id).unwrap();
        cmd.args(["-s", &id.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"KEEP_HELP_DRAFT\x1bOP");
        screen.wait(&mut term, &["keymap & commands"]);
        term.send(b"/F5 or /skills");
        screen.check(
            &mut term,
            &["Find help · F5 or /skills", "No matches"],
            &["Insert a skill mention"],
        );
        term.send(b"\x15F4 or");
        screen.check(
            &mut term,
            &[
                "Find help · F4 or",
                "Insert a skill mention · F4 or /skills filter",
            ],
            &["No matches", "F5 or /skills"],
        );
        term.send(b"\x15/find text");
        screen.check(
            &mut term,
            &["Find messages in this chat · /find text"],
            &["Ctrl+F or /find text"],
        );
        term.send(b"\x15/view");
        screen.check(
            &mut term,
            &["Display and input · /settings [filter]"],
            &["F3 or /settings"],
        );
        term.send(b"\x15/agent");
        screen.check(&mut term, &["Switch the active primary agent"], &["(T98)"]);
        term.send(b"\x1b");
        screen.wait(&mut term, &["keymap & commands"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["KEEP_HELP_DRAFT"], &["keymap & commands"]);
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        let primary = Pty::primary(&term.bytes);
        for hidden in ["KEEP_HELP_DRAFT", "Find help", "Insert a skill mention"] {
            assert!(!primary.contains(hidden));
        }
    }
}

#[test]
fn hidden_diff_shortcut_guides_only_to_the_current_prompt_setting_in_both_layouts() {
    for mode in ["tui", "mini"] {
        for (profile, expected) in [
            (r#"{"session.tool.details":"f4"}"#, "Press F4"),
            (
                r#"{"session.tool.details":"none"}"#,
                "Use Ctrl+P and search for Tool details.",
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path();
            let (mut cmd, id) = Pty::session_fixture(
                dir,
                "http://127.0.0.1:1",
                &[mode],
                Some("1"),
                None,
                None,
                None,
            );
            let paths =
                ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
            let keys = paths.data_dir.join("tui-keys.json");
            let prefs = paths.data_dir.join("tui-view.json");
            let saved = r#"{"hide_tool_details":true}"#;
            fs::write(&keys, profile).unwrap();
            fs::write(&prefs, saved).unwrap();
            let db = SqliteRepository::open(database_path(&paths)).unwrap();
            let before = db.load_messages(id).unwrap();
            cmd.args(["-s", &id.to_string()]);
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["RECENT_REPLY"]);
            term.send(b"/diff session\r");
            screen.check(
                &mut term,
                &["Tool details are hidden.", expected, "/diff session"],
                &["Press F7", "Live file changes"],
            );
            term.send(b"\x10Tool details");
            screen.check(
                &mut term,
                &["Commands", "Tool details▌"],
                &["Tool details · F7"],
            );
            term.send(b"\r");
            screen.check(
                &mut term,
                &["Transcript display", "› Tool details", "Hidden"],
                &["Commands", "Tool details · F7"],
            );
            term.send(b"\x1b");
            screen.check(
                &mut term,
                &["/diff session", expected],
                &["Transcript display"],
            );
            term.shutdown();
            assert_eq!(db.load_messages(id).unwrap(), before);
            assert_eq!(fs::read_to_string(&keys).unwrap(), profile);
            assert_eq!(fs::read_to_string(&prefs).unwrap(), saved);
            let primary = Pty::primary(&term.bytes);
            assert!(
                !primary.contains("/diff session") && !primary.contains("Tool details are hidden.")
            );
        }
    }
}

#[test]
fn remapped_visibility_search_shows_the_same_chord_in_commands_settings_and_reset() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let (mut cmd, id) = Pty::session_fixture(
            dir,
            "http://127.0.0.1:1",
            &[mode],
            Some("1"),
            None,
            None,
            None,
        );
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        let profile = r#"{"session.toggle.thinking":"f4","session.tool.details":"<leader>z"}"#;
        fs::write(&keys, profile).unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(id).unwrap();
        cmd.args(["-s", &id.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"VISIBILITY_DRAFT\x10session.toggle.thinking");
        screen.check(
            &mut term,
            &["Commands", "session.toggle.thinking▌", "Thinking · F4"],
            &["Thinking · F6"],
        );
        term.send(b"\r");
        screen.check(
            &mut term,
            &[
                "Transcript display",
                "› Thinking · F4",
                "Tool details · Ctrl+X Z",
            ],
            &["Commands", "Thinking · F6", "Tool details · F7"],
        );
        term.send(b"/session.tool.details");
        screen.check(
            &mut term,
            &[
                "Search settings · 1 match",
                "session.tool.details▏",
                "› Tool details · Ctrl+X Z",
            ],
            &["Tool details · F7"],
        );
        term.send(b"\x12");
        screen.check(
            &mut term,
            &[
                "Reset one setting",
                "Tool details · Ctrl+X Z",
                "Already at default",
            ],
            &["Tool details · F7"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["Search settings", "› Tool details · Ctrl+X Z"],
            &["Reset one setting"],
        );
        term.send(b"\x15session.thinking.toggle");
        screen.wait(
            &mut term,
            &[
                "Search settings · 1 match",
                "session.thinking.toggle▏",
                "› Thinking · F4",
            ],
        );
        term.send(b"\x1bOR");
        screen.check(&mut term, &["VISIBILITY_DRAFT"], &["Search settings"]);
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        assert!(!paths.data_dir.join("tui-view.json").exists());
        let primary = Pty::primary(&term.bytes);
        for hidden in [
            "VISIBILITY_DRAFT",
            "session.toggle.",
            "session.thinking.",
            "session.tool.",
        ] {
            assert!(!primary.contains(hidden));
        }
    }
}

#[test]
fn settings_action_id_search_opens_the_selected_setting_only_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let (mut cmd, session) = Pty::session_fixture(
            dir,
            "http://127.0.0.1:1",
            &[mode],
            Some("1"),
            None,
            None,
            None,
        );
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let prefs = paths.data_dir.join("tui-view.json");
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(session).unwrap();
        cmd.args(["-s", &session.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"ACTION_ID_DRAFT");
        screen.wait(&mut term, &["ACTION_ID_DRAFT"]);
        term.send(b"\x10session.verbosity.cycle");
        screen.wait(
            &mut term,
            &["Commands", "session.verbosity.cycle▌", "Verbosity"],
        );
        term.send(b"\r");
        screen.check(
            &mut term,
            &["Transcript display", "› Verbosity"],
            &["Commands"],
        );
        for (query, label) in [
            ("session.toggle.sc", "Scrollbar"),
            (
                "session.toggle.exploration_grouping",
                "Group reads & searches",
            ),
        ] {
            term.send(format!("/{query}").as_bytes());
            let choice = format!("› {label}");
            screen.wait(
                &mut term,
                &["Search settings · 1 match", &format!("{query}▏"), &choice],
            );
            term.send(b"\r");
            screen.check(
                &mut term,
                &["Transcript display", &choice],
                &["Search settings"],
            );
        }
        term.send(b"\x1b");
        screen.check(&mut term, &["ACTION_ID_DRAFT"], &["Transcript display"]);
        term.shutdown();
        assert!(!prefs.exists());
        assert_eq!(db.load_messages(session).unwrap(), before);
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("ACTION_ID_DRAFT"));
        assert!(!primary.contains("session.toggle."));
    }
}

#[test]
fn system_settings_shortcuts_work_in_both_layouts_without_submitting_the_draft() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let cmd = Pty::fixture_command(
            dir,
            "http://127.0.0.1:1",
            &[mode],
            Some("1"),
            None,
            None,
            None,
        );
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        let profile = r#"{"keybinds":{"app.toggle.animations":"f5","app.toggle.diffwrap":"f6","app.toggle.file_context":"f7","app.toggle.paste_summary":"f8","terminal.title.toggle":"f9","opencode.settings":"f10"}}"#;
        fs::write(&keys, profile).unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let session = db.list_sessions().unwrap().pop().unwrap().id;
        let before = db.load_messages(session).unwrap();
        let mut term = Pty::attach(cmd, false);
        term.wait_for_draft_frame("RECENT_REPLY");
        term.send(b"\x1b[200~PRIVATE_SETTINGS_DRAFT\x1b[201~");
        term.wait_for_draft_frame("PRIVATE_SETTINGS_DRAFT");
        term.send(b"\x1b[15~\x1b[17~\x1b[18~\x1b[19~\x1b[20~");
        term.wait("\x1b]2;TruongCode\x07");
        term.send(b"\x1b[21~window title");
        term.wait("Search settings");
        term.wait("Terminal title");
        let raw = fs::read(paths.data_dir.join("tui-view.json")).unwrap();
        let values: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        for name in ["animations", "file_context", "paste_summary"] {
            assert_eq!(values[name], false, "{name} in {mode}");
        }
        assert_eq!(values["terminal_title"], true);
        assert_eq!(values["diff_wrap"], "column");
        assert_eq!(fs::read_to_string(&keys).unwrap(), profile);
        term.send(b"\x1bOR");
        term.resize(28, 115);
        term.wait_for_draft_frame("PRIVATE_SETTINGS_DRAFT");
        term.shutdown();
        assert_eq!(db.load_messages(session).unwrap(), before);
        assert!(!Pty::primary(&term.bytes).contains("PRIVATE_SETTINGS_DRAFT"));
        let all = String::from_utf8_lossy(&term.bytes);
        assert!(all.contains("\x1b[23;2t"));
        assert!(!all.contains("\x1b]2;PRIVATE"));
    }
}
