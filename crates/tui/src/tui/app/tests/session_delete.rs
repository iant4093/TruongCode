use super::*;

#[tokio::test]
async fn saved_session_destination_is_checked_before_deleting_the_active_owner() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let repo = host.runtime.repository.clone();
    let active = host.session_id;
    repo.update_session_title(active, "Active source").unwrap();
    let other = repo
        .create_session(
            &NewSession::new(&host.runtime.workspace_key, "test-cheap").with_title("Other chat"),
        )
        .unwrap();
    let before = repo.list_sessions().unwrap();
    host.state.composer.set_text("unsent draft");
    host.open_sessions();
    host_type(&mut host, "Active source").await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert_eq!(host.delete_review.as_ref().unwrap().root().id, active);
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let original = std::fs::read_to_string(path).unwrap();
    let changed = format!("{original}\n[[models]]\nid='test-cheap'\nprovider='anthropic'\ncontext_window=4096\nmax_output=512\n");
    std::fs::write(path, changed).unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(repo.list_sessions().unwrap(), before);
    assert_eq!(host.session_id, active);
    assert_eq!(host.state.composer.text(), "unsent draft");
    assert_eq!(host.runtime.model.id, "test-model");
    std::fs::write(path, original).unwrap();
    host_key_plain(&mut host, KeyCode::F(5)).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(repo.get_session(active).unwrap().is_none());
    assert_eq!(host.session_id, other.id);
    assert_eq!(host.runner.config().model.id, "test-cheap");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn saved_session_destination_keeps_the_only_chat_if_its_replacement_model_is_ambiguous() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let repo = host.runtime.repository.clone();
    let original = repo
        .update_session_title(host.session_id, "Only chat")
        .unwrap();
    host.state.composer.set_text("keep this");
    host.open_sessions();
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert_eq!(host.delete_review.as_ref().unwrap().root().id, original.id);
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let catalog = std::fs::read_to_string(path).unwrap();
    let duplicate = format!("{catalog}\n[[models]]\nid='test-model'\nprovider='anthropic'\ncontext_window=4096\nmax_output=512\n");
    std::fs::write(path, duplicate).unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, original.id);
    assert_eq!(
        repo.list_sessions().unwrap().as_slice(),
        std::slice::from_ref(&original)
    );
    assert_eq!(host.state.composer.text(), "keep this");
    std::fs::write(path, catalog).unwrap();
    host_key_plain(&mut host, KeyCode::F(5)).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_ne!(host.session_id, original.id);
    assert!(repo.get_session(original.id).unwrap().is_none());
    assert_eq!(repo.list_sessions().unwrap().len(), 1);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_delete_review_binds_parent_worker_and_unseen_transcript_until_explicit_refresh() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let parent = saved_session(&host, "parent", None);
    let worker = saved_session(&host, "worker", Some(parent.id));
    let child = saved_session(&host, "child", Some(worker.id));
    let repo = host.runtime.repository.clone();
    repo.set_session_archived(parent.id, true).unwrap();
    host.open_sessions();
    host_type(&mut host, "worker").await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert_eq!(host.delete_review.as_ref().unwrap().root().id, worker.id);
    repo.update_session_title(parent.id, "new owner title")
        .unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(repo.get_session(worker.id).unwrap().is_some());
    assert!(rendered_screen(&host.state).contains("F5"));
    host_key_plain(&mut host, KeyCode::F(5)).await;
    repo.append_message(&Message::text(
        child.id,
        Role::Assistant,
        "saved after confirmation",
        26,
    ))
    .unwrap();
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert!(repo.get_session(worker.id).unwrap().is_some());
    assert_eq!(repo.load_messages(child.id).unwrap().len(), 1);
    host_key_plain(&mut host, KeyCode::F(5)).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(repo.get_session(child.id).unwrap().is_none());
    assert!(repo.get_session(worker.id).unwrap().is_none());
    assert!(repo.get_session(parent.id).unwrap().is_some());
    assert!(repo.session_archives().unwrap()[&parent.id]);
    assert!(repo.get_session(host.session_id).unwrap().is_some());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_delete_busy_owner_and_foreign_grandchild_leave_history_and_shells_intact() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let worker = saved_session(&host, "worker", Some(host.session_id));
    let repo = host.runtime.repository.clone();
    host.open_sessions();
    host_type(&mut host, "worker").await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    host.state.busy = true;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(repo.get_session(worker.id).unwrap().is_some());
    host.state.busy = false;
    let foreign = repo
        .create_session(&NewSession::new("/different", "test-model").with_parent_id(worker.id))
        .unwrap();
    let shell = Arc::new(ShellEntry::new(
        worker.id,
        host.runtime.workspace_root.clone(),
        "kept",
        None,
    ));
    BackgroundShells::global()
        .register(Arc::clone(&shell))
        .unwrap();
    shell.finish(ShellCompletion {
        status: ShellStatus::Exited,
        exit_code: Some(0),
        signal: None,
        completed_at: opencode_core::now_millis().max(shell.started_at() + 1),
    });
    let count = BackgroundShells::global().pending_notice_count(worker.id);
    assert!(count > 0);
    for key in [KeyCode::Enter, KeyCode::F(5), KeyCode::Enter] {
        host_key_plain(&mut host, key).await;
        assert!(repo.get_session(worker.id).unwrap().is_some());
        assert!(repo.get_session(foreign.id).unwrap().is_some());
        assert_eq!(
            BackgroundShells::global().pending_notice_count(worker.id),
            count
        );
    }
    BackgroundShells::global()
        .shutdown_sessions(&[worker.id], Duration::from_secs(1))
        .await;
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
