//! Per-call model overrides over two isolated OpenAI-compatible servers.
mod support;

use opencode_core::agent::DEFAULT_EXPLORE_SYSTEM_PROMPT;
use opencode_core::permission::engine::PermissionMode;
use opencode_core::{MessagePart, SnapshotManager};
use opencode_integrations::config::ConfigPaths;
use opencode_storage::repository::NewSession;
use opencode_tui::model_prompt::optimize_system_prompt;
use opencode_tui::runtime::{Runtime, RuntimeOptions};
use serde_json::{json, Value};
use std::path::Path;
use support::MockCassetteServer;
use tempfile::TempDir;

fn turn(delta: Value, finish: &str) -> String {
    let frame = |delta: Value, stop: Option<&str>| {
        format!(
            "data: {}\n\n",
            json!({"choices":[{"index":0,"delta":delta,"finish_reason":stop}]})
        )
    };
    json!({"status":200,"headers":{"content-type":"text/event-stream"},
        "sse_frames":[frame(delta,None),frame(json!({}),Some(finish)),"data: [DONE]\n\n"]
    })
    .to_string()
}

fn delegate(id: &str, params: Value) -> String {
    call(id, "subagent", params)
}

fn call(id: &str, tool: &str, params: Value) -> String {
    turn(
        json!({"role":"assistant","tool_calls":[{
            "index":0,"type":"function","id":id,
            "function":{"name":tool,"arguments":params.to_string()}
        }]}),
        "tool_calls",
    )
}

fn answer(text: &str) -> String {
    turn(json!({"role":"assistant","content":text}), "stop")
}

async fn server(root: &Path, name: &str, turns: &[String]) -> MockCassetteServer {
    let path = root.join(name);
    std::fs::write(&path, turns.join("\n")).unwrap();
    MockCassetteServer::start(path).await
}

async fn runtime(root: &Path, main: &str, other: &str) -> Runtime {
    let workspace = root.join("project");
    std::fs::create_dir_all(&workspace).unwrap();
    let catalog = root.join("models.toml");
    let mut source = String::new();
    for (provider, endpoint) in [("main", main), ("other", other), ("missing", other)] {
        source.push_str(&format!(
            r#"
[[providers]]
id="{provider}"
kind="openai_compat"
base_url="{endpoint}"
api_key_env="TRUONGCODE_T162_{provider}_KEY"
"#
        ));
    }
    for (provider, id, reasoning) in [
        ("main", "base", false),
        ("main", "spare", false),
        ("other", "muse-ember-1.1", true),
        ("other", "vendor/family", false),
        ("missing", "offline", false),
        ("other", "local", false),
        ("main", "other/local", false),
    ] {
        source.push_str(&format!(
            r#"
[[models]]
id="{id}"
provider="{provider}"
context_window=200000
max_output=8192
supports_thinking={reasoning}
input_cost_per_mtok=1.25
output_cost_per_mtok=5.5
"#
        ));
    }
    std::fs::write(&catalog, source).unwrap();
    let paths = ConfigPaths::from_roots(root.join("cfg"), root.join("data"), &workspace)
        .with_model_catalog(catalog);
    paths
        .auth_store()
        .save_api_key("main", "test-only-main")
        .unwrap();
    paths
        .auth_store()
        .save_api_key("other", "test-only-other")
        .unwrap();
    Runtime::build(
        RuntimeOptions::new(workspace)
            .with_paths(paths)
            .with_permission_mode(PermissionMode::AutoApprove)
            .with_state_root(root.join("state"))
            .with_model("base"),
    )
    .await
    .unwrap()
}

async fn run(runtime: &Runtime) {
    // An existing title disables the detached title request, keeping the
    // server scripts specific to the parent and its child.
    let session = runtime
        .repository
        .create_session(&NewSession::new(&runtime.workspace_key, "base").with_title("test"))
        .unwrap();
    let outcome = runtime
        .runner_for(&session)
        .run_turn("investigate")
        .await
        .unwrap();
    assert_eq!(outcome.final_text.as_deref(), Some("parent done"));
}

