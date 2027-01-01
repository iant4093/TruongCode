use super::*;
use opencode_core::permission::{PermissionAction, PermissionRequest};
use tokio::sync::oneshot;

pub(super) fn seed(host: &mut Host) {
    let id = host.session_id;
    host.rename_session(id, "Manual compaction".into());
    let history = [
        Message::text(id, Role::User, "Keep this earlier question", 10),
        Message::text(id, Role::Assistant, "Earlier answer", 11),
        Message::text(id, Role::User, "Remove just this turn", 12),
        Message::text(id, Role::Assistant, "Latest answer", 13),
    ];
    let db = &host.runtime.repository;
    for row in &history {
        db.append_message(row).unwrap();
    }
    host.state
        .begin_session(&db.get_session(id).unwrap().unwrap(), &history);
}

async fn key(host: &mut Host, code: KeyCode, modifiers: KeyModifiers) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, modifiers)))
        .await;
}

fn draw(host: &mut Host) -> String {
    fork_picker::draw(host, 108, 28)
}

async fn background(host: &mut Host) -> Background {
    tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap()
}

// Exercise the real undo with two SQLite turns. Both the visible marker
// and the private inverse-operation receipt must survive a refused launch.
pub(super) async fn reserve_redo(host: &mut Host) -> Uuid {
    host.state.open_navigation(true, "remove just");
    host.bind_timeline();
    assert!(draw(host).contains("Tab Preview"));
    key(host, KeyCode::Tab, KeyModifiers::NONE).await;
    assert!(draw(host).contains("U Undo"));
    key(host, KeyCode::Char('u'), KeyModifiers::NONE).await;
    let reply = background(host).await;
    assert!(matches!(reply, Background::Rewind(_)));
    host.handle_background(reply).await;
    assert!(draw(host).contains("Ctrl+U Undo"));
    key(host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    draw(host);
    assert!(host.turn_redo.is_some());
    assert_eq!(
        host.runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .len(),
        2
    );
    host.state.turn_redo.unwrap()
}

fn request(host: &mut Host) -> Effect {
    type_into(&mut host.state, "/compact");
    let effects = press_key(&mut host.state, KeyCode::Enter);
    assert_eq!(effects, vec![Effect::Compact]);
    assert_eq!(host.state.composer.text(), "/compact");
    Effect::Compact
}

#[tokio::test]
async fn active_compaction_refuses_stale_drafts_or_owners_before_any_provider_request() {
    let provider = MockAnthropic::start().await;
    for reason in [
        "archived",
        "model",
        "mode",
        "agent",
        "renamed",
        "replaced",
        "new tab",
        "workspace",
        "policy",
        "catalog",
        "summary model",
        "permission",
        "draft",
        "epoch",
        "profile",
        "replay",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        seed(&mut host);
        let id = host.session_id;
        let db = host.runtime.repository.clone();
        let effect = request(&mut host);
        match reason {
            "archived" => db.set_session_archived(id, true).unwrap(),
            "model" => {
                db.update_session_model(id, "test-cheap").unwrap();
            }
            "mode" => {
                host.runner.cancel();
                db.update_session_mode(id, AgentMode::Plan).unwrap();
            }
            "agent" => {
                db.set_session_agent(id, Some("changed")).unwrap();
            }
            "renamed" => {
                db.update_session_title(id, "Other window").unwrap();
            }
            "replaced" => {
                let c = rusqlite::Connection::open(crate::runtime::database_path(&fixture.paths))
                    .unwrap();
                c.execute(
                    "UPDATE sessions SET created_at=created_at+1 WHERE id=?1",
                    [id.to_string()],
                )
                .unwrap();
            }
            "new tab" => host.new_session(),
            "workspace" => host.state.workspace_root = fixture.workspace.join("other"),
            "policy" => fixture.write_global_config("[permissions]\nread='deny'\n"),
            "summary model" => {
                fixture.write_global_config("[agents.compaction]\nmodel='test-cheap'\n")
            }
            "catalog" => {
                let file = fixture.paths.model_catalog.as_ref().unwrap();
                let content = std::fs::read_to_string(file).unwrap();
                std::fs::write(
                    file,
                    content.replace("max_output = 8192", "max_output = 2048"),
                )
                .unwrap();
            }
            "profile" => host.runtime.loaded.paths.data_dir = fixture.workspace.clone(),
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: id,
                action: PermissionAction::Read,
                target: "ask".into(),
                description: None,
            }),
            "draft" => host.state.composer.set_text("Instead keep my draft"),
            "epoch" => host.state.transcript_epoch += 1,
            "replay" => {
                host.state.overlay = Overlay::Help;
                host.execute_effect(effect.clone()).await;
                assert!(matches!(host.state.overlay, Overlay::Help));
                host.state.close_overlay();
            }
            _ => unreachable!(),
        }
        let before = db.get_session(id).unwrap().unwrap();
        let draft = host.state.composer.text();
        host.execute_effect(effect).await;
        assert!(
            host.active_job.is_none() && host.turn_runner.is_none(),
            "{reason}"
        );
        assert!(!host.state.busy, "{reason}");
        assert_eq!(host.state.composer.text(), draft, "{reason}");
        assert_eq!(db.get_session(id).unwrap().unwrap(), before, "{reason}");
        assert_eq!(db.load_messages(id).unwrap().len(), 4, "{reason}");
        if reason == "permission" {
            assert!(host.state.pending_permission.is_some());
        }
    }
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn active_compaction_preserves_real_redo_before_and_after_async_admission() {
    let provider = MockAnthropic::start().await;
    for delayed in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        seed(&mut host);
        let id = host.session_id;
        let redo = reserve_redo(&mut host).await;
        let db = host.runtime.repository.clone();
        let stored = db.load_messages(id).unwrap();
        let effect = request(&mut host);
        if delayed {
            host.execute_effect(effect).await;
            assert!(host.active_job.is_some(), "{}", draw(&mut host));
            // This single-threaded runtime has not polled the spawned job yet.
            db.update_session_model(id, "test-cheap").unwrap();
            let result = background(&mut host).await;
            assert!(matches!(
                &result,
                Background::Compact {
                    result: Err(AgentError::Compaction(_)),
                    ..
                }
            ));
            host.handle_background(result).await;
        } else {
            db.set_session_archived(id, true).unwrap();
            host.execute_effect(effect).await;
            assert_eq!(host.state.composer.text(), "/compact");
        }
        assert!(host.active_job.is_none() && !host.state.busy);
        assert!(host.turn_redo.is_some());
        assert_eq!(host.state.turn_redo, Some(redo));
        assert_eq!(db.load_messages(id).unwrap(), stored);
    }
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn active_compaction_rechecks_after_a_late_response_and_preserves_stop() {
    for case in ["late", "cancel", "cancelled stale", "success"] {
        let (entered, wait) = oneshot::channel();
        let (release, gate) = oneshot::channel();
        let provider = MockAnthropic::start_with_gate(
            vec![text_sse("Verified summary")],
            Some((entered, gate)),
        )
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        seed(&mut host);
        let id = host.session_id;
        let redo = reserve_redo(&mut host).await;
        let db = host.runtime.repository.clone();
        let before = db.load_messages(id).unwrap();
        let effect = request(&mut host);
        host.execute_effect(effect).await;
        assert!(host.state.busy, "{}", draw(&mut host));
        tokio::time::timeout(Duration::from_secs(10), wait)
            .await
            .unwrap()
            .unwrap();
        match case {
            "late" => db.set_session_archived(id, true).unwrap(),
            "cancel" => host.cancel_turn(),
            "cancelled stale" => {
                db.update_session_mode(id, AgentMode::Plan).unwrap();
                host.cancel_turn();
            }
            _ => {}
        }
        let _ = release.send(());
        let reply = background(&mut host).await;
        host.handle_background(reply).await;
        assert!(!host.state.busy && host.active_job.is_none() && host.turn_runner.is_none());
        assert_eq!(provider.turn_requests().len(), 1);
        let after = db.load_messages(id).unwrap();
        if case == "success" {
            assert_eq!(after.len(), before.len() + 1);
            assert!(
                matches!(after.last().unwrap().parts.as_slice(), [MessagePart::Compaction{summary,..}] if summary.contains("Verified summary"))
            );
            assert!(host.turn_redo.is_none() && host.state.turn_redo.is_none());
        } else {
            assert_eq!(after, before);
            if case == "late" {
                assert!(host.turn_redo.is_some());
                assert_eq!(host.state.turn_redo, Some(redo));
            } else if case == "cancelled stale" {
                assert_eq!(db.get_session(id).unwrap().unwrap().mode, AgentMode::Plan);
            } else {
                assert!(!host.runner.is_cancelled());
                assert!(draw(&mut host).contains("Compaction cancelled"));
            }
        }
        provider.shutdown();
    }
}

