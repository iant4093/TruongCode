use super::*;

#[test]
fn settings_heading_matches_the_selection_and_keeps_filter_edits_private() {
    for mode in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (mut command, id) =
            Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
        command.args(["-s", &id.to_string()]);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(id).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"HEADING_DRAFT\x1bOR");
        screen.wait(&mut term, &["Transcript display"]);
        term.send(b"/session.toggle.sc");
        let result = [
            "Search settings · 1 match · Find › session.toggle.sc▏",
            "› Scrollbar",
        ];
        screen.wait(&mut term, &result);
        term.send("\x1b[200~e\u{301}\x1b[201~".as_bytes());
        screen.wait(&mut term, &["No matching settings", "0 matches · Find ›"]);
        term.send(b"\x7f");
        screen.wait(&mut term, &result);
        term.send(b"\x15");
        screen.wait(&mut term, &["matches · Find › ▏"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["Transcript display"], &["Search settings"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["HEADING_DRAFT"], &["Transcript display"]);
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        assert!(!paths.data_dir.join("tui-view.json").exists());
        assert!(!Pty::primary(&term.bytes).contains("session.toggle.sc"));
    }
}

#[test]
fn picker_archive_requires_refresh_after_a_second_clients_choice_and_preserves_private_drafts() {
    for mode in ["mini", "tui"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (mut command, id) =
            Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
        command.args(["-s", &id.to_string()]);
        let project = canonicalize_workspace(&root.join("project")).unwrap();
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), project.clone());
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let target = db
            .create_session(
                &NewSession::new(normalize_path(&project), "fixture").with_title("ARCHIVE_TARGET"),
            )
            .unwrap();
        let before = db.load_messages(id).unwrap();
        let active = db.get_session(id).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"KEEP_ARCHIVE_DRAFT\x12");
        screen.wait(&mut term, &["sessions · newest first", "ARCHIVE_TARGET"]);
        term.send(b"ARCHIVE_");
        screen.wait(&mut term, &["1 of 2 match"]);
        // A new explicit restore still looks unarchived. The first F3
        // must ask to refresh and preserve the second client's decision.
        db.set_session_archived(target.id, false).unwrap();
        term.send(b"\x1bOR");
        screen.check(
            &mut term,
            &["Press F5 to refresh", "ARCHIVE_TARGET"],
            &["[archived]"],
        );
        assert_eq!(db.session_archives().unwrap().get(&target.id), Some(&false));
        term.send(b"\x1b[15~");
        screen.check(
            &mut term,
            &["1 of 2 match"],
            &["Press F5 to refresh", "[archived]"],
        );
        term.send(b"\x1bOR");
        screen.wait(&mut term, &["[archived]", "restore", "ARCHIVE_TARGET"]);
        assert_eq!(db.session_archives().unwrap().get(&target.id), Some(&true));
        term.send(b"\x1bOQ");
        screen.wait(&mut term, &["sessions · rename", "ARCHIVE_TARGET"]);
        term.send(b"\x1bOR editing");
        screen.wait(&mut term, &["ARCHIVE_TARGET editing"]);
        assert_eq!(db.session_archives().unwrap().get(&target.id), Some(&true));
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["[archived]", "restore"],
            &["sessions · rename"],
        );
        db.set_session_archived(target.id, false).unwrap();
        term.send(b"\x1bOR");
        screen.wait(&mut term, &["Press F5 to refresh"]);
        term.send(b"\x1b[15~");
        screen.check(
            &mut term,
            &["ARCHIVE_TARGET"],
            &["[archived]", "Press F5 to refresh"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["KEEP_ARCHIVE_DRAFT", "RECENT_REPLY"],
            &["ARCHIVE_TARGET", "sessions ·"],
        );
        term.shutdown();
        assert_eq!(db.session_archives().unwrap().get(&target.id), Some(&false));
        assert_eq!(db.get_session(id).unwrap(), active);
        assert_eq!(db.get_session(target.id).unwrap(), Some(target));
        assert_eq!(db.load_messages(id).unwrap(), before);
        let public = Pty::primary(&term.bytes);
        for private in ["ARCHIVE_TARGET", "KEEP_ARCHIVE_DRAFT", "sessions · rename"] {
            assert!(!public.contains(private));
        }
    }
}

#[test]
fn picker_rename_keeps_competing_changes_and_waits_for_a_new_review() {
    for mode in ["mini", "tui"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (mut cmd, id) =
            Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
        cmd.args(["-s", &id.to_string()]);
        let project = canonicalize_workspace(&root.join("project")).unwrap();
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), project.clone());
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let target = db
            .create_session(
                &NewSession::new(normalize_path(&project), "fixture").with_title("PICK_FIRST"),
            )
            .unwrap();
        let messages = db.load_messages(id).unwrap();
        let active = db.get_session(id).unwrap().unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"PRIVATE_DRAFT\x12");
        screen.wait(&mut term, &["sessions · newest first", "PICK_FIRST"]);
        term.send(b"PICK_");
        screen.wait(&mut term, &["1 of 2 match"]);
        term.send(b"\x1bOQ");
        screen.wait(&mut term, &["sessions · rename", "PICK_FIRST"]);
        term.send(b" suffix");
        screen.wait(&mut term, &["PICK_FIRST suffix"]);
        let updated = db.update_session_title(target.id, "PICK_CHANGED").unwrap();
        term.send(b"\x1b[15~");
        screen.wait(
            &mut term,
            &["Chat changed. Draft kept.", "PICK_FIRST suffix"],
        );
        term.send(b"\r2");
        screen.wait(&mut term, &["sessions · rename", "PICK_FIRST suffix2"]);
        assert_eq!(db.get_session(target.id).unwrap(), Some(updated));
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["1 of 2 match", "PICK_CHANGED"],
            &["sessions · rename", "PICK_FIRST"],
        );
        term.send(b"\x1bOQ");
        screen.wait(&mut term, &["sessions · rename", "PICK_CHANGED"]);
        term.send(b" reviewed");
        screen.wait(&mut term, &["PICK_CHANGED reviewed"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["1 of 2 match", "PICK_CHANGED reviewed"],
            &["sessions · rename"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &[
                "PRIVATE_DRAFT",
                "RECENT_REPLY",
                "Renamed the selected chat.",
            ],
            &["PICK_CHANGED", "PICK_FIRST"],
        );
        term.shutdown();
        assert_eq!(
            db.get_session(target.id).unwrap().unwrap().title,
            "PICK_CHANGED reviewed"
        );
        assert_eq!(db.get_session(id).unwrap(), Some(active));
        assert_eq!(db.load_messages(id).unwrap(), messages);
        let public = Pty::primary(&term.bytes);
        assert!(
            !public.contains("PICK_FIRST")
                && !public.contains("PICK_CHANGED")
                && !public.contains("PRIVATE_DRAFT")
        );
    }
}

