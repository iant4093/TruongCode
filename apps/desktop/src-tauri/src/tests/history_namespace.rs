use super::*;
use crate::history_namespace::{resolve, startup};
use opencode_storage::repository::SqliteRepository;

fn select(fixture: &WorkspaceFixture, name: &str) -> ConfigPaths {
    fixture
        .paths()
        .clone()
        .with_history_database(format!("history/{name}.db").as_ref())
        .unwrap()
}

#[test]
fn history_namespace_preserves_default_and_isolates_profiles_and_installations_before_setup() {
    let fixture = WorkspaceFixture::new("http://127.0.0.1:1");
    let other = WorkspaceFixture::new("http://127.0.0.1:1");
    let ordinary = fixture.options();
    assert_eq!(startup(None, &ordinary, fixture.workspace_root()), Ok(None));
    let alpha = select(&fixture, "alpha");
    let beta = select(&fixture, "beta");
    let stamp = resolve(&alpha).unwrap().unwrap();
    assert_eq!(stamp.len(), 64);
    assert!(stamp
        .bytes()
        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)));
    assert_ne!(resolve(&beta).unwrap().as_ref(), Some(&stamp));
    assert_ne!(
        resolve(&select(&other, "alpha")).unwrap().as_ref(),
        Some(&stamp)
    );
    assert_eq!(
        startup(
            None,
            &ordinary.with_paths(alpha.clone()),
            fixture.workspace_root()
        )
        .unwrap(),
        Some(stamp)
    );
    assert!(!alpha.history_database_path().exists());
    assert!(!alpha.approval_database_path().exists());
    let mut wrong = alpha;
    wrong.data_dir = fixture.workspace_root().join("unknown");
    let error = resolve(&wrong).unwrap_err();
    assert!(!error.contains("alpha") && !error.contains("unknown"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_local_desktop_surfaces_receive_the_same_opaque_history_namespace() {
    let fixture = WorkspaceFixture::new("http://127.0.0.1:1");
    let selected = select(&fixture, "beta");
    let expected = resolve(&selected).unwrap().unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = AppRuntime::start(fixture.options().with_paths(selected), sink).await;
    app.manage(Arc::clone(&runtime));
    for label in [
        "main",
        "settings",
        "chat-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "browser",
        "chat-abc",
    ] {
        let view = WebviewWindowBuilder::new(&app, label, Default::default())
            .build()
            .unwrap();
        let value = invoke_ipc(&view, "history_namespace", json!({}));
        if matches!(label, "browser" | "chat-abc") {
            assert!(value.is_err());
        } else {
            assert_eq!(value.unwrap(), expected);
            // A renderer cannot ask for a different profile.
            assert_eq!(
                invoke_ipc(&view, "history_namespace", json!({"name":"other"})).unwrap(),
                expected
            );
        }
    }
    runtime.shutdown().await;
}

#[tokio::test]
async fn named_windows_and_rebuilt_workspaces_never_see_default_or_other_profile_chats() {
    let fixture = WorkspaceFixture::new("http://127.0.0.1:1");
    let second = fixture.add_workspace("second");
    let alpha = select(&fixture, "alpha");
    let beta = select(&fixture, "beta");
    let sink = Arc::new(RecordingSink::new());
    let first = AppRuntime::start(fixture.options().with_paths(alpha.clone()), sink.clone()).await;
    assert!(first.bootstrap().await.unwrap().sessions.is_empty());
    let chat = first.new_session().await.unwrap().session;
    let alternate =
        AppRuntime::start(fixture.options().with_paths(beta.clone()), sink.clone()).await;
    assert!(alternate.bootstrap().await.unwrap().sessions.is_empty());
    let unrelated = alternate.new_session().await.unwrap().session;
    let reopened = first
        .open_workspace(second.to_str().unwrap())
        .await
        .unwrap();
    assert_eq!(first.history_namespace, resolve(&alpha));
    assert!(reopened.sessions.iter().all(|row| row.id != unrelated.id));
    let another = first.new_session().await.unwrap().session;
    let db = SqliteRepository::open_existing(alpha.history_database_path())
        .unwrap()
        .unwrap();
    assert!(db.get_session(chat.id).unwrap().is_some());
    assert!(db.get_session(another.id).unwrap().is_some());
    assert!(db.get_session(unrelated.id).unwrap().is_none());
    let ordinary = AppRuntime::start(fixture.options(), sink).await;
    assert_eq!(ordinary.history_namespace, Ok(None));
    assert!(ordinary.bootstrap().await.unwrap().sessions.is_empty());
    for app in [first, alternate, ordinary] {
        app.shutdown().await;
    }
}