#[tokio::test]
async fn child_override_uses_own_auth_prompt_and_effort_without_changing_parent() {
    let temp = TempDir::new().unwrap();
    let parent = server(
        temp.path(),
        "parent",
        &[
            delegate(
                "one",
                json!({"model":"other/muse-ember-1.1#high","prompt":"inspect"}),
            ),
            delegate("two", json!({"model":"vendor/family","prompt":"verify"})),
            answer("parent done"),
        ],
    )
    .await;
    let child = server(
        temp.path(),
        "child",
        &[answer("first answer"), answer("second answer")],
    )
    .await;
    let runtime = runtime(temp.path(), parent.base_url(), child.base_url()).await;
    run(&runtime).await;
    assert_eq!(parent.request_count(), 3);
    assert_eq!(child.request_count(), 2);
    for request in parent.recorded_requests() {
        assert_eq!(
            request.header("authorization"),
            Some("Bearer test-only-main")
        );
        assert_eq!(request.json()["model"], "base");
        assert!(request.json().get("reasoning_effort").is_none());
        assert!(!request.body.contains("test-only-other"));
    }
    let children = child.recorded_requests();
    for request in &children {
        assert_eq!(request.method, "POST");
        assert!(request.path.ends_with("/chat/completions"));
        assert_eq!(
            request.header("authorization"),
            Some("Bearer test-only-other")
        );
        assert!(!request.body.contains("test-only-main"));
    }
    let muse = children[0].json();
    assert_eq!(muse["model"], "muse-ember-1.1");
    assert_eq!(muse["reasoning_effort"], "high");
    assert_eq!(
        muse["messages"][0]["content"],
        optimize_system_prompt(DEFAULT_EXPLORE_SYSTEM_PROMPT, "muse-ember-1.1")
    );
    let other = children[1].json();
    assert_eq!(other["model"], "vendor/family");
    assert_eq!(
        other["messages"][0]["content"],
        DEFAULT_EXPLORE_SYSTEM_PROMPT
    );
    assert!(other.get("reasoning_effort").is_none());
    assert_eq!(child.remaining_turns(), 0);
    assert_eq!(runtime.repository.list_sessions().unwrap().len(), 3);
    runtime.shutdown().await;
    parent.shutdown().await;
    child.shutdown().await;
}

#[tokio::test]
async fn unavailable_ambiguous_and_invalid_child_models_never_launch_or_fall_back() {
    let temp = TempDir::new().unwrap();
    let mut turns = vec![delegate("models", json!({"action":"models"}))];
    for (i, id) in [
        "not-a-model",
        "missing/offline",
        "base#high",
        "muse-ember-1.1#bogus",
        "other/local",
    ]
    .iter()
    .enumerate()
    {
        turns.push(delegate(
            &format!("bad-{i}"),
            json!({"model":id,"prompt":"inspect"}),
        ));
    }
    turns.push(answer("parent done"));
    let parent = server(temp.path(), "parent", &turns).await;
    let child = server(temp.path(), "child", &[answer("unexpected")]).await;
    let runtime = runtime(temp.path(), parent.base_url(), child.base_url()).await;
    run(&runtime).await;
    assert_eq!(child.request_count(), 0);
    assert_eq!(parent.request_count(), turns.len());
    assert_eq!(runtime.repository.list_sessions().unwrap().len(), 1);
    let requests = parent.recorded_requests();
    let messages = requests.last().unwrap().json()["messages"].clone();
    let results: Vec<_> = messages
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| m["content"].as_str().unwrap())
        .collect();
    assert_eq!(results.len(), 6);
    assert!(results[0].contains("other/muse-ember-1.1"));
    assert!(!results[0].contains("offline"));
    assert!(results[0].contains("200000 context · 8192 max output"));
    assert!(results[0].contains("$1.25/$5.5 per Mtok in/out"));
    assert!(results[0].contains("#high"));
    assert!(results[1].contains("Unknown child model"));
    assert!(results[2].contains("credentials"));
    assert!(results[3].contains("variant"));
    assert!(results[4].contains("variant"));
    assert!(results[5].contains("Ambiguous"));
    for result in results {
        assert!(!result.contains("test-only-"));
        assert!(!result.contains(temp.path().to_str().unwrap()));
        assert!(!result.contains("127.0.0.1"));
    }
    runtime.shutdown().await;
    parent.shutdown().await;
    child.shutdown().await;
}

