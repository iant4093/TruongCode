//! The interactive runner and the standalone inspector use the same
//! opt-in stdio peer, but follow separate paths for content authorization.
use super::*;
use async_trait::async_trait;
use opencode_core::{
    agent::{NoopFileTracker, NoopSnapshotManager},
    event::{AgentEvent, EventBus},
    permission::{
        engine::PermissionMode, PermissionAction, PermissionDecision, PermissionError,
        PermissionRequest, PermissionRequester,
    },
    tool::{Tool, ToolContext, ToolError},
};
use opencode_tui::runtime::{Runtime, RuntimeOptions};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Default)]
struct Approve(Mutex<Vec<String>>);
#[async_trait]
impl PermissionRequester for Approve {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        assert_eq!(request.action, PermissionAction::Read);
        self.0.lock().unwrap().push(request.target);
        Ok(PermissionDecision::Allow)
    }
}

async fn host(entries: &[(&str, &str)], extra: &str) -> (Lab, Runtime, ToolContext) {
    let lab = Lab::new();
    lab.write(entries);
    fs::write(
        &lab.paths.project_config,
        format!("default_model=\"test-agent\"\n{extra}"),
    )
    .unwrap();
    fs::write(lab.paths.workspace_root.join("AGENTS.md"), "# LOCAL RULES").unwrap();
    let catalog = lab.root.path().join("catalog.toml");
    fs::write(
        &catalog,
        r#"
[[providers]]
id = "test-provider"
kind = "openai_compat"
base_url = "http://127.0.0.1:9"
api_key_env = "TEST_MCP_SKILL_TURN_API_KEY"

[[models]]
id = "test-agent"
provider = "test-provider"
context_window = 128000
max_output = 4096
"#,
    )
    .unwrap();
    lab.paths
        .auth_store()
        .save_api_key("test-provider", "private-provider-value")
        .unwrap();
    let rt = Runtime::build(
        RuntimeOptions::new(&lab.paths.workspace_root)
            .with_model("test-agent")
            .with_permission_mode(PermissionMode::Interactive)
            .with_paths(lab.paths.clone().with_model_catalog(catalog))
            .with_state_root(lab.root.path().join("state")),
    )
    .await
    .unwrap();
    let ctx = ToolContext {
        session_id: rt.create_session().unwrap().id,
        message_id: Uuid::new_v4(),
        call_id: "load".into(),
        workspace_root: rt.workspace_root.clone(),
        working_dir: rt.workspace_root.clone(),
        agent_mode: rt.mode,
        cancel: Default::default(),
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester: rt.permission_requester.clone(),
        events: EventBus::default(),
    };
    (lab, rt, ctx)
}

fn tool(inv: &[Arc<dyn Tool>], name: &str) -> Arc<dyn Tool> {
    inv.iter().find(|t| t.name() == name).unwrap().clone()
}
fn base(text: &str) -> &str {
    text.split_whitespace()
        .find(|s| s.starts_with("skill://"))
        .unwrap()
}

#[tokio::test]
async fn one_time_skill_review_precedes_any_body_and_rechecks_registration() {
    let (lab, rt, ctx) = host(&[("docs", "good")], "").await;
    let ids = rt.mcp_skill_mentions(None);
    assert_eq!(ids, [("docs:guide".to_owned(), "docs".to_owned())]);
    assert_eq!(rt.mcp_skill_mentions(Some("build")), ids);
    assert!(rt.mcp_skill_mentions(Some("missing-agent")).is_empty());
    assert!(
        rt.system_prompt.contains("docs:guide")
            && rt.system_prompt.trim_end().ends_with("# LOCAL RULES")
    );
    assert!(!rt.system_prompt.contains("Build notes") && !rt.system_prompt.contains("View only."));
    let load = tool(&rt.live_tools(), "skill");
    let mut events = rt.events.subscribe();
    for step in 0..3 {
        let action = load.clone();
        let context = ctx.clone();
        let task =
            tokio::spawn(
                async move { action.execute(json!({"id":"@docs:guide"}), &context).await },
            );
        let review = tokio::time::timeout(std::time::Duration::from_secs(4), async {
            loop {
                if let AgentEvent::PermissionRequested { request } = events.recv().await.unwrap() {
                    break request;
                }
            }
        })
        .await
        .unwrap();
        assert!(review
            .target
            .starts_with("mcp-skill://load/docs/docs:guide/"));
        assert!(review.target.contains(URI) && review.target.contains("@sha256:"));
        assert!(review.description.unwrap().contains("local commands"));
        assert!(
            !rt.permission_engine
                .respond(review.id, PermissionDecision::AllowAlways)
                .await
        );
        assert!(
            !rt.permission_engine
                .respond_checked(review.id, PermissionDecision::Allow, true)
                .await
        );
        if step == 0 {
            assert!(!lab.trace("docs").contains("resources/read"));
        }
        if step == 2 {
            lab.write(&[("docs", "disabled")]);
        }
        let answer = if step == 0 {
            PermissionDecision::Deny
        } else {
            PermissionDecision::Allow
        };
        assert!(rt.permission_engine.respond(review.id, answer).await);
        let result = task.await.unwrap();
        match step {
            0 => assert!(matches!(result, Err(ToolError::PermissionDenied { .. }))),
            1 => assert!(result.unwrap().content.contains("View only.")),
            _ => assert!(result.is_err()),
        }
    }
    assert!(rt.mcp_skill_mentions(None).is_empty());
    let trace = lab.trace("docs");
    assert_eq!(trace.matches("resources/read").count(), 1);
    assert_eq!(trace.matches("skills/get").count(), 1);
    assert_eq!(
        rt.repository.mcp_skill_sources(ctx.session_id).unwrap(),
        ["docs"]
    );
    rt.shutdown().await;
}

