use super::*;
use opencode_core::{
    normalize_path, Message, MessagePart, PermissionAction, PermissionDecision, PermissionError,
    PermissionRequest, PermissionRequester, Role, ToolError,
};
use opencode_storage::repository::NewSession;
use opencode_tools::file_tracker::InMemoryFileTracker;
use std::sync::Mutex;

#[derive(Default)]
struct Decisions {
    edits: Mutex<Vec<String>>,
    deny: Option<PermissionAction>,
}

#[async_trait::async_trait]
impl PermissionRequester for Decisions {
    fn is_explicitly_denied(&self, action: PermissionAction, _: &str) -> bool {
        Some(action) == self.deny
    }
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        if request.action == PermissionAction::Edit {
            self.edits.lock().unwrap().push(request.target.clone());
        }
        Ok(
            if self.is_explicitly_denied(request.action, &request.target) {
                PermissionDecision::Deny
            } else {
                PermissionDecision::Allow
            },
        )
    }
}

async fn read(
    env: &TuiEnv,
    runtime: &Runtime,
    args: Value,
    truncated: bool,
) -> (ToolContext, Arc<Decisions>, Uuid) {
    let db = &runtime.repository;
    let session = db
        .create_session(&NewSession::new(normalize_path(&env.workspace), TEST_MODEL))
        .unwrap()
        .id;
    let mut ctx = tool_context(&env.workspace, session);
    let permissions = Arc::new(Decisions::default());
    ctx.permission_requester = permissions.clone();
    ctx.file_tracker = Arc::new(InMemoryFileTracker::new().for_session(session));
    let request = Message::new(
        session,
        Role::Assistant,
        vec![MessagePart::tool_call(&ctx.call_id, "read", args.clone())],
        1,
    );
    db.append_message(&request).unwrap();
    ctx.message_id = request.id;
    let output = execute_live_tool(runtime, "read", args, &ctx)
        .await
        .unwrap();
    db.append_message(&Message::new(
        session,
        Role::Tool,
        vec![MessagePart::tool_result(
            &ctx.call_id,
            "read",
            output.content,
            false,
            output.truncated || truncated,
        )],
        2,
    ))
    .unwrap();
    ctx.message_id = Uuid::new_v4();
    ctx.call_id = "editing".to_owned();
    (ctx, permissions, request.id)
}

#[tokio::test]
async fn complete_read_detects_unusable_edits_without_prompting_then_approves_real_changes() {
    let env = TuiEnv::new();
    let runtime = env.build().await;
    for source in [
        "first\nrepeat\nrepeat\n🧭 end",
        "first\r\nrepeat\r\nrepeat\r\n🧭 end\r\n",
    ] {
        let file = env.workspace.join("source.txt");
        std::fs::write(&file, source).unwrap();
        let (ctx, permissions, request) =
            read(&env, &runtime, json!({"path":"source.txt"}), false).await;
        let db = &runtime.repository;
        let root = normalize_path(&env.workspace);
        for (workspace, owner, assistant, call) in [
            ("other", ctx.session_id, request, "t107-tui-test"),
            (root.as_str(), Uuid::new_v4(), request, "t107-tui-test"),
            (&root, ctx.session_id, Uuid::new_v4(), "t107-tui-test"),
            (&root, ctx.session_id, request, "unknown"),
        ] {
            assert!(db
                .previous_read_output(workspace, owner, assistant, call)
                .unwrap()
                .is_none());
        }
        for (old, reason) in [
            ("absent", "Could not find old_string"),
            ("repeat", "Found 2 matches"),
        ] {
            let result = execute_live_tool(
                &runtime,
                "edit",
                json!({"path":"source.txt","oldString":old,"newString":"changed"}),
                &ctx,
            )
            .await;
            assert!(
                matches!(&result,Err(ToolError::InvalidInput(text)) if text.contains(reason) && text.contains("last complete read") && !text.contains("🧭")),
                "{result:?}"
            );
        }
        assert!(permissions.edits.lock().unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), source);
        let accepted=execute_live_tool(&runtime,"edit",json!({"path":"source.txt","old_string":"repeat","new_string":"accepted","replaceAll":true}),&ctx).await.unwrap();
        assert_eq!(accepted.metadata["replacements"], 2);
        assert_eq!(*permissions.edits.lock().unwrap(), [normalize_path(&file)]);
        assert_eq!(
            std::fs::read_to_string(file).unwrap(),
            source.replace("repeat", "accepted")
        );
    }
}