const DRAFT: &str = "/private_unsubmitted_instruction";
const CONFIRM: &str = "Ctrl+Y Compact chat";

fn stage(host: &mut Host, fixture: &TuiFixture) {
    let file = fixture.workspace.join("ATTACHMENT_PENDING.pdf");
    fixture.write_workspace_file("ATTACHMENT_PENDING.pdf", "%PDF-1.7\nUNSENT_BYTES\n%%EOF");
    host.state.pending_files.append(&file).unwrap();
    // Staged bytes are private. Opening or confirming must never reopen
    // the original local path or turn this pasted command into an action.
    std::fs::remove_file(file).unwrap();
    host.state.composer.set_text(DRAFT);
    host.state.composer.mark_clipboard_command();
    host.state.composer.select_drag(2..7, true);
}

async fn search_compact(host: &mut Host) {
    palette::search_transcript(host, "session.compact").await;
    let Overlay::Palette(menu) = &host.state.overlay else {
        unreachable!()
    };
    assert_eq!(menu.rows[0].title, "Compact this chat");
    assert!(menu.rows[0].blocked(&host.state).is_none());
    assert!(draw(host).contains("Compact this chat"));
}

async fn review(host: &mut Host) {
    search_compact(host).await;
    key(host, KeyCode::Enter, KeyModifiers::NONE).await;
    assert!(!host.state.busy && host.active_job.is_none());
    assert!(host.state.compaction_review().is_some(), "{}", draw(host));
    assert!(host.state.compaction_review().unwrap().screen.is_none());
}

