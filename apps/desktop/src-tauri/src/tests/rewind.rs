//! The real desktop command must rewind all edits in the chosen turn, even
//! when a later step changes a file that the first write didn't touch.
use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rewind_restores_every_write_in_a_single_desktop_turn() {
    let second = write_tool_turn("two.txt", "second result\n")
        .into_iter()
        .map(|s| s.replace("toolu_desktop_write", "toolu_desktop_write_two"))
        .collect();
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("one.txt", "first result\n")),
        ScriptedTurn::new(second),
        ScriptedTurn::new(text_turn("Both ready.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("one.txt", "before one\n");
    fixture.write_workspace_file("two.txt", "before two\n");
    fixture.write_workspace_file("manual.txt", "initial\n");
    let (runtime, _sink) = start_runtime(&fixture).await;
    let accepted = runtime.send_prompt("edit both files").await.unwrap();
    let mut previous = None;
    for target in ["one.txt", "two.txt"] {
        let deadline = Instant::now() + EVENT_TIMEOUT;
        let permission = loop {
            if let Some(request) = runtime
                .pending_permissions()
                .await
                .into_iter()
                .find(|p| Some(p.id) != previous)
            {
                break request;
            }
            assert!(
                Instant::now() < deadline,
                "no fresh permission for {target}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(permission.session_id, accepted.session_id);
        assert!(
            permission.target.ends_with(target),
            "{:?}",
            permission.target
        );
        previous = Some(permission.id);
        assert!(runtime
            .reply_permission(&permission.id.to_string(), PermissionDecision::Allow)
            .await
            .unwrap());
    }
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(fixture.read_workspace_file("one.txt"), "first result\n");
    assert_eq!(fixture.read_workspace_file("two.txt"), "second result\n");
    let repo = opencode_storage::repository::SqliteRepository::open(
        fixture
            .paths
            .data_dir
            .join(opencode_tui::runtime::DB_FILENAME),
    )
    .unwrap();
    let id = accepted.session_id;
    let messages = repo.load_messages(id).unwrap();
    assert_eq!(
        messages
            .iter()
            .filter(|message| message.role == Role::User)
            .count(),
        1
    );
    assert_eq!(repo.list_snapshots(id).unwrap().len(), 2);
    fixture.write_workspace_file("manual.txt", "outside of this turn\n");
    let result = runtime
        .rewind_session_to_message(&id.to_string(), &messages.last().unwrap().id.to_string())
        .await
        .unwrap();
    assert_eq!(result.session.as_ref().map(|s| s.id), Some(id));
    assert!(result.messages.is_empty());
    assert!(!result.busy);
    assert!(repo.load_messages(id).unwrap().is_empty());
    assert!(repo.list_snapshots(id).unwrap().is_empty());
    assert_eq!(fixture.read_workspace_file("one.txt"), "before one\n");
    assert_eq!(fixture.read_workspace_file("two.txt"), "before two\n");
    assert_eq!(
        fixture.read_workspace_file("manual.txt"),
        "outside of this turn\n"
    );
    runtime.shutdown().await;
}

struct ReviewHost {
    provider: MockProvider,
    fixture: WorkspaceFixture,
    app: Arc<AppRuntime>,
    repository: opencode_storage::repository::SqliteRepository,
    session: Uuid,
    prompt: Uuid,
    workspace: String,
}

impl ReviewHost {
    async fn start(files: &[&str]) -> Self {
        use opencode_core::SnapshotManager;
        let provider = MockProvider::start(vec![]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        fixture.write_workspace_file("edited.txt", "before\n");
        fixture.write_workspace_file("deleted.txt", "deleted content\n");
        let (app, _sink) = start_runtime(&fixture).await;
        let workspace = app.bootstrap().await.unwrap().workspace_path;
        let session = app.new_session().await.unwrap().session.id;
        let db = fixture
            .paths
            .data_dir
            .join(opencode_tui::runtime::DB_FILENAME);
        let repository = opencode_storage::repository::SqliteRepository::open(&db).unwrap();
        let prompt = test_message(
            session,
            Role::User,
            vec![MessagePart::text("change the project")],
            1,
        );
        let answer = test_message(
            session,
            Role::Assistant,
            vec![MessagePart::text("changed")],
            2,
        );
        repository.append_message(&prompt).unwrap();
        repository.append_message(&answer).unwrap();
        let manager = opencode_storage::snapshots::GitSnapshotManager::new(
            fixture.workspace.clone(),
            fixture.state_root.clone(),
            db,
        )
        .unwrap();
        let paths = files
            .iter()
            .map(|name| fixture.workspace.join(name))
            .collect::<Vec<_>>();
        manager.snapshot(session, answer.id, &paths).await.unwrap();
        fixture.write_workspace_file("edited.txt", "after\n");
        fixture.write_workspace_file("new.txt", "created content\n");
        std::fs::remove_file(fixture.workspace.join("deleted.txt")).unwrap();
        Self {
            provider,
            fixture,
            app,
            repository,
            session,
            prompt: prompt.id,
            workspace,
        }
    }
    async fn preview(&self) -> Result<Value, String> {
        self.app
            .prepare_rewind(
                &self.session.to_string(),
                &self.prompt.to_string(),
                Some(&self.workspace),
            )
            .await
            .map(|p| serde_json::to_value(p).unwrap())
    }
    async fn ticket(&self) -> Uuid {
        Uuid::parse_str(self.preview().await.unwrap()["ticket"].as_str().unwrap()).unwrap()
    }
    async fn apply(&self, ticket: Uuid) -> Result<(), String> {
        self.app
            .confirm_rewind(
                &self.session.to_string(),
                &self.prompt.to_string(),
                Some(ticket),
            )
            .await
            .map(|_| ())
    }
    fn unchanged(&self, edited: &str, rows: usize) {
        assert_eq!(self.fixture.read_workspace_file("edited.txt"), edited);
        assert_eq!(
            self.fixture.read_workspace_file("new.txt"),
            "created content\n"
        );
        assert!(!self.fixture.workspace.join("deleted.txt").exists());
        assert_eq!(
            self.repository.load_messages(self.session).unwrap().len(),
            rows
        );
        assert_eq!(
            self.repository.list_snapshots(self.session).unwrap().len(),
            1
        );
    }
    async fn stop(self) {
        self.app.shutdown().await;
        self.provider.shutdown().await;
    }
}

const SPAN: &[&str] = &["edited.txt", "deleted.txt", "new.txt", "absent.txt"];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rewind_previews_all_four_file_actions_and_refuses_a_changed_working_file() {
    let f = ReviewHost::start(SPAN).await;
    let preview = f.preview().await.unwrap();
    assert_eq!(preview["removed_messages"], 2);
    let files = preview["files"].as_array().unwrap();
    assert_eq!(files.len(), 4);
    for (path, action) in [
        ("edited.txt", "restore"),
        ("deleted.txt", "recreate"),
        ("new.txt", "remove"),
        ("absent.txt", "absent"),
    ] {
        assert!(
            files.contains(&json!({"path":path,"action":action})),
            "{preview}"
        );
    }
    f.unchanged("after\n", 2);
    let ticket = Uuid::parse_str(preview["ticket"].as_str().unwrap()).unwrap();
    // A same-length in-place write leaves both the filename and inode intact.
    f.fixture.write_workspace_file("edited.txt", "other\n");
    assert!(f.apply(ticket).await.is_err());
    f.unchanged("other\n", 2);
    f.fixture.write_workspace_file("edited.txt", "after\n");
    assert!(f.apply(ticket).await.is_err());
    f.unchanged("after\n", 2);
    f.apply(f.ticket().await).await.unwrap();
    assert_eq!(f.fixture.read_workspace_file("edited.txt"), "before\n");
    assert_eq!(
        f.fixture.read_workspace_file("deleted.txt"),
        "deleted content\n"
    );
    for name in ["new.txt", "absent.txt"] {
        assert!(!f.fixture.workspace.join(name).exists());
    }
    assert!(f.repository.load_messages(f.session).unwrap().is_empty());
    assert!(f.repository.list_snapshots(f.session).unwrap().is_empty());
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rewind_checks_job_claims_replaced_previews_and_new_project_denials() {
    use opencode_core::background_shells::BackgroundShells;
    let f = ReviewHost::start(SPAN).await;
    let first = f.ticket().await;
    let second = f.ticket().await;
    assert_ne!(first, second);
    assert!(f.apply(first).await.is_err());
    let claim = BackgroundShells::global()
        .claim_workdir(&f.fixture.workspace)
        .unwrap();
    assert_eq!(
        f.apply(second).await.unwrap_err(),
        "Close running terminals and jobs in this workspace before rewinding files."
    );
    assert!(f.preview().await.is_err());
    drop(claim);
    assert!(f.apply(second).await.is_err());
    let ticket = f.ticket().await;
    std::fs::write(
        &f.fixture.paths.project_config,
        "[permissions]\nedit='deny'\n",
    )
    .unwrap();
    assert!(f.apply(ticket).await.is_err());
    assert!(f.preview().await.is_err());
    f.unchanged("after\n", 2);
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rewind_revokes_reviews_on_reload_owner_change_and_later_history() {
    let f = ReviewHost::start(SPAN).await;
    let first = f.ticket().await;
    f.app.disconnect_reviews(false);
    assert!(f.apply(first).await.is_err());
    let second = f.ticket().await;
    f.app.new_session().await.unwrap();
    f.app
        .open_session_anywhere(&f.session.to_string())
        .await
        .unwrap();
    assert!(f.apply(second).await.is_err());
    let third = f.ticket().await;
    f.repository
        .append_message(&test_message(
            f.session,
            Role::User,
            vec![MessagePart::text("keep this later prompt")],
            3,
        ))
        .unwrap();
    assert!(f.apply(third).await.is_err());
    f.unchanged("after\n", 3);
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rewind_refuses_the_entire_span_before_disclosing_protected_paths() {
    let f = ReviewHost::start(&["edited.txt", "credentials.json"]).await;
    assert_eq!(
        f.preview().await.unwrap_err(),
        "Rewind is unavailable for one or more protected files."
    );
    f.unchanged("after\n", 2);
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rewind_rejects_an_external_archive_after_or_before_preview() {
    let f = ReviewHost::start(SPAN).await;
    let ticket = f.ticket().await;
    f.repository.set_session_archived(f.session, true).unwrap();
    assert!(f.apply(ticket).await.is_err());
    assert!(f.preview().await.is_err());
    f.unchanged("after\n", 2);
    f.stop().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rewind_refuses_to_disclose_or_follow_a_replacement_link() {
    let f = ReviewHost::start(SPAN).await;
    let ticket = f.ticket().await;
    let original = f.fixture.workspace.join("edited.txt");
    let other = f.fixture.workspace.parent().unwrap().join("outside.txt");
    std::fs::write(&other, b"outside").unwrap();
    std::fs::remove_file(&original).unwrap();
    std::os::unix::fs::symlink(&other, &original).unwrap();
    assert!(f.apply(ticket).await.is_err());
    assert!(original.is_symlink());
    assert_eq!(std::fs::read(&other).unwrap(), b"outside");
    assert_eq!(
        f.preview().await.unwrap_err(),
        "Rewind is unavailable for one or more protected files."
    );
    assert_eq!(f.repository.load_messages(f.session).unwrap().len(), 2);
    f.stop().await;
}

impl ReviewHost {
    async fn turn_preview(&self) -> Uuid {
        let preview = self
            .app
            .prepare_session_turn_undo(
                &self.session.to_string(),
                &self.prompt.to_string(),
                Some(&self.workspace),
                None,
            )
            .await
            .unwrap();
        let wire = serde_json::to_value(preview).unwrap();
        Uuid::parse_str(wire["ticket"].as_str().unwrap()).unwrap()
    }
    async fn undo_turn(&self, ticket: Uuid) -> Result<Value, String> {
        self.app
            .undo_session_turn(
                &self.session.to_string(),
                &self.prompt.to_string(),
                ticket,
                false,
            )
            .await
            .map(|v| serde_json::to_value(v).unwrap())
    }
    async fn redo_ticket(&self) -> Uuid {
        let undone = self.undo_turn(self.turn_preview().await).await.unwrap();
        Uuid::parse_str(undone["redo"]["ticket"].as_str().unwrap()).unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_undo_never_falls_back_to_permanent_rewind_or_accepts_a_permanent_ticket() {
    let f = ReviewHost::start(SPAN).await;
    let permanent = f.ticket().await;
    assert!(f.undo_turn(permanent).await.is_err());
    f.unchanged("after\n", 2);
    let reversible = f.turn_preview().await;
    assert!(f.apply(reversible).await.is_err());
    assert!(f.undo_turn(reversible).await.is_err());
    let cancelled = f.turn_preview().await;
    f.app.discard_rewind(cancelled).await;
    assert!(f.undo_turn(cancelled).await.is_err());
    let stale = f.turn_preview().await;
    f.app.disconnect_reviews(false);
    assert!(f.undo_turn(stale).await.is_err());
    f.unchanged("after\n", 2);
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_undo_ipc_returns_an_inverse_scope_no_hidden_bodies_and_exactly_one_redo() {
    const PREPARE: &str = "prepare_session_turn_undo";
    const UNDO: &str = "undo_session_turn";
    const REDO: &str = "redo_session_turn";
    const DISCARD: &str = "discard_turn_redo";
    let f = ReviewHost::start(SPAN).await;
    let prior = f.repository.load_messages(f.session).unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&f.app));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let args = json!({"sessionId":f.session,"messageId":f.prompt,"expectedWorkspace":f.workspace});
    let plan = invoke_ipc(&main, PREPARE, args.clone()).unwrap();
    let ticket = &plan["ticket"];
    let confirm = json!({"sessionId":f.session,"messageId":f.prompt,"ticket":ticket});
    for label in ["settings", "chat-side"] {
        let other = WebviewWindowBuilder::new(&app, label, Default::default())
            .build()
            .unwrap();
        for (command, payload) in [
            (PREPARE, args.clone()),
            (UNDO, confirm.clone()),
            (REDO, json!({"sessionId":f.session,"ticket":ticket})),
            (DISCARD, json!({"ticket":ticket})),
        ] {
            assert_eq!(
                invoke_ipc(&other, command, payload).unwrap_err(),
                "This command is unavailable from this window."
            );
        }
    }
    let undone = invoke_ipc(&main, UNDO, confirm.clone()).unwrap();
    assert_eq!(undone.as_object().unwrap().len(), 2);
    assert_eq!(undone["snapshot"]["messages"], json!([]));
    assert_eq!(undone["snapshot"]["session"]["id"], json!(f.session));
    let redo = &undone["redo"];
    assert_eq!(redo.as_object().unwrap().len(), 3);
    assert_eq!(redo["restored_messages"], 2);
    assert_ne!(&redo["ticket"], ticket);
    assert_eq!(
        redo["files"],
        json!([
            {"path":"edited.txt","action":"restore"},
            {"path":"deleted.txt","action":"remove"},
            {"path":"new.txt","action":"recreate"},
            {"path":"absent.txt","action":"absent"},
        ])
    );
    assert!(!undone.to_string().contains("change the project"));
    assert!(!undone.to_string().contains("created content"));
    assert!(invoke_ipc(&main, UNDO, confirm).is_err());
    assert!(invoke_ipc(&main, REDO, json!({"sessionId":f.session,"ticket":ticket})).is_err());
    let redo_args = json!({"sessionId":f.session,"ticket":redo["ticket"]});
    assert!(invoke_ipc(
        &main,
        REDO,
        json!({"sessionId":Uuid::new_v4(),"ticket":redo["ticket"]})
    )
    .is_err());
    assert_eq!(f.fixture.read_workspace_file("edited.txt"), "before\n");
    assert!(!f.fixture.workspace.join("new.txt").exists());
    let restored = invoke_ipc(&main, REDO, redo_args.clone()).unwrap();
    assert_eq!(restored["messages"][0]["id"], json!(f.prompt));
    assert!(invoke_ipc(&main, REDO, redo_args).is_err());
    assert_eq!(f.repository.load_messages(f.session).unwrap(), prior);
    f.unchanged("after\n", 2);
    assert_eq!(f.provider.request_count(), 0);
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_undo_redo_fails_closed_on_owner_discard_project_archive_or_message_change() {
    for change in 0..6 {
        let f = ReviewHost::start(SPAN).await;
        let ticket = f.redo_ticket().await;
        match change {
            0 => f.app.disconnect_reviews(false),
            1 => f.app.discard_turn_redo(ticket).await,
            2 => f
                .fixture
                .write_workspace_file("edited.txt", "unrelated edit"),
            3 => f.repository.set_session_archived(f.session, true).unwrap(),
            4 => f
                .fixture
                .write_workspace_file("opencode.toml", "[permissions]\nedit='deny'\n"),
            _ => {
                f.repository
                    .append_message(&test_message(
                        f.session,
                        Role::User,
                        vec![MessagePart::text("later chat")],
                        10,
                    ))
                    .unwrap();
            }
        }
        let messages = f.repository.load_messages(f.session).unwrap();
        assert!(
            f.app
                .redo_session_turn(&f.session.to_string(), ticket, false)
                .await
                .is_err(),
            "case {change}"
        );
        assert_eq!(f.repository.load_messages(f.session).unwrap(), messages);
        assert_eq!(
            f.fixture.read_workspace_file("edited.txt"),
            if change == 2 {
                "unrelated edit"
            } else {
                "before\n"
            }
        );
        assert!(!f.fixture.workspace.join("new.txt").exists());
        f.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_undo_redo_keeps_a_busy_job_safe_and_revokes_the_receipt_when_leaving_the_chat() {
    use opencode_core::background_shells::BackgroundShells;
    let f = ReviewHost::start(SPAN).await;
    let ticket = f.redo_ticket().await;
    let claim = BackgroundShells::global()
        .claim_workdir(&f.fixture.workspace)
        .unwrap();
    assert_eq!(
        f.app
            .redo_session_turn(&f.session.to_string(), ticket, false)
            .await
            .unwrap_err(),
        "Close running terminals and jobs in this workspace before rewinding files."
    );
    drop(claim);
    f.app
        .redo_session_turn(&f.session.to_string(), ticket, false)
        .await
        .unwrap();
    f.unchanged("after\n", 2);
    let ticket = f.redo_ticket().await;
    f.app.new_session().await.unwrap();
    f.app
        .open_session_anywhere(&f.session.to_string())
        .await
        .unwrap();
    assert!(f
        .app
        .redo_session_turn(&f.session.to_string(), ticket, false)
        .await
        .is_err());
    assert_eq!(f.fixture.read_workspace_file("edited.txt"), "before\n");
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_undo_oversized_file_has_actionable_failure_and_no_ticket() {
    let f = ReviewHost::start(SPAN).await;
    let path = f.fixture.workspace.join("edited.txt");
    let earlier = f.turn_preview().await;
    let saved = f.fixture.workspace.join("saved.txt");
    std::fs::rename(&path, &saved).unwrap();
    std::fs::File::create_new(&path).unwrap();
    let len = 64 * 1024 * 1024 + 1;
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(len)
        .unwrap();
    let result = f
        .app
        .prepare_session_turn_undo(
            &f.session.to_string(),
            &f.prompt.to_string(),
            Some(&f.workspace),
            None,
        )
        .await;
    assert_eq!(
        result.err().as_deref(),
        Some("This selection is too large for Undo. Choose fewer turns and try again.")
    );
    assert_eq!(std::fs::metadata(&path).unwrap().len(), len);
    std::fs::remove_file(&path).unwrap();
    std::fs::rename(&saved, &path).unwrap();
    assert!(f.undo_turn(earlier).await.is_err());
    f.unchanged("after\n", 2);
    f.stop().await;
}

impl ReviewHost {
    fn keep_args(&self) -> Value {
        use sha2::{Digest, Sha256};
        let row = self.repository.get_session(self.session).unwrap().unwrap();
        json!({
            "sessionId":self.session,
            "messageId":self.prompt,
            "keepFiles":{
                "expectedWorkspace":self.workspace,
                "sessionCreatedAt":row.created_at,
                "messageCreatedAt":1,
                "sha256":format!("{:x}",Sha256::digest(b"change the project"))
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keep_files_undo_and_redo_require_their_own_confirmations_and_never_revisit_edits() {
    use opencode_core::background_shells::BackgroundShells;
    const PREPARE: &str = "prepare_session_turn_undo";
    const UNDO: &str = "undo_session_turn";
    const REDO: &str = "redo_session_turn";
    let f = ReviewHost::start(SPAN).await;
    let prior = f.repository.load_messages(f.session).unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&f.app));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let args = f.keep_args();
    for (key, value) in [
        ("sessionCreatedAt", json!(0)),
        ("messageCreatedAt", json!(2)),
        ("sha256", json!("0".repeat(64))),
        ("expectedWorkspace", json!("another project")),
    ] {
        let mut invalid = args.clone();
        invalid["keepFiles"][key] = value;
        assert!(invoke_ipc(&main, PREPARE, invalid).is_err());
    }
    let mut ambiguous = args.clone();
    ambiguous["expectedWorkspace"] = json!(f.workspace);
    assert!(invoke_ipc(&main, PREPARE, ambiguous).is_err());
    let file_ticket = f.turn_preview().await;
    let confirm = |ticket: &Value| json!({"sessionId":f.session,"messageId":f.prompt,"keepFiles":{"ticket":ticket}});
    assert!(invoke_ipc(&main, UNDO, confirm(&json!(file_ticket))).is_err());
    let plan = invoke_ipc(&main, PREPARE, args.clone()).unwrap();
    let first = plan["ticket"].as_str().unwrap().parse().unwrap();
    assert!(f.undo_turn(first).await.is_err());
    let plan = invoke_ipc(&main, PREPARE, args.clone()).unwrap();
    let second = plan["ticket"].as_str().unwrap().parse().unwrap();
    assert!(f.apply(second).await.is_err());
    f.unchanged("after\n", 2);
    let claim = BackgroundShells::global()
        .claim_workdir(&f.fixture.workspace)
        .unwrap();
    assert!(invoke_ipc(&main, PREPARE, args.clone()).is_err());
    drop(claim);
    // The normal review cannot treat this directory as the original file.
    let edited = f.fixture.workspace.join("edited.txt");
    std::fs::remove_file(&edited).unwrap();
    std::fs::create_dir(&edited).unwrap();
    assert!(f.preview().await.is_err());
    let plan = invoke_ipc(&main, PREPARE, args.clone()).unwrap();
    let ticket = &plan["ticket"];
    assert_eq!(
        plan,
        json!({"ticket":ticket,"removed_messages":2,"files":[],"keeps_files":true})
    );
    let mut ambiguous = confirm(ticket);
    ambiguous["ticket"] = ticket.clone();
    assert!(invoke_ipc(&main, UNDO, ambiguous).is_err());
    f.fixture
        .write_workspace_file("new.txt", "changed after preview");
    let undone = invoke_ipc(&main, UNDO, confirm(ticket)).unwrap();
    assert_eq!(undone["snapshot"]["messages"], json!([]));
    assert!(!undone.to_string().contains("change the project"));
    assert!(!undone.to_string().contains("edited.txt"));
    let redo = &undone["redo"]["ticket"];
    assert_eq!(
        undone["redo"],
        json!({"ticket":redo,"restored_messages":2,"files":[],"keeps_files":true})
    );
    assert_ne!(ticket, redo);
    assert!(edited.is_dir());
    assert_eq!(
        f.fixture.read_workspace_file("new.txt"),
        "changed after preview"
    );
    assert!(invoke_ipc(&main, UNDO, confirm(ticket)).is_err());
    assert!(invoke_ipc(&main, PREPARE, args).is_err());
    assert!(invoke_ipc(&main, REDO, json!({"sessionId":f.session,"ticket":redo})).is_err());
    let confirm = json!({"sessionId":f.session,"keepFiles":{"ticket":redo}});
    let claim = BackgroundShells::global()
        .claim_workdir(&f.fixture.workspace)
        .unwrap();
    assert!(invoke_ipc(&main, REDO, confirm.clone()).is_err());
    drop(claim);
    f.fixture
        .write_workspace_file("deleted.txt", "rewritten after undo");
    invoke_ipc(&main, REDO, confirm.clone()).unwrap();
    assert!(invoke_ipc(&main, REDO, confirm).is_err());
    assert_eq!(f.repository.load_messages(f.session).unwrap(), prior);
    assert_eq!(f.repository.list_snapshots(f.session).unwrap().len(), 1);
    assert!(edited.is_dir());
    assert_eq!(
        f.fixture.read_workspace_file("new.txt"),
        "changed after preview"
    );
    assert_eq!(
        f.fixture.read_workspace_file("deleted.txt"),
        "rewritten after undo"
    );
    assert_eq!(f.provider.request_count(), 0);
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keep_files_invalidates_after_document_replacement_or_a_pending_redo() {
    let f = ReviewHost::start(SPAN).await;
    let session = f.session.to_string();
    let message = f.prompt.to_string();
    let review = || {
        f.app.prepare_session_turn_undo(
            &session,
            &message,
            None,
            Some(serde_json::from_value(f.keep_args()["keepFiles"].clone()).unwrap()),
        )
    };
    let plan = serde_json::to_value(review().await.unwrap()).unwrap();
    f.app.disconnect_reviews(false);
    let ticket = plan["ticket"].as_str().unwrap().parse().unwrap();
    assert!(f
        .app
        .undo_session_turn(&session, &message, ticket, true)
        .await
        .is_err());
    f.unchanged("after\n", 2);
    // Undo a later request. The original prompt still exists and would
    // otherwise be eligible, but its undo would replace the pending redo.
    let later = test_message(f.session, Role::User, vec![MessagePart::text("next")], 3);
    f.repository.append_message(&later).unwrap();
    let id = later.id.to_string();
    let review_later = f
        .app
        .prepare_session_turn_undo(&session, &id, Some(&f.workspace), None)
        .await
        .unwrap();
    let ticket = serde_json::to_value(review_later).unwrap()["ticket"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let reply = f
        .app
        .undo_session_turn(&session, &id, ticket, false)
        .await
        .unwrap();
    let ticket = serde_json::to_value(reply).unwrap()["redo"]["ticket"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    f.unchanged("after\n", 2);
    assert!(review().await.is_err());
    f.app
        .redo_session_turn(&session, ticket, false)
        .await
        .unwrap();
    f.unchanged("after\n", 3);
    f.stop().await;
}
