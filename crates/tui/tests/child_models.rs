//! Per-call model overrides over two isolated OpenAI-compatible servers.
mod support;

use opencode_core::agent::DEFAULT_EXPLORE_SYSTEM_PROMPT;
use opencode_core::permission::engine::PermissionMode;
use opencode_core::{MessagePart, ReasoningEffort, SnapshotManager};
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
    runtime_with_model(root, main, other, "base").await
}

async fn runtime_with_model(root: &Path, main: &str, other: &str, model: &str) -> Runtime {
    runtime_with_mode(root, main, other, model, PermissionMode::AutoApprove).await
}

async fn runtime_with_mode(
    root: &Path,
    main: &str,
    other: &str,
    model: &str,
    mode: PermissionMode,
) -> Runtime {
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
            .with_permission_mode(mode)
            .with_state_root(root.join("state"))
            .with_model(model),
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
async fn discovered_gateway_ids_are_listed_selected_and_dispatched_exactly_once() {
    let temp = TempDir::new().unwrap();
    let id = "other/@équipe/模型@v3";
    let parent = server(
        temp.path(),
        "parent",
        &[
            delegate(
                "models",
                json!({"action":"models","query":"ÉQUIPE 模型","provider":"other"}),
            ),
            delegate(
                "worker",
                json!({"model":format!("{id}#default"),"prompt":"inspect"}),
            ),
            answer("parent done"),
        ],
    )
    .await;
    let child = server(temp.path(), "child", &[answer("worked")]).await;
    let workspace = temp.path().join("project");
    std::fs::create_dir_all(&workspace).unwrap();
    let file = temp.path().join("models.toml");
    std::fs::write(
        &file,
        format!(
            r#"
[[providers]]
id="main"
kind="openai_compat"
base_url="{}"
api_key_env="TRUONGCODE_T1044_MAIN_KEY"
[[providers]]
id="other"
kind="openai_compat"
base_url="{}"
api_key_env="TRUONGCODE_T1044_OTHER_KEY"
model_aliases={{"{id}"="@équipe/模型@v3"}}
[[models]]
id="base"
provider="main"
context_window=200000
max_output=8192
[[models]]
id="{id}"
provider="other"
context_window=65536
max_output=4096
input_cost_per_mtok=0
output_cost_per_mtok=1.5
"#,
            parent.base_url(),
            child.base_url()
        ),
    )
    .unwrap();
    let paths = ConfigPaths::from_roots(
        temp.path().join("cfg"),
        temp.path().join("data"),
        &workspace,
    )
    .with_model_catalog(file);
    paths
        .auth_store()
        .save_api_key("main", "test-only-main")
        .unwrap();
    paths
        .auth_store()
        .save_api_key("other", "test-only-other")
        .unwrap();
    let runtime = Runtime::build(
        RuntimeOptions::new(workspace)
            .with_paths(paths)
            .with_permission_mode(PermissionMode::AutoApprove)
            .with_state_root(temp.path().join("state"))
            .with_model("base"),
    )
    .await
    .unwrap();
    run(&runtime).await;
    assert_eq!(parent.request_count(), 3);
    let result = parent.recorded_requests()[1].json()["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool")
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(result.starts_with(id), "{result}");
    assert_eq!(result.lines().count(), 1);
    assert!(result.contains("$0/$1.5 per Mtok in/out"));
    assert!(!result.contains("other/other/"));
    assert_eq!(child.request_count(), 1);
    assert_eq!(
        child.recorded_requests()[0].json()["model"],
        "@équipe/模型@v3"
    );
    assert_eq!(
        child.recorded_requests()[0].header("authorization"),
        Some("Bearer test-only-other")
    );
    assert!(runtime
        .repository
        .list_sessions()
        .unwrap()
        .iter()
        .any(|s| s.model_id == id));
    runtime.shutdown().await;
    parent.shutdown().await;
    child.shutdown().await;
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
async fn live_provider_delegation_refuses_reassigned_and_ambiguous_routes_but_accepts_key_rotation()
{
    let temp = TempDir::new().unwrap();
    let turns = ["moved", "ambiguous", "changed-policy", "rotated"]
        .into_iter()
        .flat_map(|label| {
            [
                delegate(
                    label,
                    json!({"model":"other/vendor/family","prompt":"inspect"}),
                ),
                answer("parent done"),
            ]
        })
        .collect::<Vec<_>>();
    let parent = server(temp.path(), "parent", &turns).await;
    let target = server(temp.path(), "worker", &[answer("done")]).await;
    let foreign = server(temp.path(), "unexpected", &[answer("unexpected")]).await;
    let runtime = runtime(temp.path(), parent.base_url(), target.base_url()).await;
    let file = temp.path().join("models.toml");
    let original = std::fs::read_to_string(&file).unwrap();
    let project = runtime.workspace_root.join("opencode.toml");

    std::fs::write(
        &file,
        original.replace(target.base_url(), foreign.base_url()),
    )
    .unwrap();
    runtime
        .loaded
        .auth_store()
        .save_api_key("other", "test-only-replacement")
        .unwrap();
    run(&runtime).await;
    let shadow=format!("{original}\n[[models]]\nid='other/vendor/family'\nprovider='main'\ncontext_window=5000\nmax_output=512\n");
    std::fs::write(&file, shadow).unwrap();
    run(&runtime).await;
    std::fs::write(&file, original).unwrap();
    std::fs::write(&project, "[permissions]\nsubagent='deny'\n").unwrap();
    run(&runtime).await;
    assert_eq!(target.request_count(), 0);
    assert_eq!(foreign.request_count(), 0);
    assert!(!runtime
        .repository
        .list_sessions()
        .unwrap()
        .iter()
        .any(|row| row.parent_id.is_some()));
    let calls = parent.recorded_requests();
    assert_eq!(calls.len(), 6);
    for reply in [&calls[1], &calls[3], &calls[5]] {
        assert!(reply.body.contains("Provider settings changed"));
        for hidden in [
            "test-only-replacement",
            target.base_url(),
            foreign.base_url(),
            "TRUONGCODE_T162_other_KEY",
        ] {
            assert!(!reply.body.contains(hidden));
        }
    }
    std::fs::remove_file(&project).unwrap();
    runtime
        .loaded
        .auth_store()
        .save_api_key("other", "test-only-rotated")
        .unwrap();
    run(&runtime).await;
    let requests = target.recorded_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer test-only-rotated")
    );
    assert_eq!(requests[0].json()["model"], "vendor/family");
    assert_eq!(foreign.request_count(), 0);
    assert_eq!(parent.request_count(), 8);
    runtime.shutdown().await;
    foreign.shutdown().await;
    target.shutdown().await;
    parent.shutdown().await;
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

fn configure_depth(root: &Path, global: &str, project: &str) {
    let paths = ConfigPaths::from_roots(root.join("cfg"), root.join("data"), root.join("project"));
    std::fs::create_dir_all(&paths.global_agents_dir).unwrap();
    std::fs::create_dir_all(&paths.workspace_root).unwrap();
    std::fs::write(
        paths.global_agents_dir.join("coach.md"),
        "---\ndescription: Coach\nmode: primary\n---\nCOACH INSTRUCTIONS\n",
    )
    .unwrap();
    for (path, depth) in [
        (paths.global_config, global),
        (paths.project_config, project),
    ] {
        if !depth.is_empty() {
            std::fs::write(path, format!("[experimental]\nsubagent_depth = {depth}\n")).unwrap();
        }
    }
}

fn wire_tool<'a>(body: &'a Value, name: &str) -> Option<&'a Value> {
    body["tools"]
        .as_array()?
        .iter()
        .map(|t| &t["function"])
        .find(|t| t["name"] == name)
}

