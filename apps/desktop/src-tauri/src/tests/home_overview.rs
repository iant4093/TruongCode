use super::*;
use crate::app::{order_home_sessions, HOME_SESSION_LIMIT};
use crate::dto::HomePageAnchor;
use opencode_storage::repository::{NewSession, SessionRecord, SqliteRepository};

fn tied_roots(count: usize) -> Vec<SessionRecord> {
    (1..=count)
        .rev()
        .map(|index| SessionRecord {
            id: Uuid::from_u128(index as u128),
            parent_id: None,
            title: format!("Private title {index}"),
            workspace_path: "/project".into(),
            mode: AgentMode::Build,
            model_id: TEST_MODEL.into(),
            created_at: 10,
            updated_at: 20,
        })
        .collect()
}

#[test]
fn tied_primary_metadata_pages_preserve_every_id_in_both_directions() {
    let db = Path::new("profile.db");
    let page = |rows: &mut [SessionRecord], anchor: Option<&HomePageAnchor>| {
        order_home_sessions("/project", db, None, rows, anchor)
    };
    let mut full = tied_roots(HOME_SESSION_LIMIT);
    assert_eq!(page(&mut full, None).unwrap(), None);
    let mut rows = tied_roots(HOME_SESSION_LIMIT * 2 + 1);
    let first = page(&mut rows, None).unwrap().unwrap();
    assert_eq!(first.offset, 0);
    assert!(first.newer.is_none());
    assert_eq!(rows[HOME_SESSION_LIMIT].id.as_u128(), 201);
    let second = page(&mut rows, first.older.as_ref()).unwrap().unwrap();
    assert_eq!(second.offset, HOME_SESSION_LIMIT);
    let third = page(&mut rows, second.older.as_ref()).unwrap().unwrap();
    assert_eq!(third.offset, HOME_SESSION_LIMIT * 2);
    assert!(third.older.is_none());
    assert_eq!(
        page(&mut rows, third.newer.as_ref()).unwrap().unwrap(),
        second
    );
    assert_eq!(
        page(&mut rows, second.newer.as_ref()).unwrap().unwrap(),
        first
    );
    assert!(page(&mut full, first.older.as_ref()).is_err());
}

#[test]
fn global_rows_offer_a_separate_project_anchor_only_for_a_complete_first_page() {
    let db = Path::new("profile.db");
    let global = |rows: &mut [SessionRecord]| {
        order_home_sessions("/owner", db, None, rows, None)
            .unwrap()
            .unwrap()
    };
    let mut roots = tied_roots(202);
    roots[1].workspace_path = "/elsewhere".into(); // #201
    let first = global(&mut roots);
    let scoped = first.project_older.unwrap();
    assert_ne!(first.older.unwrap(), scoped);
    let mut local = tied_roots(202);
    local.remove(1);
    let page = order_home_sessions("/owner", db, Some("/project"), &mut local, Some(&scoped))
        .unwrap()
        .unwrap();
    assert_eq!(page.offset, HOME_SESSION_LIMIT);
    assert!(page.project_older.is_none());
    assert!(order_home_sessions("/owner", db, None, &mut local, Some(&scoped)).is_err());
    roots[201].workspace_path = "/elsewhere".into();
    assert!(global(&mut roots).project_older.is_none()); // Exactly 200 local roots
    roots[0].workspace_path = "/elsewhere".into();
    roots[200].workspace_path = "/project".into();
    roots[201].workspace_path = "/project".into();
    assert!(global(&mut roots).project_older.is_none()); // More than 200 but mixed first page
}

