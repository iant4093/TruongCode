//! Exercise the owner-bound IPC in an isolated direct checkout.
use super::*;
use opencode_storage::repository::SqliteRepository;
use std::fs;

const COMMAND: &str = "review_untracked_folder";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_untracked_folder_ipc_refuses_stale_owners_denials_and_export() {
    let _serial = workspace_files_git::STATUS_TEST.lock().await;
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let folder = fixture.workspace.join("reports");
    fs::create_dir(&folder).unwrap();
    fixture.write_workspace_file("reports/tracked", "baseline");
    init_git_workspace(&fixture.workspace);
    fixture.write_workspace_file("reports/tracked", "tracked edit");
    fixture.write_workspace_file("reports/open", "visible\n");
    fixture.write_workspace_file("reports/private", "private-content\n");
    fixture.write_workspace_file("sibling", "sibling-content\n");
    let index = fixture.workspace.join(".git/index");
    let saved = fs::read(&index).unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (runtime, _) = start_runtime(&fixture).await;
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let child = WebviewWindowBuilder::new(&app, crate::settings_window::LABEL, Default::default())
        .build()
        .unwrap();
    let id = runtime.new_session().await.unwrap().session.id;
    let workspace = workspace_key(&fixture.workspace);
    let owner = json!({"expectedWorkspace":workspace, "sessionId":id,"folder":"reports"});
    let read = || invoke_ipc(&main, COMMAND, owner.clone());
    assert!(invoke_ipc(&child, COMMAND, owner.clone()).is_err());
    let reject = |error: Value| {
        assert_eq!(error, json!(crate::app::review_export::FOLDER_CHANGED));
    };
    for (key, wrong) in [
        ("sessionId", Value::Null),
        ("sessionId", json!(Uuid::new_v4())),
        ("expectedWorkspace", json!("")),
        ("expectedWorkspace", json!("elsewhere")),
        ("folder", json!(".")),
        ("folder", json!("../reports")),
        ("folder", json!("reports/*")),
        ("folder", json!(folder)),
    ] {
        let mut args = owner.clone();
        args[key] = wrong;
        reject(invoke_ipc(&main, COMMAND, args).unwrap_err());
    }

    let old = invoke_ipc(
        &main,
        "review_changes",
        json!({"expectedWorkspace":workspace, "sessionId":id, "source":"uncommitted"}),
    )
    .unwrap();
    assert!(old["review_ticket"].is_string());
    let config = fixture.workspace.join("opencode.toml");
    let original = fs::read_to_string(&config).unwrap();
    let policy = |extra: &str| fs::write(&config, format!("{original}\n{extra}\n")).unwrap();
    for action in ["glob", "read"] {
        policy(&format!(
            "[permissions.{action}]\n'reports/private' = 'deny'"
        ));
        let reply = read().unwrap();
        assert_eq!(reply["session_id"], json!(id));
        assert_eq!(reply["source"], "uncommitted");
        assert_eq!(reply["totals"]["files"], 1);
        assert_eq!(reply["totals"]["truncated"], false);
        assert_eq!(reply["files"][0]["path"], "reports/open");
        assert!(reply["files"][0]["diff"]
            .as_str()
            .unwrap()
            .contains("+visible"));
        assert!(reply.get("review_ticket").is_none());
        for hidden in ["private", "tracked edit", "sibling-content", &workspace] {
            assert!(!reply.to_string().contains(hidden));
        }
        policy(&format!("[permissions.{action}]\n'reports' = 'deny'"));
        reject(read().unwrap_err());
    }
    assert!(invoke_ipc(
        &main,
        "prepare_review_export",
        json!({"reviewTicket":old["review_ticket"],"scope":{"kind":"all"}})
    )
    .is_err());
    policy("[permissions.shell]\n'git status*' = 'deny'");
    reject(read().unwrap_err());
    policy("");
    let changed = config.clone();
    let contents = format!("{original}\n[permissions]\nread='deny'\n");
    runtime
        .after_review_read(move || fs::write(changed, contents).unwrap())
        .await;
    reject(read().unwrap_err());
    policy("");
    let nested = folder.join(".git");
    runtime
        .after_review_read(move || fs::write(nested, "gitdir: ../elsewhere").unwrap())
        .await;
    reject(read().unwrap_err());
    fs::remove_file(folder.join(".git")).unwrap();
    let moved = folder.clone();
    runtime
        .after_review_read(move || {
            fs::rename(&moved, moved.with_file_name("replaced")).unwrap();
            fs::create_dir(&moved).unwrap();
            fs::write(moved.join("next"), "different").unwrap();
        })
        .await;
    reject(read().unwrap_err());
    assert_eq!(read().unwrap()["files"][0]["path"], "reports/next");

    let other = fixture.add_workspace("different-project");
    let db = import_file_path(&fixture);
    runtime
        .after_review_read(move || {
            SqliteRepository::open(db)
                .unwrap()
                .move_session_to_workspace(id, workspace_key(&other))
                .unwrap();
        })
        .await;
    reject(read().unwrap_err());
    reject(read().unwrap_err());
    assert_eq!(fs::read(index).unwrap(), saved);
    assert!(!fixture.workspace.join(".git/index.lock").exists());
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}
