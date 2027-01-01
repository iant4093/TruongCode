//! Exercise the real command boundary, using a second client to change
//! ownership deterministically after Git returns and during save dialogs.
use super::*;
use opencode_storage::{repository::SqliteRepository, review::SessionReview};
use std::fs;

mod context;
mod paging;

struct Workbench {
    fixture: WorkspaceFixture,
    provider: MockProvider,
    runtime: Arc<AppRuntime>,
    main: WebviewWindow<MockRuntime>,
    app: tauri::App<MockRuntime>,
    session: Uuid,
    workspace: String,
    output: TempDir,
}

impl Workbench {
    async fn start() -> Self {
        Self::with_text("before\n", "visible\n").await
    }

    async fn with_text(before: &str, after: &str) -> Self {
        let provider = MockProvider::start(vec![]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        fixture.write_workspace_file("app.txt", before);
        fixture.write_workspace_file("other.txt", "elsewhere\n");
        init_git_workspace(&fixture.workspace);
        fixture.write_workspace_file("app.txt", after);
        fixture.write_workspace_file("other.txt", "second\n");
        let app = crate::with_commands(mock_builder())
            .build(mock_context_with_updater_plugin())
            .expect("app");
        let (runtime, _) = start_runtime(&fixture).await;
        app.manage(runtime.clone());
        let main = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("main");
        let session = runtime.new_session().await.expect("session").session.id;
        let workspace = workspace_key(&fixture.workspace);
        Self {
            fixture,
            provider,
            runtime,
            main,
            app,
            session,
            workspace,
            output: TempDir::new().expect("output"),
        }
    }

    fn query(&self, source: &str) -> Value {
        json!({"source": source, "sessionId": self.session, "expectedWorkspace": self.workspace})
    }

    fn review(&self) -> Value {
        invoke_ipc(&self.main, "review_changes", self.query("uncommitted")).expect("review")
    }

    fn prepare(&self, review: &Value, scope: Value) -> Result<Value, Value> {
        invoke_ipc(
            &self.main,
            "prepare_review_export",
            json!({"reviewTicket":review["review_ticket"], "scope":scope}),
        )
    }

    fn all(&self, review: &Value) -> Value {
        self.prepare(review, json!({"kind":"all"}))
            .expect("before dialog")
    }

    fn destination(&self) -> PathBuf {
        self.output.path().join("review.patch")
    }

    fn save(&self, ticket: &Value) -> Result<Value, Value> {
        invoke_ipc(
            &self.main,
            "export_reviewed_patch",
            json!({"saveTicket":ticket,"path":self.destination()}),
        )
    }

    fn assert_untouched(&self) {
        assert_eq!(
            fs::read_to_string(self.destination()).expect("output"),
            "untouched"
        );
        assert_eq!(
            fs::read_dir(self.output.path())
                .expect("output directory")
                .count(),
            1
        );
    }

    async fn close(self) {
        self.runtime.shutdown().await;
        self.provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn display_bound_review_requires_the_exact_owner_and_main_window() {
    let host = Workbench::start().await;
    let args = host.query("uncommitted");
    for (key, wrong) in [
        ("sessionId", Value::Null),
        ("sessionId", json!(Uuid::new_v4())),
        ("expectedWorkspace", json!("")),
        ("expectedWorkspace", json!("other")),
        (
            "filesTarget",
            json!({"expectedWorkspace":host.workspace,"statusTicket":Uuid::new_v4(),"path":"app.txt"}),
        ),
    ] {
        let mut query = args.clone();
        query[key] = wrong;
        assert!(invoke_ipc(&host.main, "review_changes", query).is_err());
    }
    let legacy = invoke_ipc(
        &host.main,
        "review_changes",
        json!({"source":"uncommitted"}),
    )
    .expect("legacy");
    assert!(legacy.get("review_ticket").is_none());
    let review = host.review();
    assert!(Uuid::parse_str(review["review_ticket"].as_str().expect("ticket")).is_ok());
    assert!(!review.to_string().contains(&host.workspace));
    let ticket = host.all(&review);
    for label in [
        crate::settings_window::LABEL,
        "browser-6",
        "chat-00112233445566778899aabbccddeeff",
        "mcp-preview",
    ] {
        let child = WebviewWindowBuilder::new(&host.app, label, Default::default())
            .build()
            .expect("child");
        for command in [
            "review_changes",
            "review_page",
            "review_session",
            "read_review_context",
            "prepare_review_export",
            "export_reviewed_patch",
            "export_review_patch",
        ] {
            assert_eq!(
                invoke_ipc(&child, command, json!({})).expect_err("restricted"),
                "This command is unavailable from this window."
            );
        }
    }
    host.runtime
        .begin_new_thread()
        .await
        .expect("no active session");
    assert!(host.save(&ticket).is_err());
    assert!(invoke_ipc(&host.main, "review_changes", args).is_err());
    let fresh = invoke_ipc(
        &host.main,
        "review_changes",
        json!({"source":"uncommitted","expectedWorkspace":host.workspace,"sessionId":null}),
    )
    .expect("fresh draft");
    assert_eq!(fresh["session_id"], json!(Uuid::nil()));
    let ticket = host.all(&fresh);
    host.runtime
        .begin_new_thread()
        .await
        .expect("another draft");
    assert!(
        host.save(&ticket).is_err(),
        "empty drafts have different owners"
    );
    let next = invoke_ipc(
        &host.main,
        "review_changes",
        json!({"source":"uncommitted","expectedWorkspace":host.workspace,"sessionId":null}),
    )
    .expect("new draft");
    let ticket = host.all(&next);
    host.runtime.new_session().await.expect("session");
    assert!(host.save(&ticket).is_err());
    assert!(!host.destination().exists());
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_shot_save_exports_only_the_reviewed_scope_and_cancellation_consumes_it() {
    let host = Workbench::start().await;
    let review = host.review();
    for bad in [
        Value::Null,
        json!({}),
        json!({"kind":"all","path":"other.txt"}),
        json!({"kind":"file"}),
        json!({"kind":"file","path":" app.txt"}),
        json!({"kind":"file","path":"unknown.txt"}),
    ] {
        assert!(host.prepare(&review, bad.clone()).is_err(), "{bad}");
    }
    let first = host.all(&review);
    let single = host
        .prepare(&review, json!({"kind":"file","path":"app.txt"}))
        .expect("file");
    assert!(host.save(&first).is_err());
    assert!(!host.destination().exists());
    let result = host.save(&single).expect("one file");
    assert_eq!(result["files"], 1);
    let loaded: SessionReview = serde_json::from_value(review.clone()).expect("review");
    let expected =
        crate::review_patch::assemble_review_patch(&loaded.files, Some("app.txt")).expect("exact");
    assert_eq!(
        fs::read_to_string(host.destination()).expect("text"),
        expected.text
    );
    assert!(expected.text.contains("+visible"));
    assert!(!expected.text.contains("+second"));
    assert!(host.save(&single).is_err(), "no replay");
    let cancel = host.all(&review);
    assert_eq!(
        invoke_ipc(
            &host.main,
            "export_reviewed_patch",
            json!({"saveTicket":cancel,"path":null})
        )
        .expect("cancel"),
        Value::Null
    );
    assert!(host.save(&cancel).is_err());
    let all = host.all(&review);
    assert_eq!(host.save(&all).expect("whole")["files"], 2);
    let expected = crate::review_patch::assemble_review_patch(&loaded.files, None).expect("whole");
    assert_eq!(
        fs::read_to_string(host.destination()).expect("whole"),
        expected.text
    );
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_changes_before_or_during_dialog_never_replace_the_destination() {
    let host = Workbench::start().await;
    fs::write(host.destination(), "untouched").expect("sentinel");
    let review = host.review();
    host.fixture.write_workspace_file("app.txt", "changed\n");
    assert!(host.prepare(&review, json!({"kind":"all"})).is_err());
    host.assert_untouched();

    // Identical path, counts, status and file length. Only the content changes.
    let review = host.review();
    let ticket = host
        .prepare(&review, json!({"kind":"file","path":"app.txt"}))
        .expect("preflight");
    host.fixture.write_workspace_file("app.txt", "another\n");
    assert!(host.save(&ticket).is_err());
    host.assert_untouched();
    host.fixture.write_workspace_file("app.txt", "changed\n");
    assert!(host.save(&ticket).is_err());

    let prior = host.all(&review);
    let branch = invoke_ipc(&host.main,"review_changes",json!({
        "expectedWorkspace":host.workspace,"sessionId":host.session,"source":"branch","base":"main","ignoreWhitespace":true
    })).expect("branch");
    assert!(host.save(&prior).is_err());
    assert!(host.prepare(&review, json!({"kind":"all"})).is_err());
    let ticket = host.all(&branch);
    host.runtime.disconnect_reviews(false);
    assert!(host.save(&ticket).is_err());
    host.assert_untouched();

    let ticket = host.all(&host.review());
    let other = host.fixture.add_workspace("second-workspace");
    host.runtime
        .open_workspace(&workspace_key(&other))
        .await
        .expect("switch workspace");
    assert!(host.save(&ticket).is_err());
    host.assert_untouched();
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_client_moving_or_deleting_a_row_during_a_read_disqualifies_the_result() {
    let host = Workbench::start().await;
    fs::write(host.destination(), "untouched").expect("sentinel");
    let other = host.fixture.add_workspace("other-project");
    init_git_workspace(&other);
    fs::write(other.join("other.txt"), "different project contents\n").expect("other");
    let other = workspace_key(&other);
    let db = import_file_path(&host.fixture);
    let repo = SqliteRepository::open(&db).expect("client");
    let id = host.session;
    let move_row = || {
        let destination = other.clone();
        let location = db.clone();
        move || {
            SqliteRepository::open(location)
                .expect("client")
                .move_session_to_workspace(id, destination)
                .expect("move");
        }
    };
    for source in ["session", "uncommitted", "branch"] {
        host.runtime.after_review_read(move_row()).await;
        let failure =
            invoke_ipc(&host.main, "review_changes", host.query(source)).expect_err("post-read");
        assert!(failure.to_string().contains("review changed"), "{failure}");
        assert!(!failure.to_string().contains(&other));
        // This is the displayed session, even on the otherwise explicit
        // legacy route. A move cannot silently redirect it.
        for requested in [None, Some(id.to_string())] {
            let moved = host
                .runtime
                .review_changes("uncommitted", None, requested.as_deref(), false)
                .await
                .expect_err("moved active");
            assert!(!moved.contains(&other));
        }
        repo.move_session_to_workspace(id, host.workspace.clone())
            .expect("restore");
    }
    let different = create_history_session(
        &host.fixture,
        &other,
        "A deliberate cross-project selection",
    );
    let query = json!({"source":"uncommitted","sessionId":different});
    let result = invoke_ipc(&host.main, "review_changes", query.clone()).expect("explicit owner");
    assert!(result["files"][0]["diff"]
        .as_str()
        .expect("other diff")
        .contains("different project contents"));
    assert!(result.get("review_ticket").is_none());
    let mut guarded = query.clone();
    guarded["expectedWorkspace"] = json!(host.workspace);
    assert!(invoke_ipc(&host.main, "review_changes", guarded).is_err());
    let location = db.clone();
    host.runtime
        .after_review_read(move || {
            assert!(SqliteRepository::open(location)
                .expect("client")
                .delete_session(different)
                .expect("delete"));
        })
        .await;
    let mut legacy = query;
    legacy["path"] = json!(host.destination());
    assert!(invoke_ipc(&host.main, "export_review_patch", legacy).is_err());
    host.assert_untouched();

    let ticket = host.all(&host.review());
    host.runtime.after_review_read(move_row()).await;
    assert!(host.save(&ticket).is_err(), "move after post-dialog read");
    host.assert_untouched();
    repo.move_session_to_workspace(id, host.workspace.clone())
        .expect("restore again");
    let ticket = host.all(&host.review());
    assert!(repo.delete_session(id).expect("delete active"));
    assert!(host.save(&ticket).is_err());
    host.assert_untouched();
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replaced_repository_with_identical_review_does_not_inherit_a_save() {
    let host = Workbench::start().await;
    let mut review = host.review();
    let ticket = host.all(&review);
    let root = &host.fixture.workspace;
    fs::rename(root.join(".git"), host.output.path().join("original")).expect("move repository");
    host.fixture.write_workspace_file("app.txt", "before\n");
    host.fixture
        .write_workspace_file("other.txt", "elsewhere\n");
    init_git_workspace(root);
    host.fixture.write_workspace_file("app.txt", "visible\n");
    host.fixture.write_workspace_file("other.txt", "second\n");
    let current = invoke_ipc(
        &host.main,
        "review_changes",
        json!({"source":"uncommitted"}),
    )
    .expect("same bytes");
    review
        .as_object_mut()
        .expect("object")
        .remove("review_ticket");
    assert_eq!(current, review);
    assert!(host.save(&ticket).is_err());
    assert!(!host.destination().exists());
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn working_tree_ipc_requires_exact_commands_at_open_and_after_the_save_dialog() {
    use opencode_tui::cli::committed::WORKTREE_UNAVAILABLE;
    let host = Workbench::start().await;
    fs::write(host.destination(), "untouched").unwrap();
    let root = &host.fixture.workspace;
    let initial = host.fixture.read_workspace_file("opencode.toml");
    let head = t68_git(root, &["rev-parse", "HEAD"]);
    let index = fs::read(root.join(".git/index")).unwrap();
    for reference in ["HEAD", head.as_str()] {
        let command = format!(
            "git diff --no-color --no-ext-diff --no-textconv --ignore-submodules=all \
             -M -C --find-copies-harder --relative --unified=3 --src-prefix=a/ --dst-prefix=b/ \
             {reference} -- app.txt"
        );
        let denied = format!("{initial}\n[permissions]\nshell = {{ '{command}' = 'deny' }}\n");
        let first = host.review();
        let wire = first.to_string();
        for private in [&head, &command, "--no-textconv", "core.longpaths", "issued"] {
            assert!(!wire.contains(private), "{private}");
        }
        let ticket = host.all(&first);
        let config = root.join("opencode.toml");
        host.runtime
            .after_review_read(move || fs::write(config, denied).unwrap())
            .await;
        assert_eq!(
            host.save(&ticket).unwrap_err(),
            "The review changed. Refresh Review and try again."
        );
        host.assert_untouched();
        let failure =
            invoke_ipc(&host.main, "review_changes", host.query("uncommitted")).unwrap_err();
        assert_eq!(failure, WORKTREE_UNAVAILABLE);
        assert!(!failure.to_string().contains(reference));
        host.fixture.write_workspace_file("opencode.toml", &initial);
    }
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn working_tree_export_rejects_identical_content_after_head_moves_during_or_after_review() {
    let host = Workbench::start().await;
    fs::write(host.destination(), "untouched").unwrap();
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
    assert_ne!(old, new);
    let first = host.review();
    let ticket = host.all(&first);
    t68_git(root, &["update-ref", "refs/heads/main", &new]);
    assert_eq!(
        host.save(&ticket).unwrap_err(),
        "The review changed. Refresh Review and try again."
    );
    host.assert_untouched();
    let second = host.review();
    assert_eq!(first["files"], second["files"]);
    let ticket = host.all(&second);
    let change = root.clone();
    host.runtime
        .after_review_read(move || {
            t68_git(&change, &["update-ref", "refs/heads/main", &old]);
        })
        .await;
    assert_eq!(
        host.save(&ticket).unwrap_err(),
        "The review changed. Refresh Review and try again."
    );
    host.assert_untouched();
    assert_eq!(first["files"], host.review()["files"]);
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn working_tree_legacy_explicit_owner_obeys_the_target_projects_local_denials() {
    let host = Workbench::start().await;
    let root = host.fixture.add_workspace("distinct-repo");
    let config = root.join("opencode.toml");
    fs::write(
        &config,
        "[permissions]\nread = { 'private.txt' = 'deny' }\n",
    )
    .unwrap();
    init_git_workspace(&root);
    fs::write(root.join("private.txt"), "confidential contents\n").unwrap();
    fs::write(root.join("public.txt"), "intentional visibility\n").unwrap();
    let other = create_history_session(&host.fixture, &workspace_key(&root), "Different checkout");
    let query = json!({"source":"uncommitted","sessionId":other});
    let displayed = invoke_ipc(&host.main, "review_changes", query).unwrap();
    assert!(displayed.get("review_ticket").is_none());
    let wire = displayed.to_string();
    assert!(wire.contains("intentional visibility"));
    assert!(!wire.contains("private.txt") && !wire.contains("confidential contents"));
    host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_review_reads_live_snapshots_and_hides_invalid_stored_paths_at_ipc() {
    let host = Workbench::start().await;
    let db = SqliteRepository::open(import_file_path(&host.fixture)).unwrap();
    let request = host.query("session");
    let clean = invoke_ipc(&host.main, "review_changes", request.clone()).unwrap();
    assert_eq!(clean["files"], json!([]));
    db.insert_snapshot(&opencode_core::SnapshotRecord {
        id: Uuid::new_v4(),
        session_id: host.session,
        message_id: Uuid::new_v4(),
        git_tree_oid: "0".repeat(40),
        files: vec!["../PRIVATE_REVIEW_PATH".into()],
        created_at: 10,
    })
    .unwrap();
    let error = invoke_ipc(&host.main, "review_changes", request)
        .unwrap_err()
        .to_string();
    assert!(error.contains("Refresh Review"), "{error}");
    assert!(!error.contains("PRIVATE_REVIEW_PATH"));
    assert_eq!(db.list_snapshots(host.session).unwrap().len(), 1);
    assert_eq!(host.fixture.read_workspace_file("app.txt"), "visible\n");
    drop(db);
    host.close().await;
}