#[test]
fn anchors_reject_changed_profile_owner_scope_order_metadata_and_duplicate_ids() {
    let db = Path::new("profile.db");
    let mut rows = tied_roots(202);
    let first = order_home_sessions("/owner", db, None, &mut rows, None)
        .unwrap()
        .unwrap();
    let next = first.older.unwrap();
    let encoded = serde_json::to_string(&next).unwrap();
    for text in ["profile", "owner", "project", "Private title"] {
        assert!(!encoded.contains(text));
    }
    for (owner, path, scope) in [
        ("/owner", Path::new("other.db"), None),
        ("/other", db, None),
        ("/owner", db, Some("/project")),
    ] {
        assert!(order_home_sessions(owner, path, scope, &mut rows, Some(&next)).is_err());
    }
    let check = |mut changed: Vec<SessionRecord>, anchor: &HomePageAnchor| {
        assert!(order_home_sessions("/owner", db, None, &mut changed, Some(anchor)).is_err());
    };
    let mut invalid = next.clone();
    invalid.offset = 0;
    check(rows.clone(), &invalid);
    let mut edited = rows.clone();
    edited[199].title.push('!');
    check(edited, &next);
    let mut moved = rows.clone();
    moved[200].workspace_path = "/elsewhere".into();
    check(moved, &next);
    let mut replaced = rows.clone();
    replaced[1].created_at += 1;
    check(replaced, &next);
    let mut reordered = rows.clone();
    reordered[200].updated_at += 1;
    check(reordered, &next);
    let mut duplicate = rows.clone();
    duplicate[200].id = rows[199].id;
    check(duplicate, &next);
    rows.remove(199);
    check(rows, &next);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ipc_pages_foreign_roots_without_workers_messages_or_workspace_changes() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let here = workspace_key(&fixture.workspace);
    let foreign = workspace_key(&fixture.add_workspace("Quiet project"));
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    app.manage(Arc::clone(&runtime));
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let first = create_history_session(&fixture, &foreign, "Older");
    repo.append_message(&Message::text(first, Role::User, "Private message", 1))
        .unwrap();
    let worker = create_history_child(&fixture, &foreign, "Worker", first);
    for _ in 0..HOME_SESSION_LIMIT {
        repo.create_session(&NewSession::new(&foreign, TEST_MODEL))
            .unwrap();
    }
    let request = |args| invoke_ipc(&window, "get_home_overview", args);
    let start = request(json!({"workspace": foreign})).unwrap();
    assert_eq!(start["workspace_path"], here);
    assert_eq!(start["projects"][0]["session_count"], 201);
    assert_eq!(
        start["sessions"].as_array().unwrap().len(),
        HOME_SESSION_LIMIT
    );
    let older = &start["page"]["older"];
    let global = request(json!({})).unwrap();
    assert_eq!(global["page"]["project_older"], *older);
    assert_ne!(global["page"]["older"], *older);
    assert!(start["page"].get("project_older").is_none());
    let next = json!({"workspace": foreign, "anchor": older});
    let last = request(next.clone()).unwrap();
    assert_eq!(last["page"]["offset"], 200);
    assert_eq!(last["page"]["stamp"], older["stamp"]);
    assert_eq!(last["page"]["newer"]["stamp"], start["page"]["stamp"]);
    assert!(last["page"].get("older").is_none());
    assert_eq!(last["sessions"].as_array().unwrap().len(), 1);
    let id = Uuid::parse_str(last["sessions"][0]["id"].as_str().unwrap()).unwrap();
    assert_ne!(id, worker);
    for page in [&start, &last] {
        assert!(!page.to_string().contains("Private message"));
        assert!(!page.to_string().contains(&worker.to_string()));
    }
    // Archive flags are a visibility overlay and never change raw page boundaries.
    repo.set_session_archived(id, true).unwrap();
    assert_eq!(request(next.clone()).unwrap(), last);
    assert_eq!(
        request(json!({"workspace":foreign,"anchor":last["page"]["newer"]})).unwrap(),
        start
    );
    for wrong in [
        json!({"anchor": older}),
        json!({"workspace": here, "anchor": older}),
        json!({"workspace":foreign,"anchor":{"offset":201,"stamp":older["stamp"]}}),
        json!({"workspace":foreign,"anchor":{"offset":200,"stamp":"private"}}),
        json!({"workspace":foreign,"anchor":{"offset":200,"stamp":older["stamp"],"path":here}}),
    ] {
        assert!(request(wrong).is_err());
    }
    repo.update_session_title(id, "Changed").unwrap();
    assert!(request(next).is_err());
    assert_eq!(runtime.bootstrap().await.unwrap().workspace_path, here);
    runtime.shutdown().await;
    provider.shutdown().await;
}
