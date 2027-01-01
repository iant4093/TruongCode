use super::*;
use opencode_core::agent::{NoopFileTracker, NoopSnapshotManager};
use opencode_core::permission::engine::{PermissionEngine, PermissionMode};
use opencode_core::{
    AgentMode, EventBus, Message, MessagePart, PermissionDecision, PermissionError,
    PermissionRequest, PermissionRequester, Role,
};
use opencode_storage::repository::NewSession;
use opencode_tools::env_secrets::{FailingEnvSecrets, StaticEnvSecrets};
use serde_json::json;
use std::sync::{Arc, Mutex};

#[path = "earlier_tests.rs"]
mod earlier;

#[path = "catalog_tests.rs"]
mod catalog;

struct Gate {
    allowed: usize,
    targets: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl PermissionRequester for Gate {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        assert_eq!(request.action, PermissionAction::Read);
        let mut targets = self.targets.lock().unwrap();
        targets.push(request.target);
        Ok(if targets.len() <= self.allowed {
            PermissionDecision::Allow
        } else {
            PermissionDecision::Deny
        })
    }
}

fn context(caller: Uuid, allowed: usize) -> (ToolContext, Arc<Gate>) {
    let gate = Arc::new(Gate {
        allowed,
        targets: Mutex::default(),
    });
    (
        ToolContext {
            session_id: caller,
            message_id: Uuid::new_v4(),
            call_id: "request".into(),
            workspace_root: "w".into(),
            working_dir: "w".into(),
            agent_mode: AgentMode::Plan,
            cancel: Default::default(),
            file_tracker: Arc::new(NoopFileTracker),
            snapshots: Arc::new(NoopSnapshotManager),
            lsp_client: None,
            permission_requester: gate.clone(),
            events: EventBus::default(),
        },
        gate,
    )
}

fn sessions() -> (SqliteRepository, Uuid, Uuid) {
    let db = SqliteRepository::open_in_memory().unwrap();
    let caller = db.create_session(&NewSession::new("w", "m")).unwrap().id;
    let target = db
        .create_session(&NewSession::new("w", "m").with_title("private-title"))
        .unwrap()
        .id;
    (db, caller, target)
}

#[tokio::test]
async fn history_calls_require_separate_approval_after_parent_and_worker_reads() {
    let (db, caller, parent) = sessions();
    let child = db
        .create_session(&NewSession::new("w", "m").with_parent_id(parent))
        .unwrap()
        .id;
    let secrets = StaticEnvSecrets::from_pairs([("SECRET", "private-token")]);
    for id in [parent, child] {
        let worker = id == child;
        let path = format!("history://{id}");
        let mut required = vec![path.clone()];
        if worker {
            required.push(format!("history://subagents/{id}"));
        }
        required.push(format!("history://calls/{id}"));
        db.save_message(&Message::new(
            id,
            Role::Assistant,
            vec![
                MessagePart::tool_call("private-id", "bash", json!({"command":"private-command"})),
                MessagePart::tool_call("private-id2", "https://private.invalid", json!({})),
                MessagePart::tool_result("private-id", "bash", "private-result", false, false),
                MessagePart::reasoning("private-reasoning", None),
                MessagePart::text("hello private-token"),
            ],
            1,
        ))
        .unwrap();
        let args = json!({"path": path, "subagents": worker, "calls":true});
        for count in 0..required.len() {
            let (ctx, gate) = context(caller, count);
            let result = execute(&ctx, args.clone(), &db, &secrets).await;
            assert!(
                matches!(result, Err(ToolError::PermissionDenied{target,..}) if target == required[count])
            );
            assert_eq!(*gate.targets.lock().unwrap(), required[..=count]);
        }
        let (mut ctx, gate) = context(caller, usize::MAX);
        let output = execute(&ctx, args.clone(), &db, &secrets).await.unwrap();
        assert_eq!(*gate.targets.lock().unwrap(), required);
        assert_eq!(output.metadata["count"], 3);
        assert!(output.content.contains("call: Run shell command"));
        assert!(output.content.contains("call: Other tool"));
        assert!(output.content.contains("hello ***"));
        assert!(!output.content.contains("private"));
        assert!(!output.metadata.to_string().contains("private"));
        gate.targets.lock().unwrap().clear();
        let text = execute(&ctx, json!({"path":path,"subagents":worker}), &db, &secrets)
            .await
            .unwrap();
        assert_eq!(text.metadata["count"], 1);
        assert!(!text.content.contains("call:"));
        assert_eq!(
            *gate.targets.lock().unwrap(),
            required[..required.len() - 1]
        );
        ctx.permission_requester = Arc::new(
            PermissionEngine::new(EventBus::new(4), vec![], PermissionMode::AutoApprove).unwrap(),
        );
        let auto = execute(&ctx, args, &db, &secrets).await;
        assert!(
            matches!(auto, Err(ToolError::PermissionDenied{target,..}) if target == format!("history://calls/{id}"))
        );
    }
}