#[tokio::test]
async fn override_keeps_custom_prompt_and_tool_allowlist() {
    let temp = TempDir::new().unwrap();
    let agents = temp.path().join("project/.opencode/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("auditor.md"),
        "---\ndescription: Test auditor\nmode: subagent\ntools: read\n---\nAUDITOR INSTRUCTIONS\n",
    )
    .unwrap();
    let parent = server(
        temp.path(),
        "parent",
        &[
            delegate(
                "review",
                json!({"agent":"auditor","model":"muse-ember-1.1#default","prompt":"review"}),
            ),
            answer("parent done"),
        ],
    )
    .await;
    let child = server(temp.path(), "child", &[answer("review complete")]).await;
    let runtime = runtime(temp.path(), parent.base_url(), child.base_url()).await;
    run(&runtime).await;
    assert_eq!(child.request_count(), 1);
    let review = child.recorded_requests()[0].json();
    assert_eq!(
        review["messages"][0]["content"].as_str().unwrap().trim(),
        "AUDITOR INSTRUCTIONS"
    );
    assert_eq!(review["model"], "muse-ember-1.1");
    assert!(review.get("reasoning_effort").is_none());
    let tools = review["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["function"]["name"], "read");
    runtime.shutdown().await;
    parent.shutdown().await;
    child.shutdown().await;
}

#[tokio::test]
async fn denied_model_override_never_reaches_the_selected_provider() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(
        workspace.join("opencode.toml"),
        "[permissions]\nsubagent = \"deny\"\n",
    )
    .unwrap();
    let parent = server(
        temp.path(),
        "parent",
        &[
            delegate(
                "override",
                json!({"model":"other/vendor/family","prompt":"inspect"}),
            ),
            answer("parent done"),
        ],
    )
    .await;
    let child = server(temp.path(), "child", &[answer("unexpected")]).await;
    let runtime = runtime(temp.path(), parent.base_url(), child.base_url()).await;
    run(&runtime).await;
    assert_eq!(child.request_count(), 0);
    assert_eq!(runtime.repository.list_sessions().unwrap().len(), 1);
    assert!(parent.recorded_requests()[1]
        .body
        .to_lowercase()
        .contains("permission denied"));
    runtime.shutdown().await;
    parent.shutdown().await;
    child.shutdown().await;
}

#[tokio::test]
async fn named_child_rejects_missing_or_changed_model_before_replaying_history() {
    let temp = TempDir::new().unwrap();
    let parent=server(temp.path(),"parent",&[
        delegate("first",json!({"thread":"audit","model":"vendor/family","prompt":"inspect"})),
        delegate("missing",json!({"thread":"audit","resume":true,"prompt":"must stay out"})),
        delegate("wrong",json!({"thread":"audit","model":"muse-ember-1.1","resume":true,"prompt":"wrong target"})),
        delegate("again",json!({"thread":"audit","model":"vendor/family","resume":true,"prompt":"continue"})),
        answer("parent done"),
    ]).await;
    let child = server(
        temp.path(),
        "child",
        &[answer("first observation"), answer("second observation")],
    )
    .await;
    let runtime = runtime(temp.path(), parent.base_url(), child.base_url()).await;
    run(&runtime).await;
    assert_eq!(child.request_count(), 2);
    let requests = child.recorded_requests();
    assert_eq!(requests[1].json()["model"], "vendor/family");
    assert!(requests[1].body.contains("first observation"));
    assert!(!requests[1].body.contains("must stay out"));
    assert!(!requests[1].body.contains("wrong target"));
    assert_eq!(runtime.repository.list_sessions().unwrap().len(), 2);
    runtime.shutdown().await;
    parent.shutdown().await;
    child.shutdown().await;
}

