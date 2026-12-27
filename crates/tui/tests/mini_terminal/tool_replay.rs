//! Reopening a mixed turn consumes receipts, never the requests themselves.
use super::*;
use opencode_core::MessagePart;
use serde_json::json;

const ANSWER: &str = "Looked around.";
const CURRENT: &str = "CURRENT_FILE_CONTENT";

struct Fixture {
    term: Pty,
    paths: ConfigPaths,
    db: SqliteRepository,
    original: Vec<Message>,
    _root: tempfile::TempDir,
}

impl Fixture {
    fn new(args: &[&str]) -> Self {
        Self::configured(args, "http://127.0.0.1:1", |_| {})
    }

    fn configured(args: &[&str], url: &str, prepare: impl FnOnce(&ConfigPaths)) -> Self {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let (mut command, _) = Pty::session_fixture(dir, url, args, None, None, None, None);
        let paths = ConfigPaths::from_roots(
            dir.join("config"),
            dir.join("data"),
            canonicalize_workspace(&dir.join("project")).unwrap(),
        );
        fs::write(
            paths.data_dir.join("tui-view.json"),
            r#"{"verbosity":"high"}"#,
        )
        .unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let row = db
            .create_session(
                &NewSession::new(normalize_path(&paths.workspace_root), "fixture")
                    .with_title("Mixed receipts"),
            )
            .unwrap();
        command.args(["-s", &row.id.to_string()]);
        let call = MessagePart::tool_call;
        let result = |id, name, text| MessagePart::tool_result(id, name, text, false, false);
        for (at, role, parts) in [
            (1, Role::User, vec![MessagePart::text("Inspect the sample")]),
            (
                5,
                Role::Assistant,
                vec![
                    call("a", "read", json!({"path": "greeting.txt"})),
                    call("b", "glob", json!({"pattern":"*.rs"})),
                    call(
                        "c",
                        "todowrite",
                        json!({"todos":[
                            {"id":"job", "content":"Check sample", "status":"completed"}
                        ]}),
                    ),
                    call(
                        "d",
                        "bash",
                        json!({"command":"echo PRIVATE_COMMAND > never.txt"}),
                    ),
                ],
            ),
            // Completion order is distinct from both the calls and the card order.
            (
                605,
                Role::Tool,
                vec![
                    MessagePart::tool_result("d", "bash", "STORED_FAILURE", true, false),
                    result("b", "glob", "STORED_GLOB"),
                    result("a", "read", "STORED_READ"),
                    result("c", "todowrite", "PRIVATE_TODO_OUTPUT"),
                ],
            ),
            (
                705,
                Role::Assistant,
                vec![call(
                    "e",
                    "edit",
                    json!({
                        "path":"held.rs", "old_string":"old", "new_string":"replacement"
                    }),
                )],
            ),
            (1805, Role::Tool, vec![result("e", "edit", "STORED_EDIT")]),
            (1820, Role::Assistant, vec![MessagePart::text(ANSWER)]),
        ] {
            db.append_message(&Message::new(row.id, role, parts, row.created_at + at))
                .unwrap();
        }
        let original = db.load_messages(row.id).unwrap();
        fs::write(paths.workspace_root.join("greeting.txt"), CURRENT).unwrap();
        fs::write(paths.workspace_root.join("held.rs"), "old").unwrap();
        prepare(&paths);
        let term = Pty::attach_at_width(command, false, 70);
        Self {
            _root: root,
            paths,
            db,
            original,
            term,
        }
    }

    fn finish(mut self, never: &[&str]) -> String {
        self.term.shutdown();
        let raw = String::from_utf8_lossy(&self.term.bytes);
        for marker in never {
            assert!(!raw.contains(marker), "{marker}");
        }
        for forbidden in [
            CURRENT,
            "PRIVATE_COMMAND",
            "PRIVATE_TODO_OUTPUT",
            "permission required",
        ] {
            assert!(!raw.contains(forbidden), "{forbidden}");
        }
        assert!(!self.paths.workspace_root.join("never.txt").exists());
        assert_eq!(
            fs::read_to_string(self.paths.workspace_root.join("held.rs")).unwrap(),
            "old"
        );
        assert_eq!(
            self.db.load_messages(self.original[0].session_id).unwrap(),
            self.original
        );
        let primary = Pty::primary(&self.term.bytes);
        for marker in [
            "Inspect the sample",
            "STORED_",
            "greeting.txt",
            "*.rs",
            "held.rs",
            "todowrite",
            "bash",
            "Task list updated.",
            "Check sample",
        ] {
            assert!(!primary.contains(marker), "{marker}");
        }
        primary
    }
}