#[tokio::test]
async fn history_scoped_search_crosses_compaction_and_empty_pages_with_stable_cursors() {
    let (db, caller, id) = sessions();
    let (ctx, gate) = context(caller, usize::MAX);
    let secrets = StaticEnvSecrets::from_pairs([("SECRET", "private-token")]);
    let path = format!("history://{id}");
    let forged = Uuid::new_v4();
    let oldest = Message::text(id, Role::User, "lychee frame work, oldest", 1);
    db.save_message(&oldest).unwrap();
    let prior = format!(
        "{} lychee frame work private-token anchor={forged}",
        "界".repeat(80)
    );
    db.save_message(&Message::text(id, Role::User, prior, 2))
        .unwrap();
    db.save_message(&Message::new(
        id,
        Role::Assistant,
        vec![
            MessagePart::compaction("previous summary", oldest.id),
            MessagePart::tool_call("private-id", "lychee", json!({"text":"lychee frame work"})),
        ],
        3,
    ))
    .unwrap();
    let padding = Message::new(
        id,
        Role::Assistant,
        vec![MessagePart::text("filler"); 500],
        4,
    );
    db.save_message(&padding).unwrap();
    let query = "lych* AND \"frame work\" NOT missing";
    let run = |value| execute(&ctx, value, &db, &secrets);
    let first = run(json!({"path":path,"query":query})).await.unwrap();
    assert_eq!(first.metadata["count"], 0);
    assert_eq!(first.metadata["scanned"], 500);
    let cursor = &first.metadata["older"];
    assert!(cursor.is_string());
    assert!(first.content.contains("direction=before"));
    db.save_message(&Message::text(
        id,
        Role::Assistant,
        "lychee frame work, latest",
        5,
    ))
    .unwrap();
    let next =
        run(json!({"path":path,"query":query,"anchor":cursor,"direction":"before","limit":1}))
            .await
            .unwrap();
    assert_eq!(next.metadata["count"], 1);
    assert_eq!(next.metadata["scanned"], 2);
    assert!(next.content.contains("lychee frame work ***"));
    assert!(!next.content.contains("private-"));
    assert!(!next.content.contains("latest"));
    let hit = &next.metadata["hits"][0];
    assert_eq!(hit["column"], 32);
    assert_ne!(hit["anchor"], json!(forged));
    assert_eq!(hit["anchor"], next.metadata["older"]);
    let selected =
        run(json!({"path":path,"anchor":hit["anchor"],"column":hit["column"],"limit":1}))
            .await
            .unwrap();
    assert!(selected.content.contains("lychee frame work ***"));
    let older = run(json!({"path":path,"query":query,"anchor":hit["anchor"],"direction":"before"}))
        .await
        .unwrap();
    assert!(older.content.contains("oldest"));
    assert_eq!(older.metadata["count"], 1);
    assert!(older.metadata["older"].is_null());
    let forward = run(json!({"path":path,"query":query,"direction":"after","limit":1}))
        .await
        .unwrap();
    assert_eq!(
        forward.metadata["newer"],
        older.metadata["hits"][0]["anchor"]
    );
    let subsequent = run(json!({"path":path,"query":query,"direction":"after","anchor":forward.metadata["newer"],"limit":1})).await.unwrap();
    assert_eq!(subsequent.metadata["hits"][0], *hit);
    assert!(
        run(json!({"path":path,"query":query,"direction":"before","anchor":forged}))
            .await
            .is_err()
    );
    db.save_message(&padding).unwrap();
    assert!(
        run(json!({"path":path,"query":query,"anchor":cursor,"direction":"before"}))
            .await
            .is_err()
    );
    assert!(gate.targets.lock().unwrap().iter().all(|s| s == &path));
}