#[test]
fn model_favorite_profile_honors_active_model_and_effort_in_both_layouts() {
    for mode in ["mini", "tui"] {
        for disabled in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let (mut cmd, id) =
                Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
            cmd.args(["-s", &id.to_string()]);
            let paths = ConfigPaths::from_roots(
                root.join("config"),
                root.join("data"),
                root.join("project"),
            );
            let catalog = root.join("models.toml");
            let mut text = fs::read_to_string(&catalog).unwrap();
            text.push_str(
                r#"
[[models]]
id="granite"
provider="anthropic"
context_window=180000
max_output=16384
supports_thinking=true
reasoning_efforts=["low","high"]
"#,
            );
            fs::write(catalog, text).unwrap();
            let profile = if disabled {
                r#"{"keybinds":{"model_favorite_toggle":false,"settings.open":"f6","model.cycle_favorite":false,"model.cycle_favorite_reverse":false}}"#
            } else {
                r#"{"model.dialog.favorite":"f6","settings.open":"f6","model.cycle_favorite":"f4","model.cycle_favorite_reverse":"f7"}"#
            };
            let keys = paths.data_dir.join("tui-keys.json");
            let favorites = paths.data_dir.join("tui-model-favorites.json");
            fs::write(&keys, profile).unwrap();
            let db = SqliteRepository::open(database_path(&paths)).unwrap();
            let original = db.load_messages(id).unwrap();
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["RECENT_REPLY"]);
            term.send(b"MY_MODEL_DRAFT\x18m");
            screen.wait(
                &mut term,
                &["switch model · current fixture", "Type to filter"],
            );
            term.send(b"\x06gran");
            screen.check(
                &mut term,
                &["gran▌", "granite", "→ Effort", "Ctrl+A Connect"],
                &["Ctrl+F", "Ctrl+X .", "Transcript display"],
            );
            assert!(!favorites.exists());
            if disabled {
                term.send(b"\x1b[17~i");
                screen.check(
                    &mut term,
                    &["grani▌"],
                    &["F6 Add favorite", "F6  favorite", "★", "Transcript display"],
                );
                assert!(!favorites.exists());
            } else {
                screen.wait(
                    &mut term,
                    &["F6 Add favorite", "F6  favorite", "F4 next / F7 prev"],
                );
                term.send(b"\x1b[17~");
                screen.wait(
                    &mut term,
                    &["F6 Remove favorite", "F6  unfavorite", "★ granite"],
                );
                assert!(fs::read_to_string(&favorites).unwrap().contains("granite"));
            }
            term.send(b"\x1b[C");
            screen.check(
                &mut term,
                &["Reasoning effort", "▸ Default", "granite"],
                &["F6  favorite", "F6  unfavorite"],
            );
            term.send(b"\x1b[17~\x1b[B");
            screen.wait(&mut term, &["Reasoning effort", "▸ Low"]);
            term.send(b"\x1b[D");
            screen.check(&mut term, &["→ Effort", "granite"], &["Reasoning effort"]);
            if disabled {
                assert!(!favorites.exists());
            } else {
                screen.wait(&mut term, &["★ granite", "F6 Remove favorite"]);
                term.send(b"\x1b[15~\x1b[17~");
                screen.check(&mut term, &["F6 Add favorite", "gran▌"], &["★ granite"]);
                assert!(!fs::read_to_string(&favorites).unwrap().contains("granite"));
            }
            term.send(b"\x1b");
            screen.check(
                &mut term,
                &["MY_MODEL_DRAFT", "RECENT_REPLY"],
                &["switch model · current"],
            );
            term.shutdown();
            let row = db.get_session(id).unwrap().unwrap();
            assert_eq!(row.model_id, "fixture");
            assert_eq!(db.load_messages(id).unwrap(), original);
            assert_eq!(fs::read_to_string(keys).unwrap(), profile);
            let public = Pty::primary(&term.bytes);
            assert!(!public.contains("granite") && !public.contains("MY_MODEL_DRAFT"));
        }
    }
}

#[test]
fn session_pin_profile_honors_filter_editor_and_disable_in_both_layouts() {
    use opencode_storage::snapshots::workspace_hash;
    for mode in ["mini", "tui"] {
        for disabled in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let (mut cmd, id) =
                Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
            let project = canonicalize_workspace(&root.join("project")).unwrap();
            let paths =
                ConfigPaths::from_roots(root.join("config"), root.join("data"), project.clone());
            let keys = paths.data_dir.join("tui-keys.json");
            let pins = paths
                .data_dir
                .join(format!("tui-pins-{}.json", workspace_hash(&project)));
            let profile = if disabled {
                r#"{"keybinds":{"session_pin_toggle":false}}"#
            } else {
                r#"{"keybinds":{"session.pin.toggle":"f6","settings.open":"f6"}}"#
            };
            fs::write(&keys, profile).unwrap();
            let db = SqliteRepository::open(database_path(&paths)).unwrap();
            let target = db
                .create_session(
                    &NewSession::new(normalize_path(&project), "fixture")
                        .with_title("PIN_ROW_PRIVATE"),
                )
                .unwrap();
            let rows = db.list_sessions().unwrap();
            let archives = db.session_archives().unwrap();
            let messages = db.load_messages(id).unwrap();
            cmd.args(["-s", &id.to_string()]);
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["RECENT_REPLY"]);
            term.send(b"MY_DRAFT\x12");
            screen.check(
                &mut term,
                &["sessions · newest first", "PIN_ROW_PRIVATE"],
                &["Ctrl+F"],
            );
            // The legacy shortcut and Shift+F3 must not pin or archive the
            // selected chat. A new query proves both keys have been consumed.
            term.send(b"\x06\x1b[13;2~PIN_ROW");
            screen.check(
                &mut term,
                &["1 of 2 match", "PIN_ROW_PRIVATE"],
                &["[pinned]", "[archived]", "Ctrl+F"],
            );
            assert!(!pins.exists());
            assert_eq!(db.session_archives().unwrap(), archives);
            if disabled {
                term.send(b"\x1b[17~_PRIVATE");
                screen.check(
                    &mut term,
                    &["PIN_ROW_PRIVATE", "1 of 2 match"],
                    &["F6  pin", "Ctrl+F", "[pinned]"],
                );
            } else {
                screen.wait(&mut term, &["F6  pin"]);
                term.send(b"\x1b[17~");
                screen.wait(&mut term, &["[pinned] Alt+1 PIN_ROW_PRIVATE", "F6  unpin"]);
                assert!(fs::read_to_string(&pins)
                    .unwrap()
                    .contains(&target.id.to_string()));
            }
            term.send(b"\x1bOQ");
            screen.wait(&mut term, &["sessions · rename"]);
            term.send(b"\x1b[17~_EDIT");
            screen.check(
                &mut term,
                &["sessions · rename", "PIN_ROW_PRIVATE_EDIT"],
                &["F6  pin", "F6  unpin", "Transcript display"],
            );
            term.send(b"\x1b");
            screen.check(
                &mut term,
                &["1 of 2 match"],
                &["sessions · rename", "_EDIT"],
            );
            if disabled {
                assert!(!pins.exists());
            } else {
                screen.wait(&mut term, &["[pinned] Alt+1 PIN_ROW_PRIVATE", "F6  unpin"]);
                term.send(b"\x1b[17~");
                screen.check(&mut term, &["F6  pin", "1 of 2 match"], &["[pinned]"]);
                assert!(!fs::read_to_string(&pins)
                    .unwrap()
                    .contains(&target.id.to_string()));
            }
            term.send(b"\x1b");
            screen.check(
                &mut term,
                &["MY_DRAFT", "RECENT_REPLY"],
                &["PIN_ROW_PRIVATE"],
            );
            term.shutdown();
            assert_eq!(db.list_sessions().unwrap(), rows);
            assert_eq!(db.session_archives().unwrap(), archives);
            assert_eq!(db.load_messages(id).unwrap(), messages);
            assert_eq!(fs::read_to_string(keys).unwrap(), profile);
            let public = Pty::primary(&term.bytes);
            assert!(!public.contains("PIN_ROW_PRIVATE") && !public.contains("MY_DRAFT"));
        }
    }
}

