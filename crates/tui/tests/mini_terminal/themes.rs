use super::*;

#[test]
fn themes_heading_filters_previews_and_cancels_without_saving() {
    for mode in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (mut command, id) =
            Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
        command.args(["-s", &id.to_string()]);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"/themes\r");
        let initial = ["Search themes · Find › ▏", "High contrast", "Copper Tide"];
        screen.wait(&mut term, &initial);
        term.send(b"high");
        screen.check(
            &mut term,
            &["Search themes · Find › high▏", "High contrast", "Preview"],
            &["Copper Tide"],
        );
        term.send(b"\x15");
        screen.wait(&mut term, &initial);
        term.send(b"\x1b");
        screen.check(&mut term, &["RECENT_REPLY"], &["Search themes"]);
        term.shutdown();
        assert!(!paths.data_dir.join("tui-view.json").exists());
        assert!(!Pty::primary(&term.bytes).contains("Find › high"));
    }
}

fn syntax(screen: &WorkbenchScreen) -> (vt100::Color, vt100::Color) {
    let grid = screen.parser.screen();
    let (rows, cols) = grid.size();
    for row in 0..rows.get() {
        for col in 0..cols.get() {
            if let Some(cell) = grid.cell(row, col).filter(|c| c.contents() == "λ") {
                return (cell.fgcolor(), cell.bgcolor());
            }
        }
    }
    panic!("syntax comment missing from {}", grid.contents());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn theme_switch_recolors_a_streaming_fence_and_the_finished_reply_in_both_layouts() {
    for mode in ["tui", "mini"] {
        live_fence(mode, false).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slash_theme_search_previews_and_cancels_then_restylizes_a_live_fence_and_completed_table()
{
    for mode in ["tui", "mini"] {
        live_fence(mode, true).await;
    }
}

async fn live_fence(mode: &str, picker: bool) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("themes.jsonl");
    let mut answer: serde_json::Value = serde_json::from_str(
        include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
            .lines()
            .nth(3)
            .unwrap(),
    )
    .unwrap();
    let frames = answer["sse_frames"].as_array_mut().unwrap();
    for (frame, chunk) in frames[2..=4].iter_mut().zip([
        "```rust\nlet value = 42; // note λ\n",
        "```\n\n| start | end |\n|---|---|\n| 1 | 2 |\n\n",
        "Done.",
    ]) {
        let data = serde_json::json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":chunk}});
        *frame = serde_json::Value::String(format!("event: content_block_delta\ndata: {data}\n\n"));
    }
    fs::write(&path, format!("{answer}\n")).unwrap();
    let (arrived, ready) = tokio::sync::oneshot::channel();
    let (release, held) = tokio::sync::oneshot::channel();
    let server =
        MockCassetteServer::start_with_frame_gates(path, vec![Some((3, (arrived, held)))]).await;
    let (mut cmd, id) =
        Pty::session_fixture(root, server.base_url(), &[mode], None, None, None, None);
    cmd.args(["-s", &id.to_string()]);
    let mut term = Pty::attach(cmd, false);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["RECENT_REPLY"]);
    term.send(b"Show a fence\r");
    screen.wait(&mut term, &["// note λ"]);
    tokio::time::timeout(Duration::from_secs(12), ready)
        .await
        .unwrap()
        .unwrap();
    let normal = syntax(&screen);
    assert_eq!(normal.1, vt100::Color::Rgb(19, 23, 31));
    if picker {
        term.send(b"/themes");
        screen.wait(&mut term, &["/themes"]);
        term.send(b"\r");
        screen.wait(&mut term, &["Search themes", "High contrast"]);
        term.send(b"high");
        screen.check(
            &mut term,
            &["Find › high▏", "High contrast", "Preview"],
            &["Copper Tide"],
        );
        term.send(b"\x1b");
        screen.check(&mut term, &["// note λ"], &["Search themes"]);
        // A read may end between clearing the picker title and
        // repainting the fence. Observe the next composer edit too.
        term.send(b"back");
        screen.check(
            &mut term,
            &["back", "// note λ"],
            &["Search themes", "Done."],
        );
        assert_eq!(syntax(&screen), normal);
        term.send(b"\x7f\x7f\x7f\x7f/themes\r");
        screen.wait(&mut term, &["Search themes"]);
        term.send(b"contrast");
        screen.check(
            &mut term,
            &["Find › contrast▏", "High contrast", "Preview"],
            &["Copper Tide"],
        );
        term.send(b"\r");
        screen.check(&mut term, &["// note λ"], &["Search themes", "Done."]);
    }
    term.send(b"keep draft");
    screen.wait(&mut term, &["keep draft"]);
    if !picker {
        term.send(b"\x1bOR\x1b[F");
        screen.wait(&mut term, &["Terminal colors", "Auto follows"]);
        term.send(b"\x1b[D\x1b[D");
        screen.wait(&mut term, &["Terminal colors", "High contrast"]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["keep draft", "// note λ"],
            &["Terminal colors", "Done."],
        );
    }
    let contrast = syntax(&screen);
    assert_ne!(contrast.0, normal.0);
    assert_eq!(contrast.1, vt100::Color::Rgb(3, 6, 10));
    release.send(()).unwrap();
    screen.wait(&mut term, &["Done.", "ready", "// note λ", "keep draft"]);
    assert_eq!(syntax(&screen), contrast);
    screen.wait(&mut term, &["start", "end", "Done."]);
    if picker {
        term.send(b"\x10theme.switch");
        screen.wait(&mut term, &["Switch theme", "theme.switch"]);
        term.send(b"\r");
        screen.wait(&mut term, &["Search themes", "High contrast"]);
        term.send(b"copper");
        screen.check(
            &mut term,
            &["Find › copper▏", "Copper Tide", "Preview"],
            &["High contrast"],
        );
        term.send(b"\r");
        screen.check(
            &mut term,
            &["keep draft", "start", "end", "// note λ", "Done."],
            &["Search themes"],
        );
        term.send(b"!");
        screen.check(
            &mut term,
            &["keep draft!", "start", "end", "// note λ", "Done."],
            &["Search themes"],
        );
    } else {
        term.send(b"\x1bOR\x1b[F");
        screen.wait(&mut term, &["Terminal colors", "High contrast"]);
        term.send(b"\x1b[C");
        screen.wait(&mut term, &["Terminal colors", "Copper Tide"]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["Done.", "// note λ", "keep draft"],
            &["Terminal colors"],
        );
    }
    assert_eq!(syntax(&screen), normal);
    term.shutdown();
    let paths =
        ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
    let prefs: serde_json::Value =
        serde_json::from_slice(&fs::read(paths.data_dir.join("tui-view.json")).unwrap()).unwrap();
    assert_eq!(prefs["colors"], "always");
    assert_eq!(server.request_count(), 1);
    for hidden in ["Show a fence", "// note", "keep draft"] {
        assert!(!Pty::primary(&term.bytes).contains(hidden));
    }
    server.shutdown().await;
}

#[test]
fn automatic_light_canvas_obeys_launch_overrides_and_saves_only_an_explicit_pick() {
    for mode in ["tui", "mini"] {
        for (hint, flag, no_color, expected) in [
            ("0;15", None, None, Some("48;2;250;249;246")),
            ("0;15", Some("--color=always"), None, Some("48;2;15;18;24")),
            (
                "15;0",
                Some("--color=light"),
                Some("1"),
                Some("48;2;250;249;246"),
            ),
            ("0;15", None, Some("1"), None),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let (mut command, id) = Pty::session_fixture(
                root,
                "http://127.0.0.1:1",
                &[mode],
                no_color,
                None,
                None,
                None,
            );
            if let Some(flag) = flag {
                command.arg(flag);
            }
            command.env("COLORFGBG", hint).args(["-s", &id.to_string()]);
            let paths = ConfigPaths::from_roots(
                root.join("config"),
                root.join("data"),
                root.join("project"),
            );
            let prefs = paths.data_dir.join("tui-view.json");
            let mut term = Pty::attach(command, false);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["RECENT_REPLY"]);
            let initial = String::from_utf8_lossy(&term.bytes);
            if let Some(canvas) = expected {
                assert!(initial.contains(canvas), "{mode}, {flag:?}, {canvas}");
            } else {
                assert!(!initial.contains("48;2;") && !initial.contains("38;2;"));
            }
            assert!(!initial.contains("\x1b]11;?"));
            assert!(!prefs.exists());
            if flag.is_none() && no_color.is_none() {
                term.send(b"/themes light\r");
                screen.wait(
                    &mut term,
                    &["Search themes", "Copper Tide Light", "Preview"],
                );
                term.send(b"\r");
                screen.check(&mut term, &["RECENT_REPLY"], &["Search themes"]);
                term.send(b"still editing");
                screen.wait(&mut term, &["still editing"]);
                let saved: serde_json::Value =
                    serde_json::from_slice(&fs::read(prefs).unwrap()).unwrap();
                assert_eq!(saved["colors"], "light");
            }
            term.shutdown();
        }
    }
}

