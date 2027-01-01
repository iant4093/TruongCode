use super::*;
use opencode_storage::repository::{NewSession, SessionRecord, SqliteRepository};

const CHANGED: &str = "The chat changed. Open it again.";

fn hop(row: &SessionRecord) -> serde_json::Value {
    json!({"id":row.id,"created_at":row.created_at,"parent_id":row.parent_id})
}
fn local(row: &SessionRecord) -> serde_json::Value {
    json!({"sessionId":row.id,"target":{
        "workspace":row.workspace_path,"created_at":row.created_at,"parent_id":row.parent_id
    }})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_picker_cannot_adopt_a_moved_project_or_reused_identity_before_returning_detail() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let here = workspace_key(&fixture.workspace);
    let elsewhere = workspace_key(&fixture.add_workspace("Elsewhere"));
    let shell = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (runtime, _sink) = start_runtime(&fixture).await;
    shell.manage(runtime.clone());
    let win = WebviewWindowBuilder::new(&shell, "main", Default::default())
        .build()
        .unwrap();
    let source = runtime.new_session().await.unwrap().session;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let row = repo
        .create_session(&NewSession::new(&here, CHEAP_MODEL))
        .unwrap();
    let open = |args| invoke_ipc(&win, "load_session", args);
    let mut old = local(&row);
    old["target"]["created_at"] = json!(row.created_at - 1);
    let mut different_parent = local(&row);
    different_parent["target"]["parent_id"] = json!(source.id);
    let mut incomplete = local(&row);
    incomplete["target"]
        .as_object_mut()
        .unwrap()
        .remove("parent_id");
    assert!(open(incomplete).is_err());
    for args in [old, different_parent] {
        assert_eq!(open(args).unwrap_err(), CHANGED);
    }
    repo.move_session_to_workspace(row.id, &elsewhere).unwrap();
    repo.append_message(&Message::text(
        row.id,
        Role::User,
        "Other workspace text",
        1,
    ))
    .unwrap();
    // Neither the stale destination nor its current (but foreign) owner
    // may turn a local picker action into a project switch.
    for request in [
        local(&row),
        local(&repo.get_session(row.id).unwrap().unwrap()),
    ] {
        assert_eq!(open(request).unwrap_err(), CHANGED);
        let current = runtime.bootstrap().await.unwrap();
        assert_eq!(current.workspace_path, here);
        assert_eq!(current.session.unwrap().id, source.id);
        assert!(current.messages.is_empty());
    }
    // The explicit cross-workspace action still supplies a complete snapshot.
    let snapshot = invoke_ipc(&win, "open_session_anywhere", json!({"sessionId":row.id})).unwrap();
    assert_eq!(snapshot["workspace_path"], elsewhere);
    assert_eq!(snapshot["session"]["id"], json!(row.id));
    assert!(non_title_requests(&provider).is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_picker_verifies_both_paths_and_only_follows_a_live_local_family() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let shell = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (runtime, _sink) = start_runtime(&fixture).await;
    shell.manage(runtime.clone());
    let win = WebviewWindowBuilder::new(&shell, "main", Default::default())
        .build()
        .unwrap();
    let home = runtime.new_session().await.unwrap().session;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let root = repo.get_session(home.id).unwrap().unwrap();
    let here = &root.workspace_path;
    let parent = repo
        .create_session(&NewSession::new(here, TEST_MODEL).with_parent_id(root.id))
        .unwrap();
    let sibling = repo
        .create_session(&NewSession::new(here, TEST_MODEL).with_parent_id(root.id))
        .unwrap();
    let other = repo
        .create_session(&NewSession::new(here, TEST_MODEL))
        .unwrap();
    let child = repo
        .create_session(&NewSession::new(here, CHEAP_MODEL).with_parent_id(parent.id))
        .unwrap();
    let request = |to: &SessionRecord, from: Vec<&SessionRecord>, path: Vec<&SessionRecord>| {
        let mut value = local(to);
        value["target"]["worker"] = json!({"from":from.into_iter().map(hop).collect::<Vec<_>>(),
           "to":path.into_iter().map(hop).collect::<Vec<_>>()});
        value
    };
    let open = |args| invoke_ipc(&win, "load_session", args);
    let click = || request(&child, vec![&root], vec![&child, &parent, &root]);
    let mut stale_ancestor = click();
    stale_ancestor["target"]["worker"]["to"][1]["created_at"] = json!(parent.created_at + 1);
    let mut wrong_source = click();
    wrong_source["target"]["worker"]["from"][0]["created_at"] = json!(root.created_at + 1);
    let mut excessive = click();
    excessive["target"]["worker"]["to"] = json!(vec![hop(&child); 129]);
    for bad in [
        stale_ancestor,
        wrong_source,
        excessive,
        request(&other, vec![&root], vec![&other]),
        request(&child, vec![], vec![&child, &parent, &root]),
        request(&child, vec![&root], vec![&child, &root]),
        request(&child, vec![&root], vec![&child, &sibling, &root]),
        request(&child, vec![&sibling, &root], vec![&child, &parent, &root]),
        request(&child, vec![&root], vec![&parent, &root]),
        request(&child, vec![&root], vec![&child, &parent, &root, &root]),
    ] {
        assert_eq!(open(bad).unwrap_err(), CHANGED);
        let current = runtime.bootstrap().await.unwrap();
        assert_eq!(current.session.unwrap().id, home.id);
        assert_eq!(current.workspace_path, *here);
    }
    let earlier = click();
    repo.update_session_title(child.id, "Renamed").unwrap();
    repo.append_message(&Message::text(child.id, Role::Assistant, "Finished", 1))
        .unwrap();
    let shown = open(earlier).unwrap();
    assert_eq!(shown["session"]["id"], json!(child.id));
    assert_eq!(shown["session"]["title"], "Renamed");
    assert_eq!(shown["messages"][0]["session_id"], json!(child.id));
    assert_eq!(open(click()).unwrap_err(), CHANGED);
    let parent_view = open(request(
        &parent,
        vec![&child, &parent, &root],
        vec![&parent, &root],
    ))
    .unwrap();
    assert_eq!(parent_view["session"]["id"], json!(parent.id));
    let sibling_view = open(request(
        &sibling,
        vec![&parent, &root],
        vec![&sibling, &root],
    ))
    .unwrap();
    assert_eq!(sibling_view["session"]["id"], json!(sibling.id));
    assert_eq!(
        open(request(&root, vec![&sibling, &root], vec![&root])).unwrap()["session"]["id"],
        json!(home.id)
    );
    let destination = workspace_key(&fixture.add_workspace("Moved worker family"));
    repo.move_session_to_workspace(root.id, destination)
        .unwrap();
    assert_eq!(open(click()).unwrap_err(), CHANGED);
    assert!(non_title_requests(&provider).is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}
