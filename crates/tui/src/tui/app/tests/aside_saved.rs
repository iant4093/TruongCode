//! Explicit local /btw copies stay outside the shared transcript and caller's draft.
use super::*;
use crate::runtime::aside::SideThreadKey;
use opencode_storage::repository::SessionRecord;

async fn layout(f: &TuiFixture, mini: bool) -> Host {
    let mut options = f.options();
    options.mini_replay = mini.then_some(2);
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    Host::new(runtime, options).unwrap()
}

fn parent(host: &Host) -> SessionRecord {
    host.runtime
        .repository
        .get_session(host.session_id)
        .unwrap()
        .unwrap()
}

fn keys(host: &Host) -> Vec<SideThreadKey> {
    host.runtime
        .repository
        .side_threads(&parent(host))
        .unwrap()
        .into_iter()
        .map(|e| e.key)
        .collect()
}

fn save(host: &Host, old: Option<SideThreadKey>, pairs: &[(&str, &str)]) -> SideThreadKey {
    host.runtime
        .repository
        .save_side_thread(&parent(host), old, pairs)
        .unwrap()
}

async fn ctrl(host: &mut Host, c: char) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char(c),
        KeyModifiers::CONTROL,
    )))
    .await;
}

async fn yes(host: &mut Host) {
    ctrl(host, 'y').await;
}
async fn plain(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

async fn restored_prompt(host: &mut Host) {
    assert!(host.state.overlay.is_none());
    assert!(host.state.picker_barrier && host.awaiting_confirmation_frame());
    let draft = host.state.composer.text();
    plain(host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none() && host.active_job.is_none());
    assert_eq!(host.state.composer.text(), draft);
    assert!(host.state.picker_barrier);
    let frame = draw(host);
    assert!(draft.is_empty() || frame.contains(&draft));
    assert!(!host.state.picker_barrier);
}

async fn list(host: &mut Host) -> String {
    if host.state.composer.text() == "/btw" {
        plain(host, KeyCode::Enter).await;
    } else {
        assert!(host.state.composer.is_empty());
        submit_draft(host, "/btw").await;
    }
    let frame = draw(host);
    assert!(frame.contains("Ctrl+S Saved"), "{frame}");
    ctrl(host, 's').await;
    let frame = draw(host);
    assert!(frame.contains("Saved · /btw"), "{frame}");
    frame
}

async fn read(host: &mut Host) -> String {
    plain(host, KeyCode::Enter).await;
    let frame = draw(host);
    assert!(frame.contains("Saved conversation · /btw"), "{frame}");
    frame
}

async fn follow(host: &mut Host) {
    list(host).await;
    assert!(read(host).await.contains("F Follow up"));
    plain(host, KeyCode::Char('f')).await;
    assert!(draw(host).contains("Continuing a saved copy"));
    assert!(!menu(host).include && menu(host).question.is_empty());
}

async fn reviewed(host: &mut Host) {
    for _ in 0..12 {
        let frame = draw(host);
        if menu(host).paint.complete {
            assert!(frame.contains("Ctrl+Y Send once"), "{frame}");
            return;
        }
        plain(host, KeyCode::PageDown).await;
    }
    panic!("incomplete review");
}

#[tokio::test]
async fn explicit_save_read_follow_replace_delete_leave_no_parent_messages() {
    for mini in [false, true] {
        let provider = MockAnthropic::start_scripted(vec![
            text_sse("**First reply**"),
            text_sse("Next reply"),
        ])
        .await;
        let f = TuiFixture::new(&provider.base_url);
        let mut host = layout(&f, mini).await;
        host.state.transcript.push(TranscriptEntry::User {
            text: "Parent excerpt".into(),
        });
        submit_draft(&mut host, "/btw short question").await;
        assert!(draw(&mut host).contains("Parent excerpt"));
        yes(&mut host).await;
        reply(&mut host).await;
        ctrl(&mut host, 's').await;
        let frame = draw(&mut host);
        assert!(
            frame.contains("Side answer") && frame.contains("Ctrl+S Save"),
            "{frame}"
        );
        assert!(keys(&host).is_empty());
        ctrl(&mut host, 's').await;
        yes(&mut host).await;
        let frame = draw(&mut host);
        for label in [
            "Review local save",
            "short question",
            "**First reply**",
            "last six",
            "Ctrl+Y Save",
        ] {
            assert!(frame.contains(label), "{label}: {frame}");
        }
        assert!(!frame.contains("Parent excerpt"));
        assert!(keys(&host).is_empty());
        plain(&mut host, KeyCode::Enter).await;
        assert!(keys(&host).is_empty());
        yes(&mut host).await;
        assert!(draw(&mut host).contains("Saved locally in this chat"));
        let [key] = keys(&host)[..] else { panic!() };
        let saved = host
            .runtime
            .repository
            .open_side_thread(&parent(&host), key)
            .unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].0.as_str(), "short question");
        assert_eq!(saved[0].1.as_str(), "**First reply**");
        assert_eq!(usage(&host).asides, 1);
        plain(&mut host, KeyCode::Esc).await;
        restored_prompt(&mut host).await;
        follow(&mut host).await;
        assert_eq!(menu(&host).history.len(), 1);
        assert!(!format!("{:?}", host.state.overlay).contains("short question"));
        host_type(&mut host, "Continue please").await;
        draw(&mut host);
        plain(&mut host, KeyCode::Enter).await;
        yes(&mut host).await;
        assert_eq!(provider.turn_requests().len(), 1);
        let frame = draw(&mut host);
        for label in [
            "0 chat excerpts",
            "short question",
            "**First reply**",
            "Continue please",
            "Ctrl+Y Send once",
        ] {
            assert!(frame.contains(label), "{label}: {frame}");
        }
        assert!(!frame.contains("Parent excerpt"));
        yes(&mut host).await;
        reply(&mut host).await;
        assert!(draw(&mut host).contains("Next reply"));
        assert_eq!(keys(&host), vec![key]);
        ctrl(&mut host, 's').await;
        let frame = draw(&mut host);
        for label in [
            "Replace this saved copy",
            "short question",
            "Next reply",
            "Ctrl+Y Replace",
            &key.revision.to_string(),
        ] {
            assert!(frame.contains(label), "{label}: {frame}");
        }
        assert_eq!(keys(&host), vec![key]);
        yes(&mut host).await;
        let [new] = keys(&host)[..] else { panic!() };
        assert_eq!(key.id, new.id);
        assert_ne!(key.revision, new.revision);
        let saved = host
            .runtime
            .repository
            .open_side_thread(&parent(&host), new)
            .unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(saved[1].0.as_str(), "Continue please");
        assert_eq!(saved[1].1.as_str(), "Next reply");
        plain(&mut host, KeyCode::Esc).await;
        restored_prompt(&mut host).await;
        let frame = list(&mut host).await;
        assert!(frame.contains("short question") && !frame.contains("Next reply"));
        ctrl(&mut host, 'd').await;
        yes(&mut host).await;
        let frame = draw(&mut host);
        assert!(
            frame.contains("Ctrl+Y Delete") && frame.contains(&new.revision.to_string()),
            "{frame}"
        );
        assert_eq!(keys(&host), vec![new]);
        plain(&mut host, KeyCode::Esc).await;
        assert!(draw(&mut host).contains("Ctrl+D Delete"));
        ctrl(&mut host, 'd').await;
        draw(&mut host);
        yes(&mut host).await;
        assert!(draw(&mut host).contains("Deleted this local copy"));
        assert!(keys(&host).is_empty());
        assert_eq!(provider.turn_requests().len(), 2);
        assert_eq!(usage(&host).asides, 2);
        assert_eq!(sent(&host), 0);
        assert_eq!(host.state.transcript.len(), 1);
        provider.shutdown();
    }
}

