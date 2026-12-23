//! IPC checks with isolated repositories. Changes during reads run via a
//! deterministic hook immediately after the fresh review is computed.
use super::*;

// Use a distinct section title so Git does not repeat the hidden first line
// in the first hunk header.
const ORIGINAL: &str =
    "start 🔎\nsection\n2\n3\n4\nbefore\n6\n7\n8\n9\n10\n11\n12\nbefore\n14\n15\n16\n17\nlast";
const EDITED: &str =
    "start 🔎\nsection\n2\n3\n4\nafter\n6\n7\n8\n9\n10\n11\n12\nafter\n14\n15\n16\n17\nlast";

impl Workbench {
    fn context(&self, review: &Value, path: &str) -> Result<Value, Value> {
        invoke_ipc(
            &self.main,
            "read_review_context",
            json!({
                "reviewTicket": review["review_ticket"], "path": path,
            }),
        )
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn context_assembles_only_the_reviewed_file_without_changing_a_pending_export() {
    let host = Workbench::with_text(ORIGINAL, EDITED).await;
    let mut branch = host.query("branch");
    branch["base"] = json!("main");
    for query in [host.query("uncommitted"), branch] {
        let review = invoke_ipc(&host.main, "review_changes", query).expect("review");
        let patch = review["files"]
            .as_array()
            .expect("files")
            .iter()
            .find(|file| file["path"] == "app.txt")
            .expect("app")["diff"]
            .as_str()
            .expect("diff");
        assert!(!patch.contains("start 🔎") && !patch.contains("last"));
        let ticket = host
            .prepare(&review, json!({"kind":"file","path":"app.txt"}))
            .expect("dialog");
        let context = host.context(&review, "app.txt").expect("context");
        assert_eq!(context["path"], "app.txt");
        assert_eq!(context["review_ticket"], review["review_ticket"]);
        assert!(!context.to_string().contains(&host.workspace));
        let display = context["diff"].as_str().expect("expanded");
        assert!(display.contains("@@ -1,19 +1,19 @@\n start 🔎\n"));
        assert!(display.ends_with(" last\n\\ No newline at end of file\n"));
        assert_eq!(display.matches("\n-before\n+after\n").count(), 2);
        assert!(!display.contains("other.txt"));
        assert!(host.context(&review, "other.txt").expect("all visible")["diff"].is_null());
        let saved = host.save(&ticket).expect("export unaffected");
        assert_eq!(saved["files"], 1);
        assert_eq!(
            fs::read_to_string(host.destination()).expect("patch"),
            patch
        );
    }
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn context_rejects_unknown_paths_tickets_whitespace_and_stale_owners() {
    let host = Workbench::with_text(ORIGINAL, EDITED).await;
    let review = host.review();
    for name in [
        "../app.txt",
        "app.txt ",
        "app.TXT",
        "dir/../app.txt",
        "/app.txt",
        "C:\\app.txt",
        ".git/config",
        "opencode.toml",
        "never-reviewed.txt",
    ] {
        assert_eq!(
            host.context(&review, name).expect_err("unlisted"),
            "Full context is unavailable for this file."
        );
    }
    assert!(host
        .context(&json!({"review_ticket": Uuid::new_v4()}), "app.txt")
        .is_err());
    let mut whitespace = host.query("uncommitted");
    whitespace["ignoreWhitespace"] = json!(true);
    let ignored = invoke_ipc(&host.main, "review_changes", whitespace).expect("ignore whitespace");
    assert!(host.context(&ignored, "app.txt").is_err());
    assert!(host.context(&review, "app.txt").is_err());
    let review = host.review();
    host.fixture.write_workspace_file("other.txt", "changed\n");
    assert!(host.context(&review, "app.txt").is_err());
    let review = host.review();
    host.runtime.begin_new_thread().await.expect("new draft");
    assert!(host.context(&review, "app.txt").is_err());
    let fresh = invoke_ipc(
        &host.main,
        "review_changes",
        json!({
            "source":"uncommitted", "expectedWorkspace":host.workspace, "sessionId":null,
        }),
    )
    .expect("fresh");
    assert!(host.context(&fresh, "app.txt").is_ok());
    let other = host.fixture.add_workspace("new-project");
    host.runtime
        .open_workspace(&workspace_key(&other))
        .await
        .expect("switch");
    assert!(host.context(&fresh, "app.txt").is_err());
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn context_rechecks_identity_permission_and_session_after_the_fresh_review() {
    let host = Workbench::with_text(ORIGINAL, EDITED).await;
    let review = host.review();
    let file = host.fixture.workspace.join("app.txt");
    host.runtime
        .after_review_read(move || {
            fs::rename(&file, file.with_extension("old")).expect("replace file");
            fs::write(file, EDITED).expect("same data, new identity");
        })
        .await;
    assert!(host.context(&review, "app.txt").is_err());

    let review = host.review();
    let file = host.fixture.workspace.join("app.txt");
    host.runtime
        .after_review_read(move || {
            fs::write(file, EDITED.replace("start", "changed")).expect("change hidden source");
        })
        .await;
    assert!(host.context(&review, "app.txt").is_err());

    for action in ["read", "glob"] {
        let review = host.review();
        let config = host.fixture.read_workspace_file("opencode.toml");
        let next = format!("{config}\n[permissions]\n{action} = 'deny'\n");
        let file = host.fixture.workspace.join("opencode.toml");
        host.runtime
            .after_review_read(move || {
                fs::write(file, &next).expect("restrict");
            })
            .await;
        assert_eq!(
            host.context(&review, "app.txt").expect_err("denied"),
            "Full context is unavailable for this file."
        );
        host.fixture.write_workspace_file("opencode.toml", &config);
    }

    let review = host.review();
    let db = import_file_path(&host.fixture);
    let next = workspace_key(&host.fixture.add_workspace("moved"));
    let id = host.session;
    host.runtime
        .after_review_read(move || {
            SqliteRepository::open(db)
                .expect("client")
                .move_session_to_workspace(id, next)
                .expect("move row");
        })
        .await;
    assert!(host.context(&review, "app.txt").is_err());
    host.close().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn context_never_follows_a_link_inserted_after_review() {
    let host = Workbench::with_text(ORIGINAL, EDITED).await;
    let review = host.review();
    let file = host.fixture.workspace.join("app.txt");
    fs::remove_file(&file).expect("delete regular file");
    let outside = host.destination();
    fs::write(&outside, EDITED).expect("outside");
    std::os::unix::fs::symlink(outside, file).expect("link");
    assert_eq!(
        host.context(&review, "app.txt").expect_err("link"),
        "Full context is unavailable for this file."
    );
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verified_snapshot_context_does_not_require_a_user_git_checkout() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("snapshot sample.txt", EDITED)),
        ScriptedTurn::new(text_turn("Saved.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("snapshot sample.txt", ORIGINAL);
    let (runtime, sink) = start_runtime(&fixture).await;
    let accepted = runtime
        .send_prompt("edit the sample")
        .await
        .expect("accept");
    let event = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::PermissionRequested { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .expect("test edit permission");
    let AgentEvent::PermissionRequested { request } = event else {
        panic!("unexpected event")
    };
    assert!(runtime
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .expect("reply"));
    wait_for_turn_finished(&sink, accepted.session_id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let review = runtime
        .read_review(
            "session",
            None,
            Some(&accepted.session_id.to_string()),
            false,
            Some(&workspace_key(&fixture.workspace)),
        )
        .await
        .expect("snapshot");
    let wire = serde_json::to_value(review).expect("snapshot response");
    let ticket = Uuid::parse_str(wire["review_ticket"].as_str().expect("ticket")).expect("uuid");
    let context = runtime
        .read_review_context(ticket, "snapshot sample.txt")
        .await
        .expect("read snapshot context");
    let displayed = serde_json::to_value(context).expect("reply");
    assert!(displayed["diff"]
        .as_str()
        .expect("expanded")
        .contains(" start 🔎\n section\n"));
    assert!(!fixture.workspace.join(".git").exists());
    fixture.write_workspace_file("snapshot sample.txt", ORIGINAL);
    assert!(runtime
        .read_review_context(ticket, "snapshot sample.txt")
        .await
        .is_err());
    runtime.shutdown().await;
    provider.shutdown().await;
}
