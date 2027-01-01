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

async fn wrote(
    env: &TuiEnv,
    runtime: &Runtime,
    name: &str,
    source: &str,
    recorded: &str,
    result: Option<(bool, bool)>,
) -> (ToolContext, Arc<Decisions>) {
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
        vec![MessagePart::tool_call(
            &ctx.call_id,
            "write",
            json!({"path":name,"content":recorded}),
        )],
        1,
    );
    db.append_message(&request).unwrap();
    ctx.message_id = request.id;
    let output = execute_live_tool(
        runtime,
        "write",
        json!({"path":name,"content":source}),
        &ctx,
    )
    .await
    .unwrap();
    assert_eq!(permissions.edits.lock().unwrap().len(), 1);
    if let Some((error, truncated)) = result {
        db.append_message(&Message::new(
            session,
            Role::Tool,
            vec![MessagePart::tool_result(
                &ctx.call_id,
                "write",
                output.content,
                error,
                truncated,
            )],
            2,
        ))
        .unwrap();
    }
    ctx.message_id = Uuid::new_v4();
    ctx.call_id = "editing".to_owned();
    (ctx, permissions)
}

#[tokio::test]
async fn known_write_detects_an_impossible_followup_without_reading_or_approving_again() {
    let env = TuiEnv::new();
    let runtime = env.build().await;
    let source = "private line\r\nmatch\r\nmatch\r\n";
    let (ctx, permissions) = wrote(
        &env,
        &runtime,
        "source.txt",
        source,
        source,
        Some((false, false)),
    )
    .await;
    let file = env.workspace.join("source.txt");
    for old in ["absent", "match"] {
        let result = execute_live_tool(
            &runtime,
            "edit",
            json!({"path":"source.txt","old_string":old,"new_string":"done"}),
            &ctx,
        )
        .await;
        assert!(
            matches!(&result,Err(ToolError::InvalidInput(message)) if message.contains("last successful write") && !message.contains("private line")),
            "{result:?}"
        );
        assert_eq!(permissions.edits.lock().unwrap().len(), 1);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), source);
    }
    let changed = execute_live_tool(
        &runtime,
        "edit",
        json!({"path":"source.txt","old_string":"match","new_string":"done","replace_all":true}),
        &ctx,
    )
    .await
    .unwrap();
    assert_eq!(changed.metadata["replacements"], 2);
    assert_eq!(permissions.edits.lock().unwrap().len(), 2);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "private line\r\ndone\r\ndone\r\n"
    );
}

#[tokio::test]
async fn missing_changed_or_partial_write_receipts_and_unrelated_chats_keep_the_approval() {
    let env = TuiEnv::new();
    let runtime = env.build().await;
    let source = "written here";
    for (name, recorded, result) in [
        ("no-reply", source, None),
        ("changed", "different", Some((false, false))),
        ("failed", source, Some((true, false))),
        ("truncated", source, Some((false, true))),
        ("foreign", source, Some((false, false))),
    ] {
        let (mut ctx, permissions) = wrote(&env, &runtime, name, source, recorded, result).await;
        if name == "foreign" {
            ctx.session_id = Uuid::new_v4();
        }
        let result = execute_live_tool(
            &runtime,
            "edit",
            json!({"path":name,"old_string":"missing","new_string":"done"}),
            &ctx,
        )
        .await;
        assert!(
            matches!(result,Err(ToolError::InvalidInput(message)) if !message.contains("last successful write"))
        );
        assert_eq!(permissions.edits.lock().unwrap().len(), 2, "{name}");
        assert_eq!(
            std::fs::read_to_string(env.workspace.join(name)).unwrap(),
            source
        );
    }
}

