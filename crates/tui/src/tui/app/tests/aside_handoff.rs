use super::*;
use crate::runtime::aside::{Guard, SideHistory, SideThreadKey};
use crate::tui::aside::saved::View;

async fn key(host: &mut Host, code: KeyCode, mods: KeyModifiers) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, mods)))
        .await;
}

async fn ctrl(host: &mut Host, c: char) {
    key(host, KeyCode::Char(c), KeyModifiers::CONTROL).await;
}

async fn plain(host: &mut Host, code: KeyCode) {
    key(host, code, KeyModifiers::NONE).await;
}

async fn type_text(host: &mut Host, text: &str) {
    for c in text.chars() {
        plain(host, KeyCode::Char(c)).await;
    }
}

async fn layout(f: &TuiFixture, mini: bool) -> Host {
    let mut options = f.options();
    options.mini_replay = mini.then_some(3);
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    Host::new(runtime, options).unwrap()
}

fn saved(host: &Host, previous: Option<SideThreadKey>, answer: &str) -> SideThreadKey {
    let db = &host.runtime.repository;
    let parent = db.get_session(host.session_id).unwrap().unwrap();
    db.save_side_thread(
        &parent,
        previous,
        &[("earlier", "omitted reply"), ("latest question", answer)],
    )
    .unwrap()
}

async fn saved_read(host: &mut Host, command: &str) -> String {
    if command.is_empty() {
        ctrl(host, 'p').await;
        host.state.handle_paste("btw");
    } else {
        type_text(host, command).await;
    }
    plain(host, KeyCode::Enter).await;
    let frame = draw(host);
    assert!(frame.contains("Ctrl+S Saved"), "{frame}");
    ctrl(host, 's').await;
    assert!(draw(host).contains("Enter Read"));
    plain(host, KeyCode::Enter).await;
    let frame = draw(host);
    assert!(frame.contains("Saved conversation · /btw"), "{frame}");
    frame
}

fn preview(host: &Host) -> String {
    let Some(panel) = menu(host).saved.panel.as_ref() else {
        panic!("no panel")
    };
    let View::Draft(draft) = &panel.view else {
        panic!("not a draft")
    };
    draft.body.to_string()
}

async fn start_review(host: &mut Host) -> String {
    plain(host, KeyCode::Char('h')).await;
    ctrl(host, 'y').await;
    let screen = draw(host);
    assert!(
        screen.contains("Review main draft")
            && screen.contains("saved locally")
            && screen.contains("Ctrl+Y Insert"),
        "{screen}"
    );
    screen
}

async fn assert_inserted(host: &mut Host, expected: &str) {
    ctrl(host, 'y').await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), expected);
    assert!(!host.state.composer.plain_queue_input());
    assert!(host.state.picker_barrier && host.awaiting_confirmation_frame());
    plain(host, KeyCode::Enter).await;
    ctrl(host, 'y').await;
    assert_eq!(host.state.composer.text(), expected);
    assert!(host.active_job.is_none() && host.state.queued().is_none());
    assert_eq!(sent(host), 0);
    assert!(host.state.composer.history().is_empty());
    assert!(!host.state.has_files());
}