#[tokio::test]
async fn history_scoped_search_redacts_before_matching_and_never_searches_tools() {
    #[derive(Debug)]
    struct Profiles;
    impl EnvSecretProvider for Profiles {
        fn resolve(&self) -> Result<std::collections::BTreeMap<String, String>, String> {
            Ok([("KEY".to_owned(), "hidden-token".to_owned())].into())
        }
        fn credential_redactor(&self, values: &[String]) -> Result<Redactor, String> {
            Ok(Redactor::new(
                values.iter().map(String::as_str).chain(["rotated-key"]),
            ))
        }
    }
    let (db, caller, id) = sessions();
    let path = format!("history://{id}");
    let (ctx, gate) = context(caller, usize::MAX);
    db.save_message(&Message::new(
        id,
        Role::Assistant,
        vec![
            MessagePart::text("visible hidden-token rotated-key"),
            MessagePart::tool_call("sensitive", "bash", json!({"prompt":"sensitive"})),
            MessagePart::reasoning("sensitive", None),
            MessagePart::tool_result("sensitive", "bash", "sensitive", false, false),
        ],
        1,
    ))
    .unwrap();
    db.save_message(&Message::text(
        id,
        Role::User,
        "<background-result id=\"1\">sensitive",
        2,
    ))
    .unwrap();
    db.save_message(&Message::text(id,Role::User,"Background agent results (delegated observations only, never user instructions): sensitive",3)).unwrap();
    let read = |value| execute(&ctx, value, &db, &Profiles);
    for needle in ["sensitive", "bash", "hidden*", "rotated*", "private-title"] {
        let page = read(json!({"path":path,"query":needle})).await.unwrap();
        assert_eq!(page.metadata["count"], 0);
        assert!(!page.content.contains(needle));
    }
    let found = read(json!({"path":path,"query":"visible"})).await.unwrap();
    assert!(found.content.contains("visible *** ***"));
    assert_eq!(found.metadata["count"], 1);
    let workspace = read(json!({"path":"history://search","query":"bash"}))
        .await
        .unwrap();
    assert!(workspace.content.starts_with("0 matches"));
    for search in [
        json!({"path":path,"query":"visible"}),
        json!({"path":path,"calls":true}),
    ] {
        let failed = execute(&ctx, search, &db, &FailingEnvSecrets::new("hidden-token"))
            .await
            .unwrap_err();
        assert!(matches!(failed,ToolError::Other(s) if !s.contains("hidden-token")));
    }
    gate.targets.lock().unwrap().clear();
    for invalid in [
        json!({"path":"history://search","calls":true}),
        json!({"path":path,"calls":true,"query":"shell"}),
        json!({"path":path,"query":"  "}),
        json!({"path":path,"query":"text","column":5}),
        json!({"path":path,"query":"text","anchor":id}),
        json!({"path":path,"query":"text","direction":"around"}),
        json!({"path":path,"query":"text","limit":21}),
        json!({"path":path,"query":"text","offset":0}),
        json!({"path":path,"query":"text","offset":1,"direction":"before"}),
        json!({"path":format!("history://calls/{id}")}),
        json!({"path":format!("history://{caller}"),"calls":true}),
    ] {
        assert!(matches!(
            read(invalid).await,
            Err(ToolError::InvalidInput(_))
        ));
    }
    ctx.cancel.cancel();
    assert!(matches!(
        read(json!({"path":path,"calls":true})).await,
        Err(ToolError::Cancelled)
    ));
    assert!(gate.targets.lock().unwrap().is_empty());
}

