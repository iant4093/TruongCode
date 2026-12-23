use super::*;
use crate::session_import::Target;
use opencode_storage::repository::SqliteRepository;
use tauri_plugin_dialog::FilePath;

fn owner(key: &str, session_id: Option<Uuid>) -> Target {
    Target {
        workspace_path: key.into(),
        session_id,
    }
}

fn source(fixture: &WorkspaceFixture) -> (PathBuf, String) {
    let path = fixture.workspace.join("private-import.json");
    let text=json!({
        "info":{"id":"ses_one","title":"project notes"},
        "messages":[
            {"type":"user","id":"msg_first","text":"","files":[
                {"name":"private/photos/figure.png","data":"iVBORw0KGgo=","mime":"image/png","source":{"type":"inline"}},
                {"name":"private/paper.pdf","data":"JVBERi0xLjcK","mime":"application/pdf","source":{"type":"uri","uri":"file:///private"}},
                {"name":"private/data.txt","mime":"text/plain","data":"private","source":{"type":"inline"}},
                {"name":"private/else.pdf","mime":"application/pdf","uri":"media:private"}
            ]},
            {"type":"assistant","id":"msg_next","content":[{"type":"text","text":"visible"},{"type":"reasoning","text":"private"}]}
        ]
    }).to_string();
    std::fs::write(&path, &text).unwrap();
    (path, text)
}