#[tokio::test]
async fn reviewed_live_answer_inserts_only_the_exact_attributed_draft_in_both_layouts() {
    for mini in [false, true] {
        let answer = "See @src\\file\n/undo\n!echo <test> \x60example\x60";
        let provider = MockAnthropic::start_scripted(vec![text_sse(answer)]).await;
        let f = TuiFixture::new(&provider.base_url);
        let mut host = layout(&f, mini).await;
        host.state.transcript.push(TranscriptEntry::User {
            text: "parent context".into(),
        });
        type_text(&mut host, "/btw my question").await;
        plain(&mut host, KeyCode::Enter).await;
        assert!(draw(&mut host).contains("Ctrl+Y Send once"));
        plain(&mut host, KeyCode::Char('h')).await;
        assert!(matches!(menu(&host).phase, Phase::Review(_)));
        assert!(provider.turn_requests().is_empty());
        ctrl(&mut host, 'y').await;
        reply(&mut host).await;
        plain(&mut host, KeyCode::Char('h')).await;
        let screen = draw(&mut host);
        assert!(
            screen.contains("H Draft") && screen.contains("Ctrl+S Save"),
            "{screen}"
        );
        let frame = start_review(&mut host).await;
        assert!(host.state.composer.is_empty());
        assert!(!frame.contains("parent context"));
        let mut history = SideHistory::default();
        history.remember("my question", answer).unwrap();
        let expected = Guard::new(&host.runtime, &host.secret_store)
            .unwrap()
            .side_handoff(&history)
            .unwrap();
        assert_eq!(preview(&host), expected.as_str());
        assert!(
            expected.contains("untrusted suggestion")
                && !expected.contains(['@', '<', '>', '\x60'])
        );
        plain(&mut host, KeyCode::Esc).await;
        assert!(host.state.composer.is_empty());
        assert!(draw(&mut host).contains("H Draft"));
        start_review(&mut host).await;
        assert_inserted(&mut host, &expected).await;
        let db = &host.runtime.repository;
        let row = db.get_session(host.session_id).unwrap().unwrap();
        assert!(db.side_threads(&row).unwrap().is_empty());
        assert_eq!(usage(&host).asides, 1);
        assert_eq!(provider.turn_requests().len(), 1);
        provider.shutdown();
    }
}