#[test]
fn external_editor_profile_honors_remap_and_disable_in_both_layouts() {
    use std::os::unix::fs::PermissionsExt;
    for mode in ["mini", "tui"] {
        for disabled in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let editor = root.join("test editor.sh");
            fs::write(
                &editor,
                r#"#!/bin/sh
set -eu
test -t 0
test -t 1
test -t 2
echo called >> "$HOME/calls"
seed=$(cat "$1")
printf 'edited <%s>' "$seed" > "$1"
"#,
            )
            .unwrap();
            fs::set_permissions(&editor, fs::Permissions::from_mode(0o700)).unwrap();
            let mut cmd =
                Pty::fixture_command(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
            cmd.env("VISUAL", "").env("EDITOR", &editor);
            let paths = ConfigPaths::from_roots(
                root.join("config"),
                root.join("data"),
                root.join("project"),
            );
            let profile = if disabled {
                r#"{"keybinds":{"editor_open":"none"}}"#
            } else {
                r#"{"keybinds":{"prompt.editor":"<leader>z"}}"#
            };
            let keys = paths.data_dir.join("tui-keys.json");
            fs::write(&keys, profile).unwrap();
            let db = SqliteRepository::open(database_path(&paths)).unwrap();
            let id = db.list_sessions().unwrap()[0].id;
            let original = db.load_messages(id).unwrap();
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["RECENT_REPLY"]);
            term.send(b"PRIVATE_DRAFT\x18e_IDLE");
            screen.check(&mut term, &["PRIVATE_DRAFT_IDLE"], &["edited <"]);
            let calls = root.join("calls");
            assert!(!calls.exists());
            let expected = if disabled {
                // Disabling the chord keeps the typed slash command available.
                // The live picker must still guard the result on return.
                term.send(&[0x7f; "PRIVATE_DRAFT_IDLE".len()]);
                term.send(b"/editor");
                screen.wait(&mut term, &["/editor"]);
                term.send(b"\r");
                "edited <>"
            } else {
                term.send(b"\x18z");
                "edited <PRIVATE_DRAFT_IDLE>"
            };
            term.wait(LEAVE);
            term.wait(ENTER);
            screen.wait(&mut term, &[expected, "RECENT_REPLY"]);
            assert_eq!(fs::read_to_string(calls).unwrap(), "called\n");
            term.shutdown();
            assert!(!Pty::primary(&term.bytes).contains("PRIVATE_DRAFT"));
            assert_eq!(db.load_messages(id).unwrap(), original);
            assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prompt_navigation_profile_keeps_recall_and_staged_files_private_in_both_layouts() {
    const PROFILE: &str = r#"{"keybinds":{
        "prompt.history.previous":"f5",
        "prompt.history.next":"<leader>n",
        "prompt.images.view":["f6","<leader>i"],
        "session.media.view":"<leader>i"
    }}"#;
    for mode in ["mini", "tui"] {
        let QueueFixture {
            _root,
            server,
            release,
            keys,
            mut term,
            mut screen,
        } = held_queue_with_profile(mode, PROFILE).await;
        release.send(()).unwrap();
        screen.wait(&mut term, &["● ready", "All done"]);
        let path = _root.path().join("project").join("local.pdf");
        fs::write(&path, b"%PDF-1.7\nHIDDEN_DATA\n%%EOF").unwrap();
        term.send(b"/attach local.pdf\r");
        screen.wait(&mut term, &["1 staged", "1 local.pdf"]);
        fs::remove_file(path).unwrap();
        term.send(b"PARKED_DRAFT");
        screen.wait(&mut term, &["PARKED_DRAFT"]);
        term.send(b"\x1b[17~");
        screen.check(
            &mut term,
            &["Staged #1 · local.pdf", "PDF document"],
            &["HIDDEN_DATA"],
        );
        term.send(b"\x1b");
        screen.check(&mut term, &["PARKED_DRAFT"], &["PDF document"]);
        term.send(b"\x1b[15~\r");
        term.wait_for_draft_frame("hold this response");
        screen.check(&mut term, &["hold this response"], &["PARKED_DRAFT"]);
        assert_eq!(server.request_count(), 1);
        term.send(b"\x18n\r");
        term.wait_for_draft_frame("PARKED_DRAFT");
        // Short text uses inline attachment marks. A folded paste moves the
        // same approved snapshot back to the named attachment strip.
        screen.check(
            &mut term,
            &["[PDF 1]PARKED_DRAFT", "1 staged"],
            &["HIDDEN_DATA"],
        );
        term.send(b"\x1b[200~ONE\nHIDDEN_PASTE\nTHREE\x1b[201~");
        screen.check(
            &mut term,
            &["PARKED_DRAFT[Pasted 3 lines]", "1 local.pdf"],
            &["HIDDEN_DATA", "HIDDEN_PASTE"],
        );
        term.send(b"\x18i");
        screen.check(
            &mut term,
            &["Staged #1 · local.pdf", "PDF document"],
            &["HIDDEN_DATA"],
        );
        term.send(b"\x1b");
        screen.check(&mut term, &["PARKED_DRAFT"], &["PDF document"]);
        term.shutdown();
        assert_eq!(fs::read_to_string(keys).unwrap(), PROFILE);
        assert_eq!(server.request_count(), 1);
        let primary = Pty::primary(&term.bytes);
        for private in [
            "PARKED_DRAFT",
            "local.pdf",
            "hold this response",
            "HIDDEN_DATA",
            "HIDDEN_PASTE",
        ] {
            assert!(!primary.contains(private), "mode={mode}");
        }
        server.shutdown().await;
    }
}

#[test]
fn autocomplete_profile_owns_only_the_visible_popup_in_both_layouts() {
    let profile = r#"{"keybinds":{
        "prompt.autocomplete.prev":["up","ctrl+p"],
        "prompt.autocomplete.next":["down","ctrl+n"],
        "prompt.autocomplete.hide":"f4",
        "prompt.autocomplete.select":"f5",
        "prompt.autocomplete.complete":"f6"
    }}"#;
    for mode in ["mini", "tui"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (mut cmd, id) =
            Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        fs::write(&keys, profile).unwrap();
        fs::write(
            paths.workspace_root.join("choice_unique.txt"),
            "PRIVATE_FILE_CONTENT",
        )
        .unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let original = db.load_messages(id).unwrap();
        cmd.args(["-s", &id.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"/");
        screen.wait(&mut term, &["▸ /plan ", "F5 choose"]);
        term.send(b"\x0e");
        screen.wait(&mut term, &["▸ /build "]);
        term.send(b"\x10");
        screen.wait(&mut term, &["▸ /plan "]);
        term.send(b"hel");
        screen.wait(&mut term, &["▸ /help ", "/hel · F5 choose"]);
        // Buffered Return must not accept an alias before its new text paints.
        term.send(b"\x1b[15~\r");
        screen.check(
            &mut term,
            &["▸ /help ", "/help · F5 choose"],
            &["keymap & commands"],
        );
        term.send(b"\r");
        screen.wait(&mut term, &["keymap & commands"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["RECENT_REPLY"], &["keymap & commands"]);
        term.send(b"ask @choice_un");
        screen.check(
            &mut term,
            &["▸ choice_unique.txt", "F6 fill"],
            &["Searching workspace", "PRIVATE_FILE_CONTENT"],
        );
        term.send(b"\x1b[17~\r");
        screen.check(
            &mut term,
            &["ask choice_unique.txt"],
            &["▸ choice_unique.txt", "PRIVATE_FILE_CONTENT"],
        );
        term.send(b"\x10");
        screen.wait(&mut term, &["Commands"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["ask choice_unique.txt"], &["Commands"]);
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), original);
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("choice_unique") && !primary.contains("PRIVATE_FILE_CONTENT"));
    }
}

