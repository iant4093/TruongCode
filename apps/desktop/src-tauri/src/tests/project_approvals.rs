use super::*;
use opencode_storage::repository::SqliteRepository;

const PREVIEW: &str = "preview_project_approvals";
const FORGET: &str = "forget_project_approvals";
const DECISION: &str = "classify:google/gemini-decision-2";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_approvals_ipc_reveals_only_counts_and_forgets_one_project_group() {
    use PermissionAction::{Shell, Subagent};
    use PermissionEffect::{Allow, Deny};
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let workspace = workspace_key(&fixture.workspace);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (host, _) = start_runtime(&fixture).await;
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let chat = host.new_session().await.unwrap().session.id;
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let before = fixture.read_workspace_file("opencode.toml");
    let preview = || {
        invoke_ipc(
            &main,
            PREVIEW,
            json!({"request":{"workspace_path":workspace}}),
        )
        .unwrap()
    };
    assert_eq!(preview()["groups"], json!([]));
    for (action, pattern, effect) in [
        (Shell, "private-command --token=private-credential", Allow),
        (Shell, "private-directory/rebuild", Allow),
        (Shell, "keep-denied", Deny),
        (Subagent, DECISION, Allow),
        (Subagent, "classify:google/gemini-decision-1", Allow),
        (Subagent, "private-worker", Allow),
    ] {
        db.upsert_approval(&workspace, action, pattern, effect)
            .unwrap();
    }
    db.upsert_approval("/other", Subagent, DECISION, Allow)
        .unwrap();
    let receipt = preview();
    let id = receipt["review_id"].as_str().unwrap();
    assert!(Uuid::parse_str(id).is_ok());
    assert_eq!(
        receipt,
        json!({"review_id":id, "groups":[
            {"group":"classify:google/gemini-decision-1","count":1},
            {"group":DECISION,"count":1},
            {"group":"shell","count":2},
            {"group":"subagent","count":1}
        ]})
    );
    let forget = |ticket: &str, group: &str| json!({"request":{"workspace_path":workspace,"review_id":ticket,"group":group}});
    let args = forget(id, DECISION);
    for label in ["settings", "chat-other"] {
        let detached = WebviewWindowBuilder::new(&app, label, Default::default())
            .build()
            .unwrap();
        for (command, args) in [
            (PREVIEW, json!({"request":{"workspace_path":workspace}})),
            (FORGET, args.clone()),
        ] {
            assert_eq!(
                invoke_ipc(&detached, command, args).unwrap_err(),
                "This command is unavailable from this window."
            );
        }
    }
    let mut malformed = args.clone();
    malformed["request"]["pattern"] = json!("*");
    assert!(invoke_ipc(&main, FORGET, malformed).is_err());
    assert!(invoke_ipc(
        &main,
        PREVIEW,
        json!({"request":{"workspace_path":workspace,"group":"shell"}})
    )
    .is_err());
    assert_eq!(
        invoke_ipc(&main, FORGET, args.clone()).unwrap(),
        json!({"removed":1})
    );
    assert!(invoke_ipc(&main, FORGET, args).is_err());
    assert_eq!(
        db.approval_effect(&workspace, Subagent, DECISION).unwrap(),
        None
    );
    assert_eq!(
        db.approval_effect("/other", Subagent, DECISION).unwrap(),
        Some(Allow)
    );
    assert_eq!(
        db.approval_effect(&workspace, Subagent, "classify:google/gemini-decision-1")
            .unwrap(),
        Some(Allow)
    );
    let args = forget(preview()["review_id"].as_str().unwrap(), "shell");
    assert_eq!(
        invoke_ipc(&main, FORGET, args).unwrap(),
        json!({"removed":2})
    );
    assert_eq!(
        db.approval_effect(&workspace, Shell, "keep-denied")
            .unwrap(),
        Some(Deny)
    );
    assert_eq!(db.list_approvals(&workspace).unwrap().len(), 3);
    assert_eq!(host.bootstrap().await.unwrap().session.unwrap().id, chat);
    assert_eq!(fixture.read_workspace_file("opencode.toml"), before);
    assert_eq!(provider.request_count(), 0);
    host.shutdown().await;
    provider.shutdown().await;
}
