use super::*;
use opencode_storage::review::MAX_REVIEW_FILES;

fn adjacent(host: &Workbench, review: &Value, direction: &str) -> Result<Value, Value> {
    invoke_ipc(
        &host.main,
        "review_page",
        json!({
            "reviewTicket": review["review_ticket"], "direction":direction
        }),
    )
}

fn fill(host: &Workbench) {
    // Two tracked changes sort on either side of a page of new files.
    for i in 1..MAX_REVIEW_FILES {
        host.fixture
            .write_workspace_file(&format!("middle-{i:03}"), "new\n");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paging_replaces_tickets_and_exports_only_the_loaded_patch() {
    let host = Workbench::start().await;
    let ordinary = host.review();
    assert!(ordinary.get("page").is_none());
    assert!(adjacent(&host, &ordinary, "next").is_err());
    fill(&host);
    let first = host.review();
    assert_eq!(first["page"], json!({"number":1,"has_more":true}));
    assert_eq!(first["files"].as_array().unwrap().len(), MAX_REVIEW_FILES);
    assert!(first.get("next_page").is_none());
    for direction in ["previous", "last", "Next"] {
        assert!(adjacent(&host, &first, direction).is_err());
    }
    let save = host.all(&first);
    let last = adjacent(&host, &first, "next").unwrap();
    assert_eq!(last["page"], json!({"number":2,"has_more":false}));
    assert_ne!(first["review_ticket"], last["review_ticket"]);
    assert_eq!(last["session_id"], first["session_id"]);
    assert_eq!(last["files"].as_array().unwrap().len(), 1);
    assert_eq!(last["files"][0]["path"], "other.txt");
    assert_eq!(last["totals"]["truncated"], true);
    assert!(last.get("next_page").is_none());
    assert!(!last.to_string().contains("middle-"));
    assert!(adjacent(&host, &first, "next").is_err());
    assert!(adjacent(&host, &last, "next").is_err());
    assert!(host.save(&save).is_err());
    assert!(!host.destination().exists());
    assert!(host
        .prepare(&last, json!({"kind":"file","path":"app.txt"}))
        .is_err());
    let save = host.all(&last);
    let receipt = host.save(&save).unwrap();
    assert_eq!(receipt["files"], 1);
    let text = fs::read_to_string(host.destination()).unwrap();
    assert!(text.contains("other.txt") && text.contains("+second"));
    assert!(!text.contains("middle-") && !text.contains("app.txt"));
    let again = adjacent(&host, &last, "previous").unwrap();
    assert_eq!(again["page"], first["page"]);
    assert_eq!(again["files"], first["files"]);
    assert_ne!(again["review_ticket"], first["review_ticket"]);
    assert!(adjacent(&host, &last, "previous").is_err());
    let next = adjacent(&host, &again, "next").unwrap();
    fs::remove_file(host.fixture.workspace.join("middle-001")).unwrap();
    let now = adjacent(&host, &next, "previous").unwrap();
    assert_eq!(now["page"], json!({"number":1,"has_more":false}));
    assert_eq!(now["totals"]["truncated"], true);
    let fresh = host.review();
    assert!(fresh.get("page").is_none());
    assert_eq!(fresh["totals"]["truncated"], false);
    host.fixture.write_workspace_file("middle-001", "new\n");
    let refreshed = host.review();
    assert_eq!(refreshed["page"]["has_more"], true);
    host.runtime.new_session().await.unwrap();
    assert!(adjacent(&host, &refreshed, "next").is_err());
    assert!(adjacent(&host, &again, "next").is_err());
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paging_rejects_a_different_head_before_or_during_a_read_even_if_the_files_match() {
    let host = Workbench::start().await;
    fill(&host);
    let root = &host.fixture.workspace;
    let old = t68_git(root, &["rev-parse", "HEAD"]);
    let new = t68_git(
        root,
        &[
            "-c",
            "user.name=Review Test",
            "-c",
            "user.email=review@example.invalid",
            "commit-tree",
            "HEAD^{tree}",
            "-p",
            "HEAD",
            "-m",
            "same tree",
        ],
    );
    let first = host.review();
    t68_git(root, &["update-ref", "refs/heads/main", &new]);
    assert!(adjacent(&host, &first, "next").is_err());
    let current = host.review();
    assert_eq!(current["files"], first["files"]);
    let change = root.clone();
    host.runtime
        .after_review_read(move || {
            t68_git(&change, &["update-ref", "refs/heads/main", &old]);
        })
        .await;
    assert!(adjacent(&host, &current, "next").is_err());
    assert!(host.prepare(&current, json!({"kind":"all"})).is_err());
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paging_can_leave_an_empty_snapshot_page_and_rejects_a_changed_baseline() {
    use opencode_core::SnapshotManager;
    let host = Workbench::start().await;
    let manager = opencode_storage::snapshots::GitSnapshotManager::new(
        host.fixture.workspace.clone(),
        host.fixture.state_root.clone(),
        import_file_path(&host.fixture),
    )
    .unwrap();
    let paths: Vec<_> = (0..=MAX_REVIEW_FILES)
        .map(|n| host.fixture.workspace.join(format!("path-{n:04}")))
        .collect();
    manager
        .snapshot(host.session, Uuid::new_v4(), &paths)
        .await
        .unwrap();
    let last = paths.last().unwrap();
    fs::write(last, "on second page\n").unwrap();
    let first = invoke_ipc(&host.main, "review_changes", host.query("session")).unwrap();
    assert_eq!(first["files"], json!([]));
    assert_eq!(first["page"], json!({"number":1,"has_more":true}));
    let tail = adjacent(&host, &first, "next").unwrap();
    assert_eq!(tail["files"].as_array().unwrap().len(), 1);
    assert_eq!(
        tail["files"][0]["path"],
        format!("path-{MAX_REVIEW_FILES:04}")
    );
    assert_eq!(tail["page"], json!({"number":2,"has_more":false}));
    assert_eq!(first["baseline"], tail["baseline"]);
    manager
        .snapshot(host.session, Uuid::new_v4(), std::slice::from_ref(last))
        .await
        .unwrap();
    assert!(adjacent(&host, &tail, "previous").is_err());
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paging_git_comparisons_keeps_base_and_whitespace_and_exports_only_reviewed_commits() {
    let host = Workbench::start().await;
    let root = &host.fixture.workspace;
    t68_git(root, &["checkout", "-q", "-b", "topic"]);
    for i in 1..MAX_REVIEW_FILES {
        fs::write(root.join(format!("middle-{i:03}.bin")), [0, 2, 3]).unwrap();
    }
    t68_commit(root, "many changes");
    host.fixture
        .write_workspace_file("other.txt", "local only\n");
    for source in ["branch", "committed"] {
        let mut query = host.query(source);
        query["base"] = json!("refs/heads/main");
        query["ignoreWhitespace"] = json!(true);
        let first = invoke_ipc(&host.main, "review_changes", query).unwrap();
        assert_eq!(first["page"]["has_more"], true);
        let last = adjacent(&host, &first, "next").unwrap();
        assert_eq!(last["page"], json!({"number":2,"has_more":false}));
        assert_eq!(last["source"], source);
        assert_eq!(last["base"], first["base"]);
        assert_eq!(last["ignore_whitespace"], true);
        assert_eq!(last["files"].as_array().unwrap().len(), 1);
        assert_eq!(last["files"][0]["path"], "other.txt");
        let ticket = host.all(&last);
        host.save(&ticket).unwrap();
        let patch = fs::read_to_string(host.destination()).unwrap();
        assert_eq!(patch.contains("+local only"), source == "branch");
        assert_eq!(patch.contains("+second"), source == "committed");
        assert!(!patch.contains("middle-"));
    }
    host.close().await;
}
