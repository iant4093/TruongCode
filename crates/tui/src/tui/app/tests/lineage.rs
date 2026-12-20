use super::*;
use crate::tui::lineage::Picker;
use crossterm::event::{KeyEventKind, MouseEventKind};
use opencode_core::{PermissionAction, PermissionRequest};

fn menu(host: &Host) -> &Picker {
    let Overlay::Lineage(menu) = &host.state.overlay else {
        panic!("expected lineage picker")
    };
    menu
}

fn draw(host: &mut Host) -> String {
    fork_picker::draw(host, 114, 25)
}

fn seed(host: &mut Host) -> (SessionRecord, SessionRecord, Uuid) {
    let id = host.session_id;
    let repo = &host.runtime.repository;
    let first = Message::text(id, Role::User, "first prompt", 1);
    let reply = Message::text(id, Role::Assistant, "answer", 2);
    let reply_id = reply.id;
    let rows = [first, reply, Message::text(id, Role::User, "unselected", 3)];
    for row in &rows {
        repo.append_message(row).unwrap();
    }
    let src = repo.update_session_title(id, "Origin").unwrap();
    host.state.begin_session(&src, &rows);
    let fork = repo
        .fork_session_from_message(id, rows[0].id, "Branch")
        .unwrap();
    (src, fork.session, reply_id)
}

async fn palette_lineage(host: &mut Host) {
    host_key(host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host_type(host, "lineage").await;
    host_key_plain(host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Lineage(_)));
}

fn arm(host: &mut Host) -> Effect {
    assert!(draw(host).contains("Enter open"));
    press_key(&mut host.state, KeyCode::Enter).pop().unwrap()
}

