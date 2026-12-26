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
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let (mut command, _) =
            Pty::session_fixture(dir, "http://127.0.0.1:1", args, None, None, None, None);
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
