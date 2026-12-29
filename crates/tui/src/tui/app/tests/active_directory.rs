//! Directory changes are local to one live chat. A rejected or cancelled
//! change must leave its real, private turn redo usable after the job ends.
use super::{
    active_compaction::{reserve_redo, seed},
    *,
};

async fn redo(host: &mut Host) {
    for ch in "/redo turn".chars() {
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Char(ch),
            KeyModifiers::NONE,
        )))
        .await;
    }
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    )))
    .await;
    let page = fork_picker::draw(host, 108, 28);
    assert!(page.contains("Ctrl+Y Redo"), "{page}");
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('y'),
        KeyModifiers::CONTROL,
    )))
    .await;
    assert!(host.turn_redo.is_none() && host.state.turn_redo.is_none());
}

#[tokio::test]
async fn manual_cd_keeps_real_redo_through_refusal_denial_failure_and_cancellation() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions.read]\n'**/target'='ask'\n");
    fixture.write_workspace_file("target/file", "ok");
    let mut host = test_host(&fixture).await;
    seed(&mut host);
    let session = host.session_id;
    let repo = host.runtime.repository.clone();
    let root = host.runtime.workspace_key.clone();
    let history = repo.load_messages(session).unwrap();
    let receipt = reserve_redo(&mut host).await;

    // Even a host effect reaching us without its direct draft has no authority.
    host.execute_effect(Effect::ChangeDirectory {
        session,
        path: Some("target".into()),
    })
    .await;
    assert!(host.active_job.is_none() && host.turn_redo.is_some());
    assert_eq!(host.state.turn_redo, Some(receipt));

    for (path, expected) in [
        ("missing", "inside this workspace"),
        ("target", "denied"),
        ("target", "cancelled"),
    ] {
        submit_draft(&mut host, &format!("/cd {path}")).await;
        let job = host.active_job.unwrap();
        assert!(host.turn_redo.is_none() && host.state.turn_redo.is_none());
        host.expire_turn_redo();
        host.finish_user_shell(
            job.wrapping_sub(1),
            session,
            NoticeKind::Success,
            "stale".into(),
        );
        assert_eq!(host.active_job, Some(job));
        if path == "target" {
            let cancel = expected == "cancelled";
            answer_read_prompt(
                &mut host,
                &format!("{root}/target"),
                if cancel { 'x' } else { 'n' },
            )
            .await;
            if cancel {
                host.execute_effect(Effect::CancelTurn).await;
            }
        }
        let notice = finish_local_command(&mut host).await;
        assert!(notice.contains(expected), "{notice}");
        assert_eq!(repo.session_directory(session, &root).unwrap(), None);
        assert_eq!(repo.load_messages(session).unwrap(), history[..2]);
        assert!(host.turn_redo.is_some() && host.directory_redo.is_none());
        assert_eq!(host.state.turn_redo, Some(receipt));
    }
    redo(&mut host).await;
    assert_eq!(repo.load_messages(session).unwrap(), history);
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn manual_cd_checks_chat_ownership_before_and_after_cancelled_runner_recovery() {
    let provider = MockAnthropic::start().await;
    for pending in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions.read]\n'**/target'='ask'\n");
        fixture.write_workspace_file("target/file", "ok");
        let mut host = test_host(&fixture).await;
        seed(&mut host);
        let session = host.session_id;
        let repo = host.runtime.repository.clone();
        let root = host.runtime.workspace_key.clone();
        let receipt = reserve_redo(&mut host).await;
        if pending {
            submit_draft(&mut host, "/cd target").await;
            answer_read_prompt(&mut host, &format!("{root}/target"), 'x').await;
        }
        repo.update_session_mode(session, AgentMode::Plan).unwrap();
        if pending {
            host.execute_effect(Effect::CancelTurn).await;
            assert!(finish_local_command(&mut host).await.contains("cancelled"));
        } else {
            host.runner.cancel();
            submit_draft(&mut host, "/cd target").await;
            assert_eq!(host.state.composer.text(), "/cd target");
        }
        assert_eq!(
            repo.get_session(session).unwrap().unwrap().mode,
            AgentMode::Plan
        );
        assert_eq!(repo.session_directory(session, &root).unwrap(), None);
        assert!(host.active_job.is_none() && host.runner.is_cancelled());
        assert!(host.turn_redo.is_some());
        assert_eq!(host.state.turn_redo, Some(receipt));
    }
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn manual_cd_success_consumes_the_receipt_and_cannot_replay_a_late_failure() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file("target/file", "ok");
    let mut host = test_host(&fixture).await;
    seed(&mut host);
    reserve_redo(&mut host).await;
    let session = host.session_id;
    host.runner.cancel();
    submit_draft(&mut host, "/cd target").await;
    let job = host.active_job.unwrap();
    let target = format!("{}/target", host.runtime.workspace_key);
    answer_read_prompt(&mut host, &target, 'y').await;
    assert!(finish_local_command(&mut host)
        .await
        .contains("Working directory"));
    host.finish_user_shell(job, session, NoticeKind::Warning, "stale".into());
    assert!(
        host.turn_redo.is_none() && host.state.turn_redo.is_none() && host.directory_redo.is_none()
    );
    assert_eq!(
        host.runtime
            .repository
            .session_directory(session, &host.runtime.workspace_key)
            .unwrap()
            .as_deref(),
        Some("target")
    );
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}
