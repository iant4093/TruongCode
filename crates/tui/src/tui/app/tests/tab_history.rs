use super::fork_picker::draw;
use super::live_turns::{new_tab, wait_for_tab};
use super::*;
use crate::tui::state::TabAction;

async fn history(host: &mut Host, forward: bool) {
    host.tab_action(host.session_id, TabAction::History { forward })
        .await;
}

async fn palette(host: &mut Host, query: &str) {
    host_key(host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.state.handle_paste(query);
    assert!(matches!(host.state.overlay, Overlay::Palette(_)));
    host_key_plain(host, KeyCode::Enter).await;
}

async fn padded_tab_lookup(closed: bool) {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let decoy = host.session_id;
    host.new_session();
    let target = host.session_id;
    host.rename_session(target, "Intended chat".into());
    host.tab_action(target, TabAction::Select(decoy)).await;
    host.rename_session(decoy, target.to_string());
    host.new_session();
    let current = host.session_id;
    host.state.composer.set_text("my draft");
    if closed {
        host.tab_action(current, TabAction::Close(target)).await;
        host.tab_action(current, TabAction::Close(decoy)).await;
    }
    let listed = |host: &Host| {
        let Overlay::Tabs { matches, .. } = &host.state.overlay else {
            panic!("tab picker unavailable")
        };
        matches.clone()
    };
    host.state.browse_tabs(String::new(), None, closed);
    host_type(&mut host, &target.to_string()[..13]).await;
    assert!(listed(&host).contains(&decoy));
    assert!(listed(&host).contains(&target));
    host_type(&mut host, &target.to_string()[13..]).await;
    assert_eq!(listed(&host), [target]);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.browse_tabs(String::new(), None, closed);
    host.state.handle_paste("chat intend");
    assert_eq!(listed(&host), [target]);
    assert!(draw(&mut host, 104, 22).contains("Intended chat"));
    assert_eq!(host.state.composer.text(), "my draft");
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.browse_tabs(String::new(), None, closed);
    host.state
        .handle_paste(&format!(" \u{a0}{target} ").to_uppercase());
    assert_eq!(listed(&host), [target]);
    assert!(draw(&mut host, 104, 22).contains("Intended chat"));
    assert_eq!(host.state.composer.text(), "my draft");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, target);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn padded_tab_id_wins_over_a_title_in_an_earlier_tab() {
    padded_tab_lookup(false).await;
}

#[tokio::test]
async fn padded_tab_id_wins_over_a_title_in_a_more_recently_closed_tab() {
    padded_tab_lookup(true).await;
}

#[tokio::test]
async fn padded_tab_id_absent_from_this_list_never_activates_a_title() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let missing = Uuid::new_v4();
    host.rename_session(host.session_id, missing.to_string());
    host.new_session();
    let current = host.session_id;
    host.state.browse_tabs(String::new(), None, false);
    host.state.handle_paste(&format!(" {missing} "));
    assert!(draw(&mut host, 104, 22).contains("No matching tabs"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, current);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_filter_rejects_stale_actions_until_the_user_repairs_or_clears() {
    let provider = MockAnthropic::start().await;
    for closed in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let target = host.session_id;
        host.rename_session(target, "Cobalt".into());
        let current = new_tab(&mut host).await;
        host.state.composer.set_text("untouched draft");
        if closed {
            host.tab_action(current, TabAction::Close(target)).await;
        }
        for bad in ["\nforbidden", "\u{200b}", &"z".repeat(257)] {
            host.state.browse_tabs("Cob".into(), None, closed);
            assert!(draw(&mut host, 104, 20).contains("Cobalt"));
            host.state.handle_paste(bad);
            host.state.handle_paste("");
            for (key, modifiers) in [
                (KeyCode::F(5), KeyModifiers::NONE),
                (KeyCode::Char('l'), KeyModifiers::CONTROL),
                (KeyCode::Char('r'), KeyModifiers::CONTROL),
                (
                    KeyCode::Char('T'),
                    KeyModifiers::CONTROL | KeyModifiers::SHIFT,
                ),
                (KeyCode::Char('y'), KeyModifiers::CONTROL),
                (
                    KeyCode::Char('U'),
                    KeyModifiers::CONTROL | KeyModifiers::SHIFT,
                ),
                (KeyCode::Tab, KeyModifiers::NONE),
                (KeyCode::F(2), KeyModifiers::NONE),
                (KeyCode::Delete, KeyModifiers::NONE),
                (KeyCode::Enter, KeyModifiers::NONE),
            ] {
                host.handle_terminal_event(Event::Key(KeyEvent::new(key, modifiers)))
                    .await;
                assert!(
                    matches!(&host.state.overlay, Overlay::Tabs {
                    query, matches, closed: scope, painted: None, ..
                } if *scope == closed && query == "Cob" && matches.is_empty()),
                    "{key:?}"
                );
                assert!(host.state.tabs.rename.is_none());
                assert!(host.state.accept_overlay_selection().is_empty());
                let frame = draw(&mut host, 104, 20);
                assert!(frame.contains("one plain line") && frame.contains("Ctrl+U"));
                assert!(!frame.contains("forbidden") && !frame.contains("No matching tabs"));
            }
            host_type(&mut host, "a").await;
            assert!(host.state.accept_overlay_selection().is_empty());
            assert!(matches!(&host.state.overlay, Overlay::Tabs {
                query, matches, painted: None, ..
            } if query == "Coba" && matches.as_slice() == [target]));
            assert!(draw(&mut host, 104, 20).contains("Cobalt"));
            host_key_plain(&mut host, KeyCode::Esc).await;
        }
        host.state.browse_tabs(String::new(), None, closed);
        host.state.handle_paste(&format!("Cob{}", " ".repeat(253)));
        assert!(draw(&mut host, 104, 20).contains("Cobalt"));
        host_type(&mut host, "x").await;
        assert!(draw(&mut host, 104, 20).contains("one plain line"));
        host_key_plain(&mut host, KeyCode::Backspace).await;
        assert!(host.state.accept_overlay_selection().is_empty());
        assert!(draw(&mut host, 104, 20).contains("Cobalt"));
        assert_eq!(host.session_id, current);
        assert_eq!(host.state.composer.text(), "untouched draft");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_filter_ctrl_u_forgets_explicit_ids_and_requires_a_visible_new_row() {
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    for closed in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let first = host.session_id;
        host.rename_session(first, "Before reset".into());
        let next = new_tab(&mut host).await;
        host.rename_session(next, "After reset".into());
        let current = new_tab(&mut host).await;
        if closed {
            host.tab_action(current, TabAction::Close(first)).await;
            host.tab_action(current, TabAction::Close(next)).await;
        }
        host.state
            .browse_tabs(format!("@session:{first}"), None, closed);
        assert!(draw(&mut host, 108, 20).contains("Before reset"));
        assert!(host.state.tab_lookup_ticket.is_some());
        host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
            KeyCode::Char('u'),
            KeyModifiers::CONTROL,
            KeyEventKind::Repeat,
        )))
        .await;
        assert!(matches!(&host.state.overlay, Overlay::Tabs { query, .. } if !query.is_empty()));
        for invalid in [false, true] {
            if invalid {
                host.state.handle_paste("\u{2066}rejected");
                assert!(draw(&mut host, 108, 20).contains("one plain line"));
            }
            host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
            assert!(matches!(&host.state.overlay, Overlay::Tabs {
                query, matches, selected: 0, painted: None, closed: scope, ..
            } if *scope == closed && query.is_empty() && matches.contains(&next) && matches.contains(&first)));
            assert!(host.state.tab_lookup_ticket.is_none());
            assert!(host.state.tab_mention.is_none());
            assert!(host.state.tabs.action_frame.is_none());
            draw(&mut host, 30, 7);
            host_key_plain(&mut host, KeyCode::Enter).await;
            assert!(host.state.accept_overlay_selection().is_empty());
            assert_eq!(host.session_id, current);
            let text = draw(&mut host, 108, 20);
            assert!(text.contains("Before reset") && text.contains("After reset"));
        }
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, if closed { next } else { first });
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_filter_rejection_revokes_held_clicks_and_survives_live_refresh() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let a = host.session_id;
    host.rename_session(a, "Aurora".into());
    let b = new_tab(&mut host).await;
    host.restore_open_tabs();
    host.state.view.mouse_capture = true;
    host.state.browse_tabs("Aur".into(), None, false);
    draw(&mut host, 104, 20);
    let click = |kind| {
        Event::Mouse(MouseEvent {
            kind,
            column: 12,
            row: 9,
            modifiers: KeyModifiers::NONE,
        })
    };
    host.handle_terminal_event(click(MouseEventKind::Down(MouseButton::Left)))
        .await;
    assert!(host
        .state
        .tabs
        .picker
        .as_ref()
        .is_some_and(|frame| frame.waiting()));
    host.handle_terminal_event(Event::Paste("bad\nfilter".into()))
        .await;
    assert!(host.state.tabs.picker.is_none() && host.state.tab_mention.is_none());
    draw(&mut host, 104, 20);
    host.handle_terminal_event(click(MouseEventKind::Up(MouseButton::Left)))
        .await;
    host.state.busy = true;
    host.state.live_tab_job = Some(31);
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert!(draw(&mut host, 104, 20).contains("one plain line"));
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert!(draw(&mut host, 104, 20).contains("Aurora"));
    assert_eq!(host.session_id, b);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn prompt_history_at_capacity_preserves_turns_from_another_terminal() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut first = test_host(&fixture).await;
    let session = first.session_id;
    first.rename_session(session, "shared fixture".into());
    let mut second = test_host(&fixture).await;
    second.load_session(session).await;
    assert_eq!(second.session_id, session);
    for i in 0..50 {
        first.state.composer.record_prompt(&format!("first {i}"));
        second.state.composer.record_prompt(&format!("second {i}"));
    }
    // Both terminals loaded the same chat before either submitted a turn.
    // Trimming a local recall list may never rewrite another writer's rows.
    for text in ["first one", "first two"] {
        submit_draft(&mut first, text).await;
        next_turn(&mut first).await;
    }
    submit_draft(&mut second, "second one").await;
    next_turn(&mut second).await;
    for (host, latest) in [(&mut first, "first two"), (&mut second, "second one")] {
        let rows = host.runtime.repository.load_messages(session).unwrap();
        let sent: Vec<_> = rows.iter().filter(|m| m.role == Role::User).collect();
        assert_eq!(sent.len(), 3);
        for (row, expected) in sent.iter().zip(["first one", "first two", "second one"]) {
            assert_eq!(row.parts, [MessagePart::text(expected)]);
        }
        host.state.composer.record_prompt("hidden tui-test-key");
        assert_eq!(host.state.composer.history().len(), 50);
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Up,
            KeyModifiers::CONTROL,
        )))
        .await;
        assert_eq!(host.state.composer.text(), latest);
    }
    assert_eq!(endpoint.turn_requests().len(), 3);
    endpoint.shutdown();
}