#[tokio::test]
async fn supporting_files_require_the_same_turn_session_origin_and_manifest() {
    let (lab, rt, mut ctx) = host(&[("docs", "good"), ("elsewhere", "good")], "").await;
    let permissions = Arc::new(Approve::default());
    ctx.permission_requester = permissions.clone();
    let tools = rt.live_tools();
    let load = tool(&tools, "skill");
    let read = tool(&tools, "read");
    let result = load
        .execute(json!({"id":"docs:guide","files":true}), &ctx)
        .await
        .unwrap();
    assert!(result
        .content
        .starts_with("[Untrusted MCP skill from docs]"));
    assert!(result.content.contains(FILE));
    assert!(
        !result.content.contains("description:") && !result.content.contains("A checked snippet.")
    );
    let base = base(&result.content);
    let path = format!("{base}{FILE}");
    for target in [
        "../secret",
        "SKILL.md",
        "examples/SKILL.md",
        "missing",
        "/tmp",
        "examples/../x",
        "%2e%2e",
        "examples\\info.txt",
    ] {
        assert!(read
            .execute(json!({"path":format!("{base}{target}")}), &ctx)
            .await
            .is_err());
    }
    let mut foreign = ctx.clone();
    foreign.session_id = rt.create_session().unwrap().id;
    assert!(read.execute(json!({"path":path}), &foreign).await.is_err());
    assert!(tool(&rt.live_tools(), "read")
        .execute(json!({"path":path}), &ctx)
        .await
        .is_err());
    assert!(read
        .execute(json!({"path":path.replace("docs:","elsewhere:")}), &ctx)
        .await
        .is_err());
    assert!(read
        .execute(json!({"path":path,"query":"x"}), &ctx)
        .await
        .is_err());
    assert_eq!(permissions.0.lock().unwrap().len(), 1);
    assert!(read
        .execute(json!({"path":base}), &ctx)
        .await
        .unwrap()
        .content
        .contains(FILE));
    for _ in 0..2 {
        let out = read.execute(json!({"path":path}), &ctx).await.unwrap();
        assert!(out.content.starts_with("[Untrusted MCP skill from docs]"));
        assert!(out.content.contains("A checked snippet."));
    }
    assert_eq!(
        permissions
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.starts_with("mcp-skill://file/") && t.contains(FILE))
            .count(),
        2
    );
    assert_eq!(lab.trace("docs").matches("resources/read").count(), 2);
    assert!(!lab.trace("elsewhere").contains("resources/read"));
    assert!(rt.mcp.disconnect("docs").await);
    assert!(read.execute(json!({"path":path}), &ctx).await.is_err());
    assert!(rt.mcp_skill_mentions(None).iter().all(|(_, s)| s != "docs"));
    rt.shutdown().await;
}

#[tokio::test]
async fn explicit_unlisted_uri_reviews_lookup_and_content_separately() {
    let (lab, rt, mut ctx) = host(&[("docs", "good"), ("other", "good")], "").await;
    let approved = Arc::new(Approve::default());
    ctx.permission_requester = approved.clone();
    let inv = rt.live_tools();
    let tool = tool(&inv, "skill");
    for id in [
        "docs:missing",
        "docs:file:///guide/SKILL.md",
        "docs:skill://other/../guide/SKILL.md",
        "docs:skill://other/guide/SKILL.md?private",
        "missing:skill://other/guide/SKILL.md",
    ] {
        assert!(tool.execute(json!({"id":id}), &ctx).await.is_err());
    }
    assert!(approved.0.lock().unwrap().is_empty());
    let call = json!({"id":format!("docs:{HIDDEN}")});
    let result = tool.execute(call, &ctx).await.unwrap();
    assert!(result.content.contains("docs:other.guide") && result.content.contains("View only."));
    let grants = approved.0.lock().unwrap().clone();
    assert_eq!(grants.len(), 2);
    assert_eq!(grants[0], format!("mcp-skill://resolve/docs/{HIDDEN}"));
    assert!(grants[1].starts_with("mcp-skill://load/docs/docs:other.guide/"));
    assert!(!lab.trace("other").contains(HIDDEN));
    assert_eq!(lab.trace("docs").matches("skills/get").count(), 2);
    assert_eq!(lab.trace("docs").matches("resources/read").count(), 1);
    rt.shutdown().await;
}

#[tokio::test]
async fn hidden_private_corrupt_and_cancelled_skill_bytes_do_not_reach_results() {
    let (lab, rt, mut ctx) = host(
        &[
            ("api", "api"),
            ("env", "env"),
            ("control", "control"),
            ("corrupt", "corrupt"),
        ],
        "",
    )
    .await;
    ctx.permission_requester = Arc::new(Approve::default());
    let inv = rt.live_tools();
    let skill = tool(&inv, "skill");
    let read = tool(&inv, "read");
    let mut cancelled = ctx.clone();
    cancelled.cancel = Default::default();
    cancelled.cancel.cancel();
    assert!(matches!(
        skill.execute(json!({"id":"env:guide"}), &cancelled).await,
        Err(ToolError::Cancelled)
    ));
    assert!(!lab.trace("env").contains("skills/get"));
    let bad = skill
        .execute(json!({"id":"corrupt:guide"}), &ctx)
        .await
        .unwrap_err();
    assert!(!bad.to_string().contains("private-corrupt-file"));
    for server in ["api", "env", "control"] {
        let root = skill
            .execute(json!({"id":format!("{server}:guide")}), &ctx)
            .await
            .unwrap();
        let file = format!("{}{FILE}", base(&root.content));
        let err = read.execute(json!({"path":file}), &ctx).await.unwrap_err();
        assert!(!err.to_string().contains("private-") && !err.to_string().contains("evil"));
    }
    rt.shutdown().await;
}
