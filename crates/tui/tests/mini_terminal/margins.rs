use super::*;
use opencode_core::MessagePart;
use serde_json::json;

const PATH: &str =
    "src/components/navigation/sidebar/sections/project-tree/expanded-folder-row.tsx";
const FORMULAS: &str = concat!(
    "~~~latex\nx^2\n~~~\n\nThat is the area.\n\n",
    "~~~latex\n\\sqrt{x}\n~~~\n\n~~~latex\na+b\n~~~\n\n",
    "- parse\n- render\n\n~~~mermaid\nflowchart LR\n  A --> B\n~~~",
);

fn verify(term: &mut Pty, width: u16, parsed: usize) {
    let mut screen = WorkbenchScreen {
        parser: vt100::Parser::new(50.try_into().unwrap(), width.try_into().unwrap(), 0),
        parsed,
    };
    screen.check(
        term,
        &[
            "Rename every",
            "component",
            "write src/components",
            "edit src/components",
            "apply_patch",
            "│ x²",
            "That is the area.",
            "│ √x",
            "│ a+b",
            "• render",
            "│ A │───▶│ B │",
            "└───┘    └───┘",
        ],
        &["HIDDEN_ARGUMENT", "permission required", "Outcome unknown"],
    );
    let rows = screen.parser.screen().rows(0, width).collect::<Vec<_>>();
    let at = |part: &str| {
        rows.iter()
            .position(|row| row.contains(part))
            .unwrap_or_else(|| panic!("missing {part}: {rows:?}"))
    };
    let first = at("Rename every");
    let last = at("└───┘    └───┘");
    assert!(first < at("component") && at("component") < at("write src/components"));
    for (line, tail) in screen
        .parser
        .screen()
        .rows(width - 2, 2)
        .enumerate()
        .take(last + 1)
        .skip(first)
    {
        assert!(
            tail.trim().is_empty(),
            "occupied margin in {:?}",
            rows[line]
        );
    }
    assert_eq!(at("│ x²") + 2, at("That is the area."));
    assert_eq!(at("│ √x") + 2, at("│ a+b"));
    assert_eq!(at("• render") + 2, at("┌───┐    ┌───┐"));
}

#[test]
fn git_graph_private_replay_resizes_to_whole_fences_and_keeps_markdown_source() {
    let body = concat!(
        "~~~mermaid\ngitGraph\ncommit id: root\nbranch topic\ncommit id: change\n",
        "checkout main\ncommit id: before\nmerge topic id: integrate\n~~~\n",
        "~~~mermaid\ngitGraph\ncommit id: second\nmerge missing id: rejected\n~~~\n",
        "~~~mermaid\ngitGraph\ncommit id: unfinished",
    );
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let (mut cmd, id) =
            Pty::session_fixture(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        cmd.args(["-s", &id.to_string()]);
        let paths = ConfigPaths::from_roots(
            dir.join("config"),
            dir.join("data"),
            canonicalize_workspace(&dir.join("project")).unwrap(),
        );
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let now = opencode_core::now_millis();
        db.append_message(&Message::text(id, Role::User, "Review changes", now))
            .unwrap();
        db.append_message(&Message::text(id, Role::Assistant, body, now + 1))
            .unwrap();
        let before = db.load_messages(id).unwrap();
        let mut term = Pty::attach_with_size(cmd, false, geometry(50, 120));
        let merge = "◆ main:integrate ← main:before + topic:change [HEAD]";
        let raw = "merge topic id: integrate";
        for width in [120, 48, 120] {
            let parsed = term.bytes.len();
            if parsed != 0 {
                term.resize(50, width);
            }
            let mut screen = WorkbenchScreen {
                parser: vt100::Parser::new(50.try_into().unwrap(), width.try_into().unwrap(), 0),
                parsed,
            };
            let (present, absent) = if width == 120 {
                (merge, raw)
            } else {
                (raw, merge)
            };
            screen.check(
                &mut term,
                &[
                    present,
                    "merge missing id: rejected",
                    "commit id: unfinished",
                ],
                &[absent],
            );
            if width == 120 && parsed != 0 {
                term.send(b"/settings markdown\r");
                screen.wait(&mut term, &["Markdown", "Rendered"]);
                term.send(b"\r\x1b[C");
                screen.wait(&mut term, &["Markdown", "Source"]);
                // The source behind Settings can already satisfy the
                // content check. Wait for Escape to dismiss the overlay
                // before sending Ctrl+C, otherwise the two inputs can
                // arrive as one Alt-modified keystroke.
                term.send(b"\x1b");
                screen.check(
                    &mut term,
                    &["~~~mermaid", raw, "branch topic", "commit id: root"],
                    &[merge, "Markdown", "Source"],
                );
            }
        }
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        for private in [
            "gitGraph",
            "topic:change",
            "main:integrate",
            "merge missing",
            "unfinished",
        ] {
            assert!(!public.contains(private));
        }
        assert_eq!(db.load_messages(id).unwrap(), before);
    }
}

#[test]
fn narrow_replay_keeps_the_right_margin_and_fence_spacing_on_each_resize() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let (mut cmd, _) =
            Pty::session_fixture(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths = ConfigPaths::from_roots(
            dir.join("config"),
            dir.join("data"),
            canonicalize_workspace(&dir.join("project")).unwrap(),
        );
        fs::write(
            paths.data_dir.join("tui-view.json"),
            r#"{"verbosity":"high","scrollbar":false}"#,
        )
        .unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let chat = db
            .create_session(
                &NewSession::new(normalize_path(&paths.workspace_root), "fixture")
                    .with_title("Margin review"),
            )
            .unwrap();
        cmd.args(["-s", &chat.id.to_string()]);
        for (at,role,parts) in [
            (1,Role::User,vec![MessagePart::text("Rename every expanded folder row in the project tree so that the sidebar and the file picker share one component")]),
            (2,Role::Assistant,vec![
                MessagePart::tool_call("w","write",json!({"path":PATH,"content":"HIDDEN_ARGUMENT"})),
                MessagePart::tool_call("e","edit",json!({"path":PATH,"old_string":"a","new_string":"HIDDEN_ARGUMENT"})),
                MessagePart::tool_call("p","apply_patch",json!({"patch":"HIDDEN_ARGUMENT"}))
            ]),
            (1002,Role::Tool,vec![
                MessagePart::tool_result("w","write","Saved",false,false),
                MessagePart::tool_result("e","edit","Edited",false,false),
                MessagePart::tool_result("p","apply_patch",format!("Deleted {PATH}"),false,false),
            ]),
            (1003,Role::Assistant,vec![MessagePart::text(FORMULAS)]),
        ] {
            db.append_message(&Message::new(chat.id,role,parts,chat.created_at+at)).unwrap();
        }
        let before = db.load_messages(chat.id).unwrap();
        let mut term = Pty::attach_with_size(cmd, false, geometry(50, 60));
        verify(&mut term, 60, 0);
        for width in [49, 60] {
            let offset = term.bytes.len();
            term.resize(50, width);
            verify(&mut term, width, offset);
        }
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        for private in [
            "Rename every",
            "src/components",
            "That is the area.",
            "HIDDEN_ARGUMENT",
        ] {
            assert!(!public.contains(private));
        }
        assert!(!String::from_utf8_lossy(&term.bytes).contains("HIDDEN_ARGUMENT"));
        assert_eq!(db.load_messages(chat.id).unwrap(), before);
        assert!(!paths.workspace_root.join(PATH).exists());
    }
}