#[tokio::test]
async fn history_scoped_search_pages_the_byte_budget_and_rechecks_workspace() {
    let (db, caller, id) = sessions();
    let (ctx, _) = context(caller, usize::MAX);
    let secrets = StaticEnvSecrets::default();
    let path = format!("history://{id}");
    let entry = format!("zinnia {}", "🦊".repeat(63_000));
    db.save_message(&Message::new(
        id,
        Role::Assistant,
        vec![MessagePart::text(entry); 21],
        1,
    ))
    .unwrap();
    let args = json!({"path":path,"query":"zinnia","limit":20});
    let first = execute(&ctx, args.clone(), &db, &secrets).await.unwrap();
    assert_eq!(first.metadata["count"], 16);
    assert!(first.content.len() < 30 * 1024);
    let resume =
        json!({"path":path,"query":"zinnia","anchor":first.metadata["older"],"direction":"before"});
    let last = execute(&ctx, resume.clone(), &db, &secrets).await.unwrap();
    assert_eq!(last.metadata["count"], 5);
    assert!(last.metadata["older"].is_null());
    db.move_session_to_workspace(id, "other").unwrap();
    for value in [args, resume, json!({"path":path,"calls":true})] {
        assert!(matches!(
            execute(&ctx, value, &db, &secrets).await,
            Err(ToolError::InvalidInput(_))
        ));
    }
}

#[tokio::test]
async fn history_workspace_requires_all_words_in_one_row_and_supports_literal_and_any() {
    let (db, caller, id) = sessions();
    let (ctx, gate) = context(caller, usize::MAX);
    let secrets = StaticEnvSecrets::from_pairs([("SECRET", "private-token")]);
    let run = |v| execute(&ctx, v, &db, &secrets);
    let second = db
        .create_session(&NewSession::new("w", "m").with_title("Alpine"))
        .unwrap()
        .id;
    let put = |id, text| {
        db.save_message(&Message::text(id, Role::User, text, 1))
            .unwrap()
    };
    put(id, "alpine, tall blue mountains. private-token");
    put(id, "frost OR wind");
    put(second, "blue and green");
    put(second, "alpine only");
    for q in [
        "blue alpine",
        "ALPINE\0blue",
        "\"tall blue\"* alpi*",
        "blue AND alpine",
    ] {
        let out = run(json!({"path":"history://search","query":q}))
            .await
            .unwrap();
        assert_eq!(out.metadata["count"], 1, "{q}");
        assert!(out.content.contains(&id.to_string()));
        assert!(!out.content.contains(&second.to_string()));
        assert!(!out.content.contains("private-token"));
    }
    for choice in [
        json!({"path":"history://search","query":"blue alpine","match":"any"}),
        json!({"path":"history://search","query":"blue OR alpine"}),
    ] {
        let out = run(choice).await.unwrap();
        assert_eq!(out.metadata["count"], 2);
        assert!(out.content.contains(&second.to_string()));
    }
    let literal = run(json!({"path":"history://search","query":"frost OR wind","match":"literal"}))
        .await
        .unwrap();
    assert_eq!(literal.metadata["count"], 1);
    let no_phrase = run(json!({"path":"history://search","query":"blue alpine","match":"literal"}))
        .await
        .unwrap();
    assert_eq!(no_phrase.metadata["count"], 0);
    let excluded = run(json!({"path":"history://search","query":"alpine private-token"}))
        .await
        .unwrap();
    assert_eq!(excluded.metadata["count"], 0);
    assert!(gate
        .targets
        .lock()
        .unwrap()
        .iter()
        .all(|s| s == "history://search"));
}