fn screen() -> WorkbenchScreen {
    WorkbenchScreen {
        parser: vt100::Parser::new(30.try_into().unwrap(), 70.try_into().unwrap(), 0),
        parsed: 0,
    }
}

#[test]
fn inspection_shortcut_reaches_recorded_output_via_commands_when_click_and_leader_are_off() {
    for mode in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let (mut command, session) =
            Pty::session_fixture(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        let profile = r#"{"keybinds":{"leader":false,"session.tool.details":"f6"}}"#;
        fs::write(&keys, profile).unwrap();
        fs::write(
            paths.data_dir.join("tui-view.json"),
            r#"{"mouse_capture":false}"#,
        )
        .unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let at = db.get_session(session).unwrap().unwrap().created_at + 100;
        for (time, role, part) in [
            (
                at,
                Role::Assistant,
                MessagePart::tool_call(
                    "one",
                    "bash",
                    json!({"command":"printf PRIVATE > never.txt"}),
                ),
            ),
            (
                at + 2,
                Role::Tool,
                MessagePart::tool_result(
                    "one",
                    "bash",
                    format!("ORIGINAL_TOP\n{}ORIGINAL_END", "reviewed row\n".repeat(52)),
                    true,
                    false,
                ),
            ),
        ] {
            db.append_message(&Message::new(session, role, vec![part], time))
                .unwrap();
        }
        let before = db.load_messages(session).unwrap();
        command.args(["-s", &session.to_string()]);
        let mut term = Pty::attach_at_width(command, false, 70);
        let mut page = screen();
        let label = "Ctrl+P inspect tool";
        page.check(
            &mut term,
            &[label, "reviewed row"],
            &["ORIGINAL_TOP", "ORIGINAL_END", "Click inspect", "Ctrl+X O"],
        );
        term.send(b"my draft\x1b[17~");
        page.check(
            &mut term,
            &["my draft", "details hidden", "F6"],
            &["F7", "reviewed row", label],
        );
        term.send(b"\x1b[17~");
        page.check(
            &mut term,
            &[label, "reviewed row", "my draft"],
            &["details hidden"],
        );
        term.send(b"\x10inspect tool");
        page.check(
            &mut term,
            &["Commands", "inspect tool▌", "Inspect tool output"],
            &["Ctrl+X O"],
        );
        term.send(b"\r");
        page.check(
            &mut term,
            &["Tool output", "ORIGINAL_TOP"],
            &["Commands", "ORIGINAL_END"],
        );
        term.send(b"\x1b[F");
        page.wait(&mut term, &["ORIGINAL_END"]);
        term.send(b"\x1b");
        page.check(
            &mut term,
            &[label, "my draft"],
            &["ORIGINAL_TOP", "ORIGINAL_END"],
        );
        term.shutdown();
        assert_eq!(db.load_messages(session).unwrap(), before);
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        assert!(!paths.workspace_root.join("never.txt").exists());
        let primary = Pty::primary(&term.bytes);
        for private in ["ORIGINAL_", "reviewed row", "my draft", "inspect tool"] {
            assert!(!primary.contains(private));
        }
    }
}