// Simulate host-supplied tools. Even read-only implementations of these
// names must never leak into a worker's advertised capabilities.
struct Reserved(&'static str);

#[async_trait::async_trait]
impl opencode_core::Tool for Reserved {
    fn name(&self) -> &str {
        self.0
    }

    fn definition(&self) -> opencode_core::ToolDefinition {
        opencode_core::ToolDefinition::new(
            self.name(),
            "reserved",
            json!({"type":"object","properties":{}}),
        )
    }

    fn permission_action(&self) -> Option<opencode_core::PermissionAction> {
        (self.name() == "alias").then_some(opencode_core::PermissionAction::Subagent)
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(
        &self,
        _: Value,
        _: &opencode_core::ToolContext,
    ) -> Result<opencode_core::ToolOutput, opencode_core::ToolError> {
        panic!("reserved tool {} executed in a worker", self.name())
    }
}

#[tokio::test]
async fn trusted_depth_exposes_only_explore_to_general_and_preserves_the_session_tree() {
    let temp = TempDir::new().unwrap();
    configure_depth(temp.path(), "2", "");
    let mock = server(
        temp.path(),
        "nested",
        &[
            delegate("worker", json!({"agent":"general","prompt":"review"})),
            delegate("research", json!({"agent":"explore","prompt":"inspect"})),
            answer("research done"),
            answer("worker done"),
            answer("parent done"),
        ],
    )
    .await;
    let mut runtime = runtime(temp.path(), mock.base_url(), mock.base_url()).await;
    for name in ["session_control", "classify"] {
        runtime.tools.push(std::sync::Arc::new(Reserved(name)));
    }
    run(&runtime).await;
    let requests: Vec<_> = mock.recorded_requests().iter().map(|r| r.json()).collect();
    assert_eq!(requests.len(), 5);
    for name in ["session_control", "classify"] {
        assert!(wire_tool(&requests[0], name).is_some());
        for body in &requests[1..4] {
            assert!(wire_tool(body, name).is_none());
        }
    }
    let nested = &wire_tool(&requests[1], "subagent").unwrap()["parameters"];
    assert_eq!(nested["properties"]["agent"]["enum"], json!(["explore"]));
    assert_eq!(nested["properties"].as_object().unwrap().len(), 2);
    assert!(nested["properties"]["prompt"].is_object());
    assert!(wire_tool(&requests[2], "read").is_some());
    for name in ["write", "edit", "bash", "subagent"] {
        assert!(wire_tool(&requests[2], name).is_none(), "{name}");
    }
    let rows = runtime.repository.list_sessions().unwrap();
    assert_eq!(rows.len(), 3);
    let parent = rows.iter().find(|row| row.parent_id.is_none()).unwrap();
    let general = rows
        .iter()
        .find(|row| row.parent_id == Some(parent.id))
        .unwrap();
    let explore = rows
        .iter()
        .find(|row| row.parent_id == Some(general.id))
        .unwrap();
    assert_eq!(general.mode, opencode_core::AgentMode::Build);
    assert_eq!(explore.mode, opencode_core::AgentMode::Explore);
    assert!(rows
        .iter()
        .all(|row| row.workspace_path == runtime.workspace_key));
    runtime.shutdown().await;
    mock.shutdown().await;
}

#[tokio::test]
async fn no_nested_tools_by_default_from_projects_or_through_a_custom_primary() {
    for (global, project, agent) in [
        ("", "", None),
        ("", "2", None),
        ("2", "1", None),
        ("2", "3", None),
        ("'2'", "2", None),
        ("2", "", Some("coach")),
        ("2", "", Some("unresolved")),
    ] {
        let temp = TempDir::new().unwrap();
        configure_depth(temp.path(), global, project);
        let mock = server(
            temp.path(),
            "single",
            &[
                delegate("worker", json!({"agent":"general","prompt":"review"})),
                answer("worker done"),
                answer("parent done"),
            ],
        )
        .await;
        let runtime = runtime(temp.path(), mock.base_url(), mock.base_url()).await;
        let session = runtime
            .repository
            .create_session(&NewSession::new(&runtime.workspace_key, "base").with_title("existing"))
            .unwrap();
        runtime
            .runner_for_agent(&session, agent)
            .run_turn("delegate")
            .await
            .unwrap();
        let requests = mock.recorded_requests();
        assert_eq!(requests.len(), 3);
        if agent == Some("coach") {
            assert!(requests[0].body.contains("COACH INSTRUCTIONS"));
        }
        assert!(wire_tool(&requests[0].json(), "subagent").is_some());
        assert!(
            wire_tool(&requests[1].json(), "subagent").is_none(),
            "global {global:?}, project {project:?}, primary {agent:?}"
        );
        runtime.shutdown().await;
        mock.shutdown().await;
    }
}

#[tokio::test]
async fn command_workers_and_reopened_children_cannot_become_new_delegation_roots() {
    let temp = TempDir::new().unwrap();
    configure_depth(temp.path(), "2", "2");
    let mock = server(temp.path(), "worker", &vec![answer("done"); 6]).await;
    let mut runtime = runtime(temp.path(), mock.base_url(), mock.base_url()).await;
    let reserved = [
        "session_control",
        "classify",
        "subagent",
        "Classify",
        "SESSION_CONTROL",
        "alias",
    ];
    for name in reserved {
        runtime.tools.push(std::sync::Arc::new(Reserved(name)));
    }
    let parent = runtime
        .repository
        .create_session(&NewSession::new(&runtime.workspace_key, "base").with_title("existing"))
        .unwrap();
    let mut worker = runtime
        .repository
        .create_session(
            &NewSession::new(&runtime.workspace_key, "base")
                .with_title("worker")
                .with_parent_id(parent.id),
        )
        .unwrap();
    for agent in ["general", "explore", "build", "coach"] {
        let runner = runtime
            .command_subtask_runner(&worker, agent, false)
            .unwrap();
        assert!(!runner.config().subagent_tool_enabled);
        runner.run_turn("inspect").await.unwrap();
    }
    for stale in [false, true] {
        if stale {
            worker.parent_id = None;
        }
        let runner = runtime.runner_for(&worker);
        assert!(!runner.config().subagent_tool_enabled);
        runner.run_turn("reopened").await.unwrap();
    }
    assert_eq!(mock.request_count(), 6);
    for request in mock.recorded_requests() {
        assert!(wire_tool(&request.json(), "read").is_some());
        for name in reserved {
            assert!(wire_tool(&request.json(), name).is_none(), "{name}");
        }
    }
    assert_eq!(runtime.repository.list_sessions().unwrap().len(), 2);
    runtime.shutdown().await;
    mock.shutdown().await;
}

#[tokio::test]
async fn saved_variant_does_not_override_general_or_nested_explore_defaults() {
    for saved in [Some(ReasoningEffort::High), None] {
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let paths =
            ConfigPaths::from_roots(root.join("cfg"), root.join("data"), root.join("project"));
        std::fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
        std::fs::write(
            &paths.global_config,
            "reasoning_effort = 'low'\n[experimental]\nsubagent_depth = 2\n",
        )
        .unwrap();
        let mock = server(
            root,
            "saved-variant",
            &[
                delegate("worker", json!({"agent":"general","prompt":"review"})),
                delegate("research", json!({"agent":"explore","prompt":"inspect"})),
                answer("research done"),
                answer("worker done"),
                answer("parent done"),
            ],
        )
        .await;
        // Both workers inherit the model, so their default effort must come
        // from configuration even when the parent saved an explicit Default.
        let model = "muse-ember-1.1";
        let runtime = runtime_with_model(root, mock.base_url(), mock.base_url(), model).await;
        let parent = runtime
            .repository
            .create_session(&NewSession::new(&runtime.workspace_key, model).with_title("Existing"))
            .unwrap();
        runtime
            .repository
            .set_session_effort(&parent, "build", model, saved)
            .unwrap();
        let runner = runtime.runner_for(&parent);
        assert_eq!(runner.config().reasoning_effort, saved);
        let outcome = runner.run_turn("investigate").await.unwrap();
        assert_eq!(outcome.final_text.as_deref(), Some("parent done"));
        let requests = mock.recorded_requests();
        assert_eq!(requests.len(), 5);
        for (index, request) in requests.iter().enumerate() {
            let body = request.json();
            assert_eq!(body["model"], model);
            let expected = match index {
                0 | 4 => saved.map(|_| json!("high")),
                _ => Some(json!("low")),
            };
            assert_eq!(
                body.get("reasoning_effort"),
                expected.as_ref(),
                "request {index}, saved {saved:?}"
            );
        }
        let rows = runtime.repository.list_sessions().unwrap();
        assert_eq!(rows.iter().filter(|row| row.parent_id.is_some()).count(), 2);
        runtime.shutdown().await;
        mock.shutdown().await;
    }
}

#[tokio::test]
async fn foreground_session_id_without_a_thread_can_resume_on_the_original_route_after_restart() {
    let temp = TempDir::new().unwrap();
    let child = server(
        temp.path(),
        "worker",
        &[answer("first observation"), answer("confirmed")],
    )
    .await;
    let parent = server(
        temp.path(),
        "parent",
        &[
            delegate(
                "inspect",
                json!({"include_session_ids":true,"model":"vendor/family","prompt":"inspect"}),
            ),
            answer("parent done"),
        ],
    )
    .await;
    let (owner, worker) = {
        let first = runtime(temp.path(), parent.base_url(), child.base_url()).await;
        run(&first).await;
        let sessions = first.repository.list_sessions().unwrap();
        assert_eq!(sessions.len(), 2);
        let worker = sessions.iter().find(|s| s.parent_id.is_some()).unwrap();
        let ids = (worker.parent_id.unwrap(), worker.id);
        let report = &parent.recorded_requests()[1].body;
        assert!(report.contains(&format!("sessionID={}", worker.id)));
        assert!(report.contains("first observation"));
        first.shutdown().await;
        ids
    };
    parent.shutdown().await;
    let next = server(
        temp.path(),
        "reopened",
        &[
            delegate(
                "continue",
                json!({"sessionID":worker,"prompt":"confirm observation"}),
            ),
            answer("done"),
        ],
    )
    .await;
    let second = runtime(temp.path(), next.base_url(), child.base_url()).await;
    let original = second.repository.get_session(owner).unwrap().unwrap();
    let outcome = second
        .runner_for(&original)
        .run_turn("finish")
        .await
        .unwrap();
    assert_eq!(outcome.final_text.as_deref(), Some("done"));
    let requests = child.recorded_requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].json()["model"], "vendor/family");
    assert!(requests[1].body.contains("first observation"));
    assert!(requests[1].body.contains("confirm observation"));
    assert_eq!(second.repository.list_sessions().unwrap().len(), 2);
    assert!(next.recorded_requests()[1].body.contains("confirmed"));
    second.shutdown().await;
    next.shutdown().await;
    child.shutdown().await;
}