#[tokio::test]
async fn changed_copy_blocks_open_follow_send_replace_and_delete() {
    for action in ["open", "follow", "send", "replace", "delete"] {
        let provider = MockAnthropic::start_scripted(vec![text_sse("only reply")]).await;
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let key = save(&host, None, &[("old question", "old answer")]);
        match action {
            "open" => {
                list(&mut host).await;
            }
            "follow" => {
                list(&mut host).await;
                read(&mut host).await;
            }
            "send" | "replace" => {
                follow(&mut host).await;
                host_type(&mut host, "new question").await;
                plain(&mut host, KeyCode::Enter).await;
                reviewed(&mut host).await;
                if action == "replace" {
                    yes(&mut host).await;
                    reply(&mut host).await;
                    draw(&mut host);
                    ctrl(&mut host, 's').await;
                    assert!(draw(&mut host).contains("Ctrl+Y Replace"));
                }
            }
            "delete" => {
                list(&mut host).await;
                ctrl(&mut host, 'd').await;
                assert!(draw(&mut host).contains("Ctrl+Y Delete"));
            }
            _ => unreachable!(),
        };
        // A second writer has replaced this exact copy.
        let db = opencode_storage::repository::SqliteRepository::open(
            crate::runtime::database_path(&host.runtime.loaded.paths),
        )
        .unwrap();
        let fresh = db
            .save_side_thread(
                &parent(&host),
                Some(key),
                &[("changed question", "changed answer")],
            )
            .unwrap();
        match action {
            "open" => plain(&mut host, KeyCode::Enter).await,
            "follow" => plain(&mut host, KeyCode::Char('f')).await,
            _ => yes(&mut host).await,
        }
        assert!(matches!(menu(&host).phase, Phase::Failed(_)), "{action}");
        let frame = draw(&mut host);
        assert!(
            !frame.contains("old answer")
                && !frame.contains("changed question")
                && !frame.contains("changed answer")
        );
        assert_eq!(keys(&host), vec![fresh]);
        assert_eq!(
            provider.turn_requests().len(),
            usize::from(action == "replace")
        );
        assert_eq!(sent(&host), 0);
        provider.shutdown();
    }
}

