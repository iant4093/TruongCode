//! Deterministic search boundaries, without relying on scan duration.
use super::*;
use crate::session_search::{SearchGate, SearchRequest, SessionSearchHit};
use opencode_storage::repository::{NewSession, SqliteRepository};
use std::sync::mpsc;
use tokio::sync::oneshot;
use tokio::time::timeout;

fn request(consumer: Uuid, sequence: u64) -> SearchRequest {
    SearchRequest { consumer, sequence }
}

fn open_db(fixture: &WorkspaceFixture) -> SqliteRepository {
    SqliteRepository::open(
        fixture
            .paths
            .data_dir
            .join(opencode_tui::runtime::DB_FILENAME),
    )
    .unwrap()
}

fn add_project(fixture: &WorkspaceFixture, name: &str) -> String {
    opencode_core::normalize_path(
        &opencode_tui::runtime::canonicalize_workspace(&fixture.add_workspace(name)).unwrap(),
    )
}

fn add_match(repository: &SqliteRepository, workspace: &str) -> Uuid {
    repository
        .create_session(&NewSession::new(workspace, TEST_MODEL).with_title("Needle"))
        .unwrap()
        .id
}

#[test]
fn only_a_newer_generation_in_the_same_consumer_and_window_supersedes_work() {
    let gate = SearchGate::default();
    let id = Uuid::new_v4();
    let first = request(id, 1);
    let second = request(id, 2);
    let third = request(id, 3);
    let old = gate.start(Some(("main", first))).unwrap();
    let other = gate.start(Some(("other", first))).unwrap();
    let neighbor = gate
        .start(Some(("main", request(Uuid::new_v4(), 2))))
        .unwrap();
    let legacy = gate.start(None).unwrap();
    let current = gate.start(Some(("main", second))).unwrap();
    assert!(old.check().is_err());
    gate.cancel("main", first).unwrap();
    assert!(gate.start(Some(("main", second))).is_err());
    assert!(gate.start(Some(("main", first))).is_err());
    // A cancel can arrive before the corresponding request starts.
    gate.cancel("main", third).unwrap();
    assert!(gate.start(Some(("main", third))).is_err());
    current.check().unwrap();
    gate.cancel("main", second).unwrap();
    assert!(current.check().is_err());
    other.check().unwrap();
    neighbor.check().unwrap();
    legacy.check().unwrap();
    let fourth = gate.start(Some(("main", request(id, 4)))).unwrap();
    for _ in 0..200 {
        let transient = gate
            .start(Some(("main", request(Uuid::new_v4(), 1))))
            .unwrap();
        transient.check().unwrap();
    }
    gate.cancel("main", request(id, 4)).unwrap();
    assert!(fourth.check().is_err(), "never evict an active generation");
    let mut held = vec![];
    for _ in 0..100 {
        let Ok(task) = gate.start(None) else { break };
        held.push(task);
    }
    assert!(!held.is_empty());
    assert!(gate.start(None).is_err());
    drop(held);
    gate.start(None).unwrap();
}

#[tokio::test]
async fn queued_search_is_cancelled_without_taking_a_worker_or_blocking_the_executor() {
    let gate = SearchGate::default();
    let mut active = Vec::new();
    for _ in 0..2 {
        let task = gate.start(None).unwrap();
        let (reached, wait) = oneshot::channel();
        let (release, paused) = mpsc::channel();
        let worker = tokio::spawn(async move {
            task.run(move |_| {
                reached.send(()).unwrap();
                paused.recv_timeout(EVENT_TIMEOUT).unwrap();
                Ok(())
            })
            .await
        });
        timeout(EVENT_TIMEOUT, wait).await.unwrap().unwrap();
        active.push((release, worker));
    }
    let token = request(Uuid::new_v4(), 1);
    let queued = gate.start(Some(("main", token))).unwrap();
    let waiting = queued.run(|_| -> Result<(), String> { panic!("no worker slot available") });
    tokio::pin!(waiting);
    tokio::select! {
        biased;
        result = &mut waiting => panic!("queued worker ran early: {result:?}"),
        _ = tokio::task::yield_now() => {}
    }
    gate.cancel("main", token).unwrap();
    let cancelled = timeout(EVENT_TIMEOUT, waiting).await;
    for (release, worker) in active {
        release.send(()).unwrap();
        worker.await.unwrap().unwrap();
    }
    assert!(cancelled.unwrap().is_err());
}

type SearchResult = JoinHandle<Result<Vec<SessionSearchHit>, String>>;