#[tokio::test]
async fn worker_session_id_after_restart_keeps_model_and_discards_foreign_or_ambiguous_prompts() {
    let temp = TempDir::new().unwrap();
    let child = server(
        temp.path(),
        "worker",
        &[answer("first observation"), answer("second observation")],
    )
    .await;
    let parent = server(
        temp.path(),
        "parent",
        &[
            delegate(
                "first",
                json!({"thread":"audit","model":"vendor/family","prompt":"inspect"}),
            ),
            delegate(
                "identify",
                json!({"action":"list","include_session_ids":true}),
            ),
            answer("parent done"),
        ],
    )
    .await;
    let (owner, worker) = {
        let first = runtime(temp.path(), parent.base_url(), child.base_url()).await;
        run(&first).await;
        let sessions = first.repository.list_sessions().unwrap();
        assert_eq!(sessions.len(), 2);
        let worker = sessions.iter().find(|s| s.parent_id.is_some()).unwrap();
        let ids = (worker.parent_id.unwrap(), worker.id);
        assert!(parent.recorded_requests()[2]
            .body
            .contains(&format!("sessionID={}", worker.id)));
        first.shutdown().await;
        ids
    };
    parent.shutdown().await;
    let next=server(temp.path(),"reopened",&[
        delegate("foreign",json!({"sessionID":worker,"prompt":"foreign prompt"})),
        answer("parent done"),
        delegate("wrong",json!({"sessionID":worker,"prompt":"switch model","model":"muse-ember-1.1"})),
        delegate("again",json!({"sessionID":worker,"agent":"explore","prompt":"confirm observation","description":"More checks"})),
        answer("all done")
    ]).await;
    let second = runtime(temp.path(), next.base_url(), child.base_url()).await;
    run(&second).await;
    assert_eq!(child.request_count(), 1);
    let original = second.repository.get_session(owner).unwrap().unwrap();
    let outcome = second
        .runner_for(&original)
        .run_turn("finish")
        .await
        .unwrap();
    assert_eq!(outcome.final_text.as_deref(), Some("all done"));
    assert_eq!(second.repository.list_sessions().unwrap().len(), 3);
    let calls = child.recorded_requests();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].json()["model"], "vendor/family");
    assert!(calls[1].body.contains("first observation"));
    assert!(calls[1].body.contains("confirm observation"));
    assert!(!calls[1].body.contains("foreign prompt"));
    assert!(!calls[1].body.contains("switch model"));
    assert!(next.recorded_requests()[4]
        .body
        .contains("second observation"));
    second.shutdown().await;
    next.shutdown().await;
    child.shutdown().await;
}