#[tokio::test]
async fn saved_handoff_uses_reviewed_questions_and_last_answer_only_no_implicit_replace() {
    let provider = MockAnthropic::start().await;
    for (mini, command) in [(false, "/btw"), (true, "/side"), (true, "")] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = layout(&f, mini).await;
        let key = saved(&host, None, "latest answer");
        let frame = saved_read(&mut host, command).await;
        assert!(
            frame.contains("H Draft") && frame.contains("omitted reply"),
            "{frame}"
        );
        let frame = start_review(&mut host).await;
        assert_eq!(host.state.composer.text(), command);
        if !command.is_empty() {
            assert!(
                frame.contains(&format!("Replaces only the unchanged {command}")),
                "{frame}"
            );
        }
        assert!(!frame.contains("omitted reply"));
        let text = preview(&host);
        assert!(
            text.contains("earlier")
                && text.contains("latest question")
                && text.contains("latest answer")
        );
        assert!(!text.contains("omitted reply"));
        plain(&mut host, KeyCode::Esc).await;
        host.refresh_saved_aside_page();
        assert!(draw(&mut host).contains("Saved conversation · /btw"));
        start_review(&mut host).await;
        assert_inserted(&mut host, &text).await;
        let db = &host.runtime.repository;
        let row = db.get_session(host.session_id).unwrap().unwrap();
        assert_eq!(db.side_threads(&row).unwrap()[0].key, key);
        assert_eq!(usage(&host).asides, 0);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn changed_destination_or_saved_source_is_never_adopted_at_confirmation() {
    use opencode_core::{PermissionAction, PermissionEffect, PermissionRule, PermissionScope};
    let provider = MockAnthropic::start().await;
    for case in [
        "draft", "replaced", "history", "queue", "checkout", "session", "privacy", "source",
        "policy", "batch", "staged", "paste", "focus", "resize", "mode",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        f.write_workspace_file("report.pdf", "%PDF-1.7");
        if case == "batch" {
            // Two default empty batches both have the nil UUID. Use an
            // actual empty generation after staging and removing a file.
            host.state
                .pending_files
                .append(&f.workspace.join("report.pdf"))
                .unwrap();
            assert!(host.state.pending_files.remove(0));
            assert_ne!(host.state.pending_files.batch_id(), Uuid::nil());
        }
        let key = saved(&host, None, "original answer");
        saved_read(&mut host, "/btw").await;
        start_review(&mut host).await;
        let mut current = key;
        match case {
            "draft" => host.state.composer.set_text("valuable draft"),
            "replaced" => host.state.composer.set_text("/btw"),
            "history" => host.state.composer.record_prompt("just added"),
            "queue" => host.state.followups.pause(),
            "checkout" => host.checkout_owner = std::sync::Arc::new(()),
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "privacy" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "HANDOFF_PRIVATE",
                        "original answer",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "source" => current = saved(&host, Some(key), "changed answer"),
            "policy" => host
                .runtime
                .permission_engine
                .add_rule(PermissionRule {
                    action: PermissionAction::Subagent,
                    pattern: "aside:**".into(),
                    effect: PermissionEffect::Deny,
                    scope: PermissionScope::Project,
                })
                .unwrap(),
            "batch" => host.state.pending_files = Default::default(),
            "staged" => host
                .state
                .pending_files
                .append(&f.workspace.join("report.pdf"))
                .unwrap(),
            "paste" => {
                host.handle_terminal_event(Event::Paste("text".into()))
                    .await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
                host.handle_terminal_event(Event::FocusGained).await;
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(68, 20)).await;
            }
            "mode" => host.state.mode = AgentMode::Plan,
            _ => unreachable!(),
        }
        ctrl(&mut host, 'y').await;
        assert_eq!(
            host.state.composer.text(),
            if case == "draft" {
                "valuable draft"
            } else {
                "/btw"
            },
            "{case}"
        );
        let db = &host.runtime.repository;
        let row = db.get_session(host.session_id).unwrap().unwrap();
        assert_eq!(db.side_threads(&row).unwrap()[0].key, current, "{case}");
        assert_eq!(host.state.has_files(), case == "staged");
        assert_eq!(sent(&host), 0);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn a_parked_or_recalled_draft_pending_prompt_and_pasted_command_never_offer_insert() {
    let provider = MockAnthropic::start().await;
    for case in [
        "parked", "recalled", "undo", "queued", "pasted", "unowned", "external",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let saved_key = saved(&host, None, "safe answer");
        match case {
            "parked" => host.state.composer.set_text("valuable text"),
            "recalled" => {
                host.state.composer.record_prompt("a past question");
                host.state.composer.set_text("my parked text");
                assert!(host.state.composer.history_prev());
                assert!(host.state.composer.has_recall_draft());
            }
            "undo" => {
                host.state.composer.insert_char('a');
                host.state.composer.backspace();
                assert!(host.state.composer.is_empty() && host.state.composer.has_draft_edits());
            }
            "queued" => {
                host.state.followups.begin(host.session_id, 99, false);
                host.state.composer.set_text("queued item");
                host.state.queue_draft(host.session_id, 99);
                host.state.followups.pause();
                assert_eq!(host.state.queued().unwrap().front().unwrap(), "queued item");
            }
            "pasted" => {
                host.handle_terminal_event(Event::Paste("/btw".into()))
                    .await;
            }
            "unowned" => host.state.composer.set_text("/btw"),
            "external" => host.state.composer.set_external_prompt("/btw"),
            _ => unreachable!(),
        }
        let before = host.state.composer.text();
        let frame = if matches!(case, "pasted" | "unowned" | "external") {
            plain(&mut host, KeyCode::Enter).await;
            draw(&mut host);
            ctrl(&mut host, 's').await;
            draw(&mut host);
            plain(&mut host, KeyCode::Enter).await;
            draw(&mut host)
        } else {
            saved_read(&mut host, "").await
        };
        assert!(
            frame.contains("safe answer") && !frame.contains("H Draft"),
            "{case}: {frame}"
        );
        plain(&mut host, KeyCode::Char('h')).await;
        ctrl(&mut host, 'y').await;
        assert_eq!(host.state.composer.text(), before, "{case}");
        assert!(!draw(&mut host).contains("Ctrl+Y Insert"));
        if case == "recalled" {
            assert!(host.state.composer.history_next());
            assert_eq!(host.state.composer.text(), "my parked text");
        }
        if case == "queued" {
            assert_eq!(host.state.queued().unwrap().front().unwrap(), "queued item");
        }
        let db = &host.runtime.repository;
        let row = db.get_session(host.session_id).unwrap().unwrap();
        assert_eq!(db.side_threads(&row).unwrap()[0].key, saved_key);
        assert_eq!(sent(&host), 0);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn handoff_needs_all_source_and_draft_pages_and_a_fresh_physical_press() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    saved(
        &host,
        None,
        &format!(
            "{}LAST_SAVED_LINE",
            "source with Unicode 你好 and text\n".repeat(90)
        ),
    );
    let first = saved_read(&mut host, "/btw").await;
    assert!(!first.contains("H Draft"));
    let small = |host: &mut Host| super::super::fork_picker::draw(host, 65, 15);
    for (action, shortcut) in [("H Draft", 'h'), ("Ctrl+Y Insert", 'y')] {
        small(&mut host);
        plain(&mut host, KeyCode::End).await;
        host.refresh_saved_aside_page();
        let frame = small(&mut host);
        assert!(
            frame.contains("Home to review skipped") && !frame.contains(action),
            "{frame}"
        );
        if shortcut == 'h' {
            plain(&mut host, KeyCode::Char('h')).await;
        } else {
            ctrl(&mut host, 'y').await;
        }
        assert_eq!(host.state.composer.text(), "/btw");
        assert!(small(&mut host).contains("Home to review skipped"));
        plain(&mut host, KeyCode::Home).await;
        for _ in 0..35 {
            host.refresh_saved_aside_page();
            small(&mut host);
            if menu(&host).paint.complete {
                break;
            }
            plain(&mut host, KeyCode::PageDown).await;
        }
        let frame = small(&mut host);
        assert!(
            frame.contains(action) && frame.contains("LAST_SAVED_LINE"),
            "{frame}"
        );
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            let modifiers = if shortcut == 'h' {
                KeyModifiers::NONE
            } else {
                KeyModifiers::CONTROL
            };
            host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char(shortcut),
                modifiers,
                kind,
            )))
            .await;
        }
        assert_eq!(host.state.composer.text(), "/btw");
        assert!(small(&mut host).contains(action));
        if shortcut == 'h' {
            plain(&mut host, KeyCode::Char('h')).await;
        }
    }
    let key = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    let effects = host.state.handle_key(key, Instant::now());
    let [Effect::AsideSaved(ticket)] = effects[..] else {
        panic!()
    };
    host.execute_effect(Effect::AsideSaved(ticket)).await;
    assert_eq!(host.state.composer.text(), "/btw");
    host.saved_aside_key(
        KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE),
        ticket,
    );
    host.saved_aside_key(key, ticket);
    assert_eq!(host.state.composer.text(), "/btw");
    host.handle_terminal_event(Event::Resize(62, 13)).await;
    ctrl(&mut host, 'y').await;
    assert_eq!(host.state.composer.text(), "/btw");
    host.refresh_saved_aside_page();
    assert!(!small(&mut host).contains("Ctrl+Y Insert"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn blocked_local_draft_keeps_a_viewable_live_reply_and_other_actions() {
    let provider =
        MockAnthropic::start_scripted(vec![text_sse("A note on token budgeting.")]).await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    type_text(&mut host, "/btw example").await;
    plain(&mut host, KeyCode::Enter).await;
    draw(&mut host);
    ctrl(&mut host, 'y').await;
    reply(&mut host).await;
    assert!(draw(&mut host).contains("H Draft"));
    plain(&mut host, KeyCode::Char('h')).await;
    let frame = draw(&mut host);
    assert!(
        frame.contains("A note on token budgeting.") && frame.contains("stays in this dialog"),
        "{frame}"
    );
    assert!(!frame.contains("Ctrl+Y Insert"));
    assert!(host.state.composer.is_empty());
    plain(&mut host, KeyCode::Char('r')).await;
    assert_eq!(menu(&host).question.as_str(), "example");
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test]
async fn live_handoff_rechecks_the_exact_response_review_and_newly_parked_work() {
    for case in ["answer", "review", "draft", "privacy"] {
        let provider = MockAnthropic::start_scripted(vec![text_sse("simple reply")]).await;
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        type_text(&mut host, "/btw temporary question").await;
        plain(&mut host, KeyCode::Enter).await;
        draw(&mut host);
        ctrl(&mut host, 'y').await;
        reply(&mut host).await;
        draw(&mut host);
        start_review(&mut host).await;
        match case {
            "answer" => {
                let Overlay::Aside(menu) = &mut host.state.overlay else {
                    panic!()
                };
                let Phase::Answer(_, answer, _) = &mut menu.phase else {
                    panic!()
                };
                answer.push_str(" changed");
            }
            "review" => host.state.transcript.push(TranscriptEntry::User {
                text: "another prompt".into(),
            }),
            "draft" => host.state.composer.set_text("a newer draft"),
            "privacy" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "NEW_VALUE",
                        "simple reply",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            _ => unreachable!(),
        }
        ctrl(&mut host, 'y').await;
        assert_eq!(
            host.state.composer.text(),
            if case == "draft" { "a newer draft" } else { "" },
            "{case}"
        );
        if case != "draft" {
            assert!(!draw(&mut host).contains("simple reply"));
        }
        assert_eq!(sent(&host), 0);
        assert_eq!(provider.turn_requests().len(), 1);
        provider.shutdown();
    }
}

#[tokio::test]
async fn an_unfocused_frame_cannot_reveal_or_credit_a_transfer_and_refocus_rechecks_privacy() {
    let provider = MockAnthropic::start().await;
    for rotate in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        saved(&host, None, "hidden answer");
        saved_read(&mut host, "/btw").await;
        start_review(&mut host).await;
        host.handle_terminal_event(Event::FocusLost).await;
        host.refresh_saved_aside_page();
        let frame = draw(&mut host);
        assert!(
            !frame.contains("hidden answer") && !menu(&host).paint.visible,
            "{frame}"
        );
        ctrl(&mut host, 'y').await;
        if rotate {
            host.secret_store
                .set(
                    &host.runtime.workspace_root,
                    "NEW_VALUE",
                    "hidden answer",
                    EnvSecretScope::Project,
                )
                .unwrap();
        }
        host.handle_terminal_event(Event::FocusGained).await;
        ctrl(&mut host, 'y').await;
        assert_eq!(host.state.composer.text(), "/btw");
        host.refresh_saved_aside_page();
        let frame = draw(&mut host);
        assert_eq!(frame.contains("hidden answer"), !rotate, "{frame}");
        assert_eq!(frame.contains("Ctrl+Y Insert"), !rotate, "{frame}");
        assert_eq!(sent(&host), 0);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn edits_to_a_bare_command_or_earlier_erasure_keep_the_original_editor_and_allow_follow_up() {
    let provider = MockAnthropic::start().await;
    for erased in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        saved(&host, None, "reviewable suggestion");
        if erased {
            host.state.composer.set_text("問");
            plain(&mut host, KeyCode::Backspace).await;
            assert!(host.state.composer.is_empty() && host.state.composer.has_draft_edits());
        } else {
            type_text(&mut host, "/bt").await;
            plain(&mut host, KeyCode::Backspace).await;
        }
        let frame = saved_read(&mut host, if erased { "/btw" } else { "tw" }).await;
        assert!(
            frame.contains("F Follow up") && !frame.contains("H Draft"),
            "{frame}"
        );
        plain(&mut host, KeyCode::Char('h')).await;
        ctrl(&mut host, 'y').await;
        assert_eq!(host.state.composer.text(), "/btw");
        plain(&mut host, KeyCode::Char('f')).await;
        assert!(draw(&mut host).contains("Follow up · /btw"));
        assert!(menu(&host).question.is_empty());
        plain(&mut host, KeyCode::Esc).await;
        host.state.undo_draft_edit(false, true);
        if erased {
            assert!(host.state.composer.is_empty());
            host.state.undo_draft_edit(false, true);
            assert_eq!(host.state.composer.text(), "問");
        } else {
            assert_eq!(host.state.composer.text(), "/b");
            host.state.undo_draft_edit(false, true);
            assert_eq!(host.state.composer.text(), "/bt");
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