#[tokio::test]
async fn delegated_edits_have_parent_undo_and_independent_read_tracking() {
    let temp = TempDir::new().unwrap();
    let read = |id| call(id, "read", json!({"path":"notes.txt"}));
    let edit = |id, old: &str, new: &str| {
        call(
            id,
            "edit",
            json!({"path":"notes.txt","old_string":old,"new_string":new}),
        )
    };
    let parent = server(
        temp.path(),
        "parent",
        &[
            read("initial"),
            delegate(
                "launch",
                json!({
                    "agent":"general", "background":true, "allow_writes":true,
                    "thread":"writer", "model":"vendor/family", "prompt":"edit notes"
                }),
            ),
            delegate("collect", json!({"action":"wait","thread":"writer"})),
            edit("stale", "child text", "parent text"),
            read("refresh"),
            edit("fresh", "child text", "parent text"),
            answer("parent done"),
        ],
    )
    .await;
    let child = server(
        temp.path(),
        "child",
        &[
            // Reading in the parent must not authorize a child edit.
            edit("unread", "original text", "unread text"),
            read("own_read"),
            edit("worker", "original text", "child text"),
            answer("worker done"),
        ],
    )
    .await;
    let runtime = runtime(temp.path(), parent.base_url(), child.base_url()).await;
    let file = runtime.workspace_root.join("notes.txt");
    std::fs::write(&file, "original text\n").unwrap();
    run(&runtime).await;
    assert_eq!(child.request_count(), 4);
    assert_eq!(parent.request_count(), 7);
    let sessions = runtime.repository.list_sessions().unwrap();
    assert_eq!(sessions.len(), 2);
    let owner = sessions.iter().find(|s| s.parent_id.is_none()).unwrap();
    let worker = sessions
        .iter()
        .find(|s| s.parent_id == Some(owner.id))
        .unwrap();
    assert_eq!(worker.model_id, "vendor/family");
    let worker_history = runtime.repository.load_messages(worker.id).unwrap();
    assert!(worker_history
        .iter()
        .flat_map(|m| &m.parts)
        .any(|part| matches!(
            part, MessagePart::ToolResult { call_id, output, is_error: true, .. }
                if call_id == "unread" && output.contains("must be read")
        )));
    let history = runtime.repository.load_messages(owner.id).unwrap();
    assert!(history.iter().flat_map(|m| &m.parts).any(|part| matches!(
        part, MessagePart::ToolResult { call_id, output, is_error: true, .. }
            if call_id == "stale" && output.contains("changed since it was last read")
    )));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "parent text\n");
    let snapshots = runtime.repository.list_snapshots(owner.id).unwrap();
    assert_eq!(snapshots.len(), 2);
    assert!(runtime
        .repository
        .list_snapshots(worker.id)
        .unwrap()
        .is_empty());
    let snapshot_for = |id: &str| {
        let message = history
            .iter()
            .find(|m| {
                m.parts.iter().any(|part| {
                    matches!(
                        part, MessagePart::ToolCall { call_id, .. } if call_id == id
                    )
                })
            })
            .unwrap();
        let row = snapshots
            .iter()
            .find(|row| row.message_id == message.id)
            .unwrap();
        assert_eq!(row.session_id, owner.id);
        assert_eq!(row.files, ["notes.txt"]);
        row.id
    };
    // A worker cannot skip a newer parent edit. Both IDs address the
    // same stack, including redo, across a freshly created coordinator.
    let stack = opencode_storage::snapshot_history::SnapshotHistory::new();
    let repo = &runtime.repository;
    let manager = &runtime.snapshot_manager;
    assert!(stack.undo(repo, manager, worker.id).await.is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "parent text\n");
    assert_eq!(
        stack
            .undo(repo, manager, owner.id)
            .await
            .unwrap()
            .snapshot_id,
        snapshot_for("fresh")
    );
    assert_eq!(
        stack
            .undo(repo, manager, worker.id)
            .await
            .unwrap()
            .snapshot_id,
        snapshot_for("launch")
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "original text\n");
    stack.redo(repo, manager, worker.id).await.unwrap();
    assert!(stack.redo(repo, manager, worker.id).await.is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "child text\n");
    stack.redo(repo, manager, owner.id).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "parent text\n");
    // Undo the successful reread/edit, then undo the worker through the
    // original delegation call, independently of the later wait message.
    runtime
        .snapshot_manager
        .restore(snapshot_for("fresh"))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "child text\n");
    runtime
        .snapshot_manager
        .restore(snapshot_for("launch"))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "original text\n");
    assert!(!runtime.workspace_root.join(".git").exists());
    runtime.shutdown().await;
    parent.shutdown().await;
    child.shutdown().await;
}