#[tokio::test]
async fn provider_and_term_filters_use_the_actual_serving_route_before_pagination() {
    let temp = TempDir::new().unwrap();
    let turns = [
        delegate(
            "a",
            json!({"action":"models","query":"FAMILY  Other ven","provider":"oThEr"}),
        ),
        delegate(
            "b",
            json!({"action":"models","query":"local","provider":"main"}),
        ),
        delegate(
            "c",
            json!({"action":"models","query":"OtHer/LoCal","provider":"other"}),
        ),
        delegate(
            "d",
            json!({"action":"models","provider":"other","limit":1,"offset":2}),
        ),
        delegate(
            "e",
            json!({"action":"models","provider":"other","limit":1,"offset":3}),
        ),
        delegate("f", json!({"action":"models","provider":"missing"})),
        delegate("g", json!({"action":"models","provider":"venDor"})),
        delegate("h", json!({"action":"models","query":"ember offline"})),
        answer("parent done"),
    ];
    let parent = server(temp.path(), "parent", &turns).await;
    let child = server(temp.path(), "child", &[answer("unexpected")]).await;
    let runtime = runtime(temp.path(), parent.base_url(), child.base_url()).await;
    run(&runtime).await;
    assert_eq!(child.request_count(), 0);
    assert_eq!(runtime.repository.list_sessions().unwrap().len(), 1);
    let messages = parent.recorded_requests().last().unwrap().json()["messages"].clone();
    let results: Vec<_> = messages
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| m["content"].as_str().unwrap())
        .collect();
    assert_eq!(results.len(), 8);
    assert!(results[0].starts_with("other/vendor/family ·"));
    assert_eq!(results[0].lines().count(), 1);
    assert!(results[1].starts_with("main/other/local ·"));
    assert_eq!(results[1].lines().count(), 1);
    assert!(results[2].starts_with("local · served by other ·"));
    assert_eq!(results[2].lines().count(), 1);
    assert!(results[3].starts_with("other/vendor/family ·"));
    assert!(results[3].contains("offset=3"));
    assert!(!results[3].contains("muse-ember"));
    assert_eq!(results[4], results[2]);
    assert!(results[5..]
        .iter()
        .all(|text| text.contains("No configured child models")));
    for result in results {
        for forbidden in ["test-only-", "127.0.0.1", "offline", "_KEY"] {
            assert!(!result.contains(forbidden));
        }
    }
    runtime.shutdown().await;
    parent.shutdown().await;
    child.shutdown().await;
}