async fn confirm(host: &mut Host) {
    key(host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
}

#[tokio::test]
async fn active_compaction_palette_keeps_the_marked_draft_and_file_batch_on_cancel_and_success() {
    for mini in [true, false] {
        let provider = MockAnthropic::start_scripted(vec![text_sse("Saved chat summary")]).await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        seed(&mut host);
        host.state.mini_replay = mini.then_some(20);
        stage(&mut host, &fixture);
        let db = host.runtime.repository.clone();
        let before = db.load_messages(host.session_id).unwrap();
        let batch = host.state.pending_files.batch_id();
        let revision = host.state.composer.projection_revision();
        let preserved = |host: &Host| {
            assert!(host.state.has_files());
            assert_eq!(host.state.pending_files.batch_id(), batch);
            assert_eq!(host.state.composer.text(), DRAFT);
            assert!(host.state.composer.clipboard_command());
            assert!(host.state.composer.projection_revision().ptr_eq(&revision));
            assert_eq!(host.state.composer.selection(), Some(2..7));
            assert_eq!(host.state.composer.cursor(), 7);
        };
        search_compact(&mut host).await;
        key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
        draw(&mut host);
        preserved(&host);
        review(&mut host).await;
        let shown = draw(&mut host);
        assert!(
            shown.contains(CONFIRM) && shown.contains("provider credits"),
            "{shown}"
        );
        key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
        draw(&mut host);
        preserved(&host);
        assert!(provider.requests.lock().unwrap().is_empty());
        assert_eq!(db.load_messages(host.session_id).unwrap(), before);
        review(&mut host).await;
        // Neither the opening Enter nor a second queued confirmation
        // without an actual frame is permission to start a model call.
        key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        confirm(&mut host).await;
        assert!(!host.state.busy);
        assert!(!fork_picker::draw(&mut host, 42, 10).contains(CONFIRM));
        confirm(&mut host).await;
        assert!(!host.state.busy);
        for kind in [
            crossterm::event::KeyEventKind::Repeat,
            crossterm::event::KeyEventKind::Release,
        ] {
            assert!(draw(&mut host).contains(CONFIRM));
            host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char('y'),
                KeyModifiers::CONTROL,
                kind,
            )))
            .await;
            assert!(!host.state.busy);
        }
        for event in [
            Event::FocusLost,
            Event::FocusGained,
            Event::Resize(88, 18),
            Event::Paste("Never compact".into()),
        ] {
            host.handle_terminal_event(event).await;
            confirm(&mut host).await;
            assert!(!host.state.busy);
        }
        preserved(&host);
        assert!(provider.requests.lock().unwrap().is_empty());
        assert!(draw(&mut host).contains(CONFIRM));
        confirm(&mut host).await;
        assert!(
            host.active_job.is_some() && host.state.busy,
            "{}",
            draw(&mut host)
        );
        preserved(&host);
        let reply = background(&mut host).await;
        assert!(matches!(
            &reply,
            Background::Compact {
                result: Ok(Some(_)),
                ..
            }
        ));
        host.handle_background(reply).await;
        preserved(&host);
        assert_eq!(
            db.load_messages(host.session_id).unwrap().len(),
            before.len() + 1
        );
        let sent = provider.turn_requests();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].contains("Keep this earlier question"));
        for private in [
            DRAFT,
            "ATTACHMENT_PENDING.pdf",
            "UNSENT_BYTES",
            "Never compact",
            "session.compact",
        ] {
            assert!(!sent[0].contains(private), "{private}");
        }
        provider.shutdown();
    }
}

