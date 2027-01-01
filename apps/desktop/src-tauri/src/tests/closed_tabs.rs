use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closed_tab_recovery_checks_both_identity_fields_before_adopting_a_display() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let here = workspace_key(&fixture.workspace);
    let other = workspace_key(&fixture.add_workspace("Closed tab"));
    let shell = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(shell.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    shell.manage(Arc::clone(&runtime));
    let window = WebviewWindowBuilder::new(&shell, "main", Default::default())
        .build()
        .unwrap();
    let first = runtime.new_session().await.unwrap().session;
    let current = runtime.new_session().await.unwrap().session;
    let child = create_history_child(&fixture, &here, "Worker", first.id);
    let foreign = create_history_session(&fixture, &other, "Old chat");
    let repo =
        opencode_storage::repository::SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let created = |id| repo.get_session(id).unwrap().unwrap().created_at;
    let args = |id, workspace: &str, time| json!({"sessionId":id, "expectedWorkspace":workspace, "expectedCreatedAt":time});
    let open = |value| invoke_ipc(&window, "open_session_anywhere", value);
    for partial in [
        json!({"sessionId": first.id, "expectedWorkspace": here}),
        json!({"sessionId": first.id, "expectedCreatedAt": first.created_at}),
    ] {
        assert!(open(partial)
            .unwrap_err()
            .as_str()
            .unwrap()
            .contains("identity is incomplete"));
    }
    for stale in [
        args(first.id, &here, first.created_at + 1),
        args(child, &here, created(child)),
        args(foreign, &here, created(foreign)),
        args(foreign, &other, created(foreign) + 1),
        args(foreign, "", created(foreign)),
    ] {
        assert_eq!(
            open(stale).unwrap_err(),
            "The closed chat has moved or changed."
        );
        let snapshot = runtime.bootstrap().await.unwrap();
        assert_eq!(snapshot.workspace_path, here);
        assert_eq!(snapshot.session.unwrap().id, current.id);
    }
    // A real intervening move is as stale as a mismatched tab record, even
    // when the moved session now fits the current display runtime.
    let saved = args(foreign, &other, created(foreign));
    repo.move_session_to_workspace(foreign, &here).unwrap();
    assert_eq!(
        open(saved.clone()).unwrap_err(),
        "The closed chat has moved or changed."
    );
    assert_eq!(
        runtime.bootstrap().await.unwrap().session.unwrap().id,
        current.id
    );
    assert_eq!(
        open(args(first.id, &here, first.created_at)).unwrap()["session"]["id"],
        first.id.to_string()
    );
    repo.move_session_to_workspace(foreign, &other).unwrap();
    let opened = open(saved).unwrap();
    assert_eq!(opened["session"]["id"], foreign.to_string());
    assert_eq!(opened["workspace_path"], other);
    // Existing links still follow the ordinary route with no tab metadata.
    assert_eq!(
        open(json!({"sessionId": current.id})).unwrap()["session"]["id"],
        current.id.to_string()
    );
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_tab_lookup_is_bounded_and_title_free_beyond_home_and_rechecks_archives() {
    use opencode_core::message::{Message, Role};
    use opencode_storage::repository::{NewSession, SqliteRepository};
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let here = workspace_key(&fixture.workspace);
    let other = workspace_key(&fixture.add_workspace("Old tab"));
    let shell = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(shell.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    shell.manage(Arc::clone(&runtime));
    let window = WebviewWindowBuilder::new(&shell, "main", Default::default())
        .build()
        .unwrap();
    let live = runtime.new_session().await.unwrap().session;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let old = create_history_session(&fixture, &other, "Private title");
    let birth = repo.get_session(old).unwrap().unwrap().created_at;
    let worker = create_history_child(&fixture, &other, "Worker", old);
    let unavailable = create_history_session(&fixture, &format!("{other}/missing"), "Unavailable");
    let archived = create_history_session(&fixture, &here, "Archived");
    for id in [old, worker, unavailable, archived] {
        repo.append_message(&Message::text(id, Role::User, "Private text", birth))
            .unwrap();
    }
    repo.set_session_archived(archived, true).unwrap();
    for _ in 0..=crate::app::HOME_SESSION_LIMIT {
        repo.create_session(&NewSession::new(&here, TEST_MODEL))
            .unwrap();
    }
    let home = runtime.home_overview().await.unwrap();
    assert!(home.projects.iter().any(|p| p.path == other));
    assert!(!home.sessions.iter().any(|s| s.id == old));
    let lookup = |ids: Value| invoke_ipc(&window, "closed_chat_owners", json!({"sessionIds":ids}));
    let mut ids = vec![old, live.id, worker, unavailable, archived];
    ids.extend((0..5).map(|_| Uuid::new_v4()));
    assert_eq!(
        lookup(json!(ids)).unwrap(),
        json!([{"id":old,"workspace_path":other,"created_at":birth}])
    );
    ids.push(Uuid::new_v4());
    for bad in [
        json!(ids),
        json!([]),
        json!([old, old]),
        json!(["secret text"]),
        json!([old.simple().to_string()]),
        json!([Uuid::nil()]),
    ] {
        assert_eq!(lookup(bad).unwrap_err(), "Invalid closed tab list.");
    }
    repo.set_session_archived(old, true).unwrap();
    assert_eq!(lookup(json!([old])).unwrap(), json!([]));
    assert_eq!(
        invoke_ipc(
            &window,
            "open_session_anywhere",
            json!({
                "sessionId":old,"expectedWorkspace":other,"expectedCreatedAt":birth,
            })
        )
        .unwrap_err(),
        "The closed chat has moved or changed."
    );
    let unchanged = runtime.bootstrap().await.unwrap();
    assert_eq!(unchanged.workspace_path, here);
    assert_eq!(unchanged.session.unwrap().id, live.id);
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewed_archives_require_exact_primary_owners_and_remain_archived_until_replay() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let here = workspace_key(&fixture.workspace);
    let other = workspace_key(&fixture.add_workspace("Archived chats"));
    let shell = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(shell.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    shell.manage(Arc::clone(&runtime));
    let window = WebviewWindowBuilder::new(&shell, "main", Default::default())
        .build()
        .unwrap();
    let live = runtime.new_session().await.unwrap().session;
    let child = create_history_child(&fixture, &here, "Worker", live.id);
    let foreign = create_history_session(&fixture, &other, "Archived");
    let legacy = create_history_session(&fixture, &here, "Local only");
    let repo =
        opencode_storage::repository::SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let created = |id| repo.get_session(id).unwrap().unwrap().created_at;
    let stamp = created(foreign);
    let local_stamp = created(legacy);
    repo.set_session_archived(foreign, true).unwrap();

    let open = |value| invoke_ipc(&window, "open_session_anywhere", value);
    let args = |id, path: &str, at, source: Value| {
        json!({
            "sessionId":id, "expectedWorkspace":path, "expectedCreatedAt":at, "expectedArchived":source
        })
    };
    let explicit = args(foreign, &other, stamp, json!(true));
    let local = args(legacy, &here, local_stamp, json!("legacy"));
    for bad in [
        json!({"sessionId":foreign, "expectedArchived":true}),
        json!({"sessionId":foreign, "expectedWorkspace":other, "expectedArchived":true}),
        json!({"sessionId":foreign, "expectedCreatedAt":stamp, "expectedArchived":true}),
        args(foreign, &here, stamp, json!(true)),
        args(foreign, &other, stamp + 1, json!(true)),
        args(foreign, &other, stamp, json!("true")),
        args(foreign, &other, stamp, json!(false)),
        args(foreign, &other, stamp, json!("legacy")),
        args(legacy, &here, local_stamp, json!(true)),
        args(child, &here, created(child), json!("legacy")),
    ] {
        assert!(open(bad).is_err());
        assert_eq!(
            runtime.bootstrap().await.unwrap().session.unwrap().id,
            live.id
        );
    }
    let opened = open(explicit.clone()).unwrap();
    assert_eq!(opened["session"]["id"], foreign.to_string());
    assert_eq!(opened["workspace_path"], other);
    assert!(repo.session_archives().unwrap()[&foreign]);
    let replay = |value| invoke_ipc(&window, "replay_session_archives", value).unwrap();
    let restore = |root: &str, id, path: &str, at| {
        json!({
            "expectedWorkspace":root, "owners":[[id,path,at]], "archived":false
        })
    };
    assert_eq!(replay(restore(&here, foreign, &other, stamp)), false);
    assert_eq!(replay(restore(&other, foreign, &other, stamp + 1)), false);
    assert_eq!(replay(restore(&other, foreign, &other, stamp)), true);
    assert!(!repo.session_archives().unwrap()[&foreign]);
    assert!(open(explicit).is_err());
    assert!(open(args(foreign, &other, stamp, json!("legacy"))).is_err());
    let selected = open(local.clone()).unwrap();
    assert_eq!(selected["session"]["id"], legacy.to_string());
    assert!(!repo.session_archives().unwrap().contains_key(&legacy));

    let restore_local = |id, path: &str, at| {
        let mut body = restore(&here, id, path, at);
        body["expectedArchived"] = json!("legacy");
        body
    };
    let mut many = restore_local(legacy, &here, local_stamp);
    many["owners"]
        .as_array_mut()
        .unwrap()
        .push(json!([live.id, here, live.created_at]));
    let mut wrong_action = restore_local(legacy, &here, local_stamp);
    wrong_action["archived"] = json!(true);
    for bad in [
        many,
        wrong_action,
        restore_local(child, &here, created(child)),
        restore_local(legacy, &here, local_stamp + 1),
        restore_local(legacy, &other, local_stamp),
        restore_local(foreign, &other, stamp),
        restore(&here, legacy, &here, local_stamp),
    ] {
        assert_eq!(replay(bad), false);
    }
    assert!(!repo.session_archives().unwrap().contains_key(&legacy));
    let once = restore_local(legacy, &here, local_stamp);
    assert_eq!(replay(once.clone()), true);
    assert!(!repo.session_archives().unwrap()[&legacy]);
    assert_eq!(replay(once.clone()), false);
    assert!(open(local).is_err());
    repo.set_session_archived(legacy, true).unwrap();
    assert_eq!(replay(once), false);
    assert!(repo.session_archives().unwrap()[&legacy]);
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}
