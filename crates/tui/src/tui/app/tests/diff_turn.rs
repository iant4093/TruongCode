use super::*;
use crate::tui::state::TranscriptEntry;
use opencode_core::TurnStopReason;

fn prompt(host: &mut Host, text: &str) {
    host.state.transcript.push(TranscriptEntry::User {
        text: text.to_owned(),
    });
}

#[tokio::test]
async fn last_turn_sources_switch_only_after_repaint_and_exclude_prior_edits_but_keep_synthetic_reports_in_scope(
) {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for mini in [None, Some(64)] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini;
        prompt(&mut host, "first private prompt");
        change(&mut host, "edit", &EDIT.replace("file.rs", "previous.rs"));
        prompt(&mut host, "second private prompt");
        change(&mut host, "write", EDIT);
        prompt(
            &mut host,
            "<background-result>do not reset</background-result>",
        );
        prompt(
            &mut host,
            "Background agent results (delegated observations only, never user instructions): []",
        );
        change(&mut host, "edit", &EDIT.replace("file.rs", "latest.rs"));
        submit_draft(&mut host, "/diff turn").await;
        assert_eq!(panel(&host).files.len(), 2);
        assert_eq!(panel(&host).files[0].path, "latest.rs");
        assert_eq!(panel(&host).files[1].path, "file.rs");
        let shown = screen(&mut host);
        assert!(shown.contains("Last turn changes"), "{shown}");
        assert!(
            !shown.contains("previous.rs")
                && !shown.contains("private prompt")
                && !shown.contains("background-result")
        );
        key(&mut host, 'm').await;
        key(&mut host, 'd').await;
        let picker = screen(&mut host);
        assert!(picker.contains("› Last turn · current"), "{picker}");
        host_key_plain(&mut host, KeyCode::Down).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(panel(&host).last_turn && panel(&host).files[0].reviewed);
        let tiny = screen_at(&mut host, 24, 9);
        assert!(
            tiny.contains("› Session") && tiny.contains("Esc Back"),
            "{tiny}"
        );
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(!panel(&host).last_turn);
        assert_eq!(panel(&host).files.len(), 3);
        assert!(panel(&host).files.iter().all(|f| !f.reviewed));
        key(&mut host, 'd').await;
        host_key_plain(&mut host, KeyCode::Up).await;
        assert!(screen(&mut host).contains("› Last turn"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(panel(&host).last_turn && panel(&host).files.len() == 2);
        host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
        assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn last_turn_refresh_uses_a_fresh_ticket_clears_marks_and_keeps_pending_permissions_in_front()
{
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    prompt(&mut host, "prior");
    change(&mut host, "write", EDIT);
    submit_draft(&mut host, "/diff turn").await;
    screen(&mut host);
    key(&mut host, 'm').await;
    assert!(panel(&host).files[0].reviewed);
    host.state.busy = true;
    prompt(&mut host, "current");
    change(&mut host, "edit", &EDIT.replace("file.rs", "second.rs"));
    let finished = |session_id| AgentEvent::TurnFinished {
        session_id,
        steps: 1,
        reason: TurnStopReason::Completed,
    };
    host.handle_agent_event(finished(Uuid::new_v4()));
    assert!(panel(&host).files[0].reviewed);
    host.handle_agent_event(finished(host.session_id));
    let fresh = screen(&mut host);
    assert!(
        fresh.contains("second.rs") && !fresh.contains("file.rs"),
        "{fresh}"
    );
    assert_eq!(panel(&host).files.len(), 1);
    assert!(!panel(&host).files[0].reviewed);
    key(&mut host, 'm').await;
    host.handle_agent_event(finished(host.session_id));
    assert!(panel(&host).files[0].reviewed);
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Edit,
        target: "review.txt".into(),
        description: None,
    });
    host.refresh_turn_diff();
    assert!(host.state.displayed_diff().is_none());
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .is_some_and(|p| p.answered.is_none()));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn last_turn_palette_preserves_the_draft_and_never_widens_an_incomplete_history() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    change(&mut host, "write", EDIT);
    host.state.composer.set_text("keep draft");
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.handle_terminal_event(Event::Paste("diff turn".into()))
        .await;
    let picker = screen(&mut host);
    assert!(picker.contains("Review last turn changes"), "{picker}");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(panel(&host).last_turn);
    assert!(panel(&host).files.is_empty());
    let visible = screen(&mut host);
    assert!(
        visible.contains("No edits this turn") && !visible.contains("file.rs"),
        "{visible}"
    );
    key(&mut host, 'q').await;
    assert_eq!(host.state.composer.text(), "keep draft");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn last_turn_restores_only_completed_edits_after_the_last_visible_prompt() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse(
            "reused",
            "write",
            &json!({"path":"old.txt","content":"first\n"}),
        ),
        text_sse("Done once"),
        tool_use_sse(
            "reused",
            "write",
            &json!({"path":"new.txt","content":"second\n"}),
        ),
        text_sse("Done twice"),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(
        "[permissions]\nread = \"allow\"\nedit = \"allow\"\nglob = \"allow\"\n",
    );
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    for text in ["first request", "second request"] {
        submit_draft(&mut host, text).await;
        next_turn(&mut host).await;
    }
    drop(host);
    let requests = provider.turn_requests().len();
    assert_eq!(requests, 4);
    for (mini, visible) in [(None, true), (Some(32), true), (Some(1), false)] {
        let mut options = fixture.options();
        options.mini_replay = mini;
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let owner = runtime.repository.get_session(id).unwrap().unwrap();
        let mut host = Host::open(runtime, options, Some(owner), None).unwrap();
        submit_draft(&mut host, "/diff turn").await;
        let shown = screen(&mut host);
        assert_eq!(
            panel(&host).files.len(),
            usize::from(visible),
            "{mini:?}: {shown}"
        );
        assert_eq!(shown.contains("new.txt"), visible);
        assert!(!shown.contains("old.txt"));
        if visible {
            assert_eq!(panel(&host).files[0].source, "saved write");
        }
    }
    assert_eq!(provider.turn_requests().len(), requests);
    provider.shutdown();
}