#[tokio::test]
async fn a_provider_filter_can_never_select_launch_or_redirect_a_worker() {
    let temp = TempDir::new().unwrap();
    let mut turns = vec![
        delegate("run", json!({"prompt":"please inspect","provider":"other"})),
        delegate("list", json!({"action":"list","provider":"other"})),
    ];
    for (i, id) in [
        "",
        "other/local",
        "other\n",
        " other ",
        "http://other",
        "other#high",
    ]
    .iter()
    .enumerate()
    {
        turns.push(delegate(
            &format!("bad-{i}"),
            json!({"action":"models","provider":id}),
        ));
    }
    turns.push(answer("parent done"));
    let parent = server(temp.path(), "parent", &turns).await;
    let child = server(temp.path(), "child", &[answer("unexpected")]).await;
    let runtime = runtime(temp.path(), parent.base_url(), child.base_url()).await;
    run(&runtime).await;
    assert_eq!(child.request_count(), 0);
    assert_eq!(runtime.repository.list_sessions().unwrap().len(), 1);
    let messages = parent.recorded_requests().last().unwrap().json()["messages"].clone();
    let results: Vec<_> = messages
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| m["content"].as_str().unwrap())
        .collect();
    assert_eq!(results.len(), turns.len() - 1);
    assert!(results[..2]
        .iter()
        .all(|s| s.contains("only with action=models")));
    assert!(results[2..]
        .iter()
        .all(|s| s.contains("exact serving provider ID")));
    assert!(results.iter().all(|s| !s.contains("muse-ember")));
    runtime.shutdown().await;
    parent.shutdown().await;
    child.shutdown().await;
}

#[tokio::test]
async fn primary_model_lookup_paginates_usable_routes_without_spawning_or_disclosing_credentials() {
    let temp = TempDir::new().unwrap();
    let parent = server(
        temp.path(),
        "main.jsonl",
        &[
            call("a", "models", json!({"limit":2})),
            call(
                "b",
                "models",
                json!({"provider":"oTHER","query":"lOcAL oThEr"}),
            ),
            call(
                "c",
                "models",
                json!({"provider":"other","offset":1,"limit":1}),
            ),
            call("d", "models", json!({"type":"decision"})),
            call("e", "models", json!({"provider":"missing"})),
            answer("parent done"),
        ],
    )
    .await;
    let other = server(temp.path(), "other.jsonl", &[answer("not called")]).await;
    let runtime = runtime(temp.path(), parent.base_url(), other.base_url()).await;
    run(&runtime).await;
    assert_eq!(other.request_count(), 0);
    assert_eq!(runtime.repository.list_sessions().unwrap().len(), 1);
    let requests = parent.recorded_requests();
    assert_eq!(requests.len(), 6);
    let last = requests.last().unwrap().json();
    let function = wire_tool(&last, "models").unwrap();
    assert_eq!(
        function["parameters"]["properties"]["limit"]["maximum"],
        100
    );
    let pages = last["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| {
            let body = m["content"].as_str().unwrap();
            for hidden in [
                "test-only-main",
                "test-only-other",
                "TRUONGCODE_T162",
                "offline",
                "http://",
                "api_key",
            ] {
                assert!(!body.contains(hidden), "{hidden}");
            }
            serde_json::from_str::<Value>(body).unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(pages.len(), 5);
    assert_eq!(pages[0]["total"], 6);
    assert_eq!(pages[0]["next"], 2);
    assert_eq!(pages[0]["providers"][0]["id"], "main");
    let first = &pages[0]["providers"][0]["models"][0];
    assert_eq!(first["id"], "main/base");
    assert_eq!(first["cost"], json!({"input":1.25,"output":5.5}));
    // "other/local" is a literal ID at the main provider. Only "local"
    // actually selects the requested model on the other provider.
    assert_eq!(pages[1]["total"], 1);
    assert_eq!(pages[1]["providers"][0]["id"], "other");
    assert_eq!(pages[1]["providers"][0]["models"][0]["id"], "local");
    assert_eq!(
        pages[2]["providers"][0]["models"][0]["id"],
        "other/vendor/family"
    );
    assert_eq!(pages[2]["next"], 2);
    for empty in &pages[3..] {
        assert_eq!(*empty, json!({"providers":[],"total":0,"next":null}));
    }
    runtime.shutdown().await;
}

#[tokio::test]
async fn model_lookup_obeys_primary_tool_lists_and_models_denials() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("project");
    let agents = workspace.join(".opencode/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("reader.md"),
        "---\nmode: primary\ntools: read\n---\nRead",
    )
    .unwrap();
    std::fs::write(
        agents.join("locked.md"),
        "---\nmode: primary\ntools: models\npermission:\n  subagent: deny\n---\nInspect",
    )
    .unwrap();
    let parent = server(
        temp.path(),
        "main.jsonl",
        &[
            call("a", "models", json!({"query":"family"})),
            answer("parent done"),
        ],
    )
    .await;
    let other = server(temp.path(), "other.jsonl", &[answer("not called")]).await;
    let runtime = runtime(temp.path(), parent.base_url(), other.base_url()).await;
    let session = runtime
        .repository
        .create_session(&NewSession::new(&runtime.workspace_key, "base").with_title("test"))
        .unwrap();
    let reader = runtime.runner_for_agent(&session, Some("reader"));
    assert!(reader.config().tools.iter().all(|t| t.name() != "models"));
    let locked = runtime.runner_for_agent(&session, Some("locked"));
    assert_eq!(
        locked
            .config()
            .tools
            .iter()
            .map(|t| t.name())
            .collect::<Vec<_>>(),
        ["models"]
    );
    locked.run_turn("inspect").await.unwrap();
    let requests = parent.recorded_requests();
    let body = requests.last().unwrap().json();
    let response = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "tool")
        .unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(response.to_lowercase().contains("denied"));
    assert!(!response.contains("vendor/family"));
    assert_eq!(other.request_count(), 0);
    runtime.shutdown().await;
}