#[test]
fn theme_actions_switch_persist_unlock_and_keep_the_draft_in_full_and_mini() {
    for mode in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (mut command, id) =
            Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
        command
            .env("COLORFGBG", "0;15")
            .args(["-s", &id.to_string()]);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let prefs = paths.data_dir.join("tui-view.json");
        let read =
            || -> serde_json::Value { serde_json::from_slice(&fs::read(&prefs).unwrap()).unwrap() };
        fs::write(
            paths.data_dir.join("tui-keys.json"),
            r#"{"theme.switch":"f7","theme.switch_mode":"f5","theme.mode.lock":"f6"}"#,
        )
        .unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"KEEP_DRAFT\x10theme.mode.lock");
        screen.wait(&mut term, &["Lock theme mode", "theme.mode.lock"]);
        assert!(!prefs.exists());
        term.send(b"\r");
        screen.check(&mut term, &["KEEP_DRAFT"], &["Lock theme mode"]);
        assert_eq!(read()["colors"], "light");
        term.send(b"\x1b[15~");
        term.send(b"!");
        screen.wait(&mut term, &["KEEP_DRAFT!"]);
        assert_eq!(read()["colors"], "always");
        term.send(b"\x10theme.switch_mode");
        screen.wait(&mut term, &["Switch to light mode", "theme.switch_mode"]);
        term.send(b"\r");
        screen.check(&mut term, &["KEEP_DRAFT!"], &["Switch to light mode"]);
        assert_eq!(read()["colors"], "light");
        term.send(b"\x1b[17~");
        term.send(b"?");
        screen.wait(&mut term, &["KEEP_DRAFT!?"]);
        // The store omits defaults, so unlocking must remove the override.
        assert!(read().get("colors").is_none());
        term.send(b"\x10theme.mode.lock");
        screen.check(
            &mut term,
            &["Lock theme mode", "theme.mode.lock"],
            &["Unlock theme mode"],
        );
        term.send(b"\x1b");
        screen.check(&mut term, &["KEEP_DRAFT!?"], &["Lock theme mode"]);
        term.send(b"\x1b[18~");
        screen.wait(&mut term, &["Search themes", "Copper Tide Light"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["KEEP_DRAFT!?"], &["Search themes"]);
        term.shutdown();
        assert!(!String::from_utf8_lossy(&term.bytes).contains("\x1b]11;?"));
    }
}