async fn pause_search(
    app: &Arc<AppRuntime>,
    workspace: Option<String>,
    request: Option<SearchRequest>,
) -> (mpsc::Sender<()>, SearchResult) {
    let (reached, wait) = oneshot::channel();
    let (release, paused) = mpsc::channel();
    *app.searches.before_delivery.lock().unwrap() = Some(Box::new(move || {
        reached.send(()).unwrap();
        paused.recv_timeout(EVENT_TIMEOUT * 2).unwrap();
    }));
    let app = Arc::clone(app);
    let job = tokio::spawn(async move {
        app.search_sessions_for(
            "needle",
            None,
            workspace.as_deref(),
            request.map(|x| ("main", x)),
        )
        .await
    });
    timeout(EVENT_TIMEOUT, wait).await.unwrap().unwrap();
    (release, job)
}

#[tokio::test]
async fn suspended_search_does_not_block_snapshots_live_sends_or_independent_searches() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("Finished")),
        ScriptedTurn::new(text_turn("Activity summary")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _sink) = start_runtime(&fixture).await;
    let here = app.bootstrap().await.unwrap().workspace_path;
    let id = add_match(&open_db(&fixture), &here);
    let token = request(Uuid::new_v4(), 1);
    let (release, interrupted) = pause_search(&app, None, Some(token)).await;
    let progress = timeout(EVENT_TIMEOUT, async {
        app.bootstrap().await.unwrap();
        let hits = app.search_sessions("needle", None).await.unwrap();
        assert_eq!(hits[0].session.id, id);
        let hits = app
            .search_sessions_for(
                "needle",
                None,
                None,
                Some(("main", request(token.consumer, 2))),
            )
            .await
            .unwrap();
        assert_eq!(hits[0].session.id, id);
        assert_eq!(provider.request_count(), 0);
        let sent = app.send_prompt("keep working").await.unwrap();
        let final_state = wait_until_idle(&app, EVENT_TIMEOUT).await;
        assert_eq!(final_state.session.unwrap().id, sent.session_id);
    })
    .await;
    release.send(()).unwrap();
    progress.unwrap();
    assert!(interrupted.await.unwrap().is_err());
    // The first prompt also schedules one detached title request.
    wait_for_requests(&provider, 2, EVENT_TIMEOUT).await;
    assert_eq!(provider.request_count(), 2);
    assert_eq!(non_title_requests(&provider).len(), 1);
    assert_eq!(title_requests(&provider).len(), 1);
    assert!(provider
        .requests()
        .iter()
        .all(|body| !body.contains("Needle")));
}

#[tokio::test]
async fn delivery_rechecks_moves_archive_choices_and_removed_project_directories() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _sink) = start_runtime(&fixture).await;
    let here = app.bootstrap().await.unwrap().workspace_path;
    let there = add_project(&fixture, "there");
    let elsewhere = add_project(&fixture, "elsewhere");
    let db = open_db(&fixture);
    let stable = add_match(&db, &here);
    let archived = add_match(&db, &here);
    let explicit = add_match(&db, &here);
    let moved = add_match(&db, &here);
    add_match(&db, &there);
    let (release, stale) = pause_search(&app, None, None).await;
    db.move_session_to_workspace(moved, &elsewhere).unwrap();
    db.set_session_archived(archived, true).unwrap();
    db.set_session_archived(explicit, false).unwrap();
    std::fs::remove_dir_all(&there).unwrap();
    release.send(()).unwrap();
    let hits = stale.await.unwrap().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].session.id, stable);
    let (release, scoped) = pause_search(&app, Some(elsewhere.clone()), None).await;
    std::fs::remove_dir_all(&elsewhere).unwrap();
    release.send(()).unwrap();
    assert_eq!(
        scoped.await.unwrap().unwrap_err(),
        "This project is no longer available."
    );
    assert_eq!(provider.request_count(), 0);
}