#[tokio::test]
async fn model_directory_rechecks_keys_and_stays_out_of_delegated_requests() {
    let temp = TempDir::new().unwrap();
    let parent = server(
        temp.path(),
        "main.jsonl",
        &[
            call("a", "models", json!({"query":"main"})),
            delegate(
                "inspect",
                json!({"model":"vendor/family","prompt":"inspect"}),
            ),
            answer("parent done"),
        ],
    )
    .await;
    let other = server(temp.path(), "other.jsonl", &[answer("done")]).await;
    let runtime = runtime(temp.path(), parent.base_url(), other.base_url()).await;
    let session = runtime
        .repository
        .create_session(&NewSession::new(&runtime.workspace_key, "base").with_title("test"))
        .unwrap();
    let runner = runtime.runner_for(&session);
    assert!(runtime.loaded.auth_store().remove_api_key("main").unwrap());
    let result = runner.run_turn("inspect").await.unwrap();
    assert_eq!(result.final_text.as_deref(), Some("parent done"));
    let requests = parent.recorded_requests();
    let body = requests.last().unwrap().json();
    let response = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "tool")
        .unwrap()["content"]
        .as_str()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(response).unwrap(),
        json!({"total":0,"next":null,"providers":[]})
    );
    assert_eq!(other.request_count(), 1);
    assert!(wire_tool(&other.recorded_requests()[0].json(), "models").is_none());
    runtime.shutdown().await;
}

#[tokio::test]
async fn inherited_worker_does_not_replay_after_a_model_change_and_remains_resumable_on_the_original_route(
) {
    let temp = TempDir::new().unwrap();
    let endpoint = server(
        temp.path(),
        "same-host",
        &[
            delegate("first", json!({"thread":"inspect","prompt":"first task"})),
            answer("prior child answer"),
            answer("parent done"),
            delegate(
                "wrong",
                json!({"thread":"inspect","resume":true,"prompt":"wrong route"}),
            ),
            answer("refused"),
            delegate(
                "correct",
                json!({"thread":"inspect","resume":true,"prompt":"right route"}),
            ),
            answer("next child answer"),
            answer("finished"),
        ],
    )
    .await;
    let mut host = runtime(temp.path(), endpoint.base_url(), endpoint.base_url()).await;
    run(&host).await;
    let parent = host
        .repository
        .list_sessions()
        .unwrap()
        .into_iter()
        .find(|s| s.parent_id.is_none())
        .unwrap();
    assert_eq!(host.explore_model.id, "base");
    host.explore_model = host.loaded.catalog.model("spare").unwrap().clone();
    let denied = host
        .runner_for(&parent)
        .run_turn("try newer settings")
        .await
        .unwrap();
    assert_eq!(denied.final_text.as_deref(), Some("refused"));
    assert_eq!(endpoint.request_count(), 5);
    assert!(endpoint.recorded_requests()[4]
        .body
        .contains("Child thread unavailable"));
    assert!(endpoint
        .recorded_requests()
        .iter()
        .all(|r| r.json()["model"] != "spare"));
    host.explore_model = host.loaded.catalog.model("base").unwrap().clone();
    let resumed = host
        .runner_for(&parent)
        .run_turn("original settings")
        .await
        .unwrap();
    assert_eq!(resumed.final_text.as_deref(), Some("finished"));
    let calls = endpoint.recorded_requests();
    assert_eq!(calls.len(), 8);
    assert!(calls[6].body.contains("prior child answer"));
    assert!(calls[6].body.contains("right route"));
    assert!(!calls[6].body.contains("wrong route"));
    assert_eq!(host.repository.list_sessions().unwrap().len(), 2);
    host.shutdown().await;
    endpoint.shutdown().await;
}

#[tokio::test]
async fn same_catalog_names_on_a_changed_provider_endpoint_do_not_receive_worker_history() {
    let temp = TempDir::new().unwrap();
    let original = server(
        temp.path(),
        "original",
        &[answer("worker private context"), answer("still here")],
    )
    .await;
    let changed = server(temp.path(), "changed", &[answer("must never be used")]).await;
    let parent = server(
        temp.path(),
        "coordinator",
        &[
            delegate(
                "first",
                json!({"thread":"audit","model":"vendor/family","prompt":"inspect"}),
            ),
            answer("parent done"),
        ],
    )
    .await;
    let host = runtime(temp.path(), parent.base_url(), original.base_url()).await;
    run(&host).await;
    let sessions = host.repository.list_sessions().unwrap();
    let child = sessions.iter().find(|s| s.parent_id.is_some()).unwrap();
    let owner = child.parent_id.unwrap();
    host.shutdown().await;
    parent.shutdown().await;
    let follow = server(
        temp.path(),
        "follow-up",
        &[
            delegate(
                "wrong",
                json!({"sessionID":child.id,"prompt":"wrong endpoint"}),
            ),
            answer("refused"),
            delegate(
                "right",
                json!({"sessionID":child.id,"prompt":"right endpoint"}),
            ),
            answer("finished"),
        ],
    )
    .await;
    for (url, expected) in [
        (changed.base_url(), "refused"),
        (original.base_url(), "finished"),
    ] {
        let current = runtime(temp.path(), follow.base_url(), url).await;
        let session = current.repository.get_session(owner).unwrap().unwrap();
        let outcome = current
            .runner_for(&session)
            .run_turn("carry on")
            .await
            .unwrap();
        assert_eq!(outcome.final_text.as_deref(), Some(expected));
        assert_eq!(current.repository.list_sessions().unwrap().len(), 2);
        current.shutdown().await;
    }
    assert_eq!(changed.request_count(), 0);
    assert_eq!(original.request_count(), 2);
    let calls = original.recorded_requests();
    assert!(calls[1].body.contains("worker private context"));
    assert!(!calls[1].body.contains("wrong endpoint"));
    assert!(calls[1].body.contains("right endpoint"));
    follow.shutdown().await;
    changed.shutdown().await;
    original.shutdown().await;
}

