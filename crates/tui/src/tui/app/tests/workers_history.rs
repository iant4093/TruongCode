use super::*;

#[tokio::test]
async fn worker_history_is_an_explicit_snapshot_and_never_interrupts_a_busy_parent() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let root = host.session_id;
    let child = saved_session(&host, "PRIVATE_TITLE", Some(root));
    let db = host.runtime.repository.clone();
    db.append_message(&Message::text(
        child.id,
        Role::User,
        "inspect a unit test",
        10,
    ))
    .unwrap();
    db.append_message(&Message::new(
        child.id,
        Role::Assistant,
        vec![
            MessagePart::text("VISIBLE_WORKER_RESPONSE"),
            MessagePart::reasoning("PRIVATE_REASON", None),
            MessagePart::tool_call(
                "x",
                "PRIVATE_TOOL",
                serde_json::json!({"input":"PRIVATE_FILE"}),
            ),
        ],
        11,
    ))
    .unwrap();
    db.append_message(&Message::text(child.id, Role::Tool, "PRIVATE_RESULT", 12))
        .unwrap();
    host.active_job = Some(53);
    host.state.busy = true;
    host.subtask = Some(ActiveSubtask {
        child_session_id: child.id,
    });
    host.state.composer.set_text("unrelated draft");
    palette(&mut host).await;
    assert!(screen(&mut host).contains("running"));
    key(&mut host, KeyCode::Enter).await;
    key(&mut host, KeyCode::Char('t')).await;
    let details = screen(&mut host);
    assert!(
        details.contains("T Transcript") && !details.contains("VISIBLE_WORKER_RESPONSE"),
        "{details}"
    );
    key(&mut host, KeyCode::Char('t')).await;
    let text = screen(&mut host);
    for want in [
        "Worker transcript",
        "saved only",
        "VISIBLE_WORKER_RESPONSE",
        "inspect a unit test",
        "Tool requested",
        "Tool returned",
    ] {
        assert!(text.contains(want), "{want}: {text}");
    }
    assert!(!text.contains("PRIVATE_"));
    assert!(!format!("{:?}", panel(&host)).contains("VISIBLE_WORKER_RESPONSE"));
    ctrl(&mut host, 'd').await;
    key(&mut host, KeyCode::Enter).await;
    assert!(panel(&host).confirm.is_none());
    db.append_message(&Message::text(child.id, Role::Assistant, "SECOND_STEP", 13))
        .unwrap();
    assert!(!screen(&mut host).contains("SECOND_STEP"));
    key(&mut host, KeyCode::F(5)).await;
    assert!(screen(&mut host).contains("SECOND_STEP"));
    key(&mut host, KeyCode::Esc).await;
    assert!(screen(&mut host).contains("Worker details"));
    key(&mut host, KeyCode::Esc).await;
    assert!(screen(&mut host).contains("Workers · current chat"));
    key(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "unrelated draft");
    assert!(host.state.busy && !host.state.cancelling);
    assert_eq!(host.session_id, root);
    assert_eq!(host.active_job, Some(53));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn worker_history_rechecks_ancestry_policy_and_credentials_at_open_and_refresh() {
    for reason in [
        "replace",
        "archive",
        "credentials",
        "denied",
        "hidden",
        "refresh",
    ] {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        if reason == "denied" {
            fixture.write_global_config("[permissions]\nread = { 'history://**' = 'deny' }\n");
        }
        let mut host = test_host(&fixture).await;
        let root = host.session_id;
        let child = saved_session(&host, "private worker", Some(root));
        let db = host.runtime.repository.clone();
        db.append_message(&Message::text(child.id, Role::Assistant, "WORKER_ONLY", 2))
            .unwrap();
        submit_draft(&mut host, "/workers").await;
        screen(&mut host);
        key(&mut host, KeyCode::Tab).await;
        assert!(screen(&mut host).contains("T Transcript"));
        let mut action = KeyCode::Char('t');
        match reason {
            "replace" => {
                db.delete_session(child.id).unwrap();
                saved_session(&host, "replacement", Some(root));
            }
            "archive" => {
                assert!(db.set_session_archived(child.id, true).is_err());
                db.set_session_archived(root, true).unwrap();
            }
            "credentials" => {
                db.append_message(&Message::new(
                    child.id,
                    Role::Assistant,
                    vec![MessagePart::text("tui-test"), MessagePart::text("-key")],
                    3,
                ))
                .unwrap();
            }
            "hidden" => {
                assert!(fork_picker::draw(&mut host, 40, 9).contains("Enlarge"));
            }
            "refresh" => {
                key(&mut host, action).await;
                assert!(screen(&mut host).contains("WORKER_ONLY"));
                assert!(db.set_session_archived(child.id, true).is_err());
                db.set_session_archived(root, true).unwrap();
                action = KeyCode::F(5);
            }
            _ => {}
        }
        key(&mut host, action).await;
        let text = screen(&mut host);
        assert!(
            !text.contains("WORKER_ONLY")
                && !text.contains("tui-test-key")
                && !text.contains("replacement"),
            "{reason} {text}"
        );
        assert_eq!(host.session_id, root);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }
}