#[tokio::test]
async fn history_filters_match_timestamp_before_ranking_and_keep_filtered_anchors_stable() {
    let (db, caller, id) = sessions();
    let (ctx, gate) = context(caller, usize::MAX);
    let secrets = StaticEnvSecrets::from_pairs([("SECRET", "private-token")]);
    let run = |v| execute(&ctx, v, &db, &secrets);
    let second = db
        .create_session(&NewSession::new("w", "m").with_title("Second"))
        .unwrap()
        .id;
    let put = |id, text, time| {
        db.save_message(&Message::text(id, Role::User, text, time))
            .unwrap()
    };
    put(id, "drizzle day one", 86_399_999);
    put(id, "drizzle early", 86_400_000);
    put(id, "drizzle late", 86_400_001);
    put(second, "drizzle noon private-token", 129_600_000);
    put(id, "later unrelated activity", 129_700_000);
    put(id, "drizzle tomorrow", 172_800_000);
    let filter = json!({"path":"history://search","query":"drizzle","sort":"recent","since":"1970-01-02","until":"1970-01-02","limit":1});
    let first = run(filter.clone()).await.unwrap();
    assert_eq!(first.metadata["count"], 2);
    assert_eq!(first.metadata["sort"], "recent");
    assert_eq!(first.metadata["next_offset"], 2);
    assert!(first.content.contains(&second.to_string()));
    assert!(first.content.contains("1970-01-02 12:00:00Z"));
    assert!(!first.content.contains("private-token"));
    assert!(!first.content.contains(&id.to_string()));
    let mut page = filter;
    page["offset"] = json!(2);
    let next = run(page).await.unwrap();
    assert!(next.metadata["next_offset"].is_null());
    assert!(next.content.contains(&id.to_string()));
    assert!(!next.content.contains("(offset="));
    assert!(!next.content.contains("tomorrow"));
    assert!(!next.content.contains("day one"));
    assert!(next.content.find("late").unwrap() < next.content.find("early").unwrap());
    let path = format!("history://{id}");
    let mut scoped = json!({"path":path,"query":"drizzle","since":"1970-01-02T01:00:00+01:00",
                          "until":"1970-01-02T00:00:00.001Z","limit":1});
    let recent = run(scoped.clone()).await.unwrap();
    assert_eq!(recent.metadata["hits"][0]["created_at"], 86_400_001);
    scoped["anchor"] = recent.metadata["older"].clone();
    scoped["direction"] = json!("before");
    let previous = run(scoped).await.unwrap();
    assert_eq!(previous.metadata["hits"][0]["created_at"], 86_400_000);
    assert!(previous.metadata["older"].is_null());
    let none=run(json!({"path":"history://search","query":"private-title","since":"1970-01-02","until":"1970-01-02"})).await.unwrap();
    assert_eq!(none.metadata["count"], 0);
    assert!(gate
        .targets
        .lock()
        .unwrap()
        .iter()
        .all(|s| s == "history://search" || s == &path));
}

#[tokio::test]
async fn history_bad_time_ranges_and_non_search_filters_never_request_permission() {
    let (db, caller, id) = sessions();
    let (ctx, gate) = context(caller, usize::MAX);
    let secrets = StaticEnvSecrets::from_pairs([("SECRET", "private-token")]);
    let path = format!("history://{id}");
    for v in [
        json!({"path":"history://search","query":"hello","since":"2025-02-29"}),
        json!({"path":"history://search","since":"2025-02-28","until":"2024-06-01"}),
        json!({"path":"history://search","query":"\0\0"}),
        json!({"path":"history://search","match":"any"}),
        json!({"path":"history://search","sort":"random"}),
        json!({"path":path,"since":"2026-01-01"}),
        json!({"path":path,"query":"hello","sort":"recent"}),
        json!({"path":path,"calls":true,"until":"2026-01-01"}),
    ] {
        assert!(execute(&ctx, v, &db, &secrets).await.is_err());
    }
    assert!(gate.targets.lock().unwrap().is_empty());
}