#[test]
fn task_receipt_projects_only_the_confirmed_counts_and_keeps_private_output_out_of_scrollback() {
    let summary = "1/4 done, 1 active, 1 pending, 1 cancelled";
    for args in [
        &["tui"][..],
        &["mini", "--mono"][..],
        &["mini", "--quiet"][..],
        &["mini", "--scrollback"][..],
    ] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let (mut command, session) =
            Pty::session_fixture(dir, "http://127.0.0.1:1", args, None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let at = db.get_session(session).unwrap().unwrap().created_at + 200;
        let rows = ["completed","in_progress","pending","cancelled"].into_iter().enumerate().map(
            |(n,status)| json!({"id":format!("PRIVATE_ID_{n}"),"content":format!("PRIVATE_LABEL_{n}"),"status":status})
        ).collect::<Vec<_>>();
        for (time, role, part) in [
            (
                at,
                Role::Assistant,
                MessagePart::tool_call("plan", "todowrite", json!({"todos":rows})),
            ),
            (
                at + 1,
                Role::Tool,
                MessagePart::tool_result("plan", "todowrite", "PRIVATE_RESULT", false, false),
            ),
            (
                at + 2,
                Role::Assistant,
                MessagePart::text("CHECKLIST_REPLY"),
            ),
        ] {
            db.append_message(&Message::new(session, role, vec![part], time))
                .unwrap();
        }
        let saved = db.load_messages(session).unwrap();
        command.args(["-s", &session.to_string()]);
        let mut term = Pty::attach(command, false);
        if args.contains(&"--scrollback") {
            term.wait("CHECKLIST_REPLY");
            term.wait("Scrollback on");
        } else {
            let mut page = WorkbenchScreen::new();
            if args.contains(&"--quiet") {
                page.check(&mut term, &["CHECKLIST_REPLY"], &["todowrite", summary]);
            } else {
                page.wait(&mut term, &["CHECKLIST_REPLY", "todowrite", summary]);
                term.send(b"keep notes\x1b[18~");
                page.check(&mut term, &["keep notes", "details hidden"], &[summary]);
                term.send(b"\x1b[18~");
                page.check(&mut term, &["keep notes", summary], &["details hidden"]);
            }
        }
        term.shutdown();
        assert_eq!(db.load_messages(session).unwrap(), saved);
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("1/4 done") && !primary.contains("keep notes"));
        let frames = String::from_utf8_lossy(&term.bytes);
        for private in ["PRIVATE_ID_", "PRIVATE_LABEL_", "PRIVATE_RESULT"] {
            assert!(!frames.contains(private), "{args:?}: {private}");
        }
    }
}