#[tokio::test]
async fn worker_history_scrolls_wide_text_from_the_tail_and_never_renders_control_data() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let child = saved_session(&host, "private topic", Some(host.session_id));
    let db = host.runtime.repository.clone();
    db.append_message(&Message::text(
        child.id,
        Role::User,
        "DANGEROUS\u{202e}TEXT",
        1,
    ))
    .unwrap();
    db.append_message(&Message::text(
        child.id,
        Role::Assistant,
        format!("EARLIEST\n{}\nLATEST", "東京→west ".repeat(90)),
        2,
    ))
    .unwrap();
    submit_draft(&mut host, "/workers").await;
    screen(&mut host);
    key(&mut host, KeyCode::Tab).await;
    screen(&mut host);
    key(&mut host, KeyCode::Char('t')).await;
    let (w, h) = (64, 14);
    let last = fork_picker::draw(&mut host, w, h);
    assert!(
        last.contains("LATEST") && !last.contains("EARLIEST"),
        "{last}"
    );
    for _ in 0..4 {
        key(&mut host, KeyCode::PageUp).await;
        fork_picker::draw(&mut host, w, h);
    }
    let first = fork_picker::draw(&mut host, w, h);
    assert!(
        first.contains("EARLIEST")
            && first.contains("Content omitted")
            && !first.contains("DANGEROUS"),
        "{first}"
    );
    key(&mut host, KeyCode::Tab).await;
    assert!(screen(&mut host).contains("Worker details"));
    provider.shutdown();
}

#[tokio::test]
async fn worker_history_veto_for_a_parent_applies_to_both_ways_of_viewing_a_grandchild() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let initial = test_host(&fixture).await;
    let root = initial.session_id;
    let branch = saved_session(&initial, "branch", Some(root));
    let leaf = saved_session(&initial, "leaf", Some(branch.id));
    let sibling = saved_session(&initial, "sibling", Some(root));
    for row in [&leaf, &sibling] {
        initial
            .runtime
            .repository
            .append_message(&Message::text(
                row.id,
                Role::Assistant,
                "SELECTED_ANSWER",
                3,
            ))
            .unwrap();
    }
    drop(initial);
    fixture.write_global_config(&format!(
        "[permissions.read]\n'history://{}'='deny'\n",
        branch.id
    ));
    for (target, preview) in [(leaf.id, true), (leaf.id, false), (sibling.id, true)] {
        let mut host = test_host(&fixture).await;
        host.load_session(root).await;
        assert_eq!(host.session_id, root);
        submit_draft(&mut host, "/workers").await;
        screen(&mut host);
        for _ in 0..3 {
            if panel(&host).row().unwrap().id == target {
                break;
            }
            key(&mut host, KeyCode::Down).await;
            screen(&mut host);
        }
        assert_eq!(panel(&host).row().unwrap().id, target);
        if preview {
            key(&mut host, KeyCode::Tab).await;
            assert!(screen(&mut host).contains("T Transcript"));
            key(&mut host, KeyCode::Char('t')).await;
        } else {
            key(&mut host, KeyCode::Enter).await;
        }
        let text = screen(&mut host);
        assert_eq!(
            text.contains("SELECTED_ANSWER"),
            target == sibling.id,
            "{text}"
        );
        if target == leaf.id {
            assert!(text.contains("Worker transcript unavailable"), "{text}");
        }
        assert_eq!(host.session_id, root);
        assert!(host.state.pending_permission.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