#[tokio::test]
async fn prompt_history_eviction_across_tab_switches_keeps_drafts_and_guards_unseen_rows() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    host.state.composer.set_text("unfinished α");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    host_key(&mut host, KeyCode::Up, KeyModifiers::CONTROL).await;
    assert!(!host.state.picker_barrier);
    host.state.composer.record_prompt("oldest");
    host_key(&mut host, KeyCode::Up, KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), "oldest");
    assert!(host.awaiting_confirmation_frame());
    draw(&mut host, 18, 6);
    for (key, modifiers) in [
        (KeyCode::Enter, KeyModifiers::NONE),
        (KeyCode::F(8), KeyModifiers::NONE),
        (KeyCode::Char('q'), KeyModifiers::CONTROL),
        (KeyCode::Char('s'), KeyModifiers::CONTROL),
        (KeyCode::Tab, KeyModifiers::NONE),
    ] {
        assert!(host
            .state
            .handle_key(KeyEvent::new(key, modifiers), Instant::now())
            .is_empty());
        assert_eq!(host.state.composer.text(), "oldest");
    }

    // An automatic follow-up can advance the in-memory cap while a row
    // is displayed. A fork seed or unsafe command must still be skipped.
    host.state.composer.inherit_prompt("foreign seed");
    host.state.composer.record_prompt("/undo");
    for i in 0..48 {
        host.state.composer.record_prompt(&format!("queued {i}"));
    }
    assert_eq!(host.state.composer.history().len(), 50);
    host_key(&mut host, KeyCode::Down, KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), "queued 0");
    assert!(draw(&mut host, 106, 26).contains("queued 0"));
    assert!(!host.state.picker_barrier);
    let second = new_tab(&mut host).await;
    host.state.composer.record_prompt("other tab");
    host_key(&mut host, KeyCode::Up, KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), "other tab");
    history(&mut host, false).await;
    assert_eq!(host.session_id, first);
    assert_eq!(host.state.composer.text(), "queued 0");
    for i in 1..48 {
        host_key(&mut host, KeyCode::Down, KeyModifiers::CONTROL).await;
        assert_eq!(host.state.composer.text(), format!("queued {i}"));
    }
    host_key(&mut host, KeyCode::Down, KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), "unfinished α");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(host.state.picker_barrier);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!host.state.busy);
    assert_eq!(host.state.composer.text(), "unfinished α");
    history(&mut host, true).await;
    assert_eq!(host.session_id, second);
    assert_eq!(host.state.composer.text(), "other tab");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn tab_history_uses_focus_order_and_only_a_new_visit_discards_forward() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let a = host.session_id;
    host.state.composer.set_text("alpha");
    host.state.composer.move_left();
    let b = new_tab(&mut host).await;
    let c = new_tab(&mut host).await;
    workspace_shortcut(&mut host, '1').await;
    workspace_shortcut(&mut host, '3').await;
    assert_eq!(host.session_id, c);
    host.state.composer.set_text("charlie");
    // In visible slot order the tab before C is B. History takes us to A.
    workspace_shortcut(&mut host, '{').await;
    assert_eq!(host.session_id, a);
    assert_eq!(host.state.composer.text(), "alpha");
    assert_eq!(host.state.composer.cursor(), 4);
    workspace_shortcut(&mut host, '{').await;
    assert_eq!(host.session_id, c);
    assert_eq!(host.state.composer.text(), "charlie");
    workspace_shortcut(&mut host, '}').await;
    assert_eq!(host.session_id, a);
    // Refused and redundant actions preserve forward history.
    host.tab_action(a, TabAction::Select(Uuid::new_v4())).await;
    workspace_shortcut(&mut host, '1').await;
    palette(&mut host, "forward in tab history").await;
    assert_eq!(host.session_id, c);
    palette(&mut host, "back in tab history").await;
    assert_eq!(host.session_id, a);
    workspace_shortcut(&mut host, '2').await;
    assert_eq!(host.session_id, b);
    submit_draft(&mut host, "/tabs forward").await;
    assert_eq!(host.session_id, b);
    assert!(host.state.composer.is_empty());
    submit_draft(&mut host, "/tabs back").await;
    assert_eq!(host.session_id, a);
    assert_eq!(host.state.composer.text(), "alpha");
    host_key(&mut host, KeyCode::Char('i'), KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, b);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn closed_picker_restores_only_the_painted_identity_and_keeps_the_remaining_stack() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.options.mini_replay = mini.then_some(2);
        host.state.mini_replay = host.options.mini_replay;
        let a = host.session_id;
        host.rename_session(a, "Alpha isolate".into());
        host.state.composer.set_text("hidden alpha draft");
        host.state.composer.move_left();
        let b = new_tab(&mut host).await;
        host.rename_session(b, "Beta isolate".into());
        host.state.composer.set_text("hidden beta draft");
        let c = new_tab(&mut host).await;
        host.tab_action(c, TabAction::Close(a)).await;
        host.tab_action(c, TabAction::Close(b)).await;
        assert_eq!(host.state.tabs.open.len(), 1);

        submit_draft(&mut host, "/tabs closed").await;
        assert!(matches!(
            host.state.overlay,
            Overlay::Tabs { closed: true, .. }
        ));
        for (w, h) in [(1, 1), (12, 7), (80, 3)] {
            draw(&mut host, w, h);
            host_key_plain(&mut host, KeyCode::Enter).await;
            assert_eq!(host.session_id, c);
        }
        let view = draw(&mut host, 92, 23);
        assert!(
            view.contains("Recently closed tabs")
                && view.contains("Beta isolate")
                && view.contains("[draft]")
        );
        assert!(!view.contains("hidden alpha") && !view.contains("hidden beta"));
        host.state.handle_paste("Alpha");
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, c);
        let view = draw(&mut host, 92, 23);
        assert!(view.contains("Alpha isolate") && !view.contains("Beta isolate"));
        host.handle_terminal_event(Event::Resize(12, 7)).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, c);
        draw(&mut host, 92, 23);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, a);
        assert_eq!(host.state.tabs.open[0].id, a);
        assert_eq!(host.state.composer.text(), "hidden alpha draft");
        assert_eq!(host.state.composer.cursor(), "hidden alpha draf".len());
        assert_eq!(host.state.tabs.recently_closed().unwrap().id, b);
        host_key(
            &mut host,
            KeyCode::Char('T'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        )
        .await;
        assert_eq!(host.session_id, b);
        assert_eq!(host.state.composer.text(), "hidden beta draft");
        assert!(host.state.tabs.recently_closed().is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn history_reenters_a_waiting_live_tab_without_restarting_or_acknowledging_its_question() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse("hidden-left", "question", &question_args_one()),
        text_sse("left completed"),
    ])
    .await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let left = host.session_id;
    submit_draft(&mut host, "run left").await;
    let job = host.active_job.unwrap();
    let runner = host.turn_runner.clone().unwrap();
    let broker = Arc::clone(&host.questions);
    host.state.composer.set_text("left draft");
    let right = new_tab(&mut host).await;
    host.state.composer.set_text("right draft");
    wait_for_tab(&mut host, left, true).await;
    let question = host.live_tabs[&left]
        .state
        .pending_question
        .as_ref()
        .unwrap()
        .question_id;
    let repo = host.runtime.repository.clone();
    repo.set_session_archived(left, true).unwrap();
    history(&mut host, false).await;
    assert_eq!(host.session_id, right);
    assert!(host.live_tabs.contains_key(&left) && host.state.tabs.running[&left].waiting());
    assert_eq!(host.state.composer.text(), "right draft");
    repo.set_session_archived(left, false).unwrap();

    history(&mut host, false).await;
    assert_eq!(host.session_id, left);
    assert_eq!(host.state.composer.text(), "left draft");
    assert_eq!(host.active_job, Some(job));
    assert!(Arc::ptr_eq(&host.questions, &broker));
    assert!(!runner.is_cancelled());
    history(&mut host, true).await;
    assert_eq!(host.session_id, left);
    assert_eq!(
        host.state.pending_question.as_ref().unwrap().question_id,
        question
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    history(&mut host, true).await;
    assert_eq!(host.session_id, right);
    assert_eq!(host.state.composer.text(), "right draft");
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn switched_workspaces_do_not_share_history_or_closed_drafts() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let other = second_workspace(&f);
    let mut host = test_host(&f).await;
    let foreign = host
        .runtime
        .repository
        .create_session(&NewSession::new(
            opencode_core::normalize_path(&other),
            "test-cheap",
        ))
        .unwrap();
    let original = host.session_id;
    host.state.composer.set_text("my local draft");
    let parked = new_tab(&mut host).await;
    host.state.composer.set_text("parked at origin");
    let latest = new_tab(&mut host).await;
    host.rename_session(latest, "latest at origin".into());
    host.tab_action(latest, TabAction::Close(parked)).await;
    host.state.composer.set_text("present draft");
    workspace_shortcut(&mut host, 'p').await;
    host_type(&mut host, "second project").await;
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, foreign.id);
    for action in [
        TabAction::History { forward: false },
        TabAction::History { forward: true },
        TabAction::Reopen,
        TabAction::Restore(parked),
    ] {
        host.tab_action(foreign.id, action).await;
        assert_eq!(host.session_id, foreign.id);
    }
    assert!(host.state.composer.is_empty());
    workspace_shortcut(&mut host, 'p').await;
    host_type(&mut host, "latest at origin").await;
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, latest);
    history(&mut host, false).await;
    assert_eq!(host.session_id, original);
    assert_eq!(host.state.composer.text(), "my local draft");
    history(&mut host, true).await;
    assert_eq!(host.session_id, latest);
    assert_eq!(host.state.composer.text(), "present draft");
    workspace_shortcut(&mut host, 'u').await;
    assert_eq!(host.session_id, parked);
    assert_eq!(host.state.composer.text(), "parked at origin");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn reopening_skips_archived_tabs_and_rejects_a_changed_target_after_selection() {
    let provider = MockAnthropic::start().await;
    for case in ["moved", "archived", "deleted", "origin", "reopen"] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let repo = host.runtime.repository.clone();
        let a = host.session_id;
        host.state.composer.set_text("parked secret draft");
        let b = new_tab(&mut host).await;
        let c = new_tab(&mut host).await;
        host.state.composer.set_text("present draft");
        host.tab_action(c, TabAction::Close(a)).await;
        host.tab_action(c, TabAction::Close(b)).await;
        repo.update_session_title(a, "tui-test-key").unwrap();
        repo.set_session_archived(b, true).unwrap();
        workspace_shortcut(&mut host, 't').await;
        host_key(&mut host, KeyCode::Char('l'), KeyModifiers::CONTROL).await;
        assert!(
            matches!(&host.state.overlay,Overlay::Tabs{closed:true,matches,..} if matches.as_slice()==[a])
        );
        let view = draw(&mut host, 92, 25);
        assert!(view.contains("Private chat"), "{view}");
        assert!(!view.contains("tui-test-key") && !view.contains("parked secret draft"));
        host_key(&mut host, KeyCode::Char('l'), KeyModifiers::CONTROL).await;
        assert!(matches!(
            host.state.overlay,
            Overlay::Tabs { closed: false, .. }
        ));
        host_key_plain(&mut host, KeyCode::Esc).await;

        if case == "reopen" {
            workspace_shortcut(&mut host, 'u').await;
            assert_eq!(host.session_id, a);
            assert_eq!(host.state.composer.text(), "parked secret draft");
            assert!(!draw(&mut host, 132, 28).contains("tui-test-key"));
            assert_eq!(repo.get_session(a).unwrap().unwrap().title, "tui-test-key");
            continue;
        }
        palette(&mut host, "recently closed tabs").await;
        draw(&mut host, 92, 25);
        match case {
            "moved" => {
                repo.move_session_to_workspace(a, "/other").unwrap();
            }
            "archived" => repo.set_session_archived(a, true).unwrap(),
            "deleted" => assert!(repo.delete_session(a).unwrap()),
            _ => host.state.tabs.open[0].parent = Some(Uuid::new_v4()),
        }
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, c, "{case}");
        assert_eq!(host.state.composer.text(), "present draft");
        assert!(!rendered_screen(&host.state).contains("parked secret draft"));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn history_skips_old_owners_and_the_children_of_archived_chats() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let a = host.session_id;
    let parent = new_tab(&mut host).await;
    let worker = saved_session(&host, "worker", Some(parent));
    host.load_session(worker.id).await;
    let changed = new_tab(&mut host).await;
    let active = new_tab(&mut host).await;
    host.state.composer.set_text("keep me");
    host.state
        .tabs
        .open
        .iter_mut()
        .find(|tab| tab.id == changed)
        .unwrap()
        .parent = Some(parent);
    host.runtime
        .repository
        .set_session_archived(parent, true)
        .unwrap();
    history(&mut host, false).await;
    assert_eq!(host.session_id, a);
    assert!(host.state.tabs.find(worker.id).is_none());
    assert!(host.state.tabs.find(parent).is_none());
    assert!(host.state.tabs.find(changed).is_none());
    history(&mut host, true).await;
    assert_eq!(host.session_id, active);
    assert_eq!(host.state.composer.text(), "keep me");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