#[tokio::test]
async fn active_compaction_palette_refuses_stale_history_route_draft_and_approval() {
    let provider = MockAnthropic::start().await;
    for case in [
        "append",
        "model",
        "mode",
        "role",
        "title",
        "archive",
        "policy",
        "route",
        "cursor",
        "mark",
        "files",
        "selection",
        "epoch",
        "tab",
        "permission",
        "replace",
        "before selection",
        "replay",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        seed(&mut host);
        let id = host.session_id;
        let db = host.runtime.repository.clone();
        stage(&mut host, &fixture);
        if case == "before selection" {
            search_compact(&mut host).await;
            host.state.composer.set_text(DRAFT);
            key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
            assert!(host.state.compaction_review().is_none());
            continue;
        }
        review(&mut host).await;
        assert!(draw(&mut host).contains(CONFIRM));
        match case {
            "append" => {
                db.append_message(&Message::text(id, Role::Assistant, "Late message", 14))
                    .unwrap();
            }
            "model" => {
                db.update_session_model(id, "test-cheap").unwrap();
            }
            "mode" => {
                db.update_session_mode(id, AgentMode::Plan).unwrap();
            }
            "role" => {
                db.set_session_agent(id, Some("other")).unwrap();
            }
            "title" => {
                db.update_session_title(id, "Other window").unwrap();
            }
            "archive" => db.set_session_archived(id, true).unwrap(),
            "policy" => fixture.write_global_config("[permissions]\nread='deny'\n"),
            "route" => fixture.write_global_config("[agents.compaction]\nmodel='test-cheap'\n"),
            "cursor" => {
                host.state.composer.move_left();
            }
            "selection" => host.state.composer.select_drag(1..7, true),
            "mark" => {
                host.state.composer.set_text(DRAFT);
                host.state.composer.select_drag(2..7, true);
            }
            "files" => assert!(host.state.pending_files.remove(0)),
            "epoch" => host.state.transcript_epoch += 1,
            "tab" => host.state.session_id = Some(Uuid::new_v4()),
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: id,
                action: PermissionAction::Read,
                target: "check first".into(),
                description: None,
            }),
            "replace" => {
                let c = rusqlite::Connection::open(crate::runtime::database_path(&fixture.paths))
                    .unwrap();
                c.execute(
                    "UPDATE sessions SET created_at=created_at+1 WHERE id=?1",
                    [id.to_string()],
                )
                .unwrap();
            }
            "replay" => {
                let effect = host.state.confirm_compaction().unwrap();
                host.state.overlay = Overlay::Help;
                host.execute_effect(effect.clone()).await;
                host.state.close_overlay();
                host.execute_effect(effect).await;
                assert!(!host.state.busy);
                continue;
            }
            _ => unreachable!(),
        }
        let before = db.load_messages(id).unwrap();
        let stamp = host.state.stash_stamp();
        confirm(&mut host).await;
        assert!(!host.state.busy && host.active_job.is_none(), "{case}");
        assert!(host.state.stash_stamp() == stamp, "{case}");
        assert_eq!(db.load_messages(id).unwrap(), before, "{case}");
        if case == "permission" {
            assert!(host.state.pending_permission.is_some());
        }
    }
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn active_compaction_palette_discloses_redo_and_preserves_it_on_cancellation_or_late_refusal()
{
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    seed(&mut host);
    let redo = reserve_redo(&mut host).await;
    let db = host.runtime.repository.clone();
    let id = host.session_id;
    let before = db.load_messages(id).unwrap();
    stage(&mut host, &fixture);
    let stamp = host.state.stash_stamp();
    for cancel in [true, false] {
        review(&mut host).await;
        assert!(draw(&mut host).contains("clear your turn redo"));
        assert_eq!(host.state.turn_redo, Some(redo));
        if cancel {
            key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
            draw(&mut host);
        } else {
            confirm(&mut host).await;
            assert!(host.state.busy);
            // Mutate the review before the background runner acquires its
            // admission lock. The saved draft must still remain untouched.
            db.update_session_model(id, "test-cheap").unwrap();
            let reply = background(&mut host).await;
            assert!(matches!(
                &reply,
                Background::Compact {
                    result: Err(AgentError::Compaction(_)),
                    ..
                }
            ));
            host.handle_background(reply).await;
        }
        assert!(host.turn_redo.is_some());
        assert_eq!(host.state.turn_redo, Some(redo));
        assert_eq!(db.load_messages(id).unwrap(), before);
        assert!(host.state.stash_stamp() == stamp);
        assert!(host.state.composer.clipboard_command());
    }
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn active_compaction_configured_key_requires_painted_confirmation_and_preserves_the_editor() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        seed(&mut host);
        host.state.mini_replay = mini.then_some(20);
        host.state.keymap = serde_json::from_str(r#"{"session.compact":"f6"}"#).unwrap();
        stage(&mut host, &fixture);
        let batch = host.state.pending_files.batch_id();
        let before = host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap();
        draw(&mut host);
        key(&mut host, KeyCode::F(6), KeyModifiers::NONE).await;
        assert!(
            host.state.compaction_review().is_some(),
            "{}",
            draw(&mut host)
        );
        confirm(&mut host).await;
        assert!(!host.state.busy && host.active_job.is_none());
        assert!(draw(&mut host).contains(CONFIRM));
        key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.pending_files.batch_id(), batch);
        assert_eq!(host.state.composer.text(), DRAFT);
        assert!(host.state.composer.clipboard_command());
        assert_eq!(host.state.composer.selection(), Some(2..7));
        assert_eq!(
            host.runtime
                .repository
                .load_messages(host.session_id)
                .unwrap(),
            before
        );
    }
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}
