use super::*;
use crate::runtime::workspace_read::WorkspaceRead;
use opencode_core::Tool;

const EARLIER: &str = "history://earlier";

fn seed(db: &SqliteRepository, caller: Uuid) -> Message {
    let first = Message::text(
        caller,
        Role::User,
        "🧭 Retain the amber layout. private-token",
        1,
    );
    let cutoff = Message::new(
        caller,
        Role::Assistant,
        vec![
            MessagePart::reasoning("private thinking", None),
            MessagePart::tool_call("id", "bash", json!({"command":"private command"})),
            MessagePart::tool_result("id", "bash", "private result", false, false),
            MessagePart::text("Illustration agreed."),
        ],
        2,
    );
    for row in [
        first.clone(),
        cutoff.clone(),
        Message::text(caller, Role::User, "private current request", 3),
        Message::new(
            caller,
            Role::User,
            vec![MessagePart::compaction("private summary", cutoff.id)],
            4,
        ),
    ] {
        db.save_message(&row).unwrap();
    }
    first
}

#[tokio::test]
async fn workspace_read_recovers_exact_compacted_text_with_stable_search_and_fresh_approval() {
    let (db, caller, other) = sessions();
    seed(&db, caller);
    db.save_message(&Message::text(
        other,
        Role::User,
        "private amber history",
        0,
    ))
    .unwrap();
    let (ctx, gate) = context(caller, 3);
    let tool = WorkspaceRead::new(
        db,
        Arc::new(StaticEnvSecrets::from_pairs([("SECRET", "private-token")])),
    );
    let def = tool.definition();
    assert!(def.description.contains(EARLIER));
    assert!(def.parameters["properties"]["anchor"]["description"]
        .as_str()
        .unwrap()
        .contains(EARLIER));
    let matched = tool
        .execute(json!({"path":EARLIER,"query":"amber"}), &ctx)
        .await
        .unwrap();
    assert_eq!(matched.metadata["count"], 1);
    let hit = &matched.metadata["hits"][0];
    let around = tool
        .execute(
            json!({"path":EARLIER,"anchor":hit["anchor"],"column":hit["column"],"limit":1}),
            &ctx,
        )
        .await
        .unwrap();
    assert!(around.content.contains("🧭 Retain the amber layout. ***"));
    assert!(!around.content.contains("Illustration"));
    let next = tool
        .execute(
            json!({"path":EARLIER,"anchor":hit["anchor"],"direction":"after"}),
            &ctx,
        )
        .await
        .unwrap();
    assert!(next.content.contains("Illustration agreed."));
    assert!(!next.content.contains("amber"));
    for result in [matched, around, next] {
        assert!(!result.content.contains("private"));
        assert!(!result.metadata.to_string().contains("private"));
    }
    assert!(matches!(tool.execute(json!({"path":EARLIER}),&ctx).await,
        Err(ToolError::PermissionDenied{target,..}) if target==EARLIER));
    assert_eq!(*gate.targets.lock().unwrap(), [EARLIER; 4]);
}

#[tokio::test]
async fn earlier_read_never_widens_ordinary_history_or_opens_uncompacted_or_child_sessions() {
    let (db, caller, _) = sessions();
    let (ctx, gate) = context(caller, usize::MAX);
    let secrets = StaticEnvSecrets::from_pairs([("SECRET", "private-token")]);
    let args = json!({"path":EARLIER});
    assert!(execute(&ctx, args.clone(), &db, &secrets).await.is_err());
    seed(&db, caller);
    for invalid in [
        json!({"path":format!("history://{caller}")}),
        json!({"path":"history://earlier/other"}),
        json!({"path":EARLIER,"calls":true}),
        json!({"path":EARLIER,"subagents":true}),
        json!({"path":EARLIER,"query":"amber","sort":"recent"}),
        json!({"path":EARLIER,"before_session":format!("{caller}:1")}),
    ] {
        assert!(execute(&ctx, invalid, &db, &secrets).await.is_err());
    }
    let child = db
        .create_session(&NewSession::new("w", "m").with_parent_id(caller))
        .unwrap()
        .id;
    seed(&db, child);
    let (worker, worker_gate) = context(child, 1);
    assert!(execute(&worker, args.clone(), &db, &secrets).await.is_err());
    assert!(worker_gate.targets.lock().unwrap().is_empty());
    ctx.cancel.cancel();
    assert!(matches!(
        execute(&ctx, args, &db, &secrets).await,
        Err(ToolError::Cancelled)
    ));
    assert!(gate.targets.lock().unwrap().is_empty());
}

struct Rewrite {
    db: SqliteRepository,
    original: Message,
}
#[async_trait::async_trait]
impl PermissionRequester for Rewrite {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        assert_eq!(request.target, EARLIER);
        let mut updated = self.original.clone();
        updated.parts = vec![MessagePart::text("private replacement")];
        self.db.save_message(&updated).unwrap();
        Ok(PermissionDecision::Allow)
    }
}

#[tokio::test]
async fn earlier_consent_cannot_span_a_rewrite_or_failed_redaction() {
    let (db, caller, _) = sessions();
    let original = seed(&db, caller);
    let (mut ctx, _) = context(caller, 1);
    let args = json!({"path":EARLIER});
    assert!(
        execute(&ctx, args.clone(), &db, &FailingEnvSecrets::new("private"))
            .await
            .is_err()
    );
    ctx.permission_requester = Arc::new(Rewrite {
        db: db.clone(),
        original,
    });
    let result = execute(
        &ctx,
        args,
        &db,
        &StaticEnvSecrets::from_pairs([("SECRET", "private-token")]),
    )
    .await;
    assert!(matches!(result,Err(ToolError::InvalidInput(msg)) if !msg.contains("private")));
}
