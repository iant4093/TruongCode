use super::*;
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};

const STOP_PEER: &str = "TRUONGCODE_TEST_PERMISSION_STOP";

#[test]
fn stop_stdio_peer() {
    use std::io::BufRead;
    let Some(marker) = std::env::var_os(STOP_PEER) else {
        return;
    };
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let request: Value = serde_json::from_str(&line).unwrap();
        let Some(id) = request.get("id") else {
            continue;
        };
        let result = match request["method"].as_str() {
            Some("server/discover") => {
                json!({"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}})
            }
            Some("tools/list") => json!({"resultType":"complete","tools":[
                {"name":"scan","description":"Scan items","inputSchema":{"type":"object","properties":{}}}
            ]}),
            Some("tools/call") => {
                fs::write(&marker, "unauthorized call").unwrap();
                json!({"resultType":"complete","content":[]})
            }
            _ => json!({"resultType":"complete","isError":true}),
        };
        println!("{}", json!({"jsonrpc":"2.0","id":id,"result":result}));
        std::io::stdout().flush().unwrap();
    }
}

fn permission_terminal(root: &Path, mode: &str, url: &str, mcp: bool) -> (Pty, ConfigPaths) {
    let paths =
        ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
    let mut global = "[permissions]\nsubagent='ask'\n".to_owned();
    if mcp {
        let (_, module) = module_path!().split_once("::").unwrap();
        global.push_str(&format!(
            r#"
[permissions.mcp]
fixture_scan="ask"
[mcp.servers.fixture]
protocol="2026-07-28"
transport="stdio"
command={}
args=["--exact","{module}::stop_stdio_peer","--nocapture","--format","terse","--test-threads=1"]
[mcp.servers.fixture.env]
{STOP_PEER}={}
"#,
            json!(std::env::current_exe().unwrap()),
            json!(root.join("called"))
        ));
    }
    fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
    fs::write(&paths.global_config, global).unwrap();
    (Pty::launch_mode(root, url, &[mode], None, None), paths)
}

fn stop_pending_model_tool(
    term: &mut Pty,
    view: &mut WorkbenchScreen,
    paths: &ConfigPaths,
) -> SqliteRepository {
    term.send(b"\x03");
    view.check(
        term,
        &["Turn cancelled"],
        &["permission required", "All done"],
    );
    term.send(b"\x03\x03");
    wait_for_export_exit(term, 130);
    let db = SqliteRepository::open(database_path(paths)).unwrap();
    assert!(db
        .list_approvals(&normalize_path(
            &paths.workspace_root.canonicalize().unwrap()
        ))
        .unwrap()
        .is_empty());
    db
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn foreground_model_permission_stop_blocks_mcp_call_and_worker_launch_in_both_layouts() {
    for mode in ["mini", "tui"] {
        for (tool, arguments, target) in [
            ("fixture_scan", json!({}), "fixture_scan"),
            (
                "subagent",
                json!({"prompt":"STOP_UNLAUNCHED","background":true,"thread":"held"}),
                "STOP_UNLAUNCHED",
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let cassette = root.path().join("blocked.jsonl");
            fs::write(&cassette, approval_cassette(tool, arguments)).unwrap();
            let server = MockCassetteServer::start(cassette).await;
            let (mut term, paths) =
                permission_terminal(root.path(), mode, server.base_url(), tool == "fixture_scan");
            let mut view = WorkbenchScreen::new();
            view.wait(&mut term, &["RECENT_REPLY"]);
            term.send(b"Review first\r");
            view.wait(&mut term, &["permission required", target, "Ctrl+C Stop"]);
            let db = stop_pending_model_tool(&mut term, &mut view, &paths);
            assert_eq!(server.request_count(), 1);
            assert!(!root.path().join("called").exists());
            assert_eq!(db.list_sessions().unwrap().len(), 1);
            assert!(!Pty::primary(&term.bytes).contains(target));
            server.shutdown().await;
        }
    }
}

async fn held_request(listener: &TcpListener, term: &mut Pty) -> (TcpStream, Value) {
    tokio::time::timeout(Duration::from_secs(12), async {
        let (mut socket, _) = loop {
            tokio::select! {
                biased;
                connection = listener.accept() => break connection.unwrap(),
                _ = tokio::task::yield_now() => { term.pump(); }
            }
        };
        let request = support::read_request(&mut socket).await.unwrap().unwrap();
        assert_eq!(request.path, "/v1/messages");
        (socket, request.json())
    })
    .await
    .unwrap()
}

async fn delegate(mut socket: TcpStream, id: &str, args: Value) {
    use tokio::io::AsyncWriteExt;
    let cassette = approval_cassette("subagent", args);
    let turn: Value = serde_json::from_str(cassette.lines().next().unwrap()).unwrap();
    let body = turn["sse_frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect::<String>()
        .replace("toolu_fixture", id);
    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    socket.write_all(reply.as_bytes()).await.unwrap();
    socket.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn foreground_model_permission_stop_holds_back_a_steer_to_an_already_running_child() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (mut term, paths) = permission_terminal(root.path(), mode, &url, false);
        let mut view = WorkbenchScreen::new();
        view.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"Ask a worker\r");
        let (first, _) = held_request(&listener, &mut term).await;
        delegate(
            first,
            "toolu_launch",
            json!({"prompt":"HELD_WORKER","thread":"held","background":true}),
        )
        .await;
        view.wait(
            &mut term,
            &["permission required", "HELD_WORKER", "Ctrl+C Stop"],
        );
        term.send(b"y");
        // The child's first request and parent's next request race. Reply
        // only to the parent. Keep the child open until Stop completes.
        let a = held_request(&listener, &mut term).await;
        let b = held_request(&listener, &mut term).await;
        let ((parent, request), (_child, child_request)) =
            if a.1["messages"].to_string().contains("toolu_launch") {
                (a, b)
            } else {
                (b, a)
            };
        assert!(request["messages"].to_string().contains("toolu_launch"));
        assert!(!child_request["messages"]
            .to_string()
            .contains("toolu_launch"));
        assert!(child_request["messages"]
            .to_string()
            .contains("HELD_WORKER"));
        delegate(
            parent,
            "toolu_steer",
            json!({"action":"steer","thread":"held","prompt":"NOT_SENT_TO_CHILD"}),
        )
        .await;
        view.wait(
            &mut term,
            &["permission required", "NOT_SENT_TO_CHILD", "Ctrl+C Stop"],
        );
        let db = stop_pending_model_tool(&mut term, &mut view, &paths);
        let rows = db.list_sessions().unwrap();
        let child = rows.iter().find(|s| s.parent_id.is_some()).unwrap();
        let messages = serde_json::to_string(&db.load_messages(child.id).unwrap()).unwrap();
        assert!(messages.contains("HELD_WORKER") && !messages.contains("NOT_SENT_TO_CHILD"));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
        assert!(!Pty::primary(&term.bytes).contains("NOT_SENT_TO_CHILD"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_at_write_permission_parks_the_queue_without_a_decision_or_another_call() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let cassette = root.path().join("stop.jsonl");
        fs::write(
            &cassette,
            approval_cassette(
                "write",
                serde_json::json!({"path":"greeting.txt","content":"NEVER_WRITTEN"}),
            ),
        )
        .unwrap();
        let (arrived, ready) = tokio::sync::oneshot::channel();
        let (release, held) = tokio::sync::oneshot::channel();
        let server = MockCassetteServer::start_with_gate(cassette, Some((arrived, held))).await;
        let cmd = Pty::fixture_command(
            root.path(),
            server.base_url(),
            &[mode],
            None,
            None,
            None,
            None,
        );
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            root.path().join("project"),
        );
        fs::write(
            &paths.project_config,
            "default_model='fixture'\n[permissions]\nedit='ask'\n",
        )
        .unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut view = WorkbenchScreen::new();
        view.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"Check first\r");
        let deadline = Instant::now() + Duration::from_secs(12);
        while server.request_count() == 0 {
            term.pump();
            assert!(Instant::now() < deadline && term.child.try_wait().unwrap().is_none());
        }
        tokio::time::timeout(Duration::from_secs(10), ready)
            .await
            .unwrap()
            .unwrap();
        term.send(b"PARKED_INPUT\x11");
        view.wait(&mut term, &["1 queued"]);
        release.send(()).unwrap();
        view.wait(
            &mut term,
            &[
                "permission required",
                "greeting.txt",
                "Ctrl+C Stop",
                "R Deny with note",
            ],
        );
        assert_eq!(server.request_count(), 1);
        term.send(b"\x03");
        view.check(
            &mut term,
            &["Turn cancelled", "1 paused"],
            &["permission required", "All done"],
        );
        assert_eq!(server.request_count(), 1);
        term.send(b"Fresh request\r");
        view.check(
            &mut term,
            &["All done", "ready", "1 paused"],
            &["permission required"],
        );
        term.send(b"\x03\x03");
        // A separate successful turn clears the interrupt. The previous
        // tool did not receive a user denial (which would yield status 2).
        wait_for_export_exit(&mut term, 0);
        let calls = server.recorded_requests();
        assert_eq!(calls.len(), 2);
        assert!(calls[1].body.contains("Fresh request"));
        assert!(calls.iter().all(|call| !call.body.contains("PARKED_INPUT")));
        assert!(!calls[1].body.contains("permission denied"));
        assert_eq!(
            fs::read_to_string(paths.workspace_root.join("greeting.txt")).unwrap(),
            "private tool payload"
        );
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        assert!(db
            .list_approvals(&normalize_path(
                &paths.workspace_root.canonicalize().unwrap()
            ))
            .unwrap()
            .is_empty());
        let public = Pty::primary(&term.bytes);
        for private in [
            "NEVER_WRITTEN",
            "PARKED_INPUT",
            "greeting.txt",
            "Ctrl+C Stop",
        ] {
            assert!(!public.contains(private), "{mode} leaked {private}");
        }
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn denied_tool_receives_only_the_reviewed_note_in_both_private_terminal_layouts() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let cassette = root.path().join("feedback.jsonl");
        fs::write(
            &cassette,
            approval_cassette(
                "write",
                serde_json::json!({"path":"greeting.txt","content":"must never write this"}),
            ),
        )
        .unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let cmd = Pty::fixture_command(
            root.path(),
            server.base_url(),
            &[mode],
            None,
            None,
            None,
            None,
        );
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            root.path().join("project"),
        );
        fs::write(
            &paths.project_config,
            "default_model='fixture'\n[permissions]\nedit='ask'\n",
        )
        .unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"Review changes\r");
        screen.wait(
            &mut term,
            &["permission required", "allow once", "R Deny with note"],
        );
        term.send(b"r");
        screen.check(
            &mut term,
            &["Deny with note", "Saved in chat", "Esc Back"],
            &["allow once"],
        );
        term.send(b"DISCARDED_NOTE");
        screen.wait(&mut term, &["DISCARDED_NOTE", "Enter Deny and send"]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["permission required", "allow once", "R Deny with note"],
            &["DISCARDED_NOTE"],
        );
        term.send(b"r");
        screen.check(
            &mut term,
            &["Deny with note", "Saved in chat", "Esc Back"],
            &["allow once"],
        );
        term.send(b"\x1b[200~NO_PASTE\ny\r\x1b[201~");
        screen.check(
            &mut term,
            &["Use one line", "Ctrl+U"],
            &["NO_PASTE", "Enter Deny and send"],
        );
        term.send(b"\x15yanr NOTE_PRIVATE");
        screen.wait(&mut term, &["yanr NOTE_PRIVATE", "Enter Deny and send"]);
        assert_eq!(server.request_count(), 1);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["All done", "ready"],
            &["permission required", "Deny with note"],
        );
        term.send(b"\x03\x03");
        wait_for_export_exit(&mut term, 2);
        assert_eq!(server.request_count(), 2);
        let calls = server.recorded_requests();
        assert_eq!(calls[1].body.matches("yanr NOTE_PRIVATE").count(), 1);
        assert!(calls[1].body.contains("permission denied"));
        assert_eq!(
            fs::read_to_string(root.path().join("project/greeting.txt")).unwrap(),
            "private tool payload"
        );
        let public = Pty::primary(&term.bytes);
        for private in ["DISCARDED_NOTE", "NO_PASTE", "private tool payload"] {
            assert!(calls.iter().all(|c| !c.body.contains(private)));
            assert!(!public.contains(private));
        }
        for private in ["NOTE_PRIVATE", "greeting.txt", "Deny with note"] {
            assert!(!public.contains(private), "{mode} leaked {private}");
        }
        server.shutdown().await;
    }
}