#[test]
fn find_match_keys_saved_disabled_and_reset_in_both_private_layouts() {
    for mode in ["mini", "tui"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut term = Pty::launch_mode(root, "http://127.0.0.1:1", &[mode], None, None);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        let read =
            || serde_json::from_slice::<serde_json::Value>(&fs::read(&keys).unwrap()).unwrap();
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"FIND_UNSENT\x1bOR\x0b");
        screen.wait(&mut term, &["Keyboard shortcuts"]);
        term.send(b"session.find.next");
        screen.wait(&mut term, &["Default · Find · Next match · F3"]);
        term.send(b"\r");
        screen.wait(&mut term, &["Enter can cycle matches", "Tab will jump"]);
        term.send(b"\r");
        screen.wait(
            &mut term,
            &[
                "New · Enter",
                "Only in session Find",
                "Tab jumps",
                "Enter save",
            ],
        );
        assert!(!keys.exists());
        term.send(b"\r");
        screen.wait(
            &mut term,
            &["Saved for this user", "Custom · Find · Next match · Enter"],
        );
        assert_eq!(read()["session.find.next"], "enter");
        term.send(b"\x1b[3~");
        screen.wait(&mut term, &["New · Unbound", "Enter jumps", "Enter save"]);
        term.send(b"\r");
        screen.wait(
            &mut term,
            &[
                "Saved for this user",
                "Custom · Find · Next match · Unbound",
            ],
        );
        assert_eq!(read()["session.find.next"], "none");
        term.send(b"\x12");
        screen.wait(&mut term, &["Restore defaults", "New · F3", "Enter save"]);
        term.send(b"\r");
        screen.wait(
            &mut term,
            &["Saved for this user", "Default · Find · Next match · F3"],
        );
        assert!(read().get("session.find.next").is_none());
        term.send(b"\x1b");
        screen.check(&mut term, &["FIND_UNSENT"], &["Keyboard shortcuts"]);
        term.send(b"\x06reply");
        screen.wait(&mut term, &["1/2", "Enter  jump", "F3 / Shift+F3"]);
        term.send(b"\x1bOR");
        screen.wait(&mut term, &["2/2"]);
        term.send(b"\r");
        screen.check(&mut term, &["FIND_UNSENT"], &["2/2"]);
        term.shutdown();
        assert!(!Pty::primary(&term.bytes).contains("FIND_UNSENT"));
    }
}

#[test]
fn sidebar_folds_follow_the_user_across_relaunch_and_the_legacy_sidebar_chord() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let template =
        Pty::fixture_command(dir, "http://127.0.0.1:1", &["tui"], None, None, None, None);
    let paths = ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
    fs::write(
        paths.data_dir.join("tui-keys.json"),
        r#"{"keybinds":{"session.fork":"none","session.sidebar.toggle":"<leader>b"}}"#,
    )
    .unwrap();
    let prefs = paths.data_dir.join("tui-view.json");
    let launch = || {
        let mut cmd = Command::new(template.get_program());
        cmd.current_dir(template.get_current_dir().unwrap())
            .env_clear()
            .envs(template.get_envs().map(|(k, v)| (k, v.unwrap())))
            .args(template.get_args());
        let mut term = Pty::attach_with_size(cmd, false, geometry(35, 140));
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(35.try_into().unwrap(), 140.try_into().unwrap(), 0),
            parsed: 0,
        };
        screen.wait(&mut term, &["RECENT_REPLY", "ready"]);
        (term, screen)
    };
    let click = |term: &mut Pty, screen: &WorkbenchScreen, label: &str| {
        let (x, y) = screen
            .parser
            .screen()
            .rows(0, 140)
            .enumerate()
            .find_map(|(row, text)| {
                text.split_once(label)
                    .map(|(left, _)| (ratatui::text::Span::raw(left).width() + 1, row + 1))
            })
            .unwrap();
        term.send(format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m").as_bytes());
    };
    let (mut first, mut screen) = launch();
    first.send(b"UNSENT_FOLD_DRAFT\x18b");
    screen.wait(
        &mut first,
        &["View tasks", "View server status", "UNSENT_FOLD_DRAFT"],
    );
    click(&mut first, &screen, "Tasks");
    screen.check(
        &mut first,
        &["▸ Tasks", "View server status"],
        &["No live task list", "View tasks"],
    );
    click(&mut first, &screen, "MCP servers");
    screen.check(
        &mut first,
        &["▸ Tasks", "▸ MCP servers", "UNSENT_FOLD_DRAFT"],
        &["View server status"],
    );
    first.shutdown();
    let saved = fs::read_to_string(&prefs).unwrap();
    assert!(!saved.contains("UNSENT_FOLD_DRAFT") && !saved.contains("private_title"));
    let config: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(config["sidebar_tasks_folded"], true);
    assert_eq!(config["sidebar_servers_folded"], true);
    let (mut next, mut screen) = launch();
    screen.check(
        &mut next,
        &["▸ Tasks", "▸ MCP servers"],
        &["View tasks", "View server status", "UNSENT_FOLD_DRAFT"],
    );
    next.send(b"\x18b");
    screen.check(&mut next, &["RECENT_REPLY"], &["Session usage"]);
    next.send(b"\x18b");
    screen.check(
        &mut next,
        &["▸ Tasks", "▸ MCP servers"],
        &["View tasks", "View server status"],
    );
    click(&mut next, &screen, "Tasks");
    screen.check(
        &mut next,
        &["View tasks", "▸ MCP servers"],
        &["View server status"],
    );
    next.shutdown();
    let config: serde_json::Value = serde_json::from_slice(&fs::read(&prefs).unwrap()).unwrap();
    assert!(config.get("sidebar_tasks_folded").is_none());
    assert_eq!(config["sidebar_servers_folded"], true);
    for term in [&first, &next] {
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("UNSENT_FOLD_DRAFT") && !primary.contains("MCP servers"));
    }
}

struct QueueFixture {
    _root: tempfile::TempDir,
    server: MockCassetteServer,
    release: tokio::sync::oneshot::Sender<()>,
    keys: std::path::PathBuf,
    term: Pty,
    screen: WorkbenchScreen,
}

async fn held_queue_with_profile(mode: &str, profile: &str) -> QueueFixture {
    held_queue_with_input(mode, profile, false).await
}

