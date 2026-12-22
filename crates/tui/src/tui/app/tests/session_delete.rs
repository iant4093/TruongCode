use super::*;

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