#[test]
fn system_palette_uses_native_defaults_without_queries_in_full_and_mini() {
    for mode in ["tui", "mini"] {
        for source in ["launch", "saved", "preview"] {
            let root = tempfile::tempdir().unwrap();
            let (mut command, id) = Pty::session_fixture(
                root.path(),
                "http://127.0.0.1:1",
                &[mode],
                (source == "launch").then_some("1"),
                (source == "saved").then_some("system"),
                None,
                None,
            );
            if source == "launch" {
                command.arg("--color=system");
            }
            command.args(["-s", &id.to_string()]);
            let paths = ConfigPaths::from_roots(
                root.path().join("config"),
                root.path().join("data"),
                root.path().join("project"),
            );
            let prefs = paths.data_dir.join("tui-view.json");
            let mut term = Pty::attach(command, false);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["RECENT_REPLY"]);
            if source == "preview" {
                term.send(b"/themes system\r");
                screen.wait(&mut term, &["Search themes", "System palette", "Preview"]);
                assert!(!prefs.exists());
                term.send(b"\r");
                screen.check(&mut term, &["RECENT_REPLY"], &["Search themes"]);
            }
            term.send(b"still typing");
            screen.wait(&mut term, &["still typing"]);
            let grid = screen.parser.screen();
            let (rows, cols) = grid.size();
            let mut accent = false;
            for row in 0..rows.get() {
                for col in 0..cols.get() {
                    let cell = grid.cell(row, col).unwrap();
                    assert_eq!(
                        cell.bgcolor(),
                        vt100::Color::Default,
                        "{mode} {source} at {row} {col}"
                    );
                    assert!(!matches!(cell.fgcolor(), vt100::Color::Rgb(..)));
                    accent |= cell.fgcolor() == vt100::Color::Idx(5);
                }
            }
            assert!(accent, "{mode} {source}");
            if source == "launch" {
                assert!(!prefs.exists());
            } else {
                let saved: serde_json::Value =
                    serde_json::from_slice(&fs::read(&prefs).unwrap()).unwrap();
                assert_eq!(saved["colors"], "system");
            }
            term.shutdown();
            let all = String::from_utf8_lossy(&term.bytes);
            for query in ["\x1b]4;", "\x1b]10;?", "\x1b]11;?"] {
                assert!(!all.contains(query));
            }
            assert!(!Pty::primary(&term.bytes).contains("still typing"));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn system_palette_survives_the_command_menu_and_a_first_response() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let (mut cmd, db, turns, titles) = continue_fixture(root.path(), true).await;
        cmd.args([mode, "--color=system"]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        let check = |view: &WorkbenchScreen, menu: bool| {
            let grid = view.parser.screen();
            let (rows, cols) = grid.size();
            let mut reversed = false;
            let mut palette = false;
            for row in 0..rows.get() {
                for col in 0..cols.get() {
                    let cell = grid.cell(row, col).unwrap();
                    assert_eq!(cell.bgcolor(), vt100::Color::Default);
                    assert!(!matches!(cell.fgcolor(), vt100::Color::Rgb(..)));
                    palette |= matches!(cell.fgcolor(), vt100::Color::Idx(1..=6));
                    reversed |= cell.inverse() && cell.bold() && !cell.contents().trim().is_empty();
                }
            }
            assert!(palette && (!menu || reversed), "{mode} {}", grid.contents());
        };
        screen.wait(&mut term, &["fixture"]);
        check(&screen, false);
        term.send(b"Review palette");
        screen.wait(&mut term, &["Review palette"]);
        term.send(b"\x10");
        screen.wait(
            &mut term,
            &["Commands · 1/", "▌Search commands", "Switch session"],
        );
        check(&screen, true);
        term.send(b"\x1b");
        screen.check(&mut term, &["Review palette"], &["Search commands"]);
        term.send(b"\r");
        screen.wait(&mut term, &["All done", "● ready"]);
        check(&screen, false);
        term.shutdown();
        assert_eq!(turns.request_count(), 1);
        assert_eq!(db.list_sessions().unwrap().len(), 1);
        assert!(!Pty::primary(&term.bytes).contains("Review palette"));
        turns.shutdown().await;
        titles.shutdown().await;
    }
}
