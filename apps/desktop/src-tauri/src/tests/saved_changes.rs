//! Only display responses may carry an approved tool preview.
use super::*;
use crate::dto::{MessageDto, SessionExport};
use opencode_core::{PermissionAction, PermissionEffect};
use opencode_storage::repository::SqliteRepository;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reopened_native_changes_stay_with_their_own_result_and_never_enter_exports() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("first.txt", "changed one\n")),
        ScriptedTurn::new(text_turn("First done.")),
        ScriptedTurn::new(write_tool_turn("second.txt", "changed two\n")),
        ScriptedTurn::new(text_turn("Second done.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("first.txt", "before first\n");
    fixture.write_workspace_file("second.txt", "before second\n");
    let (runtime, sink) = start_runtime(&fixture).await;
    let id = drive_write_turn(&runtime, &sink, "edit one", "first.txt", "changed one\n").await;
    assert_eq!(
        drive_write_turn(&runtime, &sink, "edit two", "second.txt", "changed two\n").await,
        id
    );
    let latest = runtime.bootstrap().await.unwrap();
    let before = serde_json::to_value(&latest.messages).unwrap();
    runtime.new_session().await.unwrap();
    let detail = runtime.load_session(&id.to_string()).await.unwrap();
    let rows = serde_json::to_value(&detail.messages).unwrap();
    assert_eq!(before, rows);
    let messages = rows.as_array().unwrap();
    let mut found = Vec::new();
    for (index, row) in messages.iter().enumerate() {
        if row["role"] != "tool" {
            assert!(row.get("tool_changes").is_none());
            continue;
        }
        let edits = row["tool_changes"].as_array().unwrap();
        assert_eq!(edits.len(), 1);
        let edit = &edits[0];
        assert_eq!(edit["message_id"], messages[index - 1]["id"]);
        assert_eq!(edit["result_id"], row["id"]);
        assert_eq!(edit["name"], "write");
        assert_eq!(edit["call_id"], "toolu_desktop_write");
        assert!(row["parts"][0].get("diff").is_none());
        found.push(edit["diff"].as_str().unwrap());
    }
    assert_eq!(found.len(), 2);
    assert!(found[0].contains("-before first\n+changed one"));
    assert!(found[1].contains("-before second\n+changed two"));
    assert!(!format!("{:?}", detail.messages).contains("before first"));
    let paired = crate::remote::RemoteBackend::snapshot(runtime.as_ref())
        .await
        .unwrap();
    let phone = paired["messages"].as_array().unwrap();
    assert_eq!(phone.len(), messages.len());
    for (local, row) in messages.iter().zip(phone) {
        assert_eq!(row["id"], local["id"]);
        assert_eq!(row["parts"], local["parts"]);
    }
    assert!(!paired.to_string().contains("before first"));
    assert!(!paired.to_string().contains("before second"));
    assert!(phone.iter().all(|row| row.get("tool_changes").is_none()));
    // Projecting the phone view must not remove anything from the desktop.
    let local = runtime.bootstrap().await.unwrap();
    assert_eq!(serde_json::to_value(&local.messages).unwrap(), rows);
    let exported = runtime
        .export_session_json(Some(&id.to_string()))
        .await
        .unwrap();
    assert!(!exported.contains("tool_changes"));
    assert!(!exported.contains("before first"));
    let blocked = SessionExport {
        session: detail.session,
        workspace_path: latest.workspace_path.clone(),
        messages: detail.messages,
    };
    assert!(serde_json::to_string(&blocked).is_err());
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    db.upsert_approval(
        &latest.workspace_path,
        PermissionAction::Read,
        "first.txt",
        PermissionEffect::Deny,
    )
    .unwrap();
    let masked = runtime.bootstrap().await.unwrap();
    let wire = serde_json::to_value(&masked.messages).unwrap();
    let replies: Vec<_> = wire
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["role"] == "tool")
        .collect();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0]["tool_changes"], json!([]));
    assert_eq!(replies[1]["tool_changes"].as_array().unwrap().len(), 1);
    assert!(runtime.pending_permissions().await.is_empty());
    runtime.shutdown().await;
}

#[test]
fn transfer_never_trusts_tool_changes_from_a_deserialized_message() {
    let wire = json!({
        "id":Uuid::new_v4(),"session_id":Uuid::new_v4(),"role":"tool","created_at":1,
        "parts":[],
        "tool_changes":[{"call_id":"a","name":"write","diff":"not a live native preview"}]
    });
    let message: MessageDto = serde_json::from_value(wire).unwrap();
    let output = serde_json::to_value(&message).unwrap();
    assert!(output.get("tool_changes").is_none());
    assert!(output["parts"].as_array().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reopened_failed_prompts_show_only_fixed_categories_and_never_transfer() {
    use opencode_core::{agent::PromptFailure, Message, Role};

    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;
    let id = runtime.new_session().await.unwrap().session.id;
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let session = db.get_session(id).unwrap().unwrap();
    let store = db.runner_store(&session, &session.workspace_path);
    for (i, kind) in [PromptFailure::Rejected, PromptFailure::RateLimited]
        .into_iter()
        .enumerate()
    {
        let prompt = Message::text(id, Role::User, "attempt", session.created_at + i as i64);
        store.save_message(&prompt).unwrap();
        store.record_prompt_failure(&prompt, kind);
    }
    store
        .save_message(&Message::text(
            id,
            Role::User,
            "retry",
            session.created_at + 2,
        ))
        .unwrap();
    store
        .save_message(&Message::text(
            id,
            Role::Assistant,
            "answer",
            session.created_at + 3,
        ))
        .unwrap();
    let before = db.load_messages(id).unwrap();
    runtime.new_session().await.unwrap();
    let detail = runtime.load_session(&id.to_string()).await.unwrap();
    let snapshot = runtime.bootstrap().await.unwrap();
    let rows = serde_json::to_value(&detail.messages).unwrap();
    assert_eq!(rows, serde_json::to_value(&snapshot.messages).unwrap());
    assert_eq!(rows.as_array().unwrap().len(), 4);
    assert_eq!(rows[0]["prompt_failure"], "rejected");
    assert_eq!(rows[1]["prompt_failure"], "rate_limited");
    assert!(rows[2].get("prompt_failure").is_none());
    assert!(rows[3].get("prompt_failure").is_none());
    let mut forged = rows[0].clone();
    forged["prompt_failure"] = json!("PRIVATE_PROVIDER_DETAILS");
    let decoded: MessageDto = serde_json::from_value(forged).unwrap();
    let encoded = serde_json::to_value(decoded).unwrap();
    assert!(encoded.get("prompt_failure").is_none());
    let exported = runtime
        .export_session_json(Some(&id.to_string()))
        .await
        .unwrap();
    assert!(!exported.contains("prompt_failure") && !exported.contains("rate_limited"));
    let blocked = SessionExport {
        session: detail.session,
        workspace_path: snapshot.workspace_path,
        messages: detail.messages,
    };
    assert!(serde_json::to_string(&blocked).is_err());
    assert_eq!(db.load_messages(id).unwrap(), before);
    assert!(runtime.pending_permissions().await.is_empty());
    runtime.shutdown().await;
}