#[tokio::test]
async fn lineage_opens_saved_forks_and_returns_to_the_exact_draft_and_staged_files() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let (src, copy, boundary) = seed(&mut host);
    let repo = host.runtime.repository.clone();
    let (review, msgs) = repo.review_fork(&copy, None).unwrap();
    let leaf = repo
        .fork_session_copy_before(&review, Some(msgs[0].id), "Editable")
        .unwrap()
        .0
        .session;
    let worker = repo
        .create_session(
            &NewSession::new(&src.workspace_path, &src.model_id)
                .with_title("hidden worker")
                .with_parent_id(src.id),
        )
        .unwrap();
    assert!(host.state.tabs.find(copy.id).is_none());
    fixture.write_workspace_file("saved.pdf", "%PDF-1.7\noriginal\n%%EOF");
    submit_draft(&mut host, "/attach saved.pdf").await;
    host.state.composer.set_text("private λ draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    palette_lineage(&mut host).await;
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert_eq!(menu(&host).rows.len(), 1);
    let screen = draw(&mut host);
    assert!(
        screen.contains("Fork lineage") && screen.contains("Copy") && screen.contains("Branch")
    );
    assert!(screen.contains(&format!("Through {boundary} · 2 messages copied")));
    assert!(!screen.contains("Editable") && !screen.contains("hidden worker"));
    assert!(!format!("{:?}", host.state.overlay).contains("private"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, copy.id);
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    assert!(host.state.worker_parent.is_none());
    submit_draft(&mut host, "/lineage").await;
    let screen = draw(&mut host);
    assert_eq!(menu(&host).rows.len(), 2);
    assert_eq!(menu(&host).rows[0].session.id, src.id);
    assert_eq!(menu(&host).rows[1].session.id, leaf.id);
    assert!(screen.contains("Source") && screen.contains("Origin") && screen.contains("Editable"));
    assert!(screen.contains(&format!("Before {} · 0 messages copied", msgs[0].id)));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, src.id);
    assert_eq!(host.state.composer.text(), "private λ draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(host.state.file_labels().next(), Some(("PDF", "saved.pdf")));
    assert_eq!(host.state.tabs.open.len(), 2);
    assert_eq!(repo.list_sessions().unwrap().len(), 4);
    host.load_session(worker.id).await;
    assert_eq!(host.state.worker_parent, Some(src.id));
    host.execute_effect(Effect::Lineage {
        session: worker.id,
        ticket: None,
    })
    .await;
    assert!(!matches!(host.state.overlay, Overlay::Lineage(_)));
    assert_eq!(host.session_id, worker.id);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn only_a_visible_deliberate_choice_opens_and_moving_disarms_old_selections() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let repo = host.runtime.repository.clone();
    let src = repo.get_session(host.session_id).unwrap().unwrap();
    for i in 0..13 {
        repo.fork_session_copy(&src, format!("copy {i}\x1b\u{202e}"), None, false)
            .unwrap();
    }
    submit_draft(&mut host, "/lineage").await;
    assert_eq!(menu(&host).rows.len(), 13);
    let tiny = fork_picker::draw(&mut host, 36, 8);
    assert!(tiny.contains("Resize to browse forks"));
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    let screen = draw(&mut host);
    assert!(screen.contains("Empty source · 0 messages copied"));
    assert!(!screen.contains(['\x1b', '\u{202e}']));
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        let event = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, kind);
        assert!(host.state.handle_key(event, Instant::now()).is_empty());
    }
    let stale = arm(&mut host);
    host_key_plain(&mut host, KeyCode::PageDown).await;
    assert_eq!(menu(&host).selected, 9);
    host.execute_effect(stale).await;
    assert_eq!(host.session_id, src.id);
    host_key_plain(&mut host, KeyCode::End).await;
    assert_eq!(menu(&host).selected, 12);
    host.state.handle_mouse(MouseEventKind::ScrollUp);
    assert_eq!(menu(&host).selected, 11);
    host_key_plain(&mut host, KeyCode::Home).await;
    let stale = arm(&mut host);
    host.state.handle_paste("private text");
    host.execute_effect(stale).await;
    assert!(host.state.composer.is_empty() && host.session_id == src.id);
    let stale = arm(&mut host);
    // A fresh order can put a different valid fork under the same index.
    let Overlay::Lineage(picker) = &mut host.state.overlay else {
        unreachable!()
    };
    picker.rows.swap(0, 1);
    host.execute_effect(stale).await;
    assert_eq!(host.session_id, src.id);
    let current = arm(&mut host);
    let expected = menu(&host).rows[0].session.id;
    host.execute_effect(current.clone()).await;
    assert_eq!(host.session_id, expected);
    host.execute_effect(current).await;
    assert_eq!(host.session_id, expected);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn changed_workspace_links_drafts_or_pending_actions_cannot_replay_a_selection() {
    let provider = MockAnthropic::start().await;
    for change in [
        "moved",
        "current moved",
        "renamed",
        "deleted",
        "workspace",
        "busy",
        "draft",
        "link",
        "permission",
        "closed",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let (src, copy, _) = seed(&mut host);
        let repo = host.runtime.repository.clone();
        host.state.composer.set_text("unsent");
        palette_lineage(&mut host).await;
        let stale = arm(&mut host);
        host.execute_effect(Effect::NewSession).await;
        host.start_auto_resume_turn();
        assert!(host.active_job.is_none() && matches!(host.state.overlay, Overlay::Lineage(_)));
        match change {
            "moved" => {
                repo.move_session_to_workspace(copy.id, "other").unwrap();
            }
            "current moved" => {
                repo.move_session_to_workspace(src.id, "other").unwrap();
            }
            "renamed" => {
                repo.update_session_title(copy.id, "different").unwrap();
            }
            "deleted" => {
                repo.delete_session(copy.id).unwrap();
            }
            "workspace" => host.state.workspace_root = fixture.workspace.join("other"),
            "busy" => host.state.busy = true,
            "draft" => host.state.composer.set_text("edited"),
            "link" => {
                let Overlay::Lineage(menu) = &mut host.state.overlay else {
                    unreachable!()
                };
                menu.rows[0].origin.copied_messages += 1;
            }
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: src.id,
                action: PermissionAction::Read,
                target: "review".into(),
                description: None,
            }),
            "closed" => host_key_plain(&mut host, KeyCode::Esc).await,
            _ => unreachable!(),
        }
        host.execute_effect(stale).await;
        assert_eq!(host.session_id, src.id, "{change}");
        assert_eq!(
            host.state.composer.text(),
            if change == "draft" {
                "edited"
            } else {
                "unsent"
            },
            "{change}"
        );
        assert_eq!(host.state.tabs.open.len(), 1);
        assert!(host.active_job.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn empty_lineage_and_invalid_arguments_are_local_and_custom_lineage_keeps_precedence() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/lineage").await;
    assert!(draw(&mut host).contains("No local fork source or direct copies"));
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    host_key_plain(&mut host, KeyCode::Esc).await;
    submit_draft(&mut host, "/lineage unexpected").await;
    assert_eq!(host.state.composer.text(), "/lineage unexpected");
    assert!(host.state.composer.history().is_empty());
    drop(host);
    fixture.write_command(
        "lineage",
        "---\ndescription: team template\n---\nCustom fork guide",
    );
    let mut custom = test_host(&fixture).await;
    submit_draft(&mut custom, "/lineage").await;
    assert_eq!(custom.state.composer.text().trim(), "Custom fork guide");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