#[tokio::test]
async fn private_labels_or_bodies_can_still_be_deleted_without_copying_them() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    for pair in [
        ("tui-test-key", "hidden answer"),
        ("ordinary question", "tui-test-key"),
    ] {
        let key = save(&host, None, &[pair]);
        let frame = list(&mut host).await;
        assert!(!frame.contains("tui-test-key"));
        plain(&mut host, KeyCode::Enter).await;
        let frame = draw(&mut host);
        assert!(
            frame.contains("Ctrl+D")
                && !frame.contains("tui-test-key")
                && !frame.contains("hidden answer"),
            "{frame}"
        );
        ctrl(&mut host, 'd').await;
        let frame = draw(&mut host);
        assert!(
            frame.contains(&key.revision.to_string()) && !frame.contains("tui-test-key"),
            "{frame}"
        );
        yes(&mut host).await;
        assert!(keys(&host).is_empty());
        plain(&mut host, KeyCode::Esc).await;
        restored_prompt(&mut host).await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn saving_an_answer_needs_a_new_physical_key_after_full_source_review() {
    let provider = MockAnthropic::start_scripted(vec![text_sse(&format!(
        "{}LAST_TAB\t\\t",
        "long private line\n".repeat(43)
    ))])
    .await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/btw long reply").await;
    reviewed(&mut host).await;
    yes(&mut host).await;
    reply(&mut host).await;
    draw(&mut host);
    ctrl(&mut host, 's').await;
    let small = |host: &mut Host| super::super::fork_picker::draw(host, 62, 14);
    let frame = small(&mut host);
    assert!(
        frame.contains("PgDn to review") && !frame.contains("Ctrl+Y Save"),
        "{frame}"
    );
    plain(&mut host, KeyCode::End).await;
    let frame = small(&mut host);
    assert!(
        frame.contains("Home to review skipped") && frame.contains(r"LAST_TAB\t\\t"),
        "{frame}"
    );
    yes(&mut host).await;
    assert!(keys(&host).is_empty());
    plain(&mut host, KeyCode::Home).await;
    for _ in 0..20 {
        small(&mut host);
        if menu(&host).paint.complete {
            break;
        }
        plain(&mut host, KeyCode::PageDown).await;
    }
    assert!(small(&mut host).contains("Ctrl+Y Save"));
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
            KeyCode::Char('y'),
            KeyModifiers::CONTROL,
            kind,
        )))
        .await;
    }
    plain(&mut host, KeyCode::Char('y')).await;
    ctrl(&mut host, 's').await;
    assert!(keys(&host).is_empty());
    let key = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    let effects = host.state.handle_key(key, Instant::now());
    let [Effect::AsideSaved(ticket)] = effects[..] else {
        panic!()
    };
    host.execute_effect(Effect::AsideSaved(ticket)).await;
    host.saved_aside_key(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        ticket,
    );
    host.saved_aside_key(key, ticket);
    assert!(keys(&host).is_empty());
    host.handle_terminal_event(Event::Resize(41, 9)).await;
    yes(&mut host).await;
    assert!(super::super::fork_picker::draw(&mut host, 41, 9).contains("Resize for /btw"));
    yes(&mut host).await;
    assert!(small(&mut host).contains("PgDn to review"));
    assert!(!menu(&host).paint.complete);
    host.handle_terminal_event(Event::Paste("y\r\n".into()))
        .await;
    yes(&mut host).await;
    assert!(keys(&host).is_empty());
    assert!(draw(&mut host).contains("Paste cancelled"));
    plain(&mut host, KeyCode::Esc).await;
    assert!(keys(&host).is_empty());
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test]
async fn reviewed_deletion_rechecks_owner_permissions_and_focus() {
    use opencode_core::{PermissionAction, PermissionEffect, PermissionRule, PermissionScope};
    let provider = MockAnthropic::start().await;
    for case in [
        "owner",
        "policy",
        "protected",
        "blur",
        "generation",
        "revision",
        "paste",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let id = host.session_id;
        let key = save(&host, None, &[("apricot", "still here")]);
        list(&mut host).await;
        ctrl(&mut host, 'd').await;
        assert!(draw(&mut host).contains("Ctrl+Y Delete"));
        match case {
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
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
            "protected" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "ASIDE_ADDED",
                        "apricot",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "blur" => {
                host.handle_terminal_event(Event::FocusLost).await;
                host.handle_terminal_event(Event::FocusGained).await;
            }
            "generation" => host.state.transcript_epoch += 1,
            "revision" => host.job_seq += 1,
            "paste" => {
                host.handle_terminal_event(Event::Paste("DELETE".into()))
                    .await;
            }
            _ => unreachable!(),
        }
        yes(&mut host).await;
        assert_eq!(host.session_id, id);
        assert_eq!(keys(&host), vec![key], "{case}");
        if matches!(case, "policy" | "protected" | "generation" | "revision") {
            assert!(!draw(&mut host).contains("apricot"), "{case}");
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn last_six_preview_names_the_omission_and_new_draft_breaks_the_link() {
    let provider =
        MockAnthropic::start_scripted(vec![text_sse("seventh answer"), text_sse("fresh answer")])
            .await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let previous = save(
        &host,
        None,
        &[
            ("oldest question", "oldest answer"),
            ("part two", "second"),
            ("part three", "third"),
            ("part four", "fourth"),
            ("part five", "fifth"),
            ("part six", "sixth"),
        ],
    );
    list(&mut host).await;
    read(&mut host).await;
    for _ in 0..3 {
        if menu(&host).paint.complete {
            break;
        }
        plain(&mut host, KeyCode::PageDown).await;
        draw(&mut host);
    }
    plain(&mut host, KeyCode::Char('f')).await;
    draw(&mut host);
    host_type(&mut host, "part seven").await;
    plain(&mut host, KeyCode::Enter).await;
    reviewed(&mut host).await;
    yes(&mut host).await;
    reply(&mut host).await;
    draw(&mut host);
    ctrl(&mut host, 's').await;
    let frame = draw(&mut host);
    assert!(
        frame.contains("leaves out the oldest exchange") && frame.contains("part two"),
        "{frame}"
    );
    assert!(!frame.contains("oldest question") && !frame.contains("oldest answer"));
    assert_eq!(keys(&host), vec![previous]);
    plain(&mut host, KeyCode::PageDown).await;
    let frame = draw(&mut host);
    assert!(
        frame.contains("seventh answer") && frame.contains("Ctrl+Y Replace"),
        "{frame}"
    );
    yes(&mut host).await;
    let [new] = keys(&host)[..] else { panic!() };
    let copy = host
        .runtime
        .repository
        .open_side_thread(&parent(&host), new)
        .unwrap();
    assert_eq!(copy.len(), 6);
    assert_eq!(copy[0].0.as_str(), "part two");
    assert_eq!(copy[5].1.as_str(), "seventh answer");
    draw(&mut host);
    plain(&mut host, KeyCode::Char('f')).await;
    draw(&mut host);
    host_type(&mut host, "independent draft").await;
    ctrl(&mut host, 'n').await;
    assert!(menu(&host).history.is_empty() && menu(&host).saved.origin.is_none());
    assert_eq!(menu(&host).question.as_str(), "independent draft");
    draw(&mut host);
    ctrl(&mut host, 's').await;
    assert!(menu(&host).saved.panel.is_none());
    plain(&mut host, KeyCode::Enter).await;
    reviewed(&mut host).await;
    yes(&mut host).await;
    reply(&mut host).await;
    draw(&mut host);
    ctrl(&mut host, 's').await;
    assert!(draw(&mut host).contains("Save a new local copy"));
    yes(&mut host).await;
    assert_eq!(keys(&host).len(), 2);
    assert!(keys(&host).contains(&new));
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn saved_answer_survives_settlement_without_caption_draft_or_queue_transfer() {
    let (_fixture, mut host, provider) = foreground().await;
    queue_text(&mut host, "waiting follow-up").await;
    host.state.composer.set_text("valuable draft");
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("btw");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Ctrl+S Saved"));
    ctrl(&mut host, 's').await;
    assert!(draw(&mut host).contains("No saved conversations"));
    plain(&mut host, KeyCode::Esc).await;
    draw(&mut host);
    host.state.handle_paste("one separate request");
    host_key_plain(&mut host, KeyCode::Enter).await;
    side_started(&mut host, &provider).await;
    provider.side.notify_one();
    reply(&mut host).await;
    draw(&mut host);
    ctrl(&mut host, 's').await;
    let frame = draw(&mut host);
    assert!(
        frame.contains("Ctrl+Y Save") && frame.contains("SIDE final answer"),
        "{frame}"
    );
    for text in [
        "foreground prompt",
        "STREAMING",
        "waiting follow-up",
        "valuable draft",
    ] {
        assert!(!frame.contains(text));
    }
    main_finished(&mut host, &provider).await;
    assert!(menu(&host).settled);
    yes(&mut host).await;
    assert_eq!(keys(&host).len(), 1);
    plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "valuable draft");
    assert_eq!(
        host.state.queued().unwrap().front().unwrap(),
        "waiting follow-up"
    );
    assert_eq!(provider.bodies.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_new_list_or_answer_page_must_still_pass_the_current_privacy_check() {
    let provider = MockAnthropic::start().await;
    for answer in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let key = save(
            &host,
            None,
            &[(
                "private apricot",
                &format!("{}still apricot", "long page\n".repeat(50)),
            )],
        );
        if !answer {
            for i in 0..10 {
                save(
                    &host,
                    None,
                    &[(&format!("other question {i}"), "unrelated")],
                );
            }
        }
        list(&mut host).await;
        if answer {
            read(&mut host).await;
        }
        let frame = super::super::fork_picker::draw(&mut host, 59, 14);
        assert!(!frame.contains("still apricot"));
        if !answer {
            assert!(!frame.contains("private apricot"));
        }
        plain(&mut host, KeyCode::Down).await;
        host.refresh_saved_aside_page();
        super::super::fork_picker::draw(&mut host, 59, 14);
        assert!(menu(&host).saved.panel.is_some() && !menu(&host).saved.check_page);
        host.secret_store
            .set(
                &host.runtime.workspace_root,
                "LOCAL_PRIVATE",
                "apricot",
                EnvSecretScope::Project,
            )
            .unwrap();
        plain(&mut host, KeyCode::End).await;
        assert!(menu(&host).saved.check_page);
        host.refresh_saved_aside_page();
        assert!(matches!(menu(&host).phase, Phase::Failed(_)));
        assert!(!draw(&mut host).contains("apricot"));
        assert!(keys(&host).contains(&key));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn saved_selection_requires_its_current_row_and_preserves_the_palette_draft() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = layout(&f, mini).await;
        let first = save(&host, None, &[("first question", "first answer")]);
        let second = save(&host, None, &[("second question", "second answer")]);
        host.state.composer.set_text("valuable draft");
        host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
        host.state.handle_paste("btw");
        host_key_plain(&mut host, KeyCode::Enter).await;
        draw(&mut host);
        ctrl(&mut host, 's').await;
        let frame = draw(&mut host);
        assert!(frame.contains(&second.id.to_string()) && !frame.contains("valuable draft"));
        plain(&mut host, KeyCode::Down).await;
        ctrl(&mut host, 'd').await;
        yes(&mut host).await;
        assert!(host.awaiting_confirmation_frame());
        host.refresh_saved_aside_page();
        let frame = draw(&mut host);
        assert!(
            frame.contains(&first.id.to_string()) && frame.contains("Enter Read"),
            "{frame}"
        );
        assert!(read(&mut host).await.contains("first answer"));
        plain(&mut host, KeyCode::Char('F')).await;
        draw(&mut host);
        host_type(&mut host, "unsent follow up").await;
        ctrl(&mut host, 's').await;
        assert!(menu(&host).saved.panel.is_none());
        assert_eq!(menu(&host).question.as_str(), "unsent follow up");
        plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "valuable draft");
        assert_eq!(keys(&host), vec![second, first]);
        assert_eq!(sent(&host), 0);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn long_saved_questions_have_distinct_single_line_labels_and_exact_delete_reviews() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    for mini in [false, true] {
        let mut host = layout(&f, mini).await;
        let question = format!(
            "Read the first files?\n\tThen check {}",
            "appendix ".repeat(14)
        );
        let second = format!("Why are tests slow? {}", "investigate ".repeat(11));
        let first = save(&host, None, &[(&question, "Full private text one")]);
        save(&host, None, &[(&second, "Full private text two")]);
        let first_frame = list(&mut host).await;
        let keys_before = keys(&host);
        assert_eq!(keys_before.len(), 2);
        for frame in [
            first_frame,
            super::super::fork_picker::draw(&mut host, 58, 18),
        ] {
            assert!(
                frame.contains("Read the first files? Then check"),
                "{frame}"
            );
            assert!(frame.contains("Why are tests slow?"), "{frame}");
            assert!(
                frame.contains('…')
                    && !frame.contains("Long question")
                    && !frame.contains("Full private text"),
                "{frame}"
            );
        }
        for (index, key) in keys_before.iter().enumerate() {
            if index > 0 {
                plain(&mut host, KeyCode::Down).await;
            }
            let frame = draw(&mut host);
            assert!(frame.contains(&key.id.to_string()), "{frame}");
            let label = if key.id == first.id {
                "Read the first files? Then check"
            } else {
                "Why are tests slow?"
            };
            assert!(frame.contains(&format!("› {label}")), "{frame}");
            ctrl(&mut host, 'd').await;
            let preview = draw(&mut host);
            assert!(
                preview.contains(label)
                    && preview.contains(&key.revision.to_string())
                    && !preview.contains("Full private text"),
                "{preview}"
            );
            plain(&mut host, KeyCode::Esc).await;
            assert!(draw(&mut host).contains("Saved · /btw"));
            assert_eq!(keys(&host), keys_before);
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