async fn review(runtime: &AppRuntime, target: Target, file: &Path) -> Uuid {
    runtime
        .review_opencode_import_with(target, |reply| reply(Some(FilePath::Path(file.into()))))
        .await
        .unwrap()
        .unwrap()
        .ticket
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn main_window_imports_the_reviewed_bytes_once_and_keeps_metadata_out_of_consent() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let key = runtime.begin_new_thread().await.unwrap().workspace_path;
    let (file, text) = source(&fixture);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(runtime.clone());
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let target = json!({"workspacePath":key,"sessionId":null});
    let pending = runtime
        .review_opencode_import_with(owner(&key, None), |reply| {
            reply(Some(FilePath::Path(file.clone())))
        })
        .await
        .unwrap()
        .unwrap();
    let ticket = pending.ticket;
    assert_eq!(
        serde_json::to_value(pending).unwrap(),
        json!({
            "ticket":ticket,"messages":2,"images":1,"documents":1,"recordings":0,"attachmentBytes":17
        })
    );
    let args = json!({"owner":target,"ticket":ticket});
    for command in [
        "review_opencode_import",
        "confirm_opencode_import",
        "cancel_opencode_import",
    ] {
        assert_eq!(
            invoke_ipc(&other, command, args.clone()).unwrap_err(),
            "This command is unavailable from this window."
        );
    }
    let repository = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    assert!(repository.list_sessions().unwrap().is_empty());
    let mut stale = args.clone();
    stale["owner"]["workspacePath"] = json!("elsewhere");
    assert!(invoke_ipc(&main, "confirm_opencode_import", stale).is_err());
    assert!(repository.list_sessions().unwrap().is_empty());
    let snapshot = invoke_ipc(&main, "confirm_opencode_import", args.clone()).unwrap();
    assert_eq!(snapshot["workspace_path"], key);
    assert_eq!(snapshot["session"]["title"], "project notes");
    assert!(snapshot["session"]["parent_id"].is_null());
    assert_eq!(snapshot["session"]["id"], snapshot["sessions"][0]["id"]);
    assert_eq!(
        snapshot["session"]["created_at"],
        snapshot["sessions"][0]["created_at"]
    );
    assert_eq!(snapshot["messages"][0]["parts"][0]["name"], "figure.png");
    assert_eq!(snapshot["messages"][0]["parts"][1]["name"], "paper.pdf");
    assert_eq!(snapshot["messages"][0]["parts"][1]["data"], "JVBERi0xLjcK");
    assert!(!snapshot["messages"].to_string().contains("private"));
    assert!(invoke_ipc(&main, "confirm_opencode_import", args).is_err());
    assert_eq!(repository.list_sessions().unwrap().len(), 1);
    let old = json!({"path":file,"owner":target,"fromOpencode":true});
    assert!(invoke_ipc(&main, "import_session_file", old).is_err());
    let id = repository.list_sessions().unwrap()[0].id;
    let another = review(&runtime, owner(&key, Some(id)), &file).await;
    invoke_ipc(&main, "cancel_opencode_import", json!({"ticket":another})).unwrap();
    assert!(runtime
        .confirm_opencode_import(owner(&key, Some(id)), another)
        .await
        .is_err());
    assert_eq!(repository.list_sessions().unwrap().len(), 1);
    assert_eq!(std::fs::read_to_string(file).unwrap(), text);
    assert!(provider.requests().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn cancelled_replaced_and_invalid_exports_never_make_a_session() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let key = app.begin_new_thread().await.unwrap().workspace_path;
    let target = || owner(&key, None);
    let (path, text) = source(&fixture);
    assert!(app
        .review_opencode_import_with(target(), |reply| reply(None))
        .await
        .unwrap()
        .is_none());
    let draft = review(&app, target(), &path).await;
    app.begin_new_thread().await.unwrap();
    assert!(app.confirm_opencode_import(target(), draft).await.is_err());
    let first = review(&app, target(), &path).await;
    let second = review(&app, target(), &path).await;
    app.cancel_opencode_import(first).await;
    assert!(app.confirm_opencode_import(target(), first).await.is_err());
    std::fs::write(&path, text.replace("visible", "changed")).unwrap();
    assert!(app.confirm_opencode_import(target(), second).await.is_err());
    std::fs::write(&path, &text).unwrap();
    assert!(app.confirm_opencode_import(target(), second).await.is_err());
    let third = review(&app, target(), &path).await;
    std::fs::rename(&path, path.with_extension("old")).unwrap();
    std::fs::write(&path, &text).unwrap();
    assert!(app.confirm_opencode_import(target(), third).await.is_err());
    std::fs::write(&path, text.replace("JVBERi0xLjcK", "private")).unwrap();
    let invalid = app
        .review_opencode_import_with(target(), |reply| reply(Some(FilePath::Path(path.clone()))))
        .await
        .err()
        .unwrap();
    assert!(!invalid.contains("private"));
    assert!(SqliteRepository::open(import_file_path(&fixture))
        .unwrap()
        .list_sessions()
        .unwrap()
        .is_empty());
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_picker_and_its_receipt_cannot_span_reload_chat_switch_or_external_archive() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let key = app.begin_new_thread().await.unwrap().workspace_path;
    let id = app.new_session().await.unwrap().session.id;
    let target = || owner(&key, Some(id));
    let (path, _) = source(&fixture);
    let (send, receive) = tokio::sync::oneshot::channel();
    let picker = app.clone();
    let pending = target();
    let task = tokio::spawn(async move {
        picker
            .review_opencode_import_with(pending, move |reply| {
                let _ = send.send(reply);
            })
            .await
    });
    let reply = receive.await.unwrap();
    assert!(app
        .review_opencode_import_with(target(), |_| panic!("two pickers"))
        .await
        .is_err());
    app.new_session().await.unwrap();
    app.load_session(&id.to_string()).await.unwrap();
    reply(Some(FilePath::Path(path.clone())));
    assert!(task.await.unwrap().is_err());
    let repository = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    for action in 0..3 {
        let ticket = review(&app, target(), &path).await;
        match action {
            0 => app.disconnect_reviews(false),
            1 => {
                app.begin_new_thread().await.unwrap();
                app.load_session(&id.to_string()).await.unwrap();
            }
            _ => repository.set_session_archived(id, true).unwrap(),
        }
        assert!(
            app.confirm_opencode_import(target(), ticket).await.is_err(),
            "stale case {action}"
        );
    }
    assert_eq!(repository.list_sessions().unwrap().len(), 2);
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}