#[tokio::test]
async fn incomplete_and_unrelated_reads_never_decide_preflight_or_bypass_approval() {
    let env = TuiEnv::new();
    let runtime = env.build().await;
    let file = env.workspace.join("source.txt");
    std::fs::write(&file, "shown\nprivate").unwrap();
    for (args, truncated) in [
        (json!({"path":"source.txt","limit":1}), false),
        (json!({"path":"source.txt"}), true),
    ] {
        let (ctx, permissions, _) = read(&env, &runtime, args, truncated).await;
        let result = execute_live_tool(
            &runtime,
            "edit",
            json!({"path":"source.txt","old_string":"absent","new_string":"test"}),
            &ctx,
        )
        .await;
        assert!(
            matches!(result,Err(ToolError::InvalidInput(text)) if !text.contains("last complete read") && !text.contains("private"))
        );
        assert_eq!(permissions.edits.lock().unwrap().len(), 1);
    }
    let (mut ctx, permissions, _) = read(&env, &runtime, json!({"path":"source.txt"}), false).await;
    ctx.session_id = Uuid::new_v4();
    let invalid = json!({"path":"source.txt","old_string":"absent","new_string":"test"});
    assert!(execute_live_tool(&runtime, "edit", invalid, &ctx)
        .await
        .is_err());
    assert_eq!(permissions.edits.lock().unwrap().len(), 1);
    assert_eq!(std::fs::read_to_string(file).unwrap(), "shown\nprivate");
}

#[tokio::test]
async fn edit_preflight_respects_policy_cancellation_and_real_staleness() {
    let env = TuiEnv::new();
    let runtime = env.build().await;
    let file = env.workspace.join("source.txt");
    std::fs::write(&file, "initial\n").unwrap();
    let (mut ctx, permissions, _) = read(&env, &runtime, json!({"path":"source.txt"}), false).await;
    let invalid = json!({"path":"source.txt","old_string":"absent","new_string":"test"});
    ctx.permission_requester = Arc::new(Decisions {
        deny: Some(PermissionAction::Edit),
        ..Decisions::default()
    });
    assert!(matches!(
        execute_live_tool(&runtime, "edit", invalid.clone(), &ctx).await,
        Err(ToolError::PermissionDenied {
            action: PermissionAction::Edit,
            ..
        })
    ));
    let narrowed = Arc::new(Decisions {
        deny: Some(PermissionAction::Read),
        ..Decisions::default()
    });
    ctx.permission_requester = narrowed.clone();
    assert!(
        matches!(execute_live_tool(&runtime,"edit",invalid.clone(),&ctx).await,Err(ToolError::InvalidInput(text)) if !text.contains("last complete read"))
    );
    assert_eq!(narrowed.edits.lock().unwrap().len(), 1);
    ctx.permission_requester = permissions.clone();
    std::fs::write(&file, "new bytes\n").unwrap();
    assert!(matches!(
        execute_live_tool(
            &runtime,
            "edit",
            json!({"path":"source.txt","old_string":"initial","new_string":"test"}),
            &ctx
        )
        .await,
        Err(ToolError::StaleFile(_))
    ));
    ctx.cancel.cancel();
    assert!(matches!(
        execute_live_tool(&runtime, "edit", invalid, &ctx).await,
        Err(ToolError::Cancelled)
    ));
    assert_eq!(permissions.edits.lock().unwrap().len(), 1);
    assert_eq!(std::fs::read_to_string(file).unwrap(), "new bytes\n");
}

#[tokio::test]
async fn changed_target_never_uses_an_old_mismatch_instead_of_the_stale_file_check() {
    let env = TuiEnv::new();
    let runtime = env.build().await;
    let file = env.workspace.join("source.txt");
    for (before, after) in [
        ("parent text\n", "new worker text\n"),
        ("line\nline\n", "line\n"),
    ] {
        std::fs::write(&file, before).unwrap();
        let (ctx, permissions, _) = read(&env, &runtime, json!({"path":"source.txt"}), false).await;
        std::fs::write(&file, after).unwrap();
        // The new text was either absent or ambiguous in the prior read.
        let args =
            json!({"path":"source.txt","old_string":after.trim_end(),"new_string":"proposed"});
        let error = execute_live_tool(&runtime, "edit", args, &ctx)
            .await
            .unwrap_err();
        assert!(matches!(error, ToolError::StaleFile(_)), "{error:?}");
        assert_eq!(permissions.edits.lock().unwrap().len(), 1);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), after);
    }
}