async fn review_turn(
    runtime: &Runtime,
    owner: uuid::Uuid,
    decision: opencode_core::PermissionDecision,
    during: impl Fn(&opencode_core::PermissionRequest),
) -> (String, usize) {
    use opencode_core::{AgentEvent, PermissionDecision};
    let mut events = runtime.events.subscribe();
    let session = runtime.repository.get_session(owner).unwrap().unwrap();
    let runner = runtime.runner_for(&session);
    let mut task =
        tokio::spawn(async move { runner.run_turn("next worker request").await.unwrap() });
    let mut reviews = 0;
    tokio::time::timeout(std::time::Duration::from_secs(20),async {
        loop {
            tokio::select!{
                reply=&mut task=>break (reply.unwrap().final_text.unwrap(),reviews),
                event=events.recv()=>{
                    let AgentEvent::PermissionRequested{request}=event.unwrap() else {continue;};
                    let answer=if request.target.starts_with("session://worker_route/"){
                        assert_eq!(request.session_id,owner);
                        assert!(!runtime.permission_engine.respond(request.id,PermissionDecision::AllowAlways).await);
                        reviews+=1;
                        during(&request);
                        decision
                    }else{PermissionDecision::Allow};
                    assert!(runtime.permission_engine.respond(request.id,answer).await);
                }
            }
        }
    }).await.unwrap()
}

#[tokio::test]
async fn reviewed_worker_reassignment_binds_prior_history_mode_provider_and_next_followup() {
    use opencode_core::{AgentMode, PermissionDecision};
    let temp = TempDir::new().unwrap();
    let worker = server(
        temp.path(),
        "former-worker",
        &[answer("first worker answer")],
    )
    .await;
    let first = server(
        temp.path(),
        "first",
        &[
            delegate(
                "new",
                json!({"thread":"audit","model":"vendor/family","prompt":"Read the log"}),
            ),
            answer("parent done"),
        ],
    )
    .await;
    let initial = runtime(temp.path(), first.base_url(), worker.base_url()).await;
    run(&initial).await;
    let rows = initial.repository.list_sessions().unwrap();
    let child = rows.iter().find(|s| s.parent_id.is_some()).unwrap();
    let owner = child.parent_id.unwrap();
    let id = child.id;
    assert_eq!(child.mode, AgentMode::Explore);
    initial.shutdown().await;
    first.shutdown().await;
    let change = |call: &str, prompt: &str| {
        delegate(
            call,
            json!({
                "sessionID":id,"prompt":prompt,"model":"main/spare","agent":"general"
            }),
        )
    };
    let parent = server(
        temp.path(),
        "reassign",
        &[
            change("denied", "Do not run"),
            answer("declined"),
            change("stale", "Do not change the worker"),
            answer("invalidated"),
            change("approved", "Continue and repair"),
            answer("new worker answer"),
            answer("done"),
            delegate("again", json!({"sessionID":id,"prompt":"Now verify"})),
            answer("verified worker response"),
            answer("resumed"),
        ],
    )
    .await;
    let host = runtime_with_mode(
        temp.path(),
        parent.base_url(),
        worker.base_url(),
        "base",
        PermissionMode::Interactive,
    )
    .await;
    let check = |request: &opencode_core::PermissionRequest| {
        assert_eq!(request.target, format!("session://worker_route/{id}"));
        let description = request.description.as_deref().unwrap();
        for required in [
            "Destination http://127.0.0.1:",
            "worker audit",
            "Previous agent explore",
            "model vendor/family",
            "New agent general",
            "provider main",
            "model spare",
            "Build · can change files",
            "tool results",
        ] {
            assert!(description.contains(required), "{description}");
        }
        assert!(!description.contains("test-only-"));
        assert!(!description.contains("first worker answer"));
    };
    let result = review_turn(&host, owner, PermissionDecision::Deny, |request| {
        check(request);
        assert!(request
            .description
            .as_deref()
            .unwrap()
            .contains("Do not run"));
    })
    .await;
    assert_eq!(result, ("declined".into(), 1));
    assert_eq!(
        host.repository.get_session(id).unwrap().unwrap().model_id,
        "vendor/family"
    );
    let result = review_turn(&host, owner, PermissionDecision::Allow, |request| {
        check(request);
        host.repository
            .update_session_title(id, "Renamed during review")
            .unwrap();
    })
    .await;
    assert_eq!(result, ("invalidated".into(), 1));
    assert_eq!(
        host.repository.get_session(id).unwrap().unwrap().mode,
        AgentMode::Explore
    );
    let result = review_turn(&host, owner, PermissionDecision::Allow, |request| {
        check(request);
        assert!(request
            .description
            .as_deref()
            .unwrap()
            .contains("Continue and repair"));
    })
    .await;
    assert_eq!(result, ("done".into(), 1));
    let updated = host.repository.get_session(id).unwrap().unwrap();
    assert_eq!(updated.mode, AgentMode::Build);
    assert_eq!(updated.model_id, "spare");
    assert_eq!(updated.parent_id, Some(owner));
    assert_eq!(updated.title, "Renamed during review");
    assert_eq!(
        review_turn(&host, owner, PermissionDecision::Deny, |_| panic!(
            "same route"
        ))
        .await,
        ("resumed".into(), 0)
    );
    let sent = parent.recorded_requests();
    assert_eq!(sent.len(), 10);
    for i in [5, 8] {
        assert_eq!(sent[i].json()["model"], "spare");
        assert!(sent[i].body.contains("first worker answer"));
        assert!(sent[i].body.contains("Continue and repair"));
        assert!(wire_tool(&sent[i].json(), "edit").is_some());
        assert!(!sent[i].body.contains("Do not run"));
        assert!(!sent[i].body.contains("Do not change the worker"));
    }
    assert!(sent[8].body.contains("new worker answer"));
    assert!(sent[8].body.contains("Now verify"));
    assert_eq!(worker.request_count(), 1);
    assert_eq!(host.repository.list_sessions().unwrap().len(), 2);
    host.shutdown().await;
    worker.shutdown().await;
    parent.shutdown().await;
}