#[tokio::test]
async fn write_preflight_preserves_read_and_edit_denials_and_freshness_checks() {
    let env = TuiEnv::new();
    let runtime = env.build().await;
    let source = "written here";
    let (mut ctx, original) = wrote(
        &env,
        &runtime,
        "guarded",
        source,
        source,
        Some((false, false)),
    )
    .await;
    for action in [PermissionAction::Edit, PermissionAction::Read] {
        let policy = Arc::new(Decisions {
            deny: Some(action),
            ..Default::default()
        });
        ctx.permission_requester = policy.clone();
        let error = execute_live_tool(
            &runtime,
            "edit",
            json!({"path":"guarded","old_string":"no match","new_string":"done"}),
            &ctx,
        )
        .await
        .unwrap_err();
        if action == PermissionAction::Edit {
            assert!(matches!(error, ToolError::PermissionDenied { .. }));
        } else {
            assert!(!error.to_string().contains("last successful write"));
        }
        assert_eq!(policy.edits.lock().unwrap().len(), 1);
    }
    ctx.permission_requester = original.clone();
    std::fs::write(env.workspace.join("guarded"), "externally changed").unwrap();
    let result = execute_live_tool(
        &runtime,
        "edit",
        json!({"path":"guarded","old_string":"written","new_string":"done"}),
        &ctx,
    )
    .await;
    assert!(matches!(result, Err(ToolError::StaleFile(_))));
    assert_eq!(original.edits.lock().unwrap().len(), 2);
    assert_eq!(
        std::fs::read_to_string(env.workspace.join("guarded")).unwrap(),
        "externally changed"
    );
}

#[tokio::test]
async fn write_receipt_needs_a_unique_bounded_pair_in_the_right_chat() {
    let env = TuiEnv::new();
    let runtime = env.build().await;
    let db = &runtime.repository;
    let workspace = normalize_path(&env.workspace);
    let session = db
        .create_session(&NewSession::new(&workspace, TEST_MODEL))
        .unwrap()
        .id;
    let content = "café 😀\r\nline two";
    let call = |id: &str, body: &str| {
        MessagePart::tool_call(id, "write", json!({"path":"dest","content":body}))
    };
    let result = |id: &str, body: &str| MessagePart::tool_result(id, "write", body, false, false);
    let big = "x".repeat(524289);
    for scenario in [
        "normal",
        "two calls",
        "two results",
        "large call",
        "large result",
        "elsewhere",
        "large source",
    ] {
        let mut calls = vec![call(
            "target",
            if scenario == "large source" {
                &big
            } else {
                content
            },
        )];
        let mut results = vec![result("target", "ok")];
        match scenario {
            "two calls" => calls.push(call("target", content)),
            "two results" => results.push(result("target", "ok")),
            "large call" => calls.push(call("target", &big)),
            "large result" => results.push(result("target", &big)),
            "elsewhere" => {
                calls.push(call("other", "different"));
                results.push(result("other", "ok"));
            }
            _ => {}
        }
        let request = Message::new(session, Role::Assistant, calls, 1);
        db.append_message(&request).unwrap();
        db.append_message(&Message::new(session, Role::Tool, results, 2))
            .unwrap();
        let lookup = |root: &str, owner: Uuid, message: Uuid, name: &str| {
            db.previous_write_input(root, owner, message, "target", name)
                .unwrap()
        };
        assert_eq!(
            lookup(&workspace, session, request.id, "dest").as_deref(),
            matches!(scenario, "normal" | "elsewhere").then_some(content),
            "{scenario}"
        );
        assert!(lookup("other", session, request.id, "dest").is_none());
        assert!(lookup(&workspace, Uuid::new_v4(), request.id, "dest").is_none());
        assert!(lookup(&workspace, session, Uuid::new_v4(), "dest").is_none());
        assert!(lookup(&workspace, session, request.id, "other").is_none());
    }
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

#[tokio::test]
async fn a_worker_change_after_a_write_requires_an_approved_stale_check_even_on_a_cached_miss() {
    let env = TuiEnv::new();
    let runtime = env.build().await;
    let (ctx, permissions) = wrote(
        &env,
        &runtime,
        "shared.txt",
        "parent",
        "parent",
        Some((false, false)),
    )
    .await;
    let path = env.workspace.join("shared.txt");
    std::fs::write(&path, "worker changed").unwrap();
    let args = json!({"path":"shared.txt","old_string":"worker changed","new_string":"proposed"});
    let error = execute_live_tool(&runtime, "edit", args, &ctx)
        .await
        .unwrap_err();
    assert!(matches!(error, ToolError::StaleFile(_)), "{error:?}");
    assert_eq!(permissions.edits.lock().unwrap().len(), 2);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "worker changed");
}
