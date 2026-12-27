//! Stop the local provider between complete events. Check the painted surface,
//! including unchanged cells, before releasing the next piece of the reply.
use super::*;
use opencode_core::MessagePart;
use serde_json::{json, Value};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
};

const THOUGHT: &str = "**Planning the command**\n\nI will run echo.";
const SIGNATURE: &str = "opaque-signature-for-replay";
const PROMPT: &str = "Run the fixture";
const GREETING: &str = "private shell greeting";

struct Chat {
    term: Pty,
    screen: WorkbenchScreen,
    listener: TcpListener,
    paths: ConfigPaths,
    owner: uuid::Uuid,
    mini: bool,
    low: bool,
}

impl Chat {
    async fn start(root: &Path, mode: &str, verbosity: &str) -> Self {
        Self::with_permissions(root, mode, verbosity, "edit=\"ask\"").await
    }

    async fn with_permissions(root: &Path, mode: &str, verbosity: &str, policy: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (mut cmd, owner) = Pty::session_fixture(root, &url, &[mode], None, None, None, None);
        cmd.args(["-s", &owner.to_string()]);
        let paths = ConfigPaths::from_roots(
            root.join("config"),
            root.join("data"),
            canonicalize_workspace(&root.join("project")).unwrap(),
        );
        fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
        fs::write(
            &paths.global_config,
            format!("[permissions]\nshell=\"allow\"\nread=\"allow\"\n{policy}\n"),
        )
        .unwrap();
        fs::write(&paths.project_config, "default_model=\"fixture\"\n").unwrap();
        fs::write(
            paths.data_dir.join("tui-view.json"),
            json!({"verbosity":verbosity}).to_string(),
        )
        .unwrap();
        let mut term = Pty::attach_with_size(cmd, false, geometry(40, 120));
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(40.try_into().unwrap(), 120.try_into().unwrap(), 0),
            parsed: 0,
        };
        screen.wait(&mut term, &["RECENT_REPLY", "● ready"]);
        Self {
            term,
            screen,
            listener,
            paths,
            owner,
            mini: mode == "mini",
            low: verbosity == "low",
        }
    }

    #[track_caller]
    fn check(&mut self, visible: &[&str], absent: &[&str]) -> String {
        self.screen.check(&mut self.term, visible, absent);
        self.screen.parser.screen().contents()
    }

    // Two independently held positions in a single SSE reply. Let the test
    // drive the writes directly instead of racing the cassette's chunk clock.
    async fn response(&mut self, bytes: usize) -> (TcpStream, Value) {
        tokio::time::timeout(Duration::from_secs(12), async {
            // Keep draining redraws so a full PTY cannot block the runner.
            let (mut socket, _) = loop {
                tokio::select! {
                    biased;
                    connection = self.listener.accept() => break connection.unwrap(),
                    _ = tokio::task::yield_now() => { self.term.pump(); }
                }
            };
            let request = support::read_request(&mut socket).await.unwrap().unwrap();
            assert_eq!(request.method, "POST");
            assert_eq!(request.path, "/v1/messages");
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                 Content-Length: {bytes}\r\nConnection: close\r\n\r\n"
            );
            socket.write_all(header.as_bytes()).await.unwrap();
            (socket, request.json())
        })
        .await
        .unwrap_or_else(|_| panic!("Request missing. Last frame: {}", self.check(&[], &[])))
    }

    async fn tools(&mut self, calls: &[(&str, Value)], reasoning: bool) {
        let thought = if reasoning {
            frames(&[
                json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":THOUGHT}}),
            ])
        } else {
            String::new()
        };
        let mut tools = if reasoning {
            frames(&[
                json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":SIGNATURE}}),
                json!({"type":"content_block_stop","index":0}),
            ])
        } else {
            String::new()
        };
        for (i, (name, input)) in calls.iter().enumerate() {
            let index = i + usize::from(reasoning);
            tools.push_str(&frames(&[
                json!({"type":"content_block_start","index":index,"content_block":{"type":"tool_use","id":format!("call_{i}"),"name":name,"input":{}}}),
                json!({"type":"content_block_delta","index":index,"delta":{"type":"input_json_delta","partial_json":input.to_string()}}),
                json!({"type":"content_block_stop","index":index}),
            ]));
        }
        tools.push_str(&end("tool_use"));
        let start = start("msg_calls");
        self.term
            .send(format!("\x1b[200~{PROMPT}\x1b[201~\r").as_bytes());
        let (mut stream, request) = self
            .response(start.len() + thought.len() + tools.len())
            .await;
        assert!(request["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .to_string()
            .contains(PROMPT));
        if reasoning {
            self.check(
                &[PROMPT, "running", "Esc cancels the turn"],
                &["● ready", "thinking", "bash", "background"],
            );
            stream.write_all(start.as_bytes()).await.unwrap();
            stream.write_all(thought.as_bytes()).await.unwrap();
            if self.low {
                self.check(
                    &["thinking…", "running"],
                    &["Planning the command", "run echo", "bash", "● ready"],
                );
            } else {
                self.check(
                    &[
                        "thinking",
                        "Planning the command",
                        "I will run echo.",
                        "running",
                    ],
                    &["bash", "● ready", SIGNATURE],
                );
            }
        } else {
            stream.write_all(start.as_bytes()).await.unwrap();
        }
        stream.write_all(tools.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
    }

    async fn reply(&mut self, text: &str, ids: &[&str]) {
        let answer = start("msg_reply")
            + &frames(&[
                json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
                json!({"type":"content_block_stop","index":0}),
            ])
            + &end("end_turn");
        let (mut stream, request) = self.response(answer.len()).await;
        let results = request["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_array()
            .unwrap();
        let mut found = results
            .iter()
            .filter(|p| p["type"] == "tool_result")
            .map(|p| p["tool_use_id"].as_str().unwrap())
            .collect::<Vec<_>>();
        found.sort_unstable();
        assert_eq!(found, ids);
        stream.write_all(answer.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
        // Low Mini folds the activity into one row and suppresses
        // automatic turn summaries. Its ready composer still returns.
        let compact = self.mini && self.low;
        let settled = if compact { "Ask or type /" } else { "2 steps" };
        let visible = self.check(
            &[text, "● ready", settled],
            &[
                " · running",
                "background",
                "Outcome unknown",
                "permission required",
            ],
        );
        assert_eq!(visible.matches(text).count(), 1);
        assert_eq!(visible.contains("2 steps"), !compact);
    }

    fn finish(mut self, answer: &str) -> Vec<Message> {
        self.term.shutdown();
        let listener = self.listener.into_std().unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        let public = Pty::primary(&self.term.bytes);
        for hidden in [
            answer,
            PROMPT,
            "Planning the command",
            "bash",
            "src/parser.rs",
            "apply_patch",
            "next_stops_early",
            GREETING,
        ] {
            assert!(!public.contains(hidden), "{hidden}");
        }
        let raw = String::from_utf8_lossy(&self.term.bytes);
        for hidden in [SIGNATURE, "while [", "printf ", GREETING, "*** Begin Patch"] {
            assert!(!raw.contains(hidden), "{hidden}");
        }
        if self.low {
            assert!(!raw.contains("Planning the command") && !raw.contains("I will run echo."));
        }
        let db = SqliteRepository::open(database_path(&self.paths)).unwrap();
        let messages = db.load_messages(self.owner).unwrap();
        assert_eq!(messages.len(), 8);
        assert_eq!(
            messages[4..].iter().map(|m| m.role).collect::<Vec<_>>(),
            [Role::User, Role::Assistant, Role::Tool, Role::Assistant]
        );
        assert_eq!(messages[7].parts.len(), 2);
        assert_eq!(messages[7].parts[0], MessagePart::text(answer));
        for assistant in [&messages[5], &messages[7]] {
            assert!(matches!(
                assistant.parts.last(),
                Some(MessagePart::StepMeta { model_id, input_tokens: 8, output_tokens: 5, .. })
                    if model_id == "fixture"
            ));
        }
        messages
    }
}

fn frames(events: &[Value]) -> String {
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect()
}

fn start(id: &str) -> String {
    frames(&[json!({"type":"message_start","message":{
        "id":id,"type":"message","role":"assistant","model":"fixture","content":[],
        "usage":{"input_tokens":8,"output_tokens":1}
    }})])
}

fn end(reason: &str) -> String {
    frames(&[
        json!({"type":"message_delta","delta":{"stop_reason":reason,"stop_sequence":null},"usage":{"output_tokens":5}}),
        json!({"type":"message_stop"}),
    ])
}

#[tokio::test]
async fn held_reply_distinguishes_waiting_thinking_running_and_finished_in_both_layouts() {
    for (mode, verbosity) in [
        ("tui", "medium"),
        ("mini", "medium"),
        ("tui", "low"),
        ("mini", "low"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut chat = Chat::start(dir.path(), mode, verbosity).await;
        let low = verbosity == "low";
        // Bound the process independently, even if the test binary exits.
        let command = format!(
            "printf x >> shell-runs; n=0; while [ ! -e go ] && [ $n -lt 200 ]; \
             do sleep 0.1; n=$((n+1)); done; [ -e go ] && printf '{GREETING}'"
        );
        let input = json!({"command":command,"timeout_ms":30000});
        chat.tools(&[("bash", input.clone())], true).await;
        // The UI can offer backgrounding before the process actually
        // enters its working directory. Synchronize with the process itself.
        let project = chat.paths.workspace_root.clone();
        let deadline = Instant::now() + Duration::from_secs(12);
        while fs::read(project.join("shell-runs")).as_deref().ok() != Some(b"x") {
            chat.term.pump();
            assert!(
                Instant::now() < deadline,
                "Shell marker missing: {}",
                chat.check(&[], &[])
            );
        }
        let running = chat.check(
            &["bash · running", "Ctrl+B", "background"],
            &["● ready", "exit 0", "All done.", GREETING, SIGNATURE],
        );
        let row = running
            .lines()
            .find(|s| s.contains("bash · running"))
            .unwrap();
        assert_eq!(running.matches("bash · running").count(), 1);
        assert_eq!(row.contains("1 thought"), low);
        assert_eq!(running.contains("Planning the command"), !low);

        assert_eq!(fs::read(project.join("shell-runs")).unwrap(), b"x");
        fs::write(project.join("go"), "").unwrap();
        chat.reply("All done.", &["call_0"]).await;
        let summary = if low {
            "Activity · 1 command · 1 thought"
        } else {
            "bash · exit 0"
        };
        let done = chat.check(&[summary, "All done."], &["bash · running", GREETING]);
        assert_eq!(done.matches(summary).count(), 1);
        let saved = chat.finish("All done.");
        assert_eq!(fs::read(project.join("shell-runs")).unwrap(), b"x");
        assert_eq!(saved[5].parts.len(), 3);
        assert_eq!(
            saved[5].parts[0],
            MessagePart::reasoning(THOUGHT, Some(SIGNATURE.to_owned()))
        );
        assert_eq!(
            saved[5].parts[1],
            MessagePart::tool_call("call_0", "bash", input)
        );
        assert!(matches!(
            saved[6].parts.as_slice(),
            [MessagePart::ToolResult { call_id, name, exit_code: Some(0), output,
                is_error: false, cancelled: false, .. }]
                if call_id=="call_0" && name=="bash" && output.contains(GREETING)
        ));
    }
}

const SOURCE: &str = "fn next(tokens: &[Token], index: usize) -> Option<&Token> {
    if index + 1 < tokens.len() {
        return tokens.get(index);
    }
    None
}
";
const PATCH: &str = "*** Begin Patch
*** Update File: src/parser.rs
@@
 fn next(tokens: &[Token], index: usize) -> Option<&Token> {
-    if index + 1 < tokens.len() {
+    if index < tokens.len() {
         return tokens.get(index);
*** End Patch";

#[tokio::test]
async fn low_grouped_edit_follows_real_approved_patch_and_keeps_inspection_explicit() {
    // Unlike SOURCE, this fixture has no protected "token" marker.
    let source = "fn next(items: &[Item], index: usize) -> Option<&Item> {
    if index + 1 < items.len() {
        return items.get(index);
    }
    None
}
";
    let patch = "*** Begin Patch
*** Update File: src/parser.rs
@@
 fn next(items: &[Item], index: usize) -> Option<&Item> {
-    if index + 1 < items.len() {
+    if index < items.len() {
         return items.get(index);
*** End Patch";
    for mode in ["mini", "tui"] {
        let dir = tempfile::tempdir().unwrap();
        let mut chat = Chat::start(dir.path(), mode, "low").await;
        let project = chat.paths.workspace_root.clone();
        fs::create_dir(project.join("src")).unwrap();
        let file = project.join("src/parser.rs");
        fs::write(&file, source).unwrap();
        let calls = [
            ("bash", json!({"command":"printf x >> shell-runs"})),
            ("read", json!({"path":"src/parser.rs","offset":1,"limit":4})),
            ("apply_patch", json!({"patchText":patch})),
        ];
        let answer = "Fixed the bound.";
        let before = "if index + 1 < items.len()";
        let after = "if index < items.len()";
        let summary = "▸ Activity · 1 command · 1 edit · 1 read";
        chat.tools(&calls, false).await;
        chat.check(
            &[
                "permission required",
                "allow once",
                "Update src/parser.rs",
                before,
                after,
            ],
            &[answer, summary],
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), source);
        chat.term.send(b"y");
        chat.reply(answer, &["call_0", "call_1", "call_2"]).await;
        let done = chat.screen.parser.screen().contents();
        assert_eq!(done.matches(summary).count(), 1, "{done}");
        for hidden in [before, after, "updated src/parser.rs", "bash · exit 0"] {
            assert!(!done.contains(hidden), "{done}");
        }
        chat.term.send(b"\x06");
        chat.check(&["Find"], &[]);
        chat.term.send(b"Fixed the bound");
        chat.check(&["1/1", answer], &[before, after]);
        chat.term.send(b"\x1b");
        chat.check(&[summary, answer], &["1/1", before, after]);

        chat.term.send(b"\x18k");
        chat.check(
            &[
                "▾ Activity",
                "bash · exit 0",
                "read src/parser.rs",
                "updated src/parser.rs",
                "+1/-1 lines",
            ],
            &[before, after],
        );
        chat.term.send(b"\x18k");
        chat.check(
            &[summary, answer],
            &["updated src/parser.rs", before, after],
        );
        chat.term.send(b"t");
        chat.check(
            &[
                "-    if index + 1 < items.len()",
                "+    if index < items.len()",
                answer,
            ],
            &[summary, "permission required"],
        );
        let saved = chat.finish(answer);
        assert_eq!(fs::read(project.join("shell-runs")).unwrap(), b"x");
        assert_eq!(
            fs::read_to_string(file).unwrap(),
            source.replace("index + 1", "index")
        );
        assert_eq!(saved[6].parts.len(), calls.len());
        for (i, (tool, input)) in calls.iter().enumerate() {
            let id = format!("call_{i}");
            assert_eq!(
                saved[5].parts[i],
                MessagePart::tool_call(&id, *tool, input.clone())
            );
            assert!(matches!(&saved[6].parts[i],
                MessagePart::ToolResult { call_id, name, is_error: false, cancelled: false, exit_code, .. }
                    if call_id == &id && name == tool && *exit_code == (i == 0).then_some(0)));
        }
    }
}

#[tokio::test]
async fn one_live_turn_keeps_failed_shell_ranged_read_and_approved_patch_on_separate_rows() {
    for mode in ["mini", "tui"] {
        let dir = tempfile::tempdir().unwrap();
        let mut chat = Chat::start(dir.path(), mode, "medium").await;
        let project = chat.paths.workspace_root.clone();
        fs::create_dir(project.join("src")).unwrap();
        let file = project.join("src/parser.rs");
        fs::write(&file, SOURCE).unwrap();
        let command = "printf x >> shell-runs; \
                       printf 'running 2 tests\\ntest next_stops_early ... FAILED\\ntest next_reads ... ok\\n'; exit 101";
        let calls = [
            ("bash", json!({"command":command})),
            ("read", json!({"path":"src/parser.rs","offset":1,"limit":4})),
            ("apply_patch", json!({"patchText":PATCH})),
        ];
        chat.tools(&calls, false).await;
        chat.check(
            &[
                "permission required",
                "allow once",
                "Update src/parser.rs",
                "if index + 1 < tokens.len()",
                "if index < tokens.len()",
            ],
            &["Fixed the bound.", "next_stops_early"],
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), SOURCE);
        chat.term.send(b"y");
        chat.reply("Fixed the bound.", &["call_0", "call_1", "call_2"])
            .await;
        let patch = format!("apply_patch {} B", PATCH.len());
        let labels = [
            "bash · failed · exit 101",
            "read src/parser.rs · offset 1 · limit 4",
            &patch,
            "Fixed the bound.",
        ];
        let done = chat.check(
            &labels,
            &[
                "Outcome unknown",
                " · running",
                "next_stops_early",
                "permission required",
            ],
        );
        let positions = labels.map(|label| {
            let rows = done
                .lines()
                .enumerate()
                .filter_map(|(i, line)| line.contains(label).then_some(i))
                .collect::<Vec<_>>();
            assert_eq!(rows.len(), 1, "{done}");
            rows[0]
        });
        assert!(positions.windows(2).all(|r| r[0] < r[1]), "{done}");
        assert_eq!(done.matches(" · failed").count(), 1);
        assert!(
            done.contains("-    if index + 1 < tokens.len()")
                && done.contains("+    if index < tokens.len()"),
            "{done}"
        );
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            SOURCE.replace("index + 1", "index")
        );

        // Inspection of the original failed receipt is explicit. It must
        // neither replay the shell nor reapply the authorized change.
        chat.term.send(b"t\x1b[A\x1b[A\r");
        chat.check(
            &[
                "bash · failed · exit 101",
                "next_stops_early ... FAILED",
                "next_reads ... ok",
            ],
            &["permission required"],
        );
        let saved = chat.finish("Fixed the bound.");
        assert_eq!(fs::read(project.join("shell-runs")).unwrap(), b"x");
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            SOURCE.replace("index + 1", "index")
        );
        assert_eq!(saved[5].parts.len(), calls.len() + 1);
        assert_eq!(saved[6].parts.len(), calls.len());
        for (i, (tool, input)) in calls.iter().enumerate() {
            let id = format!("call_{i}");
            assert_eq!(
                saved[5].parts[i],
                MessagePart::tool_call(&id, *tool, input.clone())
            );
            let MessagePart::ToolResult {
                call_id,
                name,
                output,
                is_error: false,
                cancelled: false,
                exit_code,
                ..
            } = &saved[6].parts[i]
            else {
                panic!("missing successful {tool} invocation")
            };
            assert_eq!((call_id, name.as_str()), (&id, *tool));
            assert_eq!(*exit_code, (i == 0).then_some(101));
            match *tool {
                "bash" => assert!(output.contains("next_stops_early ... FAILED")),
                "read" => {
                    assert!(
                        output.contains("1: fn next") && output.contains("4:     }"),
                        "{output}"
                    );
                    let numbers = output
                        .lines()
                        .filter_map(|line| line.split_once(": ")?.0.parse::<usize>().ok())
                        .collect::<Vec<_>>();
                    assert_eq!(numbers, [1, 2, 3, 4], "{output}");
                }
                "apply_patch" => assert!(output.contains("Applied patch to 1 file"), "{output}"),
                _ => unreachable!(),
            }
        }
    }
}

#[tokio::test]
async fn saved_change_hint_reopens_only_the_private_review_without_repeating_the_edit() {
    const ANSWER: &str = "Completed the example.";
    const HINT: &str = "check /diff session";
    for mode in ["mini", "tui"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut chat = Chat::with_permissions(root, mode, "medium", "edit=\"allow\"").await;
        let project = chat.paths.workspace_root.clone();
        let path = project.join("sample.txt");
        fs::write(&path, "private prior text\n").unwrap();
        chat.tools(
            &[(
                "write",
                json!({"path":"sample.txt","content":"private next text\n"}),
            )],
            false,
        )
        .await;
        chat.reply(ANSWER, &["call_0"]).await;
        chat.check(&["write", ANSWER], &[HINT]);
        let owner = chat.owner;
        let db = SqliteRepository::open(database_path(&chat.paths)).unwrap();
        let before = chat.finish(ANSWER);

        let mut command = export_command(root, &project, &[mode, "-s", &owner.to_string()]);
        command
            .env("OPENCODE_RS_MODELS", root.join("models.toml"))
            .env("PTY_TEST_KEY", KEY);
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.check(
            &mut term,
            &[ANSWER, "write", HINT],
            &["private prior text", "private next text"],
        );
        term.resize(32, 40);
        screen
            .parser
            .set_size(32.try_into().unwrap(), 40.try_into().unwrap());
        screen.check(
            &mut term,
            &[ANSWER, "write"],
            &["check /", "private prior text", "private next text"],
        );
        term.resize(31, 120);
        screen
            .parser
            .set_size(31.try_into().unwrap(), 120.try_into().unwrap());
        screen.check(
            &mut term,
            &[ANSWER, HINT],
            &["private prior text", "private next text"],
        );
        term.send(b"/diff session\r");
        screen.wait(
            &mut term,
            &[
                "Chat file changes",
                "private prior text",
                "private next text",
            ],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &[ANSWER, HINT],
            &["private prior text", "private next text"],
        );
        term.shutdown();
        for private in [HINT, ANSWER, "private prior text", "private next text"] {
            assert!(!Pty::primary(&term.bytes).contains(private), "{private}");
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), "private next text\n");
        assert_eq!(db.load_messages(owner).unwrap(), before);
    }
}

#[tokio::test]
async fn native_patch_rows_keep_real_changes_separate_from_errors_shell_and_search() {
    for mode in ["mini", "tui"] {
        let dir = tempfile::tempdir().unwrap();
        let mut chat = Chat::with_permissions(
            dir.path(),
            mode,
            "high",
            "edit=\"allow\"\nglob=\"allow\"\ngrep=\"allow\"",
        )
        .await;
        chat.term.resize(64, 120);
        chat.screen
            .parser
            .set_size(64.try_into().unwrap(), 120.try_into().unwrap());
        let project = chat.paths.workspace_root.clone();
        fs::create_dir(project.join("src")).unwrap();
        fs::write(
            project.join("src/lexer.rs"),
            "fn peek() {}\n-- a/lookalike.rs\n",
        )
        .unwrap();
        fs::write(project.join("src/old.rs"), "fn old() {}\n").unwrap();
        fs::write(project.join("src/keep.rs"), "fn keep() {}\n").unwrap();
        let patch="*** Begin Patch\n*** Update File: src/lexer.rs\n@@\n fn peek() {}\n--- a/lookalike.rs\n+++ b/lookalike.rs\n*** Delete File: src/old.rs\n*** End Patch";
        let added = "*** Begin Patch\n*** Add File: docs/lexer.md\n+# Lexer\n*** End Patch";
        let invalid="*** Begin Patch\n*** Update File: src/keep.rs\n@@\n-fn missing() {}\n+fn found() {}\n*** End Patch";
        let calls = [
            ("apply_patch", json!({"patchText":patch})),
            ("apply_patch", json!({"patch":added})),
            ("apply_patch", json!({"patchText":invalid})),
            ("bash", json!({"command":"exit 37"})),
            ("glob", json!({"pattern":"src/*.rs"})),
            ("grep", json!({"pattern":"fn peek"})),
        ];
        chat.tools(&calls, false).await;
        let answer = "Patch check finished.";
        chat.reply(
            answer,
            &["call_0", "call_1", "call_2", "call_3", "call_4", "call_5"],
        )
        .await;
        let done = chat.check(
            &[
                "updated src/lexer.rs · deleted src/old.rs",
                "added docs/lexer.md",
                "bash · failed · exit 37",
                "glob src/*.rs",
                "grep fn peek",
                answer,
            ],
            &[
                "updated src/keep.rs",
                "updated lookalike.rs",
                "added lookalike.rs",
                "deleted lookalike.rs",
            ],
        );
        let patches = done
            .lines()
            .filter(|line| line.contains("apply_patch "))
            .collect::<Vec<_>>();
        assert_eq!(patches.len(), 3, "{done}");
        assert!(patches[0].contains("updated src/lexer.rs") && !patches[0].contains("lookalike"));
        assert!(patches[1].contains("added docs/lexer.md"));
        assert!(patches[2].contains(" · failed") && !patches[2].contains("src/keep.rs"));
        assert!(
            patches[0].contains("deleted src/old.rs · +1/-2 lines"),
            "{done}"
        );
        assert!(
            patches[1].contains("added docs/lexer.md · +1 line"),
            "{done}"
        );
        assert!(!patches[2].contains(" line"), "{done}");
        assert_eq!(
            fs::read_to_string(project.join("src/lexer.rs")).unwrap(),
            "fn peek() {}\n++ b/lookalike.rs\n"
        );
        assert!(!project.join("src/old.rs").exists());
        assert_eq!(
            fs::read_to_string(project.join("src/keep.rs")).unwrap(),
            "fn keep() {}\n"
        );
        assert_eq!(
            fs::read_to_string(project.join("docs/lexer.md")).unwrap(),
            "# Lexer\n"
        );
        let saved = chat.finish(answer);
        assert_eq!(saved[6].parts.len(), 6);
        for (index, part) in saved[6].parts.iter().enumerate() {
            let MessagePart::ToolResult {
                is_error,
                exit_code,
                cancelled,
                ..
            } = part
            else {
                panic!("Missing result at {index}");
            };
            assert!(!cancelled);
            assert_eq!(*is_error, index == 2);
            assert_eq!(*exit_code, (index == 3).then_some(37));
        }
    }
}