#[tokio::test]
async fn a_new_runtime_rejects_a_paused_search_from_the_prior_project() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _sink) = start_runtime(&fixture).await;
    let here = app.bootstrap().await.unwrap().workspace_path;
    let there = add_project(&fixture, "there");
    add_match(&open_db(&fixture), &here);
    let (release, stale) = pause_search(&app, None, None).await;
    let switched = timeout(EVENT_TIMEOUT, app.open_workspace(&there)).await;
    release.send(()).unwrap();
    switched.unwrap().unwrap();
    assert_eq!(
        stale.await.unwrap().unwrap_err(),
        "The project changed. Search again."
    );
    assert_eq!(provider.request_count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn search_tokens_are_optional_exact_bounded_and_main_only() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (host, _sink) = start_runtime(&fixture).await;
    app.manage(Arc::clone(&host));
    let make = |label| {
        WebviewWindowBuilder::new(&app, label, Default::default())
            .build()
            .unwrap()
    };
    let main = make("main");
    let settings = make("settings");
    let key = host.bootstrap().await.unwrap().workspace_path;
    add_match(&open_db(&fixture), &key);
    let consumer = Uuid::new_v4();
    let token = |sequence: u64| json!({"consumer":consumer, "sequence":sequence});
    let search = |window, request| {
        invoke_ipc(
            window,
            "search_sessions",
            json!({"query":"needle","request":request}),
        )
    };
    let cancel =
        |window, request| invoke_ipc(window, "cancel_session_search", json!({"request":request}));
    assert!(search(&settings, token(1)).is_err());
    assert!(cancel(&settings, token(1)).is_err());
    assert_eq!(
        search(&main, token(1)).unwrap().as_array().unwrap().len(),
        1
    );
    assert!(search(&main, token(1)).is_err());
    cancel(&main, token(2)).unwrap();
    assert!(search(&main, token(2)).is_err());
    for invalid in [
        json!({"consumer":Uuid::nil(), "sequence":3}),
        json!({"consumer":consumer, "sequence":3, "workspace":key}),
        json!({"consumer":"not-a-uuid", "sequence":3}),
        token(0),
        token(9_007_199_254_740_992),
    ] {
        assert!(search(&main, invalid.clone()).is_err());
        assert!(cancel(&main, invalid).is_err());
    }
    assert_eq!(
        search(&main, token(3)).unwrap().as_array().unwrap().len(),
        1
    );
    assert_eq!(
        invoke_ipc(&main, "search_sessions", json!({"query":"needle"}))
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

fn visibility() -> Value {
    json!({
        "archived": [], "hidden": [], "pinned": [], "omitted": [],
        "showHidden": false, "showArchived": false
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eligible_hits_and_pins_beyond_the_first_fifty_are_ranked_before_the_result_limit() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (host, _sink) = start_runtime(&fixture).await;
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let here = host.bootstrap().await.unwrap().workspace_path;
    let other = add_project(&fixture, "outside scope");
    let db = open_db(&fixture);
    let foreign = add_match(&db, &other);
    db.set_session_archived(foreign, true).unwrap();
    let weak = db
        .create_session(&NewSession::new(here.as_str(), TEST_MODEL).with_title("Single match"))
        .unwrap();
    db.append_message(&Message::new(
        weak.id,
        Role::User,
        vec![MessagePart::text("needle in eligible transcript")],
        1_700_000_000_000,
    ))
    .unwrap();
    let omitted = add_match(&db, &here);
    let private = |kind: &str| {
        db.create_session(
            &NewSession::new(here.as_str(), TEST_MODEL)
                .with_title(format!("needle needle tc-private-sentinel {kind}")),
        )
        .unwrap()
        .id
    };
    let hidden: Vec<_> = (0..55).map(|_| private("hidden")).collect();
    let archived: Vec<_> = (0..55).map(|_| private("archived")).collect();
    for id in &archived[..54] {
        db.set_session_archived(*id, true).unwrap();
    }
    let legacy = invoke_ipc(
        &main,
        "search_sessions",
        json!({"query":"needle","workspace":here}),
    )
    .unwrap();
    assert_eq!(legacy.as_array().unwrap().len(), 50);
    assert!(!legacy.to_string().contains(&weak.id.to_string()));
    let consumer = Uuid::new_v4();
    let search = |sequence: u64, policy: &Value, limit: u32| {
        invoke_ipc(
            &main,
            "search_sessions",
            json!({
                "request": {"consumer":consumer,"sequence":sequence},
                "query":"needle","limit":limit,"workspace":here,"visibility":policy,
            }),
        )
        .unwrap()
    };
    let mut policy = visibility();
    policy["hidden"] = json!(hidden);
    policy["archived"] = json!([archived[54], omitted]);
    policy["pinned"] = json!([hidden[0], archived[0], omitted, foreign]);
    policy["omitted"] = json!([omitted]);
    let only = search(1, &policy, 50);
    assert_eq!(only["hits"].as_array().unwrap().len(), 1);
    assert_eq!(only["hits"][0]["id"], weak.id.to_string());
    assert_eq!(only["hits"][0]["archived"], false);
    assert_eq!(only["hits"][0]["message_matches"], 1);
    assert_eq!(only["archived_count"], 55);
    assert_eq!(only["hidden_count"], 55);
    assert_eq!(only["hits"][0]["workspace_path"], here);
    // The owner path on macOS starts in /private, use the unique title tag.
    let wire = only.to_string();
    assert!(!wire.contains("tc-private-sentinel"));
    for id in hidden
        .iter()
        .chain(archived.iter())
        .chain([&foreign, &omitted])
    {
        assert!(!wire.contains(&id.to_string()));
    }
    policy["showArchived"] = json!(true);
    let shown = search(2, &policy, 1);
    assert_eq!(shown["hits"][0]["id"], archived[0].to_string());
    assert_eq!(shown["hits"][0]["archived"], true);
    assert!(!shown.to_string().contains("tc-private-sentinel hidden"));
    policy["showArchived"] = json!(false);
    policy["showHidden"] = json!(true);
    let shown = search(3, &policy, 1);
    assert_eq!(shown["hits"][0]["id"], hidden[0].to_string());
    assert!(!shown.to_string().contains("tc-private-sentinel archived"));
    for _ in 0..51 {
        add_match(&db, &here);
    }
    policy["showHidden"] = json!(false);
    policy["pinned"] = json!([weak.id]);
    let pinned = search(4, &policy, 50);
    assert_eq!(pinned["hits"].as_array().unwrap().len(), 50);
    assert_eq!(pinned["hits"][0]["id"], weak.id.to_string());
    assert!(pinned["hits"].as_array().unwrap()[1..]
        .iter()
        .all(|hit| hit["title"] == "Needle"));
    assert_eq!(host.bootstrap().await.unwrap().workspace_path, here);
    assert_eq!(provider.request_count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_search_visibility_never_requests_legacy_results_or_consumes_the_token() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (host, _sink) = start_runtime(&fixture).await;
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let here = host.bootstrap().await.unwrap().workspace_path;
    let hidden = add_match(&open_db(&fixture), &here);
    let token = json!({"consumer":Uuid::new_v4(),"sequence":1});
    let body = |policy: &Value| json!({"query":"needle","request":token,"visibility":policy});
    let search = |payload| invoke_ipc(&main, "search_sessions", payload);
    for malformed in [Value::Null, json!({}), json!([]), json!("hidden")] {
        assert!(search(body(&malformed)).is_err());
    }
    assert!(search(json!({"query":"needle","visibility":visibility()})).is_err());
    assert!(search(json!({"query":"needle","request":token,"visiblity":visibility()})).is_err());
    for (key, bad) in [
        ("unknown", json!(true)),
        ("criteria", json!(null)),
        ("criteria", json!({})),
        ("criteria", json!({"since":null,"sort":"relevance"})),
        (
            "criteria",
            json!({"since":null,"end":null,"sort":"relevance"}),
        ),
        (
            "criteria",
            json!({"since":null,"until":null,"sort":"unknown"}),
        ),
        (
            "criteria",
            json!({"since":false,"until":null,"sort":"updated"}),
        ),
        (
            "criteria",
            json!({"since":"2026-02-29","until":null,"sort":"updated"}),
        ),
        (
            "criteria",
            json!({"since":"2025-03-01","until":"2025-02-28","sort":"updated"}),
        ),
        (
            "criteria",
            json!({"since":"2025-03-01T00:00:00Z","until":null,"sort":"updated"}),
        ),
        (
            "criteria",
            json!({"since":null,"until":null,"sort":"updated","extra":true}),
        ),
        ("showHidden", json!("false")),
        ("showArchived", json!(0)),
        ("archived", json!(null)),
        ("hidden", json!([hidden, hidden])),
        ("hidden", json!([42])),
        ("hidden", json!([Uuid::nil()])),
        ("hidden", json!(["FFFFFFFF-FFFF-4FFF-8FFF-FFFFFFFFFFFF"])),
        ("pinned", json!([hidden.simple().to_string()])),
        ("omitted", json!(["/private/path"])),
    ] {
        let mut policy = visibility();
        policy[key] = bad;
        assert!(search(body(&policy)).is_err());
    }
    for (key, max) in [
        ("archived", 8192),
        ("omitted", 8192),
        ("hidden", 500),
        ("pinned", 500),
    ] {
        let mut policy = visibility();
        policy[key] = json!((0..=max).map(|_| Uuid::new_v4()).collect::<Vec<_>>());
        assert!(search(body(&policy)).is_err());
    }
    let mut policy = visibility();
    policy["hidden"] = json!([hidden]);
    assert_eq!(
        search(body(&policy)).unwrap(),
        json!({"hits":[],"hidden_count":1,"archived_count":0})
    );
    assert_eq!(provider.request_count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dated_ipc_search_respects_message_boundaries_scope_order_pins_and_archive_counts() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (host, _sink) = start_runtime(&fixture).await;
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let here = host.bootstrap().await.unwrap().workspace_path;
    let db = open_db(&fixture);
    let outside = add_project(&fixture, "registered but quiet");
    add_match(&db, &outside);
    let mut rows = [add_match(&db, &here), add_match(&db, &here)]
        .map(|id| db.get_session(id).unwrap().unwrap());
    rows.sort_by_key(|row| (row.updated_at, row.created_at, std::cmp::Reverse(row.id)));
    let [older, newer] = rows.map(|row| row.id);
    for (id, time, text) in [
        (older, 86_399_999, "needle too early"),
        (older, 86_400_000, "needle at start"),
        (older, 172_799_999, "needle at end"),
        (older, 172_800_000, "needle too late"),
        (newer, 150_000_000, "needle middle"),
    ] {
        db.append_message(&Message::text(id, Role::User, text, time))
            .unwrap();
    }
    let consumer = Uuid::new_v4();
    let search = |sequence: u64, workspace: &str, policy: &Value, limit: u32| {
        invoke_ipc(
            &main,
            "search_sessions",
            json!({
                "request":{"consumer":consumer,"sequence":sequence},"query":"needle","workspace":workspace,
                "limit":limit,"visibility":policy
            }),
        )
    };
    let mut policy = visibility();
    policy["criteria"] = json!({"since":"1970-01-02","until":"1970-01-02","sort":"relevance"});
    let hits = search(1, &here, &policy, 2).unwrap();
    assert_eq!(hits["hits"][0]["id"], json!(older));
    assert_eq!(hits["hits"][0]["title_matches"], json!(0));
    assert_eq!(hits["hits"][0]["message_matches"], json!(2));
    assert!(!hits.to_string().contains("too early") && !hits.to_string().contains("too late"));
    policy["criteria"]["sort"] = json!("updated");
    let first = search(2, &here, &policy, 1).unwrap();
    assert_eq!(first["hits"], json!([hits["hits"][1]]));
    assert_eq!(first["hits"][0]["id"], json!(newer));
    policy["pinned"] = json!([older]);
    assert_eq!(
        search(3, &here, &policy, 1).unwrap()["hits"],
        json!([hits["hits"][0]])
    );
    db.set_session_archived(older, true).unwrap();
    let remaining = search(4, &here, &policy, 1).unwrap();
    assert_eq!(remaining["hits"], first["hits"]);
    assert_eq!(remaining["archived_count"], json!(1));
    assert_eq!(search(5, &outside, &policy, 1).unwrap()["hits"], json!([]));
    assert!(search(6, "unknown-project", &policy, 1).is_err());
    assert_eq!(provider.request_count(), 0);
}

#[tokio::test]
async fn filtered_counts_are_rechecked_for_archive_move_and_omission_races() {
    use crate::session_search::SearchVisibility;
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, _sink) = start_runtime(&fixture).await;
    let here = host.bootstrap().await.unwrap().workspace_path;
    let there = add_project(&fixture, "elsewhere");
    let db = open_db(&fixture);
    let archived = add_match(&db, &here);
    let moved = add_match(&db, &here);
    let omitted = add_match(&db, &here);
    let both = add_match(&db, &here);
    db.set_session_archived(archived, true).unwrap();
    db.set_session_archived(both, true).unwrap();
    let mut policy = visibility();
    policy["hidden"] = json!([moved, both, omitted]);
    policy["omitted"] = json!([omitted]);
    let body = InvokeBody::Json(json!({"visibility":policy}));
    let filters = SearchVisibility::read(&body, true).unwrap();
    *host.searches.before_delivery.lock().unwrap() = Some(Box::new(move || {
        db.set_session_archived(archived, false).unwrap();
        db.move_session_to_workspace(moved, there).unwrap();
    }));
    let result = host
        .search_sessions_reply(
            "needle",
            Some(1),
            Some(&here),
            Some(("main", request(Uuid::new_v4(), 1))),
            filters,
        )
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(result).unwrap(),
        json!({"hits":[],"archived_count":1,"hidden_count":1})
    );
}