#[test]
fn stopped_shell_replay_shows_only_the_reviewed_tail_and_the_original_full_receipt() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let (mut cmd, session) =
            Pty::session_fixture(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let start = db.get_session(session).unwrap().unwrap().created_at + 12;
        let call = |id| {
            MessagePart::tool_call(
                id,
                "bash",
                json!({"command":"printf DO_NOT_REPLAY > never.txt"}),
            )
        };
        let output = (1..=15)
            .map(|i| format!("saved output {i:02} 界"))
            .collect::<Vec<_>>()
            .join("\n");
        db.append_message(&Message::new(
            session,
            Role::Assistant,
            vec![call("failure"), call("stopped")],
            start,
        ))
        .unwrap();
        db.append_message(&Message::new(
            session,
            Role::Tool,
            vec![
                MessagePart::cancelled_tool_result("stopped", "bash", output),
                MessagePart::tool_result(
                    "failure",
                    "bash",
                    "Command interrupted by the user (only text)",
                    true,
                    false,
                ),
            ],
            start + 1350,
        ))
        .unwrap();
        let before = db.load_messages(session).unwrap();
        cmd.args(["-s", &session.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut page = WorkbenchScreen::new();
        page.check(
            &mut term,
            &[
                "bash · failed",
                "Command interrupted by the user (only text)",
                "bash · cancelled",
            ],
            &["saved output", "DO_NOT_REPLAY"],
        );
        term.send(b"KEPT_DRAFT\x0f");
        page.check(
            &mut term,
            &[
                "bash · cancelled",
                "saved output 06 界",
                "saved output 15 界",
                "5 earlier output lines",
                "Ctrl+X O inspect",
                "KEPT_DRAFT",
            ],
            &["saved output 05", "DO_NOT_REPLAY"],
        );
        term.send(b"\x18o");
        page.wait(&mut term, &["Tool output cancelled", "saved output 01"]);
        term.send(b"\x1b");
        page.check(
            &mut term,
            &["saved output 15", "KEPT_DRAFT"],
            &["Tool output cancelled", "saved output 01"],
        );
        term.send(b"\x0f");
        page.check(
            &mut term,
            &["bash · cancelled", "KEPT_DRAFT"],
            &["saved output", "DO_NOT_REPLAY"],
        );
        term.shutdown();
        assert!(!dir.join("project/never.txt").exists());
        assert_eq!(db.load_messages(session).unwrap(), before);
        let primary = Pty::primary(&term.bytes);
        for private in [
            "saved output",
            "DO_NOT_REPLAY",
            "KEPT_DRAFT",
            "Command interrupted",
        ] {
            assert!(!primary.contains(private));
        }
    }
}

#[test]
fn open_group_palette_works_without_mouse_or_leader_and_keeps_private_results_folded() {
    for (args, closed, opened) in [
        (&["tui"][..], "▸ Explored", "▾ Explored"),
        (
            &["mini", "--mono", "--replay-limit", "12"][..],
            "> Explored",
            "v Explored",
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (mut command, id) =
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
        let at = opencode_core::now_millis() + 10;
        db.append_message(&Message::new(
            id,
            Role::Assistant,
            vec![
                MessagePart::tool_call("a", "read", json!({"path":"visible.rs"})),
                // "mask-" contains the protected "sk-" marker. The tool
                // heading is eligible, but this particular argument isn't.
                MessagePart::tool_call("b", "glob", json!({"pattern":"mask-*.rs"})),
                MessagePart::tool_call("c", "glob", json!({"pattern":"src/**/*.rs"})),
            ],
            at,
        ))
        .unwrap();
        db.append_message(&Message::new(
            id,
            Role::Tool,
            vec![
                MessagePart::tool_result("b", "glob", "PRIVATE_GLOB", false, false),
                MessagePart::tool_result("a", "read", "PRIVATE_READ", false, false),
                MessagePart::tool_result("c", "glob", "PRIVATE_GLOB_OTHER", false, false),
            ],
            at + 1,
        ))
        .unwrap();
        let stored = db.load_messages(id).unwrap();
        command.args(["-s", &id.to_string()]);
        let mut term = Pty::attach_at_width(command, false, 70);
        let mut screen = screen();
        screen.check(
            &mut term,
            &[closed, "RECENT_REPLY"],
            &["visible.rs", "mask-*.rs", "src/**/*.rs"],
        );
        term.send(b"draft");
        screen.wait(&mut term, &["draft", closed]);
        term.send(b"\x10open tool group");
        screen.check(
            &mut term,
            &["Open tool group", "open tool group▌"],
            &["visible.rs", "mask-*.rs", "src/**/*.rs", "Ctrl+X K"],
        );
        term.send(b"\r");
        screen.check(
            &mut term,
            &[opened, "visible.rs", "src/**/*.rs", "draft"],
            &["Open tool group", "mask-*.rs"],
        );
        assert_eq!(screen.parser.screen().contents().matches("glob").count(), 2);
        term.shutdown();
        let raw = String::from_utf8_lossy(&term.bytes);
        assert!(!raw.contains("mask-*.rs"));
        assert!(!raw.contains("PRIVATE_READ") && !raw.contains("PRIVATE_GLOB"));
        let primary = Pty::primary(&term.bytes);
        for hidden in [
            "draft",
            "Explored",
            "Open tool group",
            "visible.rs",
            "mask-*.rs",
            "src/**/*.rs",
        ] {
            assert!(!primary.contains(hidden), "{hidden}");
        }
        assert_eq!(db.load_messages(id).unwrap(), stored);
    }
}

#[test]
fn sticky_activity_keeps_the_only_collapse_control_above_scrolled_cards() {
    inspect_activity(|term, _, x, y| {
        term.send(format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m").as_bytes());
    });
}

#[test]
fn activity_palette_collapses_the_pinned_group_by_command_id() {
    inspect_activity(|term, screen, _, _| {
        term.send(b"\x10session.group.collapse");
        screen.wait(
            term,
            &["Collapse group", "session.group.collapse▌", "Ctrl+X K"],
        );
        term.send(b"\r");
    });
}

#[test]
fn collapsed_activity_dismisses_the_scroll_cue_on_the_first_folded_frame() {
    inspect_activity(|term, screen, _, _| {
        let page = screen.parser.screen().contents();
        assert!(
            page.contains("Jump to latest") || page.contains("Latest ↓"),
            "{page}"
        );
        term.send(b"\x18k");
    });
}

fn inspect_activity(collapse: impl Fn(&mut Pty, &mut WorkbenchScreen, usize, usize)) {
    for mode in ["mini", "tui"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let args: &[&str] = if mode == "mini" {
            &["mini", "--replay-limit", "100"]
        } else {
            &["tui"]
        };
        let (mut command, _) =
            Pty::session_fixture(root, "http://127.0.0.1:1", args, None, None, None, None);
        let paths = ConfigPaths::from_roots(
            root.join("config"),
            root.join("data"),
            canonicalize_workspace(&root.join("project")).unwrap(),
        );
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let row = db
            .create_session(
                &NewSession::new(normalize_path(&paths.workspace_root), "fixture")
                    .with_title("Pinned activity"),
            )
            .unwrap();
        command.args(["-s", &row.id.to_string()]);
        for i in 0..40 {
            let id = format!("item-{i:02}.rs");
            for (role, part) in [
                (
                    Role::Assistant,
                    MessagePart::tool_call(&id, "read", json!({"path":id})),
                ),
                (
                    Role::Tool,
                    MessagePart::tool_result(&id, "read", format!("SECRET-{i:02}"), false, false),
                ),
            ] {
                db.append_message(&Message::new(row.id, role, vec![part], row.created_at + i))
                    .unwrap();
            }
        }
        let stored = db.load_messages(row.id).unwrap();
        let mut term = Pty::attach_at_width(command, false, 70);
        let mut screen = screen();
        screen.check(&mut term, &["▸ Explored"], &["item-", "SECRET-"]);
        term.send(b"draft");
        screen.wait(&mut term, &["draft", "▸ Explored"]);
        let initial = screen.parser.screen().contents();
        let (line, label) = initial
            .lines()
            .enumerate()
            .find(|(_, s)| s.contains("▸ Explored"))
            .unwrap();
        let x = label.find('▸').unwrap() + 1;
        let y = line + 1;
        term.send(b"\x18k");
        screen.wait(&mut term, &["▾ Explored", "item-00.rs", "item-03.rs"]);
        term.send(b"\x1b[<65;10;7M");
        screen.check(
            &mut term,
            &["▾ Explored", "item-03.rs", "draft"],
            &["item-00", "item-01", "item-02", "SECRET-"],
        );
        let painted = screen.parser.screen().contents();
        let pinned = painted.lines().nth(line).unwrap();
        assert_eq!(pinned.find('▾'), Some(x - 1));
        assert!(
            pinned.ends_with('─') && !pinned.contains("item-"),
            "{painted}"
        );
        assert!(
            painted
                .lines()
                .nth(line + 1)
                .unwrap()
                .contains("item-03.rs"),
            "{painted}"
        );
        collapse(&mut term, &mut screen, x, y);
        screen.check(
            &mut term,
            &["▸ Explored", "draft"],
            &["item-", "SECRET-", "Jump to latest", "Latest ↓", "scrolled"],
        );
        assert_eq!(
            screen.parser.screen().contents().lines().nth(line),
            Some(label)
        );
        term.shutdown();
        assert!(!String::from_utf8_lossy(&term.bytes).contains("SECRET-"));
        let public = Pty::primary(&term.bytes);
        for hidden in [
            "Pinned activity",
            "Explored",
            "item-",
            "draft",
            "Collapse group",
            "session.group.collapse",
        ] {
            assert!(!public.contains(hidden), "{hidden}");
        }
        assert_eq!(db.load_messages(row.id).unwrap(), stored);
    }
}

#[test]
fn mixed_tool_replay_pairs_reordered_results_and_only_discloses_recorded_output() {
    for mode in ["mini", "tui"] {
        let mut fixture = Fixture::new(&[mode]);
        let term = &mut fixture.term;
        let mut screen = screen();
        let labels = [
            "read greeting.txt",
            "glob *.rs",
            "todowrite",
            "bash · failed",
            "STORED_FAILURE",
            "edit held.rs",
            ANSWER,
        ];
        screen.check(
            term,
            &labels,
            &[
                "Outcome unknown",
                " · running",
                "STORED_READ",
                "STORED_GLOB",
                "STORED_EDIT",
            ],
        );
        let visible = screen.parser.screen().contents();
        let positions = labels.map(|label| visible.find(label).unwrap());
        assert!(positions.windows(2).all(|p| p[0] < p[1]), "{visible}");
        assert_eq!(visible.matches(" · failed").count(), 1);
        assert_eq!(visible.matches("0.6s").count(), 4);
        assert!(visible
            .lines()
            .any(|line| line.contains("edit held.rs") && line.contains("1.1s")));
        term.send(b"t");
        screen.wait(term, &["STORED_EDIT"]);
        term.send(b"\x1b[A\x1b[A\r");
        screen.wait(term, &["Task list updated."]);
        term.send(b"\x1b[A\r");
        screen.wait(term, &["STORED_GLOB"]);
        term.send(b"\x1b[A\r");
        screen.wait(term, &["STORED_READ"]);
        assert!(!fixture.finish(&[]).contains(ANSWER));
    }
}

fn review_live_counter_change(term: &mut Pty, project: &Path, server: &MockCassetteServer) {
    let mut screen = screen();
    let counter = project.join("counter.txt");
    screen.check(
        term,
        &[
            "read greeting.txt",
            "glob *.rs",
            "todowrite",
            "bash · failed",
            "STORED_FAILURE",
            ANSWER,
            "● ready",
        ],
        &["Outcome unknown", " · running", "LIVE_SHELL_OUTPUT"],
    );
    assert_eq!(server.request_count(), 0);
    assert!(!project.join("runs").exists());
    term.send(b"Bump counter\r");
    screen.check(
        term,
        &["bash · running", "s · output <1 KiB"],
        &[
            "LIVE_SHELL_OUTPUT",
            "Outcome unknown",
            "permission required",
        ],
    );
    assert_eq!(server.request_count(), 1);
    let running = screen.parser.screen().contents();
    assert_eq!(running.matches("output <1 KiB").count(), 1);
    assert!(
        running
            .lines()
            .any(|row| row.contains("bash · running") && row.contains("output <1 KiB")),
        "{running}"
    );
    fs::write(project.join("finish"), []).unwrap();
    screen.check(
        term,
        &[
            "permission required",
            "allow once",
            "Relative lines",
            "1 - count = 1",
            "1 + count = 2",
        ],
        &["LIVE_SHELL_OUTPUT", "output <1 KiB", "Bumped counter."],
    );
    assert_eq!(server.request_count(), 3);
    assert_eq!(fs::read_to_string(&counter).unwrap(), "count = 1\n");

    term.send(b"y");
    let ordered = [
        "bash · exit 0",
        "read counter.txt",
        "edit counter.txt",
        "-count = 1",
        "+count = 2",
        "Bumped counter.",
    ];
    let mut settled = ordered.to_vec();
    settled.extend(["● ready", "4 steps"]);
    screen.check(
        term,
        &settled,
        &[
            "permission required",
            "output <1 KiB",
            " · running",
            "LIVE_SHELL_OUTPUT",
        ],
    );
    let done = screen.parser.screen().contents();
    let starts = ordered.map(|text| done.find(text).unwrap());
    assert!(starts.windows(2).all(|p| p[0] < p[1]), "{done}");
    assert_eq!(fs::read_to_string(&counter).unwrap(), "count = 2\n");
    // Inspect the third card from the end, bypassing the read and edit.
    term.send(b"t\x1b[A\x1b[A\r");
    screen.check(
        term,
        &["bash · exit 0", "LIVE_SHELL_OUTPUT"],
        &["permission required", "output <1 KiB"],
    );
}

fn verify_receipts(
    next: &[Message],
    calls: &[(&str, &str, serde_json::Value)],
    server: &MockCassetteServer,
) {
    assert_eq!(next.len(), 8);
    assert_eq!(next[0].role, Role::User);
    assert_eq!(next[0].parts, [MessagePart::text("Bump counter")]);
    for step in next.iter().skip(1).step_by(2) {
        assert_eq!(step.role, Role::Assistant);
        assert_eq!(step.parts.len(), 2);
        assert!(matches!(
            &step.parts[1],
            MessagePart::StepMeta { model_id, input_tokens: 8, output_tokens: 5, .. }
                if model_id == "fixture"
        ));
    }
    assert_eq!(next[7].parts[0], MessagePart::text("Bumped counter."));
    assert_eq!(server.request_count(), 4);
    let requests = server.recorded_requests();
    for request in &requests {
        assert!(!request.body.contains("output <1 KiB"));
        assert!(!request.body.contains("private_question"));
    }

    for (i, (id, tool, input)) in calls.iter().enumerate() {
        assert_eq!(
            next[1 + 2 * i].parts[0],
            MessagePart::tool_call(*id, *tool, input.clone())
        );
        assert_eq!(next[2 + 2 * i].role, Role::Tool);
        let [MessagePart::ToolResult {
            call_id,
            name,
            output,
            is_error: false,
            cancelled: false,
            exit_code,
            ..
        }] = next[2 + 2 * i].parts.as_slice()
        else {
            panic!("missing successful {id} result");
        };
        assert_eq!((call_id.as_str(), name.as_str()), (*id, *tool));
        assert_eq!(*exit_code, (i == 0).then_some(0));
        assert!(
            output.contains(["LIVE_SHELL_OUTPUT", "count = 1", "Edited counter.txt"][i]),
            "{output}"
        );
        let body = requests[i + 1].json();
        let content = body["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_array()
            .unwrap();
        let results: Vec<_> = content
            .iter()
            .filter(|block| block["type"] == "tool_result")
            .map(|block| block["tool_use_id"].as_str().unwrap())
            .collect();
        assert_eq!(results, [*id]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mixed_tool_replay_flows_into_one_foreground_shell_and_reviewed_edit() {
    let command = "printf x >> runs; printf LIVE_SHELL_OUTPUT; n=0; \
        while [ ! -e finish ] && [ $n -lt 300 ]; do sleep 0.05; n=$((n+1)); done";
    let calls = [
        ("fresh_shell", "bash", json!({"command":command})),
        ("fresh_read", "read", json!({"path":"counter.txt"})),
        (
            "fresh_edit",
            "edit",
            json!({"path":"counter.txt","old_string":"count = 1","new_string":"count = 2"}),
        ),
    ];
    let mut turns = Vec::new();
    for (id, name, arguments) in &calls {
        let pair = approval_cassette(name, arguments.clone());
        let (request, final_reply) = pair.split_once('\n').unwrap();
        turns.push(
            request
                .replace("toolu_fixture", id)
                .replace("msg_fixture_request", &format!("msg_{id}")),
        );
        if *name == "edit" {
            turns.push(final_reply.replace("All done", "Bumped counter."));
        }
    }

    for mode in ["mini", "tui"] {
        let cassette = tempfile::tempdir().unwrap();
        let path = cassette.path().join("next.jsonl");
        fs::write(&path, turns.join("\n")).unwrap();
        let server = MockCassetteServer::start(path).await;
        let mut fixture = Fixture::configured(&[mode], server.base_url(), |paths| {
            fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
            fs::write(
                &paths.global_config,
                "[permissions]\nshell = 'allow'\nread = 'allow'\n",
            )
            .unwrap();
            fs::write(
                &paths.project_config,
                "default_model = 'fixture'\n[permissions]\nedit = 'ask'\n",
            )
            .unwrap();
            fs::write(paths.workspace_root.join("counter.txt"), "count = 1\n").unwrap();
        });
        let project = &fixture.paths.workspace_root;
        let counter = project.join("counter.txt");
        let owner = fixture.original[0].session_id;
        let sessions = fixture.db.list_sessions().unwrap();
        assert_eq!(sessions.len(), 2);
        let other = sessions.iter().find(|s| s.id != owner).unwrap().id;
        let untouched = fixture.db.load_messages(other).unwrap();

        let term = &mut fixture.term;
        review_live_counter_change(term, project, &server);
        term.shutdown();
        assert_eq!(fs::read(project.join("runs")).unwrap(), b"x");
        assert_eq!(fs::read_to_string(&counter).unwrap(), "count = 2\n");
        assert_eq!(fs::read_to_string(project.join("held.rs")).unwrap(), "old");
        assert!(!project.join("never.txt").exists());
        assert_eq!(fixture.db.load_messages(other).unwrap(), untouched);
        let messages = fixture.db.load_messages(owner).unwrap();
        let (prior, next) = messages.split_at(fixture.original.len());
        assert_eq!(prior, fixture.original);
        verify_receipts(next, &calls, &server);
        let raw = String::from_utf8_lossy(&term.bytes);
        for hidden in [
            "PRIVATE_COMMAND",
            "PRIVATE_TODO_OUTPUT",
            CURRENT,
            "printf x",
            "RECENT_REPLY",
        ] {
            assert!(!raw.contains(hidden), "{hidden}");
        }
        let primary = Pty::primary(&term.bytes);
        for hidden in [
            ANSWER,
            "STORED_",
            "Bump counter",
            "Bumped counter.",
            "LIVE_SHELL_OUTPUT",
            "output <1 KiB",
            "count =",
            "counter.txt",
            "permission required",
        ] {
            assert!(!primary.contains(hidden), "{hidden}");
        }
        server.shutdown().await;
    }
}

#[test]
fn mixed_tool_replay_quiet_keeps_errors_private_and_can_show_successes_on_request() {
    let mut fixture = Fixture::new(&["mini", "--quiet"]);
    let mut screen = screen();
    let term = &mut fixture.term;
    let quiet = [ANSWER, "bash · failed", "STORED_FAILURE", "F12 all"];
    // Quiet replay deliberately skipped the credential checks needed to
    // display argument labels. Review still shows the actual receipts.
    let details = [
        "read · 0.6s",
        "glob · 0.6s",
        "todowrite · 0.6s",
        "edit 3 → 11 B · 1.1s",
    ];
    let paths = ["greeting.txt", "*.rs", "held.rs"];
    screen.check(term, &quiet, &details);
    term.send(F12);
    screen.check(term, &details, &paths);
    screen.wait(term, &["bash · failed", "STORED_FAILURE", "F12 quiet"]);
    term.send(F12);
    screen.check(term, &quiet, &details);
    let primary = fixture.finish(&paths);
    assert!(!primary.contains(ANSWER) && !primary.contains("Tools used"));
}

#[test]
fn mixed_tool_replay_respects_omission_and_quiet_on_private_and_public_surfaces() {
    for args in [
        &["mini", "--replay-limit", "1"][..],
        &["mini", "--quiet", "--replay-limit", "1"],
        &["mini", "--no-replay"],
    ] {
        let mut fixture = Fixture::new(args);
        let mut screen = screen();
        let mut absent = vec!["STORED_", "greeting.txt", "held.rs", "todowrite", "bash"];
        let target = if args.contains(&"--no-replay") {
            absent.push(ANSWER);
            "Ask or type /"
        } else {
            ANSWER
        };
        screen.check(&mut fixture.term, &[target], &absent);
        let primary = fixture.finish(&absent);
        assert!(!primary.contains(ANSWER) && !primary.contains("Tools used"));
    }
    for quiet in [false, true] {
        let mut args = vec!["mini", "--scrollback"];
        if quiet {
            args.push("--quiet");
        }
        let mut fixture = Fixture::new(&args);
        fixture.term.wait(ANSWER);
        fixture.term.wait("Scrollback on");
        let primary = fixture.finish(&[]);
        assert_eq!(primary.matches(ANSWER).count(), 1);
        if quiet {
            assert!(!primary.contains("Tools used"));
        } else {
            assert_eq!(primary.matches("Tools used  4").count(), 1);
            assert_eq!(primary.matches("Tools used  1").count(), 1);
        }
    }
}