#[tokio::test]
async fn worker_route_review_never_approves_secret_prompts_and_can_resume_in_the_background() {
    use opencode_core::PermissionDecision;
    let temp = TempDir::new().unwrap();
    let child = server(
        temp.path(),
        "isolated-worker",
        &[answer("reviewed background result")],
    )
    .await;
    let main = server(
        temp.path(),
        "prior",
        &[
            delegate("first", json!({"thread":"notes","prompt":"summarize"})),
            answer("previous answer"),
            answer("parent done"),
        ],
    )
    .await;
    let previous = runtime(temp.path(), main.base_url(), child.base_url()).await;
    run(&previous).await;
    let sessions = previous.repository.list_sessions().unwrap();
    let origin = sessions.iter().find(|s| s.parent_id.is_some()).unwrap();
    let owner = origin.parent_id.unwrap();
    previous.shutdown().await;
    main.shutdown().await;
    let background = |call: &str, prompt: &str| {
        delegate(
            call,
            json!({
                "sessionID":origin.id, "prompt":prompt,"model":"vendor/family","background":true
            }),
        )
    };
    let follow = server(
        temp.path(),
        "caller",
        &[
            background("bad", "read test-only-other"),
            answer("rejected"),
            background("ok", "Check once"),
            delegate("collect", json!({"action":"wait","thread":"notes"})),
            answer("collected"),
        ],
    )
    .await;
    let host = runtime_with_mode(
        temp.path(),
        follow.base_url(),
        child.base_url(),
        "base",
        PermissionMode::Interactive,
    )
    .await;
    assert_eq!(
        review_turn(&host, owner, PermissionDecision::Allow, |_| panic!(
            "secret preview"
        ))
        .await,
        ("rejected".into(), 0)
    );
    assert_eq!(child.request_count(), 0);
    assert_eq!(
        host.repository
            .get_session(origin.id)
            .unwrap()
            .unwrap()
            .model_id,
        "base"
    );
    let result = review_turn(&host, owner, PermissionDecision::Allow, |request| {
        let text = request.description.as_deref().unwrap();
        for piece in [
            "in the background",
            "Explore · read only",
            "New agent explore",
            "model vendor/family",
            "Check once",
        ] {
            assert!(text.contains(piece), "{text}");
        }
        assert!(!text.contains("test-only-other"));
    })
    .await;
    assert_eq!(result, ("collected".into(), 1));
    assert_eq!(child.request_count(), 1);
    let sent = child.recorded_requests();
    assert!(sent[0].body.contains("previous answer"));
    assert!(sent[0].body.contains("Check once"));
    assert!(!sent[0].body.contains("test-only-other"));
    assert!(wire_tool(&sent[0].json(), "edit").is_none());
    assert!(follow
        .recorded_requests()
        .last()
        .unwrap()
        .body
        .contains("reviewed background result"));
    host.shutdown().await;
    child.shutdown().await;
    follow.shutdown().await;
}

#[tokio::test]
async fn models_tool_browses_current_family_and_finds_an_older_version_without_billing() {
    use opencode_core::{model::ModelRelease, ToolContext, ToolError};
    let temp = TempDir::new().unwrap();
    let parent = server(
        temp.path(),
        "main.jsonl",
        &[
            call("one", "models", json!({"provider":"main"})),
            call("two", "models", json!({"provider":"main","all":true})),
            call("three", "models", json!({"query":"compact legacy"})),
            answer("parent done"),
        ],
    )
    .await;
    let other = server(temp.path(), "other.jsonl", &[answer("not called")]).await;
    let mut runtime = runtime(temp.path(), parent.base_url(), other.base_url()).await;
    for model in &mut runtime.loaded.catalog.models {
        let (name, day) = match model.id.as_str() {
            "base" => ("Compact Legacy", "2025-01-20"),
            "spare" => ("Compact Current", "2025-03-01"),
            _ => continue,
        };
        model.release = Some(ModelRelease {
            name: name.into(),
            released: day.into(),
            family: Some("small".into()),
        });
    }
    let session = runtime
        .repository
        .create_session(&NewSession::new(&runtime.workspace_key, "base").with_title("Lookup"))
        .unwrap();
    let runner = runtime.runner_for(&session);
    let config = runner.config();
    let lookup = config.tools.iter().find(|t| t.name() == "models").unwrap();
    let ctx = ToolContext {
        session_id: session.id,
        message_id: uuid::Uuid::new_v4(),
        call_id: "cancel".into(),
        workspace_root: runtime.workspace_root.clone(),
        working_dir: runtime.workspace_root.clone(),
        agent_mode: runtime.mode,
        cancel: Default::default(),
        file_tracker: config.file_tracker.clone(),
        snapshots: config.snapshots.clone(),
        lsp_client: None,
        permission_requester: config.permission_requester.clone(),
        events: config.events.clone(),
    };
    ctx.cancel.cancel();
    assert!(matches!(
        lookup.execute(json!({}), &ctx).await,
        Err(ToolError::Cancelled)
    ));
    assert_eq!(parent.request_count(), 0);
    let answer = runner.run_turn("Find models").await.unwrap();
    assert_eq!(answer.final_text.as_deref(), Some("parent done"));
    assert_eq!(parent.request_count(), 4);
    assert_eq!(other.request_count(), 0);
    let body = parent.recorded_requests().last().unwrap().json();
    let pages: Vec<Value> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| serde_json::from_str(m["content"].as_str().unwrap()).unwrap())
        .collect();
    assert_eq!(pages.len(), 3);
    assert_eq!(pages[0]["total"], 2);
    assert_eq!(
        pages[0]["providers"][0]["models"][0]["name"],
        "Compact Current"
    );
    assert_eq!(pages[1]["total"], 3);
    assert_eq!(pages[2]["total"], 1);
    assert_eq!(pages[2]["providers"][0]["models"][0]["id"], "main/base");
    assert!(!serde_json::to_string(&pages).unwrap().contains("test-only"));
    runtime.shutdown().await;
}