#[tokio::test]
async fn primary_reads_are_session_scoped_and_undo_invalidates_live_runners() {
    use opencode_core::file_tracker::FileTracker;

    let temp = TempDir::new().unwrap();
    let parent = server(
        temp.path(),
        "two-primary",
        &[
            call("read", "read", json!({"path":"file.txt"})),
            answer("read"),
            call(
                "other",
                "edit",
                json!({"path":"file.txt","old_string":"before","new_string":"wrong"}),
            ),
            answer("blocked"),
            call(
                "own",
                "edit",
                json!({"path":"file.txt","old_string":"before","new_string":"after"}),
            ),
            answer("edited"),
        ],
    )
    .await;
    let runtime = runtime(temp.path(), parent.base_url(), parent.base_url()).await;
    let create = || {
        runtime
            .repository
            .create_session(&NewSession::new(&runtime.workspace_key, "base").with_title("test"))
            .unwrap()
    };
    let a = create();
    let b = create();
    let path = runtime.workspace_root.join("file.txt");
    std::fs::write(&path, "before\n").unwrap();
    runtime.runner_for(&a).run_turn("read").await.unwrap();
    runtime.runner_for(&b).run_turn("edit").await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "before\n");
    assert!(runtime
        .repository
        .load_messages(b.id)
        .unwrap()
        .iter()
        .flat_map(|m| &m.parts)
        .any(|part| matches!(
            part, MessagePart::ToolResult { call_id, output, is_error: true, .. }
                if call_id == "other" && output.contains("must be read")
        )));
    let resumed = runtime.runner_for(&a);
    resumed.run_turn("edit").await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "after\n");
    assert!(resumed.config().file_tracker.get(&path).is_some());
    opencode_tui::tui::undo_last_snapshot(&runtime, a.id)
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "before\n");
    assert!(resumed.config().file_tracker.get(&path).is_none());
    assert!(runtime.file_tracker.for_session(a.id).get(&path).is_none());
    runtime.shutdown().await;
    parent.shutdown().await;
}

#[tokio::test]
async fn named_worker_keeps_launch_directory_after_parent_resets_and_runner_reopens() {
    let temp = TempDir::new().unwrap();
    let parent = server(
        temp.path(),
        "parent",
        &[
            call("enter", "cd", json!({"path":"nested"})),
            delegate(
                "start",
                json!({"thread":"reader","prompt":"remember","model":"vendor/family"}),
            ),
            answer("ready"),
            call("reset", "cd", json!({"path":null})),
            delegate(
                "again",
                json!({"thread":"reader","prompt":"read","model":"vendor/family","resume":true}),
            ),
            answer("done"),
        ],
    )
    .await;
    let child = server(
        temp.path(),
        "worker",
        &[
            answer("ready to read"),
            call("read_child", "read", json!({"path":"note.txt"})),
            answer("finished"),
        ],
    )
    .await;
    let runtime = runtime(temp.path(), parent.base_url(), child.base_url()).await;
    let root = &runtime.workspace_root;
    std::fs::create_dir(root.join("nested")).unwrap();
    std::fs::write(root.join("nested/note.txt"), "INTENDED_FILE").unwrap();
    std::fs::write(root.join("note.txt"), "WRONG_LOCATION").unwrap();
    let session = runtime
        .repository
        .create_session(&NewSession::new(&runtime.workspace_key, "base").with_title("test"))
        .unwrap();
    for prompt in ["delegate", "follow up"] {
        runtime.runner_for(&session).run_turn(prompt).await.unwrap();
    }
    let calls = child.recorded_requests();
    assert_eq!(calls.len(), 3);
    assert!(calls[2].body.contains("INTENDED_FILE"));
    assert!(!calls[2].body.contains("WRONG_LOCATION"));
    assert_eq!(
        runtime
            .repository
            .session_directory(session.id, &runtime.workspace_key)
            .unwrap()
            .as_deref(),
        Some(".")
    );
    runtime.shutdown().await;
    child.shutdown().await;
    parent.shutdown().await;
}