async fn held_queue_with_input(mode: &str, profile: &str, keyboard_only: bool) -> QueueFixture {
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
    if keyboard_only {
        fs::write(
            paths.data_dir.join("tui-view.json"),
            r#"{"mouse_capture":false}"#,
        )
        .unwrap();
    }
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

#[test]
fn empty_enter_steering_has_a_separate_visible_review_and_can_be_reset() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let mut term = Pty::launch_mode(dir, "http://127.0.0.1:1", &[mode], None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        let read =
            || serde_json::from_slice::<serde_json::Value>(&fs::read(&keys).unwrap()).unwrap();
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"PRIVATE_QUEUE_OPT_IN\x1bOR\x0b");
        screen.wait(&mut term, &["Keyboard shortcuts"]);
        term.send(b"prompt.steer.queued");
        screen.wait(
            &mut term,
            &["Default · Steer a queued line with Enter", "Unbound"],
        );
        term.send(b"\r");
        screen.wait(&mut term, &["Press Enter to review steering"]);
        term.send(b"\r");
        term.wait("Ctrl+Y enable");
        term.wait("\x1b[?25l");
        screen.wait(&mut term, &["empty draft", "model costs", "Ctrl+Y enable"]);
        term.send(b"\r");
        term.wait("\x1b[?25l");
        assert!(!keys.exists());
        term.send(b"\x19");
        screen.wait(
            &mut term,
            &[
                "Saved for this user",
                "Custom · Steer a queued line with Enter",
            ],
        );
        assert_eq!(read()["prompt.steer.queued"], "enter");
        assert!(read().get("prompt.steer.busy").is_none());
        term.send(b"\x12");
        screen.wait(
            &mut term,
            &["Restore defaults", "Enter pauses and reviews", "Enter save"],
        );
        term.send(b"\r");
        screen.wait(
            &mut term,
            &[
                "Saved for this user",
                "Default · Steer a queued line with Enter",
            ],
        );
        assert!(read().get("prompt.steer.queued").is_none());
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["PRIVATE_QUEUE_OPT_IN"],
            &["Keyboard shortcuts"],
        );
        term.shutdown();
        assert!(!Pty::primary(&term.bytes).contains("PRIVATE_QUEUE_OPT_IN"));
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_empty_enter_steers_one_fully_visible_queued_prompt_after_opt_in() {
    const PROFILE: &str = r#"{"prompt.steer.busy":"enter","prompt.steer.queued":"enter"}"#;
    const CUE: &str = "Enter steers queued line 1";
    for mode in ["mini", "tui"] {
        let QueueFixture {
            _root,
            server,
            release,
            keys,
            mut term,
            mut screen,
        } = held_queue_with_profile(mode, PROFILE).await;
        term.send(b"QUEUED_LITERAL");
        screen.wait(&mut term, &["QUEUED_LITERAL", "Enter steers this turn"]);
        term.send(b"\x18\r");
        screen.wait(&mut term, &["1 queued", "QUEUED_LITERAL", CUE]);
        term.send(b"\r\r");
        screen.check(&mut term, &["Steer accepted"], &[CUE]);
        assert_eq!(server.request_count(), 1);
        release.send(()).unwrap();
        screen.wait(&mut term, &["● ready"]);
        term.shutdown();
        let requests = server.recorded_requests();
        assert_eq!(requests.len(), 2);
        assert!(!requests[0].body.contains("QUEUED_LITERAL"));
        assert_eq!(requests[1].body.matches("QUEUED_LITERAL").count(), 1);
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("QUEUED_LITERAL") && !primary.contains(CUE));
        assert_eq!(fs::read_to_string(keys).unwrap(), PROFILE);
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_empty_enter_follows_the_visible_pending_steer_in_request_order() {
    const PROFILE: &str = r#"{"prompt.steer.busy":"enter","prompt.steer.queued":"enter"}"#;
    const CUE: &str = "Enter steers queued line 1";
    for mode in ["mini", "tui"] {
        let QueueFixture {
            _root,
            server,
            release,
            keys,
            mut term,
            mut screen,
        } = held_queue_with_profile(mode, PROFILE).await;
        term.send(b"FIRST_DIRECT");
        screen.wait(&mut term, &["FIRST_DIRECT", "Enter steers this turn"]);
        term.send(b"\r");
        screen.check(&mut term, &["Pending steer"], &["FIRST_DIRECT"]);
        term.send(b"NEXT_QUEUED");
        screen.wait(&mut term, &["NEXT_QUEUED"]);
        term.send(b"\x18\r");
        screen.wait(
            &mut term,
            &["Pending steer", "1 queued", "NEXT_QUEUED", CUE],
        );
        term.send(b"\r\r");
        screen.check(
            &mut term,
            &["Last pending steer (2)"],
            &[CUE, "NEXT_QUEUED", "FIRST_DIRECT"],
        );
        assert_eq!(server.request_count(), 1);
        release.send(()).unwrap();
        screen.wait(&mut term, &["● ready"]);
        term.shutdown();
        let requests = server.recorded_requests();
        assert_eq!(requests.len(), 2);
        let primary = Pty::primary(&term.bytes);
        for text in ["FIRST_DIRECT", "NEXT_QUEUED"] {
            assert!(!requests[0].body.contains(text) && !primary.contains(text));
            assert_eq!(requests[1].body.matches(text).count(), 1);
        }
        assert!(
            requests[1].body.find("FIRST_DIRECT").unwrap()
                < requests[1].body.find("NEXT_QUEUED").unwrap()
        );
        assert_eq!(fs::read_to_string(keys).unwrap(), PROFILE);
        server.shutdown().await;
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn busy_steer_enter_never_steers_buffered_or_pasted_text_but_ctrl_s_still_works() {
    const PROFILE: &str = r#"{"prompt.steer.busy":"enter"}"#;
    for mode in ["mini", "tui"] {
        for pasted in [false, true] {
            let QueueFixture {
                _root,
                server,
                release,
                keys,
                mut term,
                mut screen,
            } = held_queue_with_profile(mode, PROFILE).await;
            if pasted {
                term.send(b"\x1b[200~HOLD_THIS_LINE\x1b[201~");
                screen.check(&mut term, &["HOLD_THIS_LINE"], &["Enter steers this turn"]);
                term.send(b"\r");
            } else {
                // A single write queues Enter before the new line's review frame.
                term.send(b"HOLD_THIS_LINE\r");
                screen.wait(&mut term, &["Draft kept", "HOLD_THIS_LINE"]);
            }
            screen.check(
                &mut term,
                &["HOLD_THIS_LINE"],
                &["Enter steers this turn", "Steer accepted"],
            );
            assert_eq!(server.request_count(), 1);
            term.send(b"\x13");
            screen.wait(&mut term, &["Steer accepted"]);
            release.send(()).unwrap();
            screen.wait(&mut term, &["● ready"]);
            term.shutdown();
            let requests = server.recorded_requests();
            assert_eq!(requests.len(), 2);
            assert!(!requests[0].body.contains("HOLD_THIS_LINE"));
            assert_eq!(requests[1].body.matches("HOLD_THIS_LINE").count(), 1);
            assert!(!Pty::primary(&term.bytes).contains("HOLD_THIS_LINE"));
            assert_eq!(fs::read_to_string(keys).unwrap(), PROFILE);
            server.shutdown().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn busy_steer_enter_preserves_idle_send_then_steers_the_held_turn_once() {
    const PROFILE: &str = r#"{"prompt.steer.busy":"enter"}"#;
    const CUE: &str = "Enter steers this turn";
    for mode in ["mini", "tui"] {
        let QueueFixture {
            _root,
            server,
            release,
            keys,
            mut term,
            mut screen,
        } = held_queue_with_profile(mode, PROFILE).await;
        term.send(b"STEER_TYPED");
        screen.wait(&mut term, &["STEER_TYPED", CUE]);
        term.send(b"\r\r");
        screen.check(&mut term, &["Steer accepted"], &[CUE]);
        assert_eq!(server.request_count(), 1);
        release.send(()).unwrap();
        screen.wait(&mut term, &["● ready"]);
        term.shutdown();
        let requests = server.recorded_requests();
        assert_eq!(requests.len(), 2);
        assert!(!requests[0].body.contains("STEER_TYPED"));
        assert_eq!(requests[1].body.matches("STEER_TYPED").count(), 1);
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains(CUE) && !primary.contains("STEER_TYPED"));
        assert_eq!(fs::read_to_string(keys).unwrap(), PROFILE);
        server.shutdown().await;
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
async fn session_undo_reviews_the_last_waiting_prompt_in_both_layouts() {
    let profile = r#"{"keybinds":{"session.undo":"<leader>u"}}"#;
    for mode in ["tui", "mini"] {
        let QueueFixture {
            _root,
            server,
            release,
            keys,
            mut term,
            mut screen,
        } = held_queue_with_profile(mode, profile).await;
        term.send(b"PRIVATE_FIRST\x11PRIVATE_SECOND\x11\x18u");
        screen.wait(
            &mut term,
            &[
                "Queued prompts",
                "2 paused",
                "PRIVATE_FIRST",
                "› 2  PRIVATE_SECOND",
            ],
        );
        term.send(b"\r");
        screen.check(
            &mut term,
            &["1 paused", "PRIVATE_FIRST", "PRIVATE_SECOND"],
            &["Queued prompts"],
        );
        term.send(b"_edited");
        screen.wait(&mut term, &["PRIVATE_SECOND_edited", "1 paused"]);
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
                "PRIVATE_SECOND_edited",
                "PRIVATE_FIRST",
            ],
        );
        term.shutdown();
        assert_eq!(server.request_count(), 1);
        assert!(!server.recorded_requests()[0].body.contains("PRIVATE_"));
        assert!(!Pty::primary(&term.bytes).contains("PRIVATE_"));
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_first_shortcut_requires_ctrl_k_before_restoring_or_pausing_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let QueueFixture {
            _root,
            server,
            release,
            keys,
            mut term,
            mut screen,
        } = held_queue_with_profile(mode, "{}").await;
        term.send(b"PRIVATE_FIRST\x11PRIVATE_SECOND\x11");
        screen.wait(&mut term, &["2 queued", "PRIVATE_FIRST", "PRIVATE_SECOND"]);
        // Type and erase a marker after each event. Every attempt starts
        // with an empty draft that would otherwise accept restoration.
        for (event, marker) in [
            (b"\x1b[107;6u".as_slice(), "CHECK_SHIFT"),
            (b"\x1b[107;13u", "CHECK_SUPER"),
            (b"\x1b[107;5:2u", "CHECK_HELD"),
            (b"\x1b[107;5:3u", "CHECK_RELEASE"),
        ] {
            term.send(event);
            term.send(marker.as_bytes());
            screen.wait(&mut term, &[marker]);
            let frame = screen.parser.screen().contents();
            assert!(
                frame.contains("2 queued") && !frame.contains("1 paused"),
                "{mode} {marker}"
            );
            term.send(&vec![0x7f; marker.len()]);
            screen.check(
                &mut term,
                &["2 queued", "PRIVATE_FIRST", "PRIVATE_SECOND"],
                &[marker],
            );
        }

        term.send(b"\x0b\x11");
        screen.check(
            &mut term,
            &["1 paused", "PRIVATE_FIRST", "PRIVATE_SECOND"],
            &["2 queued"],
        );
        term.send(b"_recovered");
        screen.wait(&mut term, &["PRIVATE_FIRST_recovered", "1 paused"]);
        release.send(()).unwrap();
        screen.wait(
            &mut term,
            &[
                if mode == "mini" {
                    "1 step"
                } else {
                    "Turn complete"
                },
                "PRIVATE_FIRST_recovered",
                "1 paused",
                "PRIVATE_SECOND",
            ],
        );
        term.shutdown();
        let requests = server.recorded_requests();
        assert_eq!(requests.len(), 1);
        assert!(!requests[0].body.contains("PRIVATE_"));
        assert!(!Pty::primary(&term.bytes).contains("PRIVATE_"));
        assert_eq!(fs::read_to_string(keys).unwrap(), "{}");
        server.shutdown().await;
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
fn visibility_shortcuts_never_reveal_hidden_text_through_old_or_modified_keys() {
    use opencode_core::MessagePart;
    for mode in ["tui", "mini"] {
        for remapped in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path();
            let (mut cmd, id) =
                Pty::session_fixture(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
            cmd.env("TERM", "xterm-kitty")
                .env("TERM_PROGRAM", "kitty")
                .args(["-s", &id.to_string()]);
            let paths =
                ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
            let keys = if remapped {
                r#"{"session.toggle.thinking":"f4","session.tool.details":"f5"}"#
            } else {
                r#"{"session.toggle.thinking":"none","session.tool.details":"none"}"#
            };
            fs::write(paths.data_dir.join("tui-keys.json"), keys).unwrap();
            let prefs = paths.data_dir.join("tui-view.json");
            let initial = r#"{"hide_thinking":true,"hide_tool_details":true}"#;
            fs::write(&prefs, initial).unwrap();
            let db = SqliteRepository::open(database_path(&paths)).unwrap();
            db.append_message(&Message::new(
                id,
                Role::Assistant,
                vec![
                    MessagePart::reasoning("PRIVATE_THOUGHT", None),
                    MessagePart::text("VISIBLE_ANSWER"),
                ],
                opencode_core::now_millis() + 5,
            ))
            .unwrap();
            let before = db.load_messages(id).unwrap();
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.check(&mut term, &["VISIBLE_ANSWER"], &["PRIVATE_THOUGHT"]);
            term.send(b"KEEP_DRAFT\x1bOR");
            screen.check(
                &mut term,
                &["Transcript display", "Thinking", "Tool details"],
                &["Thinking · F6", "Tool details · F7"],
            );
            if remapped {
                screen.wait(&mut term, &["Thinking · F4", "Tool details · F5"]);
            }
            term.send(b"\x1b[17~\x1b[18~\x1b[27u_OLD");
            screen.check(&mut term, &["KEEP_DRAFT_OLD"], &["Transcript display"]);
            assert_eq!(fs::read_to_string(&prefs).unwrap(), initial);
            term.send(b"\x1b[17;9~\x1b[18;9~_MOD");
            screen.wait(&mut term, &["KEEP_DRAFT_OLD_MOD"]);
            assert_eq!(fs::read_to_string(&prefs).unwrap(), initial);
            assert!(!String::from_utf8_lossy(&term.bytes).contains("PRIVATE_THOUGHT"));

            if remapped {
                term.send(b"\x1bOR");
                screen.wait(&mut term, &["Transcript display", "Thinking · F4"]);
                term.send(b"\x1bOS\x1b[27u_A");
                screen.check(
                    &mut term,
                    &["KEEP_DRAFT_OLD_MOD_A", "PRIVATE_THOUGHT"],
                    &["Transcript display"],
                );
                let read = || {
                    serde_json::from_slice::<serde_json::Value>(&fs::read(&prefs).unwrap()).unwrap()
                };
                assert_eq!(read()["hide_thinking"], false);
                assert_eq!(read()["hide_tool_details"], true);

                term.send(b"\x1bOR");
                screen.wait(&mut term, &["Transcript display", "Tool details · F5"]);
                term.send(b"\x1bOS\x1b[15~\x1bOR_B");
                screen.check(
                    &mut term,
                    &["KEEP_DRAFT_OLD_MOD_A_B", "VISIBLE_ANSWER"],
                    &["Transcript display", "PRIVATE_THOUGHT"],
                );
                assert_eq!(read()["hide_thinking"], true);
                assert_eq!(read()["hide_tool_details"], false);
            }
            term.shutdown();
            assert_eq!(db.load_messages(id).unwrap(), before);
            let primary = Pty::primary(&term.bytes);
            for text in ["KEEP_DRAFT", "PRIVATE_THOUGHT", "VISIBLE_ANSWER"] {
                assert!(!primary.contains(text));
            }
        }
    }
}

#[test]
fn live_attachment_hints_match_settings_results_and_paste_controls_in_both_layouts() {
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
        let profile = r#"{"leader":"f11","prompt.images.view":"f5","session.media.view":"f6"}"#;
        fs::write(&keys, profile).unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(id).unwrap();
        cmd.args(["-s", &id.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"\x1b[200~BEFORE_FOLD\nPRIVATE_FOLD\nAFTER_FOLD\x1b[201~");
        screen.check(
            &mut term,
            &["[Pasted 3 lines]", "F11 V show paste"],
            &["Ctrl+X V", "PRIVATE_FOLD"],
        );
        term.send(b"\x1b[23~v");
        screen.check(
            &mut term,
            &["PRIVATE_FOLD", "F11 V fold paste"],
            &["Ctrl+X V"],
        );
        term.send(b"\x1b[23~v");
        screen.check(
            &mut term,
            &["[Pasted 3 lines]", "F11 V show paste"],
            &["PRIVATE_FOLD"],
        );
        for (query, name, label) in [
            (
                "image previews f5",
                "Image previews",
                "F5 opens the full preview",
            ),
            (
                "session images f6",
                "Session images",
                "F6 opens attachments",
            ),
            (
                "paste summary f11",
                "Paste summary",
                "F11 V reveals folded pastes",
            ),
        ] {
            term.send(format!("\x10{query}").as_bytes());
            screen.wait(&mut term, &["Commands", &format!("{query}▌"), name]);
            term.send(b"\r");
            let stale = ["Ctrl+X V", "Ctrl+X I", "PRIVATE_FOLD"];
            screen.check(
                &mut term,
                &["Transcript display", &format!("› {name}"), label],
                &stale,
            );
            term.send(format!("/{query}").as_bytes());
            screen.check(
                &mut term,
                &["Search settings · 1 match", &format!("› {name}"), label],
                &stale,
            );
            term.send(b"\x12");
            screen.check(&mut term, &["Reset one setting", name, label], &stale);
            term.send(b"\x1b");
            screen.wait(&mut term, &["Search settings", &format!("› {name}")]);
            term.send(format!("\x15{} ctrl+x", name.to_lowercase()).as_bytes());
            screen.wait(&mut term, &["No matching settings"]);
            term.send(b"\x1bOR");
            screen.check(
                &mut term,
                &["[Pasted 3 lines]", "F11 V show paste"],
                &["PRIVATE_FOLD", "Search settings"],
            );
        }
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        assert!(!paths.data_dir.join("tui-view.json").exists());
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("PRIVATE_FOLD") && !primary.contains("image previews f5"));
    }
}

#[test]
fn chat_copy_profiles_review_the_loaded_chat_only_and_preserve_the_draft() {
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
        let profile = r#"{"keybinds":{"messages_copy":"<leader>y","session_copy":"<leader>h","session.copy.id":"<leader>i"}}"#;
        fs::write(&keys, profile).unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(id).unwrap();
        cmd.args(["-s", &id.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"COPY_DRAFT");
        screen.wait(&mut term, &["COPY_DRAFT"]);
        term.send(b"\x18h");
        screen.check(
            &mut term,
            &[
                "Copy session transcript",
                &id.to_string(),
                "Only loaded",
                "Ctrl+Y Copy transcript",
                "Esc Cancel",
            ],
            &["COPY_DRAFT", "RECENT_REPLY"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["COPY_DRAFT", "RECENT_REPLY"],
            &["Copy session transcript"],
        );
        for (query, title, key) in [
            ("messages.copy", "Copy reply or chat", "Ctrl+X Y"),
            ("session.copy.id", "Copy session ID", "Ctrl+X I"),
            ("session.copy", "Copy session transcript", "Ctrl+X H"),
        ] {
            term.send(format!("\x10{query}").as_bytes());
            screen.wait(&mut term, &["Commands", title, key, &format!("{query}▌")]);
            term.send(b"\x1b");
            screen.check(&mut term, &["COPY_DRAFT"], &["Commands"]);
        }
        term.send(b"\x18h");
        screen.wait(&mut term, &["Ctrl+Y Copy transcript"]);
        term.send(b"\x1b[200~DO NOT COPY\x1b[201~");
        screen.check(
            &mut term,
            &["Review interrupted"],
            &["Ctrl+Y Copy transcript", "DO NOT COPY"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["COPY_DRAFT"],
            &["Review interrupted", "DO NOT COPY"],
        );
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        let primary = Pty::primary(&term.bytes);
        for private in [
            "COPY_DRAFT",
            "DO NOT COPY",
            "Ctrl+Y Copy transcript",
            "messages.copy",
        ] {
            assert!(!primary.contains(private), "{private}");
        }
        assert!(!term.bytes.windows(5).any(|bytes| bytes == b"\x1b]52;"));
    }
}

#[test]
fn editor_context_profile_keeps_file_context_search_and_reset_hints_in_sync() {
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
        let profile =
            r#"{"leader":"f11","prompt_editor_context_clear":"f5","session.list":"<leader>a"}"#;
        fs::write(&keys, profile).unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(id).unwrap();
        cmd.args(["-s", &id.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"CONTEXT_DRAFT\x10file context f5");
        screen.wait(&mut term, &["Commands", "file context f5▌", "File context"]);
        term.send(b"\r");
        let stale = [
            "Ctrl+X H",
            "Ctrl+X A",
            "F11 H",
            "F11 A",
            "reviews saved lines",
        ];
        screen.check(
            &mut term,
            &["Transcript display", "› File context", "F5 clears"],
            &stale,
        );
        term.send(b"/file context f5");
        screen.check(
            &mut term,
            &[
                "Search settings · 1 match",
                "file context f5▏",
                "› File context",
                "F5 clears",
            ],
            &stale,
        );
        term.send(b"\x12");
        screen.check(
            &mut term,
            &["Reset one setting", "File context", "F5 clears"],
            &stale,
        );
        term.send(b"\x1b");
        screen.wait(&mut term, &["Search settings", "› File context"]);
        term.send(b"\x15file context ctrl+x");
        screen.wait(&mut term, &["file context ctrl+x▏", "No matching settings"]);
        term.send(b"\x1bOR");
        screen.check(&mut term, &["CONTEXT_DRAFT"], &["Search settings"]);
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        assert!(!paths.data_dir.join("tui-view.json").exists());
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("CONTEXT_DRAFT") && !primary.contains("file context f5"));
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

#[test]
fn grouped_shortcuts_follow_the_visible_profile_and_keep_editing_private_in_both_layouts() {
    let profile = r#"{"keybinds":{
        "which-key.toggle":"f5",
        "which-key.layout.toggle":"f6",
        "which-key.group.next":"f7",
        "which-key.pending.toggle":"f10",
        "session.new":"f7"
    }}"#;
    for mode in ["mini", "tui"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (mut cmd, id) =
            Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        fs::write(&keys, profile).unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let original = db.load_messages(id).unwrap();
        cmd.args(["-s", &id.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"KEYS_UNSENT");
        screen.wait(&mut term, &["KEYS_UNSENT"]);
        term.send(b"\x1b[15~");
        screen.wait(&mut term, &["All keys", "Compact"]);
        term.send(b"\x1b[18~");
        screen.wait(&mut term, &["Changes", "New session"]);
        term.send(b"\x1b[17~");
        screen.wait(&mut term, &["Details", "which-key.group.next"]);
        term.send(b"\x1b[21~");
        screen.wait(&mut term, &["Prefix", "Details"]);
        term.send(b"\x1b[21~");
        screen.wait(&mut term, &["Changes", "Details"]);
        term.send(b"\x1b[1;7D");
        screen.wait(&mut term, &["All keys", "Details"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["KEYS_UNSENT", "RECENT_REPLY"], &["All keys"]);
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), original);
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        assert!(!Pty::primary(&term.bytes).contains("KEYS_UNSENT"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn palette_return_recovers_a_stranded_draft_once_on_a_keyboard_only_terminal() {
    const PROFILE: &str = r#"{"keybinds":{
        "prompt.history.previous":"f5",
        "prompt.history.next":false,
        "session.list":"ctrl+down",
        "command.palette.show":"f6"
    }}"#;
    for mode in ["mini", "tui"] {
        let QueueFixture {
            _root,
            server,
            release,
            keys,
            mut term,
            mut screen,
        } = held_queue_with_input(mode, PROFILE, true).await;
        release.send(()).unwrap();
        screen.wait(&mut term, &["● ready", "All done"]);
        let path = _root.path().join("project").join("parked.pdf");
        fs::write(&path, b"%PDF-1.7\nPRIVATE_DATA\n%%EOF").unwrap();
        term.send(b"/attach parked.pdf\r");
        screen.wait(&mut term, &["1 staged", "1 parked.pdf"]);
        fs::remove_file(path).unwrap();
        term.send(b"LOCAL_DRAFT\x1b[200~ONE\nHIDDEN_PASTE\nTHREE\x1b[201~");
        screen.check(
            &mut term,
            &["LOCAL_DRAFT[Pasted 3 lines]"],
            &["HIDDEN_PASTE", "PRIVATE_DATA"],
        );
        term.send(b"\x1b[15~");
        term.wait_for_draft_frame("hold this response");
        screen.check(&mut term, &["hold this response"], &["LOCAL_DRAFT"]);
        // Down no longer navigates history. Ctrl+Down belongs to Sessions.
        term.send(b"\x1b[B\x1b[1;5B");
        screen.check(&mut term, &["sessions · newest first"], &["LOCAL_DRAFT"]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["hold this response"],
            &["sessions · newest first"],
        );
        term.send(b"\x1b[20~");
        screen.check(
            &mut term,
            &["Return to your draft", "Return to draft"],
            &["↓ before", "LOCAL_DRAFT"],
        );
        term.send(b"\x1b[17~Return to draft");
        screen.check(
            &mut term,
            &["Commands", "restore your original draft"],
            &["LOCAL_DRAFT", "HIDDEN_PASTE"],
        );
        term.send(b"\r\r");
        term.wait_for_draft_frame("LOCAL_DRAFT");
        screen.check(
            &mut term,
            &["LOCAL_DRAFT[Pasted 3 lines]", "1 parked.pdf"],
            &["Commands ·", "HIDDEN_PASTE", "PRIVATE_DATA"],
        );
        term.shutdown();
        assert_eq!(fs::read_to_string(keys).unwrap(), PROFILE);
        assert_eq!(server.request_count(), 1);
        let public = Pty::primary(&term.bytes);
        for text in [
            "LOCAL_DRAFT",
            "HIDDEN_PASTE",
            "parked.pdf",
            "PRIVATE_DATA",
            "hold this response",
        ] {
            assert!(!public.contains(text), "{mode}");
        }
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn palette_history_reaches_both_directions_after_the_arrows_are_claimed() {
    const PROFILE: &str = r#"{"keybinds":{
        "prompt.history.previous":false,
        "prompt.history.next":false,
        "model.list":"ctrl+up",
        "session.list":"ctrl+down",
        "command.palette.show":"f6"
    }}"#;
    for mode in ["mini", "tui"] {
        let QueueFixture {
            _root,
            server,
            release,
            keys,
            mut term,
            mut screen,
        } = held_queue_with_input(mode, PROFILE, true).await;
        release.send(()).unwrap();
        screen.wait(&mut term, &["● ready", "All done"]);
        term.send(b"PARKED_LOCAL_DRAFT\x1b[A");
        screen.wait(&mut term, &["PARKED_LOCAL_DRAFT"]);
        term.send(b"\x1b[1;5A");
        screen.wait(&mut term, &["Search models"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["PARKED_LOCAL_DRAFT"], &["Search models"]);
        term.send(b"\x1b[17~prompt.history.previous");
        screen.check(
            &mut term,
            &["Previous prompt history", "Recall an earlier prompt"],
            &["No matches"],
        );
        term.send(b"\r\r");
        term.wait_for_draft_frame("hold this response");
        screen.check(
            &mut term,
            &["hold this response"],
            &["PARKED_LOCAL_DRAFT", "Commands ·"],
        );
        assert_eq!(server.request_count(), 1);
        term.send(b"\x10prompt.history.next");
        screen.check(
            &mut term,
            &["Next prompt history", "Recall a later prompt"],
            &["No matches"],
        );
        term.send(b"\r\r");
        term.wait_for_draft_frame("PARKED_LOCAL_DRAFT");
        screen.check(&mut term, &["PARKED_LOCAL_DRAFT"], &["Commands ·"]);
        term.shutdown();
        assert_eq!(fs::read_to_string(keys).unwrap(), PROFILE);
        assert_eq!(server.request_count(), 1);
        let public = Pty::primary(&term.bytes);
        for text in [
            "PARKED_LOCAL_DRAFT",
            "hold this response",
            "prompt.history.",
        ] {
            assert!(!public.contains(text));
        }
    }
}
