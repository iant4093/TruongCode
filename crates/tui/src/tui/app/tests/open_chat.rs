use super::*;
use crate::tui::workspace::{WorkspaceList, WorkspaceMenu};
use crossterm::event::{MouseEvent, MouseEventKind};
use opencode_core::{normalize_path, permission::engine::PermissionMode};

fn menu(host: &Host) -> &WorkspaceMenu {
    let Overlay::Workspaces(menu) = &host.state.overlay else {
        panic!("expected workspace menu");
    };
    menu
}

fn frame(host: &mut Host, width: u16, height: u16) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|f| render::draw_interactive(f, &mut host.state))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

async fn open(host: &mut Host, query: &str) {
    workspace_shortcut(host, 'p').await;
    assert_eq!(menu(host).list, WorkspaceList::Projects);
    host_key(host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    assert!(menu(host).list.is_chats());
    host.state.handle_paste(query);
}

async fn select(host: &mut Host, id: Uuid) {
    open(host, &id.to_string()).await;
    assert_eq!(menu(host).matches.len(), 1);
    let text = frame(host, 110, 26);
    assert!(text.contains(&id.to_string()), "{text}");
    assert_eq!(menu(host).visible_chat, Some(id));
    host_key_plain(host, KeyCode::Enter).await;
    assert_eq!(host.session_id, id, "{}", rendered_screen(&host.state));
}

fn saved(host: &Host, path: &std::path::Path, title: &str, model: &str) -> SessionRecord {
    host.runtime
        .repository
        .create_session(&NewSession::new(normalize_path(path), model).with_title(title))
        .unwrap()
}

#[tokio::test]
async fn picker_rename_keeps_another_clients_title_after_refresh_and_enter() {
    use crate::tui::sessions::SessionAction;
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        host.state.composer.set_text("unsubmitted work");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        let target = saved(
            &host,
            &host.runtime.workspace_root,
            "Original",
            "test-model",
        );
        let other = SqliteRepository::open(crate::runtime::database_path(&fixture.paths)).unwrap();
        host.open_sessions();
        host_type(&mut host, &target.id.to_string()).await;
        assert_eq!(host.state.selected_session_record(), Some(&target));
        host_key_plain(&mut host, KeyCode::F(2)).await;
        host_type(&mut host, " draft").await;
        let external = other
            .update_session_title(target.id, "Edited by another client")
            .unwrap();
        host_key_plain(&mut host, KeyCode::F(5)).await;
        assert_eq!(host.state.selected_session_record(), Some(&external));
        other
            .update_session_title(host.session_id, "Updated active title")
            .unwrap();
        host_key_plain(&mut host, KeyCode::F(5)).await;
        assert_eq!(host.state.session_title, "Updated active title");
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(
            other.get_session(target.id).unwrap(),
            Some(external.clone())
        );
        assert!(matches!(
            &host.state.overlay,
            Overlay::Sessions {
                action: SessionAction::Rename { editor, error: Some(_), .. }, ..
            } if editor.text() == "Original draft"
        ));
        assert!(frame(&mut host, 120, 30).contains("Original draft"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(other.get_session(target.id).unwrap(), Some(external));
        host_key_plain(&mut host, KeyCode::Esc).await;
        host_key_plain(&mut host, KeyCode::F(2)).await;
        host_type(&mut host, " reviewed").await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(
            other.get_session(target.id).unwrap().unwrap().title,
            "Edited by another client reviewed"
        );
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "unsubmitted work");
        assert_eq!(host.state.composer.cursor(), cursor);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn picker_rename_checks_each_writer_atomically_and_keeps_unrelated_changes() {
    use std::sync::Barrier;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let host = test_host(&fixture).await;
    let path = crate::runtime::database_path(&fixture.paths);
    let first = SqliteRepository::open(&path).unwrap();
    let second = SqliteRepository::open(&path).unwrap();
    let owner = first.get_session(host.session_id).unwrap().unwrap();
    let target = saved_session(&host, "Original", None);
    let foreign = second
        .create_session(&NewSession::new("/different", "test-model").with_title("Elsewhere"))
        .unwrap();
    assert!(first
        .rename_picker_session(&owner, &foreign, None, false, "Wrong project")
        .unwrap()
        .is_none());
    second
        .update_session_title(owner.id, "A separate edit")
        .unwrap();
    let message = Message::text(
        target.id,
        Role::Assistant,
        "Keep this answer",
        target.updated_at + 1,
    );
    second.append_message(&message).unwrap();
    let barrier = Barrier::new(2);
    let write = |db: &SqliteRepository, title: &str| {
        barrier.wait();
        db.rename_picker_session(&owner, &target, None, false, title)
            .unwrap()
    };
    let (one, two) = std::thread::scope(|scope| {
        let one = scope.spawn(|| write(&first, "One"));
        let two = scope.spawn(|| write(&second, "Two"));
        (one.join().unwrap(), two.join().unwrap())
    });
    assert_ne!(one.is_some(), two.is_some());
    let winner = one.or(two).unwrap();
    assert!(winner.updated_at > target.updated_at);
    assert_eq!(first.get_session(target.id).unwrap(), Some(winner));
    assert_eq!(first.load_messages(target.id).unwrap(), [message]);
    assert_eq!(
        second.get_session(owner.id).unwrap().unwrap().title,
        "A separate edit"
    );
    assert_eq!(second.get_session(foreign.id).unwrap(), Some(foreign));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn picker_rename_keeps_valid_active_child_and_archived_rows_editable() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let owner = host.session_id;
    let repo = host.runtime.repository.clone();
    let parent = saved_session(&host, "Folder", None);
    let worker = saved_session(&host, "Worker", Some(parent.id));
    let active = repo.update_session_title(owner, "Active").unwrap();
    repo.set_session_archived(parent.id, true).unwrap();
    let archived = parent.id;
    for row in [active, worker, parent] {
        host.open_sessions();
        host_type(&mut host, &row.id.to_string()).await;
        assert_eq!(host.state.selected_session_record(), Some(&row));
        host_key_plain(&mut host, KeyCode::F(2)).await;
        host_type(&mut host, " reviewed").await;
        host_key_plain(&mut host, KeyCode::F(5)).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        let saved = repo.get_session(row.id).unwrap().unwrap();
        assert_eq!(saved.title, format!("{} reviewed", row.title));
        assert_eq!(saved.parent_id, row.parent_id);
        assert_eq!(saved.model_id, row.model_id);
        assert_eq!(host.session_id, owner);
        if row.id == owner {
            assert_eq!(host.state.session_title, saved.title);
        } else {
            assert!(repo
                .rename_reviewed_session(&saved, "Other")
                .unwrap()
                .is_none());
        }
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    assert_eq!(repo.session_archives().unwrap().get(&archived), Some(&true));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn picker_rename_refuses_stale_origins_even_when_enter_arrives_before_refresh() {
    use crate::tui::sessions::SessionAction;
    let provider = MockAnthropic::start().await;
    for case in [
        "title",
        "model",
        "mode",
        "move",
        "archive",
        "replace",
        "replace owner",
        "refreshed replacement owner",
        "other tab",
        "checkout",
        "parent",
        "parent archive",
        "parent moved",
        "parent replaced",
        "parent archive restored",
        "selection",
        "blocked",
        "refresh",
        "same editor reopened",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let owner = host.session_id;
        let path = crate::runtime::database_path(&fixture.paths);
        let other = SqliteRepository::open(&path).unwrap();
        let parent = saved_session(&host, "Top", None);
        let child = case.starts_with("parent");
        let target = saved_session(&host, "Chosen", child.then_some(parent.id));
        host.open_sessions();
        host_type(&mut host, &target.id.to_string()).await;
        host_key_plain(&mut host, KeyCode::F(2)).await;
        host_type(&mut host, " draft").await;
        let stale = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
        let sql = rusqlite::Connection::open(&path).unwrap();
        match case {
            "title" => {
                other.update_session_title(target.id, "External").unwrap();
            }
            "mode" => {
                other
                    .update_session_mode(target.id, AgentMode::Plan)
                    .unwrap();
            }
            "model" => {
                other.update_session_model(target.id, "elsewhere").unwrap();
            }
            "move" => {
                other.move_session_to_workspace(target.id, "moved").unwrap();
            }
            "archive" => other.set_session_archived(target.id, true).unwrap(),
            "replace" => {
                assert!(other.delete_session(target.id).unwrap());
                sql.execute(
                    "INSERT INTO sessions(id,title,workspace_path,mode,model_id,created_at,updated_at) \
                     VALUES(?1,?2,?3,?4,?5,?6,?7)",
                    rusqlite::params![
                        target.id.to_string(),
                        target.title,
                        target.workspace_path,
                        target.mode.as_str(),
                        target.model_id,
                        target.created_at + 1,
                        target.updated_at + 1,
                    ],
                )
                .unwrap();
            }
            "replace owner" | "parent replaced" => {
                let id = if case == "replace owner" {
                    owner
                } else {
                    parent.id
                };
                sql.execute(
                    "UPDATE sessions SET created_at=created_at+1 WHERE id=?1",
                    [id.to_string()],
                )
                .unwrap();
            }
            "refreshed replacement owner" => {
                let current = host.state.session_title.clone();
                sql.execute(
                    "UPDATE sessions SET created_at=created_at+1, title='Unrelated' WHERE id=?1",
                    [owner.to_string()],
                )
                .unwrap();
                host_key_plain(&mut host, KeyCode::F(5)).await;
                assert_eq!(host.state.session_title, current);
                assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
            }
            "other tab" => host.state.session_id = Some(Uuid::new_v4()),
            "checkout" => host.state.workspace_root.push("changed"),
            "parent" => {
                sql.execute(
                    "UPDATE sessions SET parent_id=NULL WHERE id=?1",
                    [target.id.to_string()],
                )
                .unwrap();
            }
            "parent archive" => other.set_session_archived(parent.id, true).unwrap(),
            "parent archive restored" => {
                other.set_session_archived(parent.id, true).unwrap();
                host_key_plain(&mut host, KeyCode::F(5)).await;
                other.set_session_archived(parent.id, false).unwrap();
                host_key_plain(&mut host, KeyCode::F(5)).await;
                assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
            }
            "parent moved" => {
                sql.execute(
                    "UPDATE sessions SET workspace_path='/foreign' WHERE id=?1",
                    [parent.id.to_string()],
                )
                .unwrap();
            }
            "refresh" => host_key_plain(&mut host, KeyCode::F(5)).await,
            "blocked" => host.state.cancelling = true,
            "selection" => {
                let Overlay::Sessions {
                    sessions,
                    matches,
                    selected,
                    ..
                } = &mut host.state.overlay
                else {
                    panic!("missing picker")
                };
                *matches = vec![sessions.iter().position(|row| row.id == parent.id).unwrap()];
                *selected = 0;
            }
            "same editor reopened" => {
                host_key_plain(&mut host, KeyCode::Esc).await;
                host_key_plain(&mut host, KeyCode::F(2)).await;
                host_type(&mut host, " draft").await;
            }
            _ => unreachable!(),
        }
        let rows = other.list_sessions().unwrap();
        let archived = other.session_archives().unwrap();
        host.execute_effect(stale.clone()).await;
        host.execute_effect(stale).await;
        assert_eq!(other.list_sessions().unwrap(), rows, "{case}");
        assert_eq!(other.session_archives().unwrap(), archived, "{case}");
        assert!(
            matches!(
                &host.state.overlay,
                Overlay::Sessions {
                    action: SessionAction::Rename { editor, .. }, ..
                } if editor.text() == "Chosen draft"
            ),
            "{case}"
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pointer_modal_wheels_never_reach_the_transcript() {
    use MouseEventKind::{ScrollDown, ScrollUp};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.view.mouse_capture = true;
    host.open_sessions();
    host.state.scroll_up(8);
    for overlay in [
        std::mem::replace(&mut host.state.overlay, Overlay::None),
        Overlay::Agent { selected: 0 },
        Overlay::ConfirmExit,
    ] {
        host.state.overlay = overlay;
        for kind in [ScrollUp, ScrollDown] {
            host.state.handle_mouse(kind);
            assert_eq!(host.state.scroll_back, 8);
            host.handle_terminal_event(Event::Mouse(MouseEvent {
                kind,
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            }))
            .await;
            assert_eq!(host.state.scroll_back, 8);
        }
    }
    host.state.close_overlay();
    host.state.handle_mouse(ScrollUp);
    assert!(host.state.scroll_back > 8);
    provider.shutdown();
}

const MANAGER_SIZE: (u16, u16) = (108, 23);

#[tokio::test]
async fn session_filter_reset_restores_pins_and_waits_for_the_new_local_row() {
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let pinned = saved(
        &host,
        &host.runtime.workspace_root,
        "First pin",
        "test-model",
    );
    let other = saved(
        &host,
        &host.runtime.workspace_root,
        "Scoped entry",
        "test-model",
    );
    host.open_sessions();
    host.state.handle_paste("First pin");
    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    assert_eq!(host.state.pin_slots(), [pinned.id]);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.composer.set_text("unsubmitted draft");
    host.open_sessions();
    host.state.handle_paste("Scoped");
    let before = host.runtime.repository.list_sessions().unwrap();
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        let key = KeyEvent::new_with_kind(KeyCode::Char('u'), KeyModifiers::CONTROL, kind);
        assert!(host.state.handle_key(key, Instant::now()).is_empty());
        assert_eq!(local(&host), ("Scoped", Some(other.id)));
    }
    host_key(
        &mut host,
        KeyCode::Char('u'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )
    .await;
    assert_eq!(local(&host), ("Scoped", Some(other.id)));
    let text = frame(&mut host, 116, 28);
    assert!(
        text.contains("Ctrl+U") && text.contains("clear filter"),
        "{text}"
    );
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert_eq!(local(&host), ("", Some(pinned.id)));
    assert!(host.awaiting_confirmation_frame());
    frame(&mut host, 18, 6);
    for code in [
        KeyCode::Enter,
        KeyCode::Tab,
        KeyCode::F(2),
        KeyCode::F(3),
        KeyCode::Delete,
    ] {
        host_key_plain(&mut host, code).await;
        assert_eq!(local(&host), ("", Some(pinned.id)));
    }
    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    assert_eq!(host.state.pin_slots(), [pinned.id]);
    assert_eq!(host.runtime.repository.list_sessions().unwrap(), before);
    assert_eq!(host.session_id, source);
    assert_eq!(host.state.composer.text(), "unsubmitted draft");
    assert!(host.state.accept_overlay_selection().is_empty());
    let text = frame(&mut host, 116, 28);
    assert!(
        !text.contains("Ctrl+U") && text.contains("First pin"),
        "{text}"
    );
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert!(!host.state.paging_chats);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, pinned.id);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_filter_reset_preserves_scope_and_revokes_old_literal_tickets() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let row = saved(&host, &host.runtime.workspace_root, "Precise", "test-model");
    let literal = format!("@session:{}", row.id);
    for scoped in [false, true] {
        host.open_sessions();
        host.state.handle_paste(&literal);
        if scoped {
            scope(&mut host).await;
            assert_eq!(menu(&host).query, literal);
            scope(&mut host).await;
        }
        frame(&mut host, 116, 28);
        let old = host.state.local_scope.as_ref().unwrap();
        let ticket = old.ticket;
        assert_eq!(old.painted, Some(row.id));
        host.state.session_id = Some(Uuid::new_v4());
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        assert_eq!(local(&host), (literal.as_str(), Some(row.id)));
        host.state.session_id = Some(source);
        host_key(&mut host, KeyCode::Char('U'), KeyModifiers::CONTROL).await;
        assert_eq!(local(&host).0, "");
        assert!(host.state.paging_chats);
        assert!(host.state.accept_overlay_selection().is_empty());
        if scoped {
            let fresh = host.state.local_scope.as_ref().unwrap();
            assert_ne!(fresh.ticket, ticket);
            assert_eq!(fresh.painted, None);
            frame(&mut host, 25, 12);
            assert!(host.state.paging_chats);
        } else {
            assert!(host.state.local_scope.is_none());
        }
        frame(&mut host, 116, 28);
        host.open_scoped_session(ticket, row.id).await;
        assert_eq!(host.session_id, source);
        assert_eq!(local(&host).0, "");
        if scoped {
            assert_eq!(
                host.state.local_scope.as_ref().unwrap().painted,
                local(&host).1
            );
        }
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_filter_reset_does_not_edit_rename_delete_or_saved_message_search() {
    use crate::tui::sessions::SessionAction;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let row = saved(&host, &host.runtime.workspace_root, "Scope", "test-model");
    host.open_sessions();
    host.state.handle_paste("Scope");
    host_key(&mut host, KeyCode::Char('g'), KeyModifiers::CONTROL).await;
    assert!(host.state.saved_search.is_some());
    host.state.handle_paste("message filter");
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert!(host.state.saved_search.is_some());
    assert_eq!(local(&host), ("Scope", Some(row.id)));
    host_key_plain(&mut host, KeyCode::Esc).await;
    host_key_plain(&mut host, KeyCode::F(2)).await;
    host_type(&mut host, " edit").await;
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert!(matches!(&host.state.overlay,
        Overlay::Sessions { action: SessionAction::Rename { editor, .. }, query, .. }
        if editor.text() == "Scope edit" && query == "Scope"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert!(matches!(&host.state.overlay,
        Overlay::Sessions { action: SessionAction::ConfirmDelete { .. }, query, .. }
        if query == "Scope"));
    assert_eq!(
        host.runtime.repository.get_session(row.id).unwrap(),
        Some(row)
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pages_follow_filtered_order_and_require_a_new_frame_before_acting() {
    use crossterm::event::{
        MouseButton::Left,
        MouseEventKind::{Down, Up},
    };
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.restore_open_tabs();
    host.state.view.mouse_capture = true;
    let start = host.session_id;
    for n in 0..23 {
        saved(
            &host,
            &host.runtime.workspace_root,
            &format!("Paging {n:02}"),
            "test-model",
        );
    }
    host.open_sessions();
    host.state.handle_paste("Paging");
    assert_eq!(host.state.session_overlay_indices().len(), 23);
    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    let top = host.state.selected_session_record().unwrap().clone();
    let at = session_point(&mut host, &top.title);
    let before = host.runtime.repository.list_sessions().unwrap();
    assert_eq!(host.state.pin_slots(), [top.id]);
    host_key(&mut host, KeyCode::End, KeyModifiers::SHIFT).await;
    assert_eq!(local(&host), ("Paging", Some(top.id)));
    assert!(host.state.tabs.picker.is_none());
    assert_eq!(session_point(&mut host, &top.title), at);
    gesture(&mut host, Down(Left), at).await;
    assert!(host.state.tabs.picker.as_ref().unwrap().waiting());
    assert!(host
        .state
        .tab_button_blocks(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE), false));
    session_point(&mut host, &top.title);
    assert!(host.state.tabs.picker.as_ref().unwrap().waiting());
    for (code, expected) in [
        (KeyCode::PageDown, 10),
        (KeyCode::PageDown, 20),
        (KeyCode::PageDown, 0),
        (KeyCode::PageUp, 22),
        (KeyCode::PageUp, 12),
        (KeyCode::PageUp, 2),
        (KeyCode::PageUp, 22),
        (KeyCode::Home, 0),
        (KeyCode::End, 22),
        (KeyCode::Up, 21),
    ] {
        host_key_plain(&mut host, code).await;
        assert!(
            matches!(&host.state.overlay, Overlay::Sessions{selected, ..} if *selected == expected),
            "{code:?} → {expected}"
        );
        assert!(host.awaiting_confirmation_frame());
        assert!(host.state.tabs.picker.is_none());
    }
    gesture(&mut host, Up(Left), at).await;
    let target = host.state.selected_session_record().unwrap().clone();
    assert_ne!(target.id, top.id);
    for code in [
        KeyCode::Enter,
        KeyCode::Tab,
        KeyCode::Delete,
        KeyCode::F(2),
        KeyCode::F(3),
    ] {
        host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
            .await;
    }
    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, start);
    assert_eq!(host.state.pin_slots(), [top.id]);
    assert_eq!(host.runtime.repository.list_sessions().unwrap(), before);
    assert_eq!(local(&host), ("Paging", Some(target.id)));
    assert!(host.state.accept_overlay_selection().is_empty());
    session_point(&mut host, &target.title);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, target.id);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pages_revoke_literal_receipts_and_preserve_editing_and_empty_filters() {
    use crate::tui::sessions::SessionAction;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let row = saved(&host, &host.runtime.workspace_root, "Read me", "test-model");
    let literal = format!("@session:{}", row.id);
    host.open_sessions();
    host.state.handle_paste(&literal);
    frame(&mut host, 108, 23);
    let old = host.state.local_scope.as_ref().unwrap();
    assert_eq!(old.painted, Some(row.id));
    let ticket = old.ticket;
    host_key_plain(&mut host, KeyCode::PageDown).await;
    let new = host.state.local_scope.as_ref().unwrap();
    assert_eq!(new.painted, None);
    assert_ne!(new.ticket, ticket);
    frame(&mut host, 25, 12);
    assert!(host.awaiting_confirmation_frame());
    assert!(host.state.local_scope.as_ref().unwrap().painted.is_none());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(local(&host), (literal.as_str(), Some(row.id)));
    frame(&mut host, 108, 23);
    assert_eq!(
        host.state.local_scope.as_ref().unwrap().painted,
        Some(row.id)
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.open_sessions();
    host.state.handle_paste("Read me");
    host_key_plain(&mut host, KeyCode::End).await;
    host_key_plain(&mut host, KeyCode::Char('z')).await;
    host_key_plain(&mut host, KeyCode::PageUp).await;
    assert_eq!(local(&host), ("Read mez", None));
    host_key_plain(&mut host, KeyCode::Backspace).await;
    assert_eq!(local(&host), ("Read me", Some(row.id)));
    frame(&mut host, 108, 23);
    host_key_plain(&mut host, KeyCode::F(2)).await;
    host_key_plain(&mut host, KeyCode::Home).await;
    host_key_plain(&mut host, KeyCode::Char('A')).await;
    assert!(
        matches!(&host.state.overlay, Overlay::Sessions { action: SessionAction::Rename{editor,..}, .. } if editor.text()=="ARead me")
    );
    assert!(!host.state.paging_chats);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_status_requires_the_original_open_owner_and_invalidates_an_old_press() {
    use crossterm::event::{
        MouseButton::Left,
        MouseEventKind::{Down, Up},
    };
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    host.rename_session(first, "Pinned chat".into());
    let active = super::live_turns::new_tab(&mut host).await;
    host.rename_session(active, "My active chat".into());
    host.restore_open_tabs();
    host.state.view.mouse_capture = true;
    host.open_sessions();
    host.state.handle_paste("Pinned chat");
    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    let point = session_point(&mut host, "Pinned chat");
    gesture(&mut host, Down(Left), point).await;
    assert!(host.state.tabs.picker.as_ref().unwrap().waiting());
    host.state.tabs.mark_unread(first);
    gesture(&mut host, Up(Left), point).await;
    assert_eq!(host.session_id, active);
    let visible = frame(&mut host, 108, 23);
    assert!(
        visible.contains("[pinned] Alt+1 [unread] Pinned chat"),
        "{visible}"
    );
    assert_eq!(host.state.pin_slots(), [first]);
    let original = host.state.selected_session_record().unwrap().clone();
    for changed in ["created", "path", "worker", "archived"] {
        let mut row = original.clone();
        match changed {
            "created" => row.created_at += 1,
            "path" => row.workspace_path.push_str("/foreign"),
            "worker" => row.parent_id = Some(active),
            _ => {}
        }
        host.state.open_sessions(vec![row]);
        if changed == "archived" {
            host.state
                .set_session_archives(crate::tui::sessions::ArchiveMarkers {
                    archived: [first].into_iter().collect(),
                    ..Default::default()
                });
        }
        let visible = frame(&mut host, 108, 23);
        assert!(visible.contains("Pinned chat"));
        assert!(
            !visible.contains("[unread] Pinned chat"),
            "{changed}: {visible}"
        );
    }
    host.open_sessions();
    host.state.busy = true;
    let active_view = frame(&mut host, 108, 23);
    assert!(
        active_view.contains("[running] My active chat"),
        "{active_view}"
    );
    assert!(active_view.contains("[unread] Pinned chat"));
    host.state.busy = false;
    assert!(!frame(&mut host, 108, 23).contains("[running] My active chat"));
    host.state.close_overlay();
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pointer_rejects_interrupted_or_unreviewed_visits() {
    use crossterm::event::{
        MouseButton::Left,
        MouseEventKind::{Down, Drag, Moved, Up},
    };
    let provider = MockAnthropic::start().await;
    for change in [
        "busy", "blur", "mouse", "shift", "move", "drag", "resize", "filter", "refresh", "rename",
        "delete", "owner", "title", "archive", "agent", "policy", "revision", "id", "mention",
        "clipped", "model", "padding",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.restore_open_tabs();
        host.state.view.mouse_capture = true;
        host.state.composer.set_text("private draft");
        let start = host.session_id;
        let title = if change == "clipped" {
            "Local ".repeat(42)
        } else {
            "Local candidate".to_string()
        };
        let model = if change == "model" {
            "test-cheap"
        } else {
            "test-model"
        };
        let target = saved(&host, &host.runtime.workspace_root, &title, model);
        let repo = host.runtime.repository.clone();
        host.open_sessions();
        match change {
            "id" => host.state.handle_paste(&target.id.to_string()),
            "mention" => host.state.handle_paste(&format!("@session:{}", target.id)),
            _ => host.state.handle_paste("Local"),
        }
        let mut point = session_point(&mut host, "Local");
        if change == "padding" {
            point.0 = 96;
        }
        gesture(&mut host, Down(Left), point).await;
        match change {
            "busy" => host.state.busy = true,
            "mouse" => host.state.view.mouse_capture = false,
            "blur" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "shift" => {
                host.handle_terminal_event(Event::Mouse(MouseEvent {
                    kind: Up(Left),
                    column: point.0,
                    row: point.1,
                    modifiers: KeyModifiers::SHIFT,
                }))
                .await;
            }
            "move" => gesture(&mut host, Moved, point).await,
            "drag" => gesture(&mut host, Drag(Left), point).await,
            "resize" => {
                frame(&mut host, 94, 24);
            }
            "filter" => {
                host.state.backspace_session_filter();
                host.state.push_session_filter_char('l');
            }
            "refresh" => host.open_sessions(),
            "rename" => assert!(host.state.begin_session_rename()),
            "delete" => assert!(host.state.begin_session_delete()),
            "owner" => {
                repo.update_session_title(start, "Changed").unwrap();
            }
            "title" => {
                repo.update_session_title(target.id, "Changed").unwrap();
            }
            "archive" => repo.set_session_archived(target.id, true).unwrap(),
            "agent" => {
                repo.set_session_agent(target.id, Some("missing")).unwrap();
            }
            "policy" => fixture.write_global_config("[permissions]\nread='deny'\n"),
            "revision" => {
                repo.set_session_agent(target.id, Some("missing")).unwrap();
                repo.set_session_agent(target.id, None).unwrap();
            }
            "id" | "mention" | "clipped" | "model" | "padding" => {}
            _ => unreachable!(),
        }
        gesture(&mut host, Up(Left), point).await;
        assert_eq!(host.session_id, start, "{change}");
        assert_eq!(host.state.composer.text(), "private draft", "{change}");
        assert!(
            matches!(host.state.overlay, Overlay::Sessions { .. }),
            "{change}"
        );
        if change == "agent" {
            assert_eq!(
                repo.get_session_agent(target.id).unwrap().as_deref(),
                Some("missing")
            );
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

fn session_point(host: &mut Host, title: &str) -> (u16, u16) {
    let (width, height) = MANAGER_SIZE;
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    for (y, line) in terminal
        .backend()
        .buffer()
        .content()
        .chunks(usize::from(width))
        .enumerate()
    {
        if line
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>()
            .contains("[BUILD]")
        {
            if let Some(x) = (0..line.len()).find(|&x| {
                line[x..]
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
                    .starts_with(title)
            }) {
                return (x as u16, y as u16);
            }
        }
    }
    panic!("Missing session row {title}");
}
pub(super) fn workspace_point(host: &mut Host, title: &str) -> (u16, u16) {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(112, 26)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    for (y, line) in terminal
        .backend()
        .buffer()
        .content()
        .chunks(112)
        .enumerate()
    {
        // The current project's title may also be painted in its tab.
        let text = line.iter().map(|cell| cell.symbol()).collect::<String>();
        if y < 3 || !text.contains("  ·  ") {
            continue;
        }
        if let Some(x) = (0..line.len()).find(|&x| {
            line[x..]
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
                .starts_with(title)
        }) {
            return (x as u16, y as u16);
        }
    }
    panic!("Missing workspace row {title}");
}

pub(super) async fn gesture(host: &mut Host, kind: MouseEventKind, (column, row): (u16, u16)) {
    host.handle_terminal_event(Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }))
    .await;
}

#[tokio::test]
async fn session_pointer_clicks_exact_rows_and_preserves_parked_drafts() {
    use crossterm::event::{
        MouseButton::Left,
        MouseEventKind::{Down, Up},
    };
    let provider = MockAnthropic::start().await;
    for vertical in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let start = host.session_id;
        host.rename_session(start, "Saved 界".into());
        host.state.composer.set_text("parked");
        let current = super::live_turns::new_tab(&mut host).await;
        host.rename_session(current, "Saved current".into());
        host.state.composer.set_text("private");
        host.restore_open_tabs();
        host.state.view.vertical_tabs = vertical;
        host.state.view.mouse_capture = true;
        let target = saved(
            &host,
            &host.runtime.workspace_root,
            "Saved detached",
            "test-model",
        );
        let sessions = host.runtime.repository.list_sessions().unwrap();
        for (title, id, draft) in [
            ("Saved 界", start, "parked"),
            ("Saved detached", target.id, ""),
            ("Saved current", current, "private"),
        ] {
            host.open_sessions();
            host.state.handle_paste("Saved");
            let at = session_point(&mut host, title);
            gesture(&mut host, Down(Left), at).await;
            assert!(host.awaiting_confirmation_frame());
            assert_eq!(session_point(&mut host, title), at);
            gesture(&mut host, Up(Left), at).await;
            assert_eq!(host.session_id, id, "{title}");
            assert!(host.state.overlay.is_none());
            for key in [KeyCode::Enter, KeyCode::Delete] {
                host.handle_terminal_event(Event::Key(KeyEvent::new(key, KeyModifiers::NONE)))
                    .await;
            }
            assert_eq!(host.state.composer.text(), draft);
            frame(&mut host, 108, 23);
        }
        assert_eq!(host.runtime.repository.list_sessions().unwrap(), sessions);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_pointer_wheel_is_deferred_and_never_confirms_or_mutates() {
    use MouseEventKind::{ScrollDown, ScrollUp};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.restore_open_tabs();
    host.state.view.mouse_capture = true;
    let start = host.session_id;
    for i in 0..25 {
        saved(
            &host,
            &host.runtime.workspace_root,
            &format!("Wheel {i}"),
            "test-model",
        );
    }
    let before = host.runtime.repository.list_sessions().unwrap();
    host.open_sessions();
    host.state.handle_paste("Wheel");
    let top = host.state.selected_session_record().unwrap().clone();
    let at = session_point(&mut host, &top.title);
    let offset = host.state.scroll_back;
    gesture(&mut host, ScrollDown, (0, 0)).await;
    session_point(&mut host, &top.title);
    assert_eq!(host.state.selected_session_record(), Some(&top));
    gesture(&mut host, ScrollDown, at).await;
    gesture(&mut host, ScrollDown, at).await;
    assert_eq!(host.state.selected_session_record(), Some(&top));
    session_point(&mut host, &top.title);
    assert!(matches!(
        host.state.overlay,
        Overlay::Sessions { selected: 2, .. }
    ));
    gesture(&mut host, ScrollUp, at).await;
    session_point(&mut host, &top.title);
    assert!(matches!(
        host.state.overlay,
        Overlay::Sessions { selected: 1, .. }
    ));
    for key in [
        KeyCode::Enter,
        KeyCode::Delete,
        KeyCode::F(2),
        KeyCode::F(3),
    ] {
        gesture(&mut host, ScrollDown, at).await;
        host.handle_terminal_event(Event::Key(KeyEvent::new(key, KeyModifiers::NONE)))
            .await;
        assert!(
            matches!(&host.state.overlay,Overlay::Sessions{selected:1,action,..} if action.is_browse())
        );
        session_point(&mut host, &top.title);
    }
    gesture(&mut host, ScrollDown, at).await;
    host.handle_terminal_event(Event::Paste(" 12".into())).await;
    session_point(&mut host, "Wheel 12");
    assert_eq!(
        host.state.selected_session_record().unwrap().title,
        "Wheel 12"
    );
    assert_eq!(host.session_id, start);
    assert_eq!(host.state.scroll_back, offset);
    assert_eq!(host.runtime.repository.list_sessions().unwrap(), before);
    assert!(host
        .runtime
        .repository
        .session_archives()
        .unwrap()
        .is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn workspace_pointer_wheel_and_click_require_a_separate_review_before_switching_projects() {
    use crossterm::event::{
        MouseButton::Left,
        MouseEventKind::{Down, ScrollDown, Up},
    };
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.view.mouse_capture = true;
    host.state.composer.set_text("Parked workspace draft");
    let start = host.session_id;
    let path = second_workspace(&fixture);
    for n in 0..4 {
        saved(&host, &path, &format!("ForeignHit{n}"), "test-cheap");
    }
    open(&mut host, "ForeignHit").await;
    let first = menu(&host).selection().unwrap().target.session.unwrap();
    let title = menu(&host)
        .selection()
        .unwrap()
        .target
        .chat
        .as_ref()
        .unwrap()
        .destination
        .title
        .clone();
    let at = workspace_point(&mut host, &title);
    let offset = host.state.scroll_back;
    gesture(&mut host, ScrollDown, at).await;
    gesture(&mut host, ScrollDown, at).await;
    assert_eq!(menu(&host).selected, 0);
    assert!(host.awaiting_confirmation_frame());
    assert!(host.state.choose_workspace(false).is_empty());
    let at = workspace_point(&mut host, &title);
    assert_eq!(menu(&host).selected, 2);
    assert_eq!(host.state.scroll_back, offset);
    gesture(&mut host, Down(Left), at).await;
    assert!(host.state.tabs.picker.as_ref().unwrap().waiting());
    assert_eq!(workspace_point(&mut host, &title), at);
    assert!(host.state.choose_workspace(false).is_empty());
    gesture(&mut host, Up(Left), at).await;
    assert_eq!(menu(&host).selected, 0);
    assert!(menu(&host).visible_chat.is_none());
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    )))
    .await;
    assert_eq!(host.session_id, start);
    assert_eq!(host.state.composer.text(), "Parked workspace draft");
    workspace_point(&mut host, &title);
    assert_eq!(menu(&host).visible_chat, Some(first));
    host.state
        .check_lookup_screen(ratatui::layout::Size::new(31, 11));
    assert!(menu(&host).visible_chat.is_none() && host.state.tabs.picker.is_none());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, start);
    workspace_point(&mut host, &title);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, first);
    assert!(!path.join("startup-ran").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn workspace_pointer_loses_stale_or_interrupted_gestures_in_the_folder_list() {
    use crossterm::event::{
        MouseButton::Left,
        MouseEventKind::{Down, Drag, Moved, ScrollDown, Up},
    };
    let provider = MockAnthropic::start().await;
    for reason in [
        "release", "modified", "miss", "drag", "moved", "resize", "focus", "owner", "epoch",
        "order", "title", "filter", "screen", "wheel", "key", "disabled", "pending", "busy",
        "outside",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = true;
        let owner = host.session_id;
        let path = second_workspace(&fixture);
        saved(&host, &path, "Foreign title", "test-cheap");
        host.rename_session(owner, "Local title".into());
        workspace_shortcut(&mut host, 'p').await;
        assert_eq!(menu(&host).matches.len(), 2);
        let index = menu(&host).matches[1];
        let name = if menu(&host).rows[index].current {
            "Local title"
        } else {
            "Foreign title"
        };
        let mut at = workspace_point(&mut host, name);
        assert!(host.state.tabs.picker.is_some(), "{reason}: {at:?}");
        if reason == "outside" {
            at.0 = 0;
        }
        if reason != "release" {
            gesture(&mut host, Down(Left), at).await;
            if reason != "outside" {
                assert!(
                    host.state
                        .tabs
                        .picker
                        .as_ref()
                        .unwrap_or_else(|| panic!("missing press in {reason} at {at:?}"))
                        .waiting(),
                    "{reason} at {at:?}"
                );
            }
        }
        match reason {
            "modified" => {
                host.handle_terminal_event(Event::Mouse(MouseEvent {
                    kind: Up(Left),
                    column: at.0,
                    row: at.1,
                    modifiers: KeyModifiers::SHIFT,
                }))
                .await;
            }
            "miss" => at.0 += 1,
            "drag" => gesture(&mut host, Drag(Left), at).await,
            "moved" => gesture(&mut host, Moved, at).await,
            "resize" => {
                host.handle_terminal_event(Event::Resize(112, 26)).await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "epoch" => host.state.transcript_epoch += 1,
            "order" => {
                if let Overlay::Workspaces(menu) = &mut host.state.overlay {
                    menu.matches.swap(0, 1);
                }
            }
            "title" => {
                if let Overlay::Workspaces(menu) = &mut host.state.overlay {
                    menu.rows[index].resume = "Other title".into();
                }
            }
            "filter" => host.state.handle_paste("title"),
            "screen" => {
                frame(&mut host, 110, 30);
            }
            "wheel" => gesture(&mut host, ScrollDown, at).await,
            "key" => host_key_plain(&mut host, KeyCode::Enter).await,
            "disabled" => host.state.view.mouse_capture = false,
            "pending" => host
                .state
                .present_permission(opencode_core::PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: owner,
                    action: opencode_core::PermissionAction::Read,
                    target: "local".into(),
                    description: None,
                }),
            "busy" => host.state.busy = true,
            _ => {}
        }
        gesture(&mut host, Up(Left), at).await;
        frame(&mut host, 112, 26);
        assert_eq!(menu(&host).selected, 0, "{reason}");
        assert_eq!(host.session_id, owner, "{reason}");
        assert!(!path.join("startup-ran").exists());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn workspace_pointer_excludes_clipped_and_literal_rows_and_rejects_a_stale_wheel() {
    use crossterm::event::{
        MouseButton::Left,
        MouseEventKind::{Down, ScrollDown, Up},
    };
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.view.mouse_capture = true;
    let start = host.session_id;
    let path = second_workspace(&fixture);
    let target = saved(&host, &path, "PointerFolderOne", "test-cheap");
    saved(&host, &path, "PointerFolderTwo", "test-cheap");
    for reason in [
        "title", "padding", "filter", "geometry", "owner", "input", "tiny",
    ] {
        open(&mut host, "PointerFolder").await;
        let index = menu(&host).matches[1];
        let name = menu(&host).rows[index].resume.clone();
        let mut at = workspace_point(&mut host, &name);
        match reason {
            "title" => {
                let Overlay::Workspaces(view) = &mut host.state.overlay else {
                    panic!()
                };
                view.rows[index].resume.push_str(&"X".repeat(140));
                frame(&mut host, 112, 26);
            }
            "padding" => at.0 = 102,
            "tiny" => {
                frame(&mut host, 28, 9);
            }
            _ => {}
        }
        if matches!(reason, "title" | "padding" | "tiny") {
            gesture(&mut host, Down(Left), at).await;
            gesture(&mut host, Up(Left), at).await;
        } else {
            gesture(&mut host, ScrollDown, at).await;
            assert!(host.state.tabs.picker.as_ref().unwrap().waiting());
            match reason {
                "filter" => host.state.handle_paste("o"),
                "owner" => host.state.transcript_epoch += 1,
                "geometry" => {
                    frame(&mut host, 110, 31);
                }
                _ => {
                    host.handle_terminal_event(Event::Key(KeyEvent::new(
                        KeyCode::Enter,
                        KeyModifiers::NONE,
                    )))
                    .await;
                }
            }
        }
        frame(&mut host, 112, 26);
        assert_eq!(menu(&host).selected, 0, "{reason}");
        assert_eq!(host.session_id, start);
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    for query in [target.id.to_string(), format!("@session:{}", target.id)] {
        open(&mut host, &query).await;
        let at = workspace_point(&mut host, "PointerFolderOne");
        assert!(host.state.tabs.picker.is_none());
        gesture(&mut host, Down(Left), at).await;
        gesture(&mut host, Up(Left), at).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, start);
        host_key_plain(&mut host, KeyCode::Esc).await;
        frame(&mut host, 112, 26);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn workspace_filter_rejects_whole_pastes_and_clears_only_on_a_fresh_press() {
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let target = second_workspace(&fixture);
    saved(&host, &target, "Unique destination", "test-model");
    host.state.composer.set_text("stay in place");
    workspace_shortcut(&mut host, 'p').await;
    for bad in [
        "\n project".to_string(),
        " pro\u{202e}ject".into(),
        " pro\u{200b}ject".into(),
        format!("{} prong", " ".repeat(247)),
        "x".repeat(65537),
    ] {
        host.state.handle_paste("second");
        paint_workspace_selection(&mut host);
        assert_eq!(menu(&host).selection().unwrap().target.path, target);
        host.state.handle_paste(&bad);
        assert_eq!(menu(&host).query, "second");
        assert!(menu(&host).visible_folder.is_none());
        assert!(menu(&host).matches.is_empty());
        host.handle_terminal_event(Event::Resize(116, 27)).await;
        host.handle_terminal_event(Event::FocusLost).await;
        host.handle_terminal_event(Event::FocusGained).await;
        let text = frame(&mut host, 116, 27);
        assert!(
            text.contains("Use one plain line") && text.contains("Ctrl+U"),
            "{text}"
        );
        for (code, mods) in [
            (KeyCode::Enter, KeyModifiers::NONE),
            (KeyCode::Char('m'), KeyModifiers::CONTROL),
            (KeyCode::Char('f'), KeyModifiers::CONTROL),
            (KeyCode::F(5), KeyModifiers::NONE),
            (KeyCode::Right, KeyModifiers::NONE),
            (
                KeyCode::Char('u'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
        ] {
            host_key(&mut host, code, mods).await;
            assert_eq!(menu(&host).list, WorkspaceList::Projects);
            assert!(menu(&host).matches.is_empty() && !menu(&host).loading());
        }
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            let key = KeyEvent::new_with_kind(KeyCode::Char('u'), KeyModifiers::CONTROL, kind);
            assert!(host.state.handle_key(key, Instant::now()).is_empty());
            assert!(menu(&host).matches.is_empty());
        }
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        assert!(menu(&host).query.is_empty() && menu(&host).scope_error.is_none());
        assert_eq!(menu(&host).matches.len(), 2);
        assert!(host.state.choose_workspace(false).is_empty());
    }
    let full = format!("second{}", " ".repeat(250));
    host.state.handle_paste(&full);
    assert_eq!(menu(&host).matches.len(), 1);
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Char('z')).await;
    assert_eq!(menu(&host).query, full);
    assert!(menu(&host).matches.is_empty());
    host_key_plain(&mut host, KeyCode::Backspace).await;
    assert_eq!(menu(&host).matches.len(), 1);
    assert!(menu(&host).visible_folder.is_none());
    host_key_plain(&mut host, KeyCode::Char('\u{200b}')).await;
    assert!(menu(&host).matches.is_empty());
    assert_eq!(host.session_id, source);
    assert_eq!(host.state.composer.text(), "stay in place");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn workspace_filter_rejection_disarms_chat_tickets_and_move_targets() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let target = second_workspace(&fixture);
    let row = saved(&host, &target, "Destination", "test-model");
    open(&mut host, &format!("@session:{}", row.id)).await;
    frame(&mut host, 112, 30);
    assert!(menu(&host).lookup_ticket.is_some());
    host.state.handle_paste("\n");
    scope(&mut host).await;
    assert!(menu(&host).list.is_chats());
    assert!(menu(&host).selection().is_none() && menu(&host).lookup_ticket.is_none());
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert!(menu(&host).query.is_empty() && menu(&host).lookup_request.is_none());
    assert!(menu(&host).selection().is_some() && menu(&host).visible_chat.is_none());
    assert!(host.state.choose_workspace(false).is_empty());
    host_key_plain(&mut host, KeyCode::Esc).await;
    submit_draft(&mut host, "/move").await;
    host.state.handle_paste("second");
    paint_workspace_selection(&mut host);
    host.state.handle_paste("\n project");
    frame(&mut host, 116, 30);
    assert!(menu(&host).selection().is_none());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(menu(&host).review.is_none());
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert!(menu(&host).visible_folder.is_none());
    host.state.handle_paste("second");
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(frame(&mut host, 120, 30).contains("Move this chat?"));
    let review = host.state.overlay.clone();
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert_eq!(host.state.overlay, review);
    assert_eq!(host.session_id, source);
    assert!(!target.join("startup-ran").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn workspace_rank_prefers_the_folder_to_a_newer_title_and_keeps_review_bound() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let create = |name: &str, title: &str| {
        let path = fixture._root.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        let root = crate::runtime::canonicalize_workspace(&path).unwrap();
        saved(&host, &root, title, "test-model")
    };
    let wanted = create("Toolset-shell", "Older project");
    let impostor = create("CoreSpace", "Toolset-shell");
    let sibling = create("Toolset-shell extras", "Adjacent folder");
    let titled = create("Äpfel Notes", "Review \"topic\"");
    host.state.composer.set_text("unchanged draft");
    workspace_shortcut(&mut host, 'p').await;
    let mut rows = menu(&host).rows.clone();
    // Make the order deterministic even on filesystems with coarse clocks.
    rows.sort_by_key(|row| match row.target.session {
        Some(id) if id == impostor.id => 0,
        Some(id) if id == sibling.id => 1,
        Some(id) if id == wanted.id => 2,
        _ => 3,
    });
    let pick = |list, query: &str| WorkspaceMenu::new(source, list, rows.clone(), query, None);
    let ids = |menu: &WorkspaceMenu| {
        menu.matches
            .iter()
            .map(|&i| menu.rows[i].target.session.unwrap())
            .collect::<Vec<_>>()
    };
    let projects = |query: &str| ids(&pick(WorkspaceList::Projects, query));
    assert_eq!(projects("  "), projects(""));
    assert_eq!(projects("toolset"), [sibling.id, wanted.id, impostor.id]);
    assert_eq!(
        projects("TOOLSET-shell"),
        [wanted.id, sibling.id, impostor.id]
    );
    assert_eq!(projects("ÄPF \"topic\""), [titled.id]);
    assert_eq!(projects("Än"), [titled.id]);
    assert_eq!(projects("Tsh"), [wanted.id, sibling.id]);
    assert!(projects("crspct").is_empty(), "do not span folder and chat");
    assert!(
        projects("rvtpc").is_empty(),
        "never fuzzy-match chat metadata"
    );
    assert_eq!(
        ids(&pick(WorkspaceList::Move, "toolset")),
        [impostor.id, sibling.id, wanted.id]
    );
    assert!(pick(WorkspaceList::Move, "Tsh").matches.is_empty());
    assert!(pick(
        WorkspaceList::Folder(wanted.workspace_path.clone().into()),
        "Tsh"
    )
    .matches
    .is_empty());

    host.state.overlay = Overlay::Workspaces(pick(WorkspaceList::Projects, "toolset"));
    paint_workspace_selection(&mut host);
    assert_eq!(
        menu(&host)
            .visible_folder
            .as_deref()
            .unwrap()
            .target
            .session,
        Some(sibling.id)
    );
    host.state.handle_paste("-shell");
    assert!(menu(&host).visible_folder.is_none());
    assert!(host.state.choose_workspace(true).is_empty());
    assert!(host.state.choose_workspace(false).is_empty());
    assert_eq!(host.session_id, source);
    assert_eq!(host.state.composer.text(), "unchanged draft");
    paint_workspace_selection(&mut host);
    assert_eq!(
        menu(&host)
            .visible_folder
            .as_deref()
            .unwrap()
            .target
            .session,
        Some(wanted.id)
    );
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, wanted.id);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn workspace_rank_orders_the_full_page_before_selection_and_retains_exact_refresh() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let mut roots = Vec::new();
    for n in 0..13 {
        let name = if n == 12 {
            "Priority Root".to_owned()
        } else {
            format!("spoke-{n:02}")
        };
        let path = fixture._root.path().join(name);
        std::fs::create_dir(&path).unwrap();
        roots.push(crate::runtime::canonicalize_workspace(&path).unwrap());
    }
    for path in &roots {
        saved(&host, path, &roots[12].to_string_lossy(), "test-model");
    }
    workspace_shortcut(&mut host, 'p').await;
    let mut rows = menu(&host).rows.clone();
    rows.retain(|row| !row.current);
    rows.sort_by_key(|row| roots.iter().position(|p| p == &row.target.path).unwrap());
    let pick = |query: &str, selected| {
        WorkspaceMenu::new(
            source,
            WorkspaceList::Projects,
            rows.clone(),
            query,
            selected,
        )
    };
    let exact = roots[12].to_string_lossy();
    assert_eq!(
        pick(&exact, None).matches,
        [12, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]
    );
    // Paths may arrive from Explorer, a normalized session root, or a
    // mixture of the two. Every decoy has the native path as its title.
    let slashes = exact.replace('\\', "/");
    let native = slashes.replace('/', "\\");
    let mixed = slashes.replacen('/', "\\", 1);
    for query in [&slashes, &native, &mixed] {
        let result = pick(query, None);
        assert_eq!(&result.query, query);
        if cfg!(windows) || query == &slashes {
            assert_eq!(result.matches, [12, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
            let selection = result.selection().unwrap();
            assert_eq!(selection.target.path, roots[12]);
            assert_eq!(selection.target, rows[12].target);
        } else {
            // Backslash is a literal filename character on Unix.
            assert!(result.matches.is_empty());
        }
    }
    if cfg!(windows) {
        let query = format!(r"{}\priority", roots[12].parent().unwrap().display());
        let result = pick(&query, None);
        assert_eq!(result.matches, [12, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
        assert_eq!(
            pick(&mixed, Some(roots[3].clone()))
                .selection()
                .unwrap()
                .target
                .path,
            roots[3]
        );
    }
    let other = pick(&exact, Some(roots[3].clone()));
    assert_eq!(other.selection().unwrap().target.path, roots[3]);
    host.state.overlay = Overlay::Workspaces(pick("Priority Root", None));
    assert_eq!(menu(&host).selection().unwrap().target.path, roots[12]);
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::PageDown).await;
    assert_eq!(menu(&host).selection().unwrap().target.path, roots[9]);
    assert!(host.state.choose_workspace(false).is_empty());
    assert_eq!(host.session_id, source);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn project_ctrl_n_waits_for_a_visible_row_after_paging_with_default_and_custom_keys() {
    for profile in ["{}", r#"{"dialog.select.next":"ctrl+n,alt+j"}"#] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        let session = host.session_id;
        host.state.keymap = serde_json::from_str(profile).unwrap();
        for i in 0..4 {
            let path = fixture._root.path().join(format!("ProjectStep-{i}"));
            std::fs::create_dir(&path).unwrap();
            saved(
                &host,
                &crate::runtime::canonicalize_workspace(&path).unwrap(),
                "step",
                "test-model",
            );
        }
        workspace_shortcut(&mut host, 'p').await;
        host.state.handle_paste("ProjectStep-");
        paint_workspace_selection(&mut host);
        assert_eq!(menu(&host).matches.len(), 4);
        host_key_plain(&mut host, KeyCode::End).await;
        assert_eq!(menu(&host).selected, 3);
        frame(&mut host, 24, 10);
        host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
        assert_eq!(menu(&host).selected, 3);
        assert!(menu(&host).checkout.is_none() && menu(&host).review.is_none());
        paint_workspace_selection(&mut host);
        host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
        assert_eq!(menu(&host).selected, 0);
        assert_eq!(host.session_id, session);
        assert!(menu(&host).checkout.is_none() && menu(&host).review.is_none());
    }
}

#[tokio::test]
async fn workspace_pages_follow_filtered_projects_and_revoke_stale_ownership() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let start = host.session_id;
    for n in 0..13 {
        let path = fixture._root.path().join(format!("PagerFolder-{n:02}"));
        std::fs::create_dir(&path).unwrap();
        saved(
            &host,
            &crate::runtime::canonicalize_workspace(&path).unwrap(),
            "Page chat",
            "test-model",
        );
    }
    host.state.composer.set_text("Keep this draft");
    workspace_shortcut(&mut host, 'p').await;
    host.state.handle_paste("PagerFolder");
    assert_eq!(menu(&host).matches.len(), 13);
    paint_workspace_selection(&mut host);
    host_key(&mut host, KeyCode::PageDown, KeyModifiers::SHIFT).await;
    assert_eq!(menu(&host).selected, 0);
    for (key, next) in [
        (KeyCode::PageDown, 10),
        (KeyCode::PageDown, 0),
        (KeyCode::PageUp, 12),
        (KeyCode::PageUp, 2),
        (KeyCode::Home, 0),
        (KeyCode::End, 12),
    ] {
        host_key_plain(&mut host, key).await;
        assert_eq!(menu(&host).selected, next);
        assert!(menu(&host).visible_folder.is_none());
        assert!(host.awaiting_confirmation_frame());
    }
    frame(&mut host, 24, 10);
    for key in [KeyCode::Enter, KeyCode::Right, KeyCode::Tab] {
        host_key_plain(&mut host, key).await;
    }
    for key in ['m', 'n', 'f'] {
        host_key(&mut host, KeyCode::Char(key), KeyModifiers::CONTROL).await;
    }
    let view = menu(&host);
    assert_eq!(view.list, WorkspaceList::Projects);
    assert_eq!(view.query, "PagerFolder");
    assert!(view.checkout.is_none() && view.review.is_none() && !view.loading());
    assert!(host.state.choose_workspace(false).is_empty());
    paint_workspace_selection(&mut host);
    host.state.session_id = Some(Uuid::new_v4());
    host_key_plain(&mut host, KeyCode::Home).await;
    assert_eq!(menu(&host).selected, 12);
    assert!(host.state.choose_workspace(false).is_empty());
    frame(&mut host, 120, 30);
    assert!(menu(&host).visible_folder.is_none());
    host.state.session_id = Some(start);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, start);
    assert_eq!(host.state.composer.text(), "Keep this draft");
    paint_workspace_selection(&mut host);
    let selected = menu(&host).selection().unwrap().target.session.unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, selected);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn workspace_pages_preserve_cross_project_choices_and_replace_literal_tickets() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let start = host.session_id;
    let path = second_workspace(&fixture);
    for n in 0..13 {
        saved(&host, &path, &format!("OrbitChat{n:02}"), "test-cheap");
    }
    open(&mut host, "OrbitChat").await;
    assert_eq!(menu(&host).matches.len(), 13);
    frame(&mut host, 112, 30);
    host_key_plain(&mut host, KeyCode::PageDown).await;
    assert_eq!(menu(&host).selected, 10);
    assert_eq!(menu(&host).visible_chat, None);
    let target = menu(&host).selection().unwrap().target.session.unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    scope(&mut host).await;
    assert_eq!(menu(&host).query, "OrbitChat");
    assert_eq!(host.session_id, start);
    frame(&mut host, 112, 30);
    assert_eq!(menu(&host).visible_chat, Some(target));
    host_key_plain(&mut host, KeyCode::Esc).await;
    let literal = format!("@session:{target}");
    open(&mut host, &literal).await;
    frame(&mut host, 112, 30);
    let ticket = menu(&host).lookup_ticket.unwrap();
    host_key_plain(&mut host, KeyCode::PageUp).await;
    assert!(menu(&host).lookup_ticket.is_none());
    frame(&mut host, 32, 9);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, start);
    frame(&mut host, 112, 30);
    assert_ne!(menu(&host).lookup_ticket.unwrap(), ticket);
    assert!(menu(&host).lookup_target(ticket, target).is_none());
    assert_eq!(menu(&host).visible_chat, Some(target));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, target);
    assert!(!path.join("startup-ran").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn open_chat_picker_filters_roots_and_requires_a_visible_exact_choice() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let initial = host.session_id;
    let target = second_workspace(&fixture);
    let previous = saved(&host, &target, "Older 界\u{202e}\u{1b} entry", "test-cheap");
    let recent = saved(&host, &target, "More recent", "test-cheap");
    let hidden = saved(&host, &target, "Archived title", "test-cheap");
    let repo = host.runtime.repository.clone();
    repo.set_session_archived(hidden.id, true).unwrap();
    repo.create_session(
        &NewSession::new(normalize_path(&target), "test-cheap")
            .with_parent_id(previous.id)
            .with_title("Child title"),
    )
    .unwrap();
    saved(&host, &target.join("missing"), "Missing root", "test-cheap");
    submit_draft(&mut host, "/open").await;
    assert_eq!(menu(&host).list, WorkspaceList::Projects);
    assert_eq!(
        menu(&host)
            .rows
            .iter()
            .filter(|r| r.target.path == target)
            .count(),
        1
    );
    assert!(menu(&host)
        .rows
        .iter()
        .any(|r| r.target.session == Some(recent.id)));
    assert!(rendered_screen(&host.state).contains("Ctrl+F"));
    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    let view = frame(&mut host, 112, 25);
    assert!(
        view.contains("Chats across projects")
            && view
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .contains("Older 界 entry"),
        "{view}"
    );
    for hidden in [
        "Archived title",
        "Child title",
        "Missing root",
        "\u{202e}",
        "\u{1b}",
    ] {
        assert!(!view.contains(hidden));
    }
    assert_eq!(menu(&host).rows.len(), 3);
    // On macOS the temporary project's absolute path itself contains
    // “folders”, so “older” is also a legitimate folder match.
    host.state.handle_paste("older SECOND 界");
    assert_eq!(menu(&host).matches.len(), 1);
    for (width, height) in [(1, 1), (44, 24), (90, 5)] {
        frame(&mut host, width, height);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, initial);
        assert!(menu(&host).visible_chat.is_none());
    }
    frame(&mut host, 110, 25);
    assert_eq!(menu(&host).visible_chat, Some(previous.id));
    host_key(&mut host, KeyCode::Char('m'), KeyModifiers::CONTROL).await;
    assert!(menu(&host).review.is_none());
    host.handle_terminal_event(Event::Resize(45, 12)).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, initial);
    frame(&mut host, 110, 25);
    host_key_plain(&mut host, KeyCode::Down).await;
    assert!(menu(&host).visible_chat.is_none());
    saved(&host, &target, "Older third 界", "test-cheap");
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert_eq!(menu(&host).matches.len(), 2);
    assert_eq!(
        menu(&host).selection().unwrap().target.session,
        Some(previous.id)
    );
    assert!(menu(&host).visible_chat.is_none());
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert_eq!(menu(&host).list, WorkspaceList::Projects);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.composer.set_text("private unsent");
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("open chats across projects");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(menu(&host).list, WorkspaceList::Chats { focus: None });
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "private unsent");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn open_chat_switch_preserves_parked_drafts_files_and_models_per_owner() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut options = fixture.options();
    options.auto_approve = true;
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    let mut host = Host::new(runtime, options).unwrap();
    let initial = host.session_id;
    let root = host.runtime.workspace_root.clone();
    let target = second_workspace(&fixture);
    let first = saved(&host, &target, "Older target", "test-cheap");
    let second = saved(&host, &target, "Newer target", "test-model");
    let local = saved(&host, &root, "Second local chat", "test-model");
    let different = saved(&host, &root, "Other local model", "test-cheap");
    fixture.write_workspace_file("sample.pdf", "%PDF-1.7\npayload\n%%EOF");
    submit_draft(&mut host, "/attach sample.pdf").await;
    host.state.composer.set_text("private original draft");
    host.state.composer.move_left();
    let caret = host.state.composer.cursor();
    select(&mut host, local.id).await;
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    host.state.composer.set_text("second local draft");
    select(&mut host, different.id).await;
    assert_eq!(host.runtime.model.id, "test-cheap");
    assert!(host.state.auto_approve);
    select(&mut host, initial).await;
    assert_eq!(host.state.composer.text(), "private original draft");
    assert_eq!(host.state.composer.cursor(), caret);
    assert_eq!(host.state.file_labels().next(), Some(("PDF", "sample.pdf")));
    fixture.write_workspace_file("editor.rs", "first\nsecond\n");
    let selection = crate::tui::editor_context::parse_selection(json!({
        "filePath":root.join("editor.rs"), "ranges":[{"selection":{"start":{"line":0,"character":0},"end":{"line":1,"character":0}}}]
    }));
    assert!(host.receive_editor_selection(selection));
    assert!(host.state.current_editor().is_some());
    select(&mut host, first.id).await;
    assert_eq!(host.runtime.workspace_root, target);
    assert_eq!(host.runtime.model.id, "test-cheap");
    assert_eq!(
        host.runtime.permission_engine.mode(),
        PermissionMode::Interactive
    );
    assert!(!host.state.auto_approve && !host.options.auto_approve);
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    assert!(host.state.current_editor().is_none());
    assert!(!target.join("startup-ran").exists());
    assert!(host.runtime.loaded.config.mcp_servers.is_empty());
    std::fs::write(target.join("private.pdf"), "%PDF-1.7\nsecond\n%%EOF").unwrap();
    submit_draft(&mut host, "/attach private.pdf").await;
    host.state.composer.set_text("private target draft");
    select(&mut host, local.id).await;
    assert_eq!(host.runtime.workspace_root, root);
    assert_eq!(host.runtime.model.id, "test-model");
    assert!(!host.options.auto_approve);
    assert_eq!(host.state.composer.text(), "second local draft");
    assert!(!host.state.has_files());
    select(&mut host, second.id).await;
    assert_eq!(host.runtime.model.id, "test-model");
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    host.state.composer.set_text("different target draft");
    select(&mut host, first.id).await;
    assert_eq!(host.state.composer.text(), "private target draft");
    assert_eq!(
        host.state.file_labels().next(),
        Some(("PDF", "private.pdf"))
    );
    select(&mut host, initial).await;
    assert_eq!(host.runtime.workspace_root, root);
    assert_eq!(host.state.composer.text(), "private original draft");
    assert_eq!(host.state.composer.cursor(), caret);
    assert_eq!(host.state.file_labels().next(), Some(("PDF", "sample.pdf")));
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn open_chat_mini_replays_only_the_exact_older_chat_without_appending_messages() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut options = fixture.options();
    options.mini_replay = Some(1);
    options.mini_scrollback = true;
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    let mut host = Host::new(runtime, options).unwrap();
    let source = host.session_id;
    let repo = host.runtime.repository.clone();
    let target = second_workspace(&fixture);
    let previous = saved(&host, &target, "OLDER_PRIVATE_CHAT", "test-model");
    let message = Message::text(
        previous.id,
        opencode_core::Role::Assistant,
        "OTHER_PRIVATE_REPLY",
        previous.created_at,
    );
    repo.append_message(&message).unwrap();
    let latest = saved(&host, &target, "LATEST_PRIVATE_CHAT", "test-model");
    select(&mut host, previous.id).await;
    let view = frame(&mut host, 120, 30);
    assert!(view.contains("OTHER_PRIVATE_REPLY"), "{view}");
    assert!(!view.contains("LATEST_PRIVATE_CHAT"));
    select(&mut host, source).await;
    assert!(!frame(&mut host, 120, 30).contains("OTHER_PRIVATE_REPLY"));
    assert_eq!(repo.load_messages(previous.id).unwrap(), vec![message]);
    assert!(repo.load_messages(latest.id).unwrap().is_empty());
    assert!(repo.load_messages(source).unwrap().is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn chosen(host: &mut Host, target: Uuid) -> Effect {
    open(host, &target.to_string()).await;
    frame(host, 120, 26);
    assert_eq!(menu(host).visible_chat, Some(target));
    assert!(!format!("{:?}", host.state.overlay).contains(&target.to_string()));
    let effects = host.state.choose_workspace(false);
    assert_eq!(effects.len(), 1);
    effects.into_iter().next().unwrap()
}

#[tokio::test]
async fn open_chat_never_substitutes_changed_sessions_or_a_replaced_directory() {
    use crate::tui::workspace::WorkspaceAction;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let target = second_workspace(&fixture);
    let previous = saved(&host, &target, "Same title", "test-cheap");
    saved(&host, &target, "Same title", "test-cheap");
    let repo = host.runtime.repository.clone();
    let running = Arc::clone(&host.runtime.lsp);
    host.state.composer.set_text("owner only");
    for change in [
        "source birth",
        "target birth",
        "owner directory",
        "other id",
        "agent",
        "archive",
        "rename",
        "source rename",
        "directory",
    ] {
        let mut effect = chosen(&mut host, previous.id).await;
        let Effect::Workspace {
            action: WorkspaceAction::Switch(ref mut row),
            ..
        } = effect
        else {
            unreachable!()
        };
        let pair = Arc::make_mut(row.chat.as_mut().unwrap());
        match change {
            // Keep every other field identical to model ID reuse after import.
            "source birth" => Arc::make_mut(&mut pair.source).created_at -= 1,
            "target birth" => pair.destination.created_at -= 1,
            "owner directory" => pair.directory.file ^= 1,
            "other id" => row.session = Some(Uuid::new_v4()),
            "agent" => {
                repo.set_session_agent(previous.id, Some("missing-agent"))
                    .unwrap();
            }
            "archive" => repo.set_session_archived(previous.id, true).unwrap(),
            "rename" => {
                repo.update_session_title(previous.id, "Renamed after review")
                    .unwrap();
            }
            "source rename" => {
                repo.update_session_title(source, "Changed owner").unwrap();
            }
            "directory" => {
                std::fs::rename(&target, target.with_file_name("retired")).unwrap();
                std::fs::create_dir(&target).unwrap();
            }
            _ => unreachable!(),
        }
        host.execute_effect(effect).await;
        assert_eq!(host.session_id, source, "{change}");
        assert!(Arc::ptr_eq(&running, &host.runtime.lsp), "{change}");
        assert_eq!(host.state.composer.text(), "owner only");
        assert_eq!(repo.list_sessions().unwrap().len(), 3);
        if change == "archive" {
            repo.set_session_archived(previous.id, false).unwrap();
        }
        if change == "agent" {
            repo.set_session_agent(previous.id, None).unwrap();
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn open_chat_rejects_pending_approval_and_running_shell_without_cancelling_or_claiming() {
    use opencode_core::{PermissionAction, PermissionRequest};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let target = second_workspace(&fixture);
    let previous = saved(&host, &target, "Destination", "test-cheap");
    let effect = chosen(&mut host, previous.id).await;
    let entry = Arc::new(ShellEntry::new(
        previous.id,
        target.clone(),
        "unseen job",
        None,
    ));
    let registry = BackgroundShells::global();
    registry.register(Arc::clone(&entry)).unwrap();
    host.execute_effect(effect).await;
    assert_eq!(host.session_id, source);
    assert!(entry.status().is_running() && entry.kill_reason().is_none());
    entry.finish(ShellCompletion {
        status: ShellStatus::Exited,
        exit_code: Some(0),
        signal: None,
        completed_at: opencode_core::now_millis().max(entry.started_at() + 1),
    });
    assert_eq!(registry.pending_notice_count(previous.id), 1);
    registry.remove_finished(previous.id);
    open(&mut host, &previous.id.to_string()).await;
    frame(&mut host, 120, 24);
    assert_eq!(menu(&host).visible_chat, Some(previous.id));
    let approval = Uuid::new_v4();
    host.state.present_permission(PermissionRequest {
        id: approval,
        session_id: source,
        action: PermissionAction::Read,
        target: "pending".into(),
        description: None,
    });
    assert!(!matches!(host.state.overlay, Overlay::Workspaces(_)));
    assert!(host.state.choose_workspace(false).is_empty());
    let pending = host.state.pending_permission.as_ref().unwrap();
    assert!(pending.answered.is_none() && pending.request.id == approval);
    assert_eq!(host.session_id, source);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn open_chat_parked_owner_move_or_config_failure_keeps_both_drafts_and_pauses_the_queue() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let root = host.runtime.workspace_root.clone();
    let target = second_workspace(&fixture);
    let source = host.session_id;
    let previous = saved(&host, &target, "Previous chat", "test-model");
    let current = saved(&host, &target, "Current chat", "test-cheap");
    let repo = host.runtime.repository.clone();
    select(&mut host, previous.id).await;
    host.state.followups.begin(previous.id, 12, false);
    host.state.composer.set_text("paused target prompt");
    host.state.queue_draft(previous.id, 12);
    host.state.followups.pause();
    host.state.composer.set_text("private target input");
    select(&mut host, source).await;
    assert!(host.state.queued().is_none());
    host.state.composer.set_text("origin draft");
    let effect = chosen(&mut host, current.id).await;
    repo.move_session_to_workspace(previous.id, normalize_path(&root))
        .unwrap();
    host.execute_effect(effect).await;
    assert_eq!(host.session_id, source);
    assert_eq!(host.state.composer.text(), "origin draft");
    repo.move_session_to_workspace(previous.id, normalize_path(&target))
        .unwrap();
    let effect = chosen(&mut host, current.id).await;
    let config = target.join("opencode.toml");
    let original = std::fs::read(&config).unwrap();
    std::fs::write(&config, "broken configuration = [").unwrap();
    host.execute_effect(effect).await;
    assert_eq!(host.session_id, source);
    assert_eq!(host.state.composer.text(), "origin draft");
    std::fs::write(&config, original).unwrap();
    select(&mut host, current.id).await;
    assert!(host.state.composer.is_empty() && host.state.queued().is_none());
    select(&mut host, previous.id).await;
    assert_eq!(host.state.composer.text(), "private target input");
    assert_eq!(host.state.queued().unwrap()[0], "paused target prompt");
    assert!(!host.state.followups.running(previous.id));
    select(&mut host, source).await;
    assert_eq!(host.state.composer.text(), "origin draft");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn folder_picker_must_paint_the_current_owner_and_filter_before_open_or_move() {
    use crossterm::event::KeyEventKind;
    use opencode_core::{PermissionAction, PermissionRequest};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let target = second_workspace(&fixture);
    let destination = saved(&host, &target, "Target", "test-cheap");
    host.state.composer.set_text("private source draft");
    workspace_shortcut(&mut host, 'p').await;
    host_type(&mut host, "second").await;
    assert_eq!(menu(&host).matches.len(), 1);
    assert!(rendered_screen(&host.state).contains("second project"));
    for key in [KeyCode::Enter, KeyCode::Char('m')] {
        let mods = if key == KeyCode::Enter {
            KeyModifiers::NONE
        } else {
            KeyModifiers::CONTROL
        };
        host_key(&mut host, key, mods).await;
        assert!(menu(&host).visible_folder.is_none());
        assert_eq!(host.session_id, source);
    }
    paint_workspace_selection(&mut host);
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        let event = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, kind);
        assert!(host.state.handle_key(event, Instant::now()).is_empty());
        assert!(menu(&host).visible_folder.is_some());
    }
    host_key(&mut host, KeyCode::Enter, KeyModifiers::SHIFT).await;
    assert_eq!(host.session_id, source);
    host.state.handle_paste(" project");
    assert!(menu(&host).visible_folder.is_none());
    assert!(host.state.choose_workspace(false).is_empty());
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Down).await;
    assert!(host.state.choose_workspace(true).is_empty());
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert!(menu(&host).visible_folder.is_none());
    assert!(host.state.choose_workspace(false).is_empty());
    for interruption in [Event::Resize(40, 10), Event::FocusLost] {
        paint_workspace_selection(&mut host);
        host.handle_terminal_event(interruption).await;
        assert!(menu(&host).visible_folder.is_none());
        assert!(host.state.choose_workspace(false).is_empty());
    }
    paint_workspace_selection(&mut host);
    host.state.session_id = Some(Uuid::new_v4());
    assert!(host.state.choose_workspace(false).is_empty());
    frame(&mut host, 120, 30);
    assert!(menu(&host).visible_folder.is_none());
    host.state.session_id = Some(source);
    paint_workspace_selection(&mut host);
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: source,
        action: PermissionAction::Read,
        target: "file".into(),
        description: None,
    });
    assert!(menu(&host).visible_folder.is_none());
    frame(&mut host, 120, 30);
    assert!(menu(&host).visible_folder.is_none());
    host.state.pending_permission = None;
    assert!(host.state.choose_workspace(false).is_empty());
    assert_eq!(host.state.composer.text(), "private source draft");
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, destination.id);
    assert!(!target.join("startup-ran").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn repeated_folder_names_show_distinct_parents_and_the_complete_selected_path() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    for branch in ["north", "south"] {
        let path = f
            ._root
            .path()
            .join(branch)
            .join("same-parent")
            .join("shared-界");
        std::fs::create_dir_all(&path).unwrap();
        let destination = crate::runtime::canonicalize_workspace(&path).unwrap();
        saved(&host, &destination, "Identical title", "test-cheap");
    }
    workspace_shortcut(&mut host, 'p').await;
    host.state.handle_paste("shared-界");
    assert_eq!(menu(&host).matches.len(), 2);
    for (width, height) in [(1, 1), (27, 30), (110, 7)] {
        frame(&mut host, width, height);
        assert!(menu(&host).visible_folder.is_none());
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(menu(&host).matches.len(), 2);
    }
    let wide = frame(&mut host, 120, 30);
    for parent in ["north", "south"] {
        assert!(
            wide.contains(&format!("{parent} › … › shared-界")),
            "{wide}"
        );
    }
    let before = menu(&host).selection().unwrap().target.clone();
    let wrapped = frame(&mut host, 32, 30);
    assert!(wrapped.contains("shared"), "{wrapped}");
    assert_eq!(menu(&host).visible_folder.as_ref().unwrap().target, before);
    host_key_plain(&mut host, KeyCode::Down).await;
    assert!(host.state.choose_workspace(false).is_empty());
    paint_workspace_selection(&mut host);
    let Overlay::Workspaces(items) = &mut host.state.overlay else {
        panic!("folder picker missing")
    };
    let row = &mut items.rows[items.matches[items.selected]];
    assert_ne!(row.target.path, before.path);
    row.target.identity.file = row.target.identity.file.wrapping_add(1);
    assert!(host.state.choose_workspace(false).is_empty());
    let Overlay::Workspaces(items) = &mut host.state.overlay else {
        panic!("folder picker missing")
    };
    let row = &mut items.rows[items.matches[items.selected]];
    row.target.path = std::path::PathBuf::from("short").join("blanks  ");
    let quoted = frame(&mut host, 120, 30);
    assert!(quoted.contains("blanks  ”"), "{quoted}");
    // Both sides of the 24-cell boundary contain intentional blanks.
    let Overlay::Workspaces(items) = &mut host.state.overlay else {
        panic!("folder picker missing")
    };
    let target = &mut items.rows[items.matches[items.selected]].target;
    target.path = std::path::PathBuf::from(format!("{}   界-end", "x".repeat(23)));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(28, 24)).unwrap();
    terminal
        .draw(|f| render::draw_interactive(f, &mut host.state))
        .unwrap();
    let rows = terminal
        .backend()
        .buffer()
        .content()
        .chunks(28)
        .collect::<Vec<_>>();
    let top = rows
        .iter()
        .position(|row| row.iter().filter(|c| c.symbol() == "x").count() == 23)
        .unwrap();
    let underline = ratatui::style::Modifier::UNDERLINED;
    for blank in [&rows[top][25], &rows[top + 1][2], &rows[top + 1][3]] {
        assert_eq!(blank.symbol(), " ");
        assert!(blank.modifier.contains(underline));
    }
    assert_eq!(rows[top + 1][4].symbol(), "界");
    assert!(menu(&host).visible_folder.is_some());
    frame(&mut host, 28, 8);
    assert!(menu(&host).visible_folder.is_none());
    assert!(host.state.choose_workspace(false).is_empty());
    for hidden in ['\u{202e}', '\u{200b}', '\u{2060}', '\u{feff}'] {
        let Overlay::Workspaces(items) = &mut host.state.overlay else {
            panic!("folder picker missing")
        };
        let row = &mut items.rows[items.matches[items.selected]];
        row.target.path.pop();
        row.target.path.push(format!("misleading{hidden}part"));
        row.label = format!("hidden{hidden}part");
        let unsafe_view = frame(&mut host, 120, 30);
        assert!(unsafe_view.contains("Cannot safely show") && !unsafe_view.contains(hidden));
        assert!(menu(&host).visible_folder.is_none());
        assert!(host.state.choose_workspace(false).is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn scope(host: &mut Host) {
    host_key(host, KeyCode::Char('a'), KeyModifiers::CONTROL).await;
}

fn local(host: &Host) -> (&str, Option<Uuid>) {
    let Overlay::Sessions { query, action, .. } = &host.state.overlay else {
        panic!("expected local sessions")
    };
    assert!(action.is_browse());
    (query, host.state.selected_session_record().map(|s| s.id))
}

#[tokio::test]
async fn session_scope_preserves_query_exact_selection_and_draft_without_reading_history() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let initial = host.session_id;
    let target = second_workspace(&fixture);
    let expected = saved(
        &host,
        &host.runtime.workspace_root,
        "Shared 東京 older",
        "test-model",
    );
    let adjacent = saved(
        &host,
        &host.runtime.workspace_root,
        "Shared 東京 newest",
        "test-model",
    );
    let foreign = saved(&host, &target, "Shared 東京 external", "test-model");
    let repo = host.runtime.repository.clone();
    for row in [&expected, &adjacent, &foreign] {
        repo.append_message(&Message::text(
            row.id,
            Role::Assistant,
            "PRIVATE_HISTORY",
            row.created_at,
        ))
        .unwrap();
    }
    host.state.composer.set_text("original draft");
    host.open_sessions();
    host.state.handle_paste("Shared 東京");
    if local(&host).1 != Some(expected.id) {
        host_key_plain(&mut host, KeyCode::Down).await;
    }
    assert_eq!(local(&host), ("Shared 東京", Some(expected.id)));
    let screen = frame(&mut host, 130, 24);
    assert!(
        screen.contains("all projects") && !screen.contains("external"),
        "{screen}"
    );
    scope(&mut host).await;
    assert_eq!(menu(&host).query, "Shared 東京");
    assert_eq!(
        menu(&host).selection().unwrap().target.session,
        Some(expected.id)
    );
    assert_eq!(menu(&host).matches.len(), 3);
    assert_eq!(menu(&host).visible_chat, None);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, initial);
    let screen = frame(&mut host, 116, 24);
    assert!(
        screen.contains("this project")
            && screen.contains("external")
            && !screen.contains("PRIVATE_HISTORY"),
        "{screen}"
    );
    assert_eq!(menu(&host).visible_chat, Some(expected.id));
    scope(&mut host).await;
    assert_eq!(local(&host), ("Shared 東京", Some(expected.id)));
    host_key_plain(&mut host, KeyCode::Enter).await;
    let screen = frame(&mut host, 32, 16);
    assert!(screen.contains("Widen for chat ID"), "{screen}");
    for key in [
        KeyCode::Enter,
        KeyCode::Tab,
        KeyCode::Delete,
        KeyCode::F(2),
        KeyCode::F(3),
    ] {
        host_key_plain(&mut host, key).await;
        assert_eq!(local(&host).1, Some(expected.id));
    }
    let screen = frame(&mut host, 114, 24);
    assert!(
        screen.contains(&expected.id.to_string()) && !screen.contains("PRIVATE_HISTORY"),
        "{screen}"
    );
    host.handle_terminal_event(Event::Resize(36, 9)).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, initial);
    assert_eq!(host.state.composer.text(), "original draft");
    assert!(host.state.composer.history().is_empty());
    frame(&mut host, 110, 21);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, expected.id);
    assert!(rendered_screen(&host.state).contains("PRIVATE_HISTORY"));
    assert!(repo.load_messages(initial).unwrap().is_empty());
    assert_eq!(repo.list_sessions().unwrap().len(), 4);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_project_filter_uses_verified_folders_and_requires_fresh_visible_selection() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let initial = host.session_id;
    let dir = second_workspace(&fixture);
    let repo = host.runtime.repository.clone();
    for n in 0..13 {
        let row = saved(&host, &dir, &format!("River {n:02} 東京"), "test-model");
        repo.append_message(&Message::text(
            row.id,
            Role::Assistant,
            "PRIVATE_RIVER_BODY",
            row.created_at,
        ))
        .unwrap();
    }
    let query = r#"River PrOJect:"SECOND project" 東京"#;
    let impostor = saved(&host, &host.runtime.workspace_root, query, "test-model");
    let hidden = saved(&host, &dir, "River archived 東京", "test-model");
    repo.set_session_archived(hidden.id, true).unwrap();
    repo.create_session(
        &NewSession::new(normalize_path(&dir), "test-model")
            .with_parent_id(hidden.id)
            .with_title("River child 東京"),
    )
    .unwrap();
    saved(
        &host,
        &dir.join("missing"),
        "River missing 東京",
        "test-model",
    );
    host.state.composer.set_text("keep this draft");
    host.state.view.mouse_capture = true;
    open(&mut host, "").await;
    assert!(frame(&mut host, 58, 28).contains("project:folder"));
    assert!(host.state.tabs.picker.is_some());
    host.state.handle_paste(query);
    assert_eq!(menu(&host).matches.len(), 13);
    for &index in &menu(&host).matches {
        let target = &menu(&host).rows[index].target;
        assert_eq!(target.path, dir);
        assert_ne!(target.session, Some(impostor.id));
    }
    let screen = frame(&mut host, 116, 24);
    assert!(!screen.contains("PRIVATE_RIVER_BODY"));
    assert!(
        !screen.contains("archived") && !screen.contains("child") && !screen.contains("missing")
    );
    host_key_plain(&mut host, KeyCode::PageDown).await;
    assert_eq!(menu(&host).selected, 10);
    let chosen = menu(&host).selection().unwrap().target.session;
    assert!(host.state.choose_workspace(false).is_empty());
    frame(&mut host, 32, 9);
    assert!(host.state.choose_workspace(false).is_empty());
    frame(&mut host, 116, 24);
    assert_eq!(menu(&host).visible_chat, chosen);
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert_eq!(menu(&host).selection().unwrap().target.session, chosen);
    assert!(host.state.choose_workspace(false).is_empty());
    scope(&mut host).await;
    assert_eq!(local(&host), (query, None));
    scope(&mut host).await;
    assert_eq!(menu(&host).query, query);
    assert_eq!(menu(&host).matches.len(), 13);
    host_key_plain(&mut host, KeyCode::Esc).await;
    for path in [
        normalize_path(&dir),
        normalize_path(&dir).replace('/', "\\"),
    ] {
        open(&mut host, &format!("project:'{path}' River")).await;
        assert_eq!(menu(&host).matches.len(), 13);
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    for invalid in [
        "project:",
        "project:''",
        "project:second project:second",
        "project:second @session:bad",
        "project:'second project",
        r#"project:"second"joined"#,
        "project:no-such-root",
    ] {
        open(&mut host, invalid).await;
        assert!(menu(&host).matches.is_empty(), "{invalid}");
        frame(&mut host, 116, 24);
        assert!(host.state.choose_workspace(false).is_empty());
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    assert_eq!(host.session_id, initial);
    assert_eq!(host.state.composer.text(), "keep this draft");
    assert!(host.state.composer.history().is_empty());
    assert!(repo.load_messages(initial).unwrap().is_empty());
    assert!(!dir.join("startup-ran").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_project_filter_preserves_exact_id_review_and_authorization_in_both_scopes() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
    let mut host = test_host(&fixture).await;
    let initial = host.session_id;
    let dir = second_workspace(&fixture);
    let local_root = host.runtime.workspace_root.clone();
    for path in [&dir, &local_root] {
        let row = saved(&host, path, "Exact target", "test-model");
        let label = path.file_name().unwrap().to_str().unwrap();
        for reference in [format!("@session:{}", row.id), row.id.to_string()] {
            let query = format!(r#"project:"{label}" {reference}"#);
            let impostor = saved(&host, path, &query, "test-model");
            host.open_sessions();
            host.state.handle_paste(&query);
            let here = *path == host.runtime.workspace_root;
            assert_eq!(local(&host), (query.as_str(), here.then_some(row.id)));
            if here {
                assert!(host.state.accept_overlay_selection().is_empty());
                frame(&mut host, 118, 28);
                assert_eq!(
                    host.state.local_scope.as_ref().unwrap().painted,
                    Some(row.id)
                );
                host_key_plain(&mut host, KeyCode::Enter).await;
                assert_eq!(host.session_id, initial);
            }
            scope(&mut host).await;
            assert_eq!(menu(&host).matches.len(), 1);
            assert_eq!(
                menu(&host).selection().unwrap().target.session,
                Some(row.id)
            );
            assert_ne!(
                menu(&host).selection().unwrap().target.session,
                Some(impostor.id)
            );
            assert!(host.state.choose_workspace(false).is_empty());
            frame(&mut host, 118, 28);
            let ticket = menu(&host).lookup_ticket.unwrap();
            host_key_plain(&mut host, KeyCode::Backspace).await;
            host.state.handle_paste(&query[query.len() - 1..]);
            frame(&mut host, 118, 28);
            assert!(menu(&host).lookup_target(ticket, row.id).is_none());
            host_key_plain(&mut host, KeyCode::Enter).await;
            assert_eq!(host.session_id, initial);
            host.state.close_overlay();
            let wrong = if here { "second" } else { "not-this-project" };
            open(&mut host, &format!("{reference} project:{wrong}")).await;
            assert!(menu(&host).matches.is_empty());
            host.state.close_overlay();
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn older_result(host: &mut Host) -> Background {
    host_key(host, KeyCode::Char('g'), KeyModifiers::CONTROL).await;
    assert!(menu(host).loading(), "{:?}", menu(host).scope_error);
    assert!(host.state.choose_workspace(false).is_empty());
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let message = host.bg_rx.recv().await.unwrap();
            if matches!(message, Background::OlderChats(_)) {
                return message;
            }
            host.handle_background(message).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn all_project_older_search_cancels_on_every_scope_change_and_rechecks_authority() {
    use crate::tui::workspace::RECENT_CHAT_LIMIT;
    let provider = MockAnthropic::start().await;
    for case in [
        "clear",
        "retype",
        "refresh",
        "escape",
        "scope",
        "owner",
        "directory",
        "archive",
        "policy",
        "title",
        "size",
        "revoke",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let owner = host.session_id;
        let repo = host.runtime.repository.clone();
        let dir = second_workspace(&fixture);
        let target = saved(&host, &dir, "IRIS_BOUND", "test-model");
        for _ in 0..RECENT_CHAT_LIMIT {
            saved(&host, &host.runtime.workspace_root, "recent", "test-model");
        }
        host.state.composer.set_text("preserved");
        open(&mut host, "IRIS").await;
        let pending = older_result(&mut host).await;
        let later = matches!(case, "title" | "size" | "revoke");
        let effect = if later {
            host.handle_background(pending).await;
            assert!(frame(&mut host, 113, 28).contains("IRIS_BOUND"));
            let effects = host.state.choose_workspace(false);
            assert!(
                matches!(effects.as_slice(), [Effect::OpenScopedSession { id, .. }] if *id == target.id)
            );
            effects.into_iter().next()
        } else {
            match case {
                "clear" => host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await,
                "retype" => {
                    host_key_plain(&mut host, KeyCode::Backspace).await;
                    host_type(&mut host, "S").await;
                }
                "refresh" => host_key_plain(&mut host, KeyCode::F(5)).await,
                "escape" => host_key_plain(&mut host, KeyCode::Esc).await,
                "scope" => scope(&mut host).await,
                "owner" => {
                    repo.set_session_agent(owner, Some("other-agent")).unwrap();
                }
                "directory" => {
                    std::fs::rename(&dir, dir.with_file_name("former")).unwrap();
                    std::fs::create_dir(&dir).unwrap();
                }
                "archive" => {
                    repo.set_session_archived(target.id, true).unwrap();
                }
                "policy" => {
                    fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n")
                }
                _ => unreachable!(),
            }
            host.handle_background(pending).await;
            assert!(!frame(&mut host, 113, 28).contains("IRIS_BOUND"), "{case}");
            if let Overlay::Workspaces(menu) = &host.state.overlay {
                assert!(!menu.loading() && menu.lookup_ticket.is_none(), "{case}");
            }
            None
        };
        if let Some(effect) = effect {
            match case {
                "title" => {
                    repo.update_session_title(target.id, "Changed").unwrap();
                }
                "size" => {
                    frame(&mut host, 24, 8);
                }
                "revoke" => fixture.write_global_config("[permissions]\nread='deny'\n"),
                _ => unreachable!(),
            }
            host.execute_effect(effect).await;
        }
        assert_eq!(host.session_id, owner, "{case}");
        assert_eq!(host.state.composer.text(), "preserved");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn all_project_older_search_revokes_previous_page_when_continuation_goes_stale() {
    use crate::tui::workspace::RECENT_CHAT_LIMIT;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let dir = second_workspace(&fixture);
    let repo = host.runtime.repository.clone();
    let first = saved(&host, &dir, "Indigo first", "test-model");
    for _ in 0..64 {
        saved(&host, &dir, "filler", "test-model");
    }
    let middle = saved(&host, &dir, "Indigo middle", "test-model");
    for _ in 0..RECENT_CHAT_LIMIT {
        saved(&host, &dir.join("gone"), "unavailable", "test-model");
    }
    open(&mut host, "Indigo").await;
    assert!(menu(&host).rows.is_empty());
    let earlier = older_result(&mut host).await;
    host.handle_background(earlier).await;
    assert!(frame(&mut host, 111, 26).contains("Indigo middle"));
    let first_receipt = menu(&host).lookup_ticket.unwrap();
    let later = older_result(&mut host).await;
    assert!(menu(&host)
        .lookup_target(first_receipt, middle.id)
        .is_none());
    repo.set_session_archived(middle.id, true).unwrap();
    host.handle_background(later).await;
    let visible = frame(&mut host, 111, 26);
    assert!(visible.contains("F5 to refresh"), "{visible}");
    assert!(!visible.contains("Indigo middle") && !visible.contains("Indigo first"));
    assert!(menu(&host).rows.is_empty());
    assert!(host.state.choose_workspace(false).is_empty());
    host_key_plain(&mut host, KeyCode::F(5)).await;
    let refreshed = older_result(&mut host).await;
    host.handle_background(refreshed).await;
    assert_eq!(menu(&host).reviewed_id(), Some(first.id));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn all_project_older_search_skips_ineligible_rows_and_extends_after_an_archived_batch() {
    use crate::tui::workspace::RECENT_CHAT_LIMIT;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let first = test_host(&fixture).await;
    let root = first.runtime.workspace_root.clone();
    let repo = first.runtime.repository.clone();
    let dir = second_workspace(&fixture);
    let allowed = saved(&first, &dir, "MARINE permitted", "test-model");
    let denied = saved(&first, &dir, "MARINE denied", "test-model");
    let pinned = saved(&first, &root, "MARINE pinned", "test-model");
    saved(&first, &dir, "MARINE tui-test-key", "test-model");
    fixture.write_global_config(&format!(
        "[permissions.read]\n'history://{}'='deny'\n",
        denied.id
    ));
    let mut host = test_host(&fixture).await;
    host.open_sessions();
    host.state.handle_paste(&pinned.id.to_string());
    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    for _ in 0..1024 {
        let archived = saved(&host, &dir, "MARINE archived", "test-model");
        repo.set_session_archived(archived.id, true).unwrap();
    }
    // Even when no recent directory is reachable, the raw page boundary
    // must still be distinct from the pin at the top of the menu.
    for _ in 0..RECENT_CHAT_LIMIT {
        saved(&host, &root.join("missing"), "MARINE missing", "test-model");
    }
    open(&mut host, "MARINE").await;
    let ids = |host: &Host| {
        let m = menu(host);
        m.matches
            .iter()
            .filter_map(|&i| m.rows[i].target.session)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&host), [pinned.id]);
    let first_page = older_result(&mut host).await;
    host.handle_background(first_page).await;
    assert_eq!(ids(&host), [pinned.id]);
    assert!(frame(&mut host, 111, 26).contains("Ctrl+G more"));
    let next = older_result(&mut host).await;
    host.handle_background(next).await;
    assert_eq!(ids(&host), [pinned.id, allowed.id]);
    assert!(frame(&mut host, 111, 26).contains("End of older chats"));
    assert_eq!(menu(&host).reviewed_id(), Some(allowed.id));
    assert!(host.state.search_older_chats().is_empty());
    let receipt = menu(&host).lookup_ticket.unwrap();
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert!(menu(&host).lookup_target(receipt, allowed.id).is_none());
    assert_eq!(ids(&host), [pinned.id]);
    for query in [
        "",
        " \t",
        "project:\"",
        "@session:abcd",
        &allowed.id.to_string(),
        &format!("@session:{}", allowed.id),
    ] {
        host.state.handle_paste(query);
        assert!(host.state.search_older_chats().is_empty(), "{query:?}");
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn all_project_older_search_finds_only_eligible_metadata_and_requires_review() {
    use crate::tui::workspace::RECENT_CHAT_LIMIT;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let owner = host.session_id;
    let repo = host.runtime.repository.clone();
    let dir = second_workspace(&fixture).with_file_name("Café Project");
    std::fs::create_dir(&dir).unwrap();
    let older = saved(&host, &dir, "Quartz first", "test-model");
    repo.append_message(&Message::text(
        older.id,
        Role::Assistant,
        "ONLY_AFTER_OLDER_SELECTION",
        older.created_at,
    ))
    .unwrap();
    let other = saved(&host, &dir, "Unrelated", "test-model");
    repo.append_message(&Message::text(
        other.id,
        Role::Assistant,
        "hidden Quartz",
        other.created_at,
    ))
    .unwrap();
    repo.create_session(
        &NewSession::new(normalize_path(&dir), "test-model")
            .with_title("Quartz child")
            .with_parent_id(older.id),
    )
    .unwrap();
    let archived = saved(&host, &dir, "Quartz archived", "test-model");
    repo.set_session_archived(archived.id, true).unwrap();
    saved(
        &host,
        &host.runtime.workspace_root,
        "Quartz Café Project",
        "test-model",
    );
    saved(
        &host,
        &dir.join("bad/Café Project"),
        "Quartz missing",
        "test-model",
    );
    for i in 0..RECENT_CHAT_LIMIT {
        saved(
            &host,
            &host.runtime.workspace_root,
            &format!("Recent {i:03}"),
            "test-model",
        );
    }
    let before = repo.list_sessions().unwrap();
    host.state.composer.set_text("unsent owner");
    open(&mut host, "project:\"Café Project\" qUARTZ").await;
    let recent = menu(&host).rows.clone();
    assert!(menu(&host).matches.is_empty());
    host_key(&mut host, KeyCode::Char('g'), KeyModifiers::CONTROL).await;
    assert!(menu(&host).loading());
    assert!(host.state.choose_workspace(false).is_empty());
    tokio::time::timeout(Duration::from_secs(10), async {
        while menu(&host).loading() {
            let reply = host.bg_rx.recv().await.unwrap();
            host.handle_background(reply).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(menu(&host).matches, [recent.len()]);
    assert_eq!(&menu(&host).rows[..recent.len()], recent);
    assert_eq!(
        menu(&host).selection().unwrap().target.session,
        Some(older.id)
    );
    assert_eq!(menu(&host).reviewed_id(), Some(older.id));
    assert!(host.state.choose_workspace(false).is_empty());
    frame(&mut host, 35, 12);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(menu(&host).lookup_ticket.is_none());
    let shown = frame(&mut host, 110, 26);
    assert!(shown.contains("Quartz first") && shown.contains(&older.id.to_string()));
    assert!(!shown.contains("ONLY_AFTER_OLDER_SELECTION") && !shown.contains("hidden Quartz"));
    assert!(menu(&host).lookup_ticket.is_some());
    assert_eq!(host.session_id, owner);
    assert_eq!(host.state.composer.text(), "unsent owner");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(
        host.session_id,
        older.id,
        "{}",
        rendered_screen(&host.state)
    );
    assert!(frame(&mut host, 110, 26).contains("ONLY_AFTER_OLDER_SELECTION"));
    assert_eq!(repo.list_sessions().unwrap(), before);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn all_project_pins_keep_the_entire_recent_page_and_review_older_ids() {
    use crate::tui::workspace::RECENT_CHAT_LIMIT;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let owner = host.session_id;
    let repo = host.runtime.repository.clone();
    let root = host.runtime.workspace_root.clone();
    let foreign = second_workspace(&fixture);
    let older = saved(&host, &root, "Older bookmark", "test-model");
    repo.append_message(&Message::text(
        older.id,
        Role::Assistant,
        "ONLY_AFTER_PIN_REVIEW",
        older.created_at,
    ))
    .unwrap();
    let stale = saved(&host, &root, "No longer active", "test-model");
    let mut recent = Vec::new();
    for i in 0..RECENT_CHAT_LIMIT {
        recent.push(saved(&host, &foreign, &format!("Recent {i:03}"), "test-model").id);
    }
    let latest = saved(&host, &root, "Recent bookmark", "test-model");
    recent.reverse();
    recent.pop();
    host.state.composer.set_text("preserved draft");
    for id in [older.id, stale.id, latest.id] {
        host.open_sessions();
        host.state.handle_paste(&id.to_string());
        host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    repo.set_session_archived(stale.id, true).unwrap();
    let before = repo.list_sessions().unwrap();
    host.open_sessions();
    assert_eq!(host.state.pin_slots(), [older.id, latest.id]);
    host.state.handle_paste("bookmark");
    scope(&mut host).await;
    assert_eq!(menu(&host).query, "bookmark");
    assert_eq!(menu(&host).matches, [0, 1]);
    assert_eq!(
        menu(&host).selection().unwrap().target.session,
        Some(older.id)
    );
    let screen = frame(&mut host, 112, 27);
    assert!(screen.contains("[pinned] Older bookmark"), "{screen}");
    assert!(screen.contains("[pinned] Recent bookmark"), "{screen}");
    assert!(!screen.contains("ONLY_AFTER_PIN_REVIEW"));
    scope(&mut host).await;
    assert_eq!(local(&host), ("bookmark", Some(older.id)));
    host_key_plain(&mut host, KeyCode::Esc).await;
    open(&mut host, "").await;
    let mut expected = vec![older.id, latest.id];
    expected.extend(recent);
    assert_eq!(
        menu(&host)
            .rows
            .iter()
            .filter_map(|row| row.target.session)
            .collect::<Vec<_>>(),
        expected
    );
    let screen = frame(&mut host, 112, 27);
    assert!(screen.contains("local pins first"), "{screen}");
    assert!(screen.contains("512 recent"), "{screen}");
    let query = format!(" {} ", older.id);
    host.handle_terminal_event(Event::Paste(query.clone()))
        .await;
    assert_eq!(menu(&host).reviewed_id(), Some(older.id));
    assert!(host.state.choose_workspace(false).is_empty());
    frame(&mut host, 112, 27);
    let ticket = menu(&host).lookup_ticket.unwrap();
    host_key_plain(&mut host, KeyCode::Backspace).await;
    assert!(menu(&host).lookup_target(ticket, older.id).is_none());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.session_id, owner);
    assert_eq!(host.state.composer.text(), "preserved draft");
    assert_eq!(repo.list_sessions().unwrap(), before);
    open(&mut host, "Older bookmark").await;
    let screen = frame(&mut host, 112, 27);
    assert!(!screen.contains("ONLY_AFTER_PIN_REVIEW"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, older.id);
    assert!(rendered_screen(&host.state).contains("ONLY_AFTER_PIN_REVIEW"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_exact_older_id_only_shows_the_requested_eligible_primary_and_restores_the_page() {
    use crate::tui::workspace::RECENT_CHAT_LIMIT;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = host.session_id;
    let dir = second_workspace(&fixture);
    let repo = host.runtime.repository.clone();
    let older = saved(&host, &dir, "Earlier than the recent page", "test-model");
    repo.append_message(&Message::text(
        older.id,
        Role::Assistant,
        "ONLY_AFTER_OLDER_REVIEW",
        older.created_at,
    ))
    .unwrap();
    let hidden = saved(&host, &dir, "ARCHIVED_OUTSIDE_PAGE", "test-model");
    repo.set_session_archived(hidden.id, true).unwrap();
    let child = repo
        .create_session(
            &NewSession::new(normalize_path(&dir), "test-model")
                .with_parent_id(older.id)
                .with_title("CHILD_OUTSIDE_PAGE"),
        )
        .unwrap();
    let missing = saved(&host, &dir.join("absent"), "MISSING_ROOT", "test-model");
    let marker = format!("@session:{}", older.id);
    let mut recent = Vec::new();
    for i in 0..RECENT_CHAT_LIMIT {
        let title = if i == 0 {
            marker.clone()
        } else {
            format!("Recent {i:03}")
        };
        recent.push(saved(&host, &host.runtime.workspace_root, &title, "test-model").id);
    }
    recent.reverse();
    host.state.composer.set_text("preserve this draft");
    let before = repo.list_sessions().unwrap();
    open(&mut host, "").await;
    assert_eq!(
        menu(&host)
            .rows
            .iter()
            .filter_map(|r| r.target.session)
            .collect::<Vec<_>>(),
        recent
    );
    host.handle_terminal_event(Event::Paste(marker.clone()))
        .await;
    assert_eq!(menu(&host).matches.len(), 1);
    assert_eq!(
        menu(&host).selection().unwrap().target.session,
        Some(older.id)
    );
    assert!(host.state.choose_workspace(false).is_empty());
    let rendered = frame(&mut host, 110, 25);
    assert!(rendered.contains("Earlier than the recent page"));
    assert!(!rendered.contains("ONLY_AFTER_OLDER_REVIEW"));
    let receipt = menu(&host).lookup_ticket.unwrap();
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Backspace,
        KeyModifiers::NONE,
    )))
    .await;
    assert!(menu(&host).lookup_target(receipt, older.id).is_none());
    assert_eq!(
        menu(&host)
            .rows
            .iter()
            .filter_map(|r| r.target.session)
            .collect::<Vec<_>>(),
        recent
    );
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char(marker.chars().last().unwrap()),
        KeyModifiers::NONE,
    )))
    .await;
    assert!(host.state.choose_workspace(false).is_empty());
    frame(&mut host, 110, 25);
    assert_ne!(menu(&host).lookup_ticket.unwrap(), receipt);
    assert_eq!(menu(&host).visible_chat, Some(older.id));
    host_key_plain(&mut host, KeyCode::Esc).await;
    for query in [
        format!("@session:{}", hidden.id),
        format!("@session:{}", child.id),
        missing.id.to_string(),
        format!("project:wrong-root {marker}"),
        format!("{marker}/extra"),
        "Earlier than the recent page".to_string(),
    ] {
        open(&mut host, "").await;
        host.handle_terminal_event(Event::Paste(query.clone()))
            .await;
        assert!(menu(&host).matches.is_empty(), "{query}");
        let screen = frame(&mut host, 110, 25);
        for private in [
            "ARCHIVED_OUTSIDE_PAGE",
            "CHILD_OUTSIDE_PAGE",
            "MISSING_ROOT",
            "ONLY_AFTER_OLDER_REVIEW",
        ] {
            assert!(!screen.contains(private));
        }
        assert!(host.state.choose_workspace(false).is_empty());
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    assert_eq!(host.session_id, original);
    assert_eq!(host.state.composer.text(), "preserve this draft");
    assert_eq!(repo.list_sessions().unwrap(), before);
    let padded = format!("\u{2003}{} ", older.id);
    open(&mut host, "").await;
    host.handle_terminal_event(Event::Paste(padded.clone()))
        .await;
    assert_eq!(menu(&host).query, padded);
    assert_eq!(menu(&host).matches.len(), 1);
    assert_eq!(
        menu(&host).selection().unwrap().target.session,
        Some(older.id)
    );
    assert!(host.state.choose_workspace(false).is_empty());
    frame(&mut host, 110, 25);
    let ticket = menu(&host).lookup_ticket.unwrap();
    host_key_plain(&mut host, KeyCode::Backspace).await;
    assert!(menu(&host).lookup_target(ticket, older.id).is_none());
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.open_sessions();
    host.state
        .handle_paste(&format!(r#"project:"second project" {marker}"#));
    scope(&mut host).await;
    assert_eq!(
        menu(&host).selection().unwrap().target.session,
        Some(older.id)
    );
    frame(&mut host, 110, 25);
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert_eq!(
        menu(&host).selection().unwrap().target.session,
        Some(older.id)
    );
    assert!(host.state.choose_workspace(false).is_empty());
    frame(&mut host, 110, 25);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, older.id);
    assert!(rendered_screen(&host.state).contains("ONLY_AFTER_OLDER_REVIEW"));
    assert!(!dir.join("startup-ran").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_exact_older_id_rechecks_access_and_discards_cancelled_or_changed_choices() {
    let provider = MockAnthropic::start().await;
    for case in [
        "cancel",
        "deny",
        "owner",
        "agent",
        "changed agent",
        "rename",
        "archive",
        "resize",
        "retype",
        "directory",
        "revoke",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        if case == "deny" {
            fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
        }
        let mut host = test_host(&fixture).await;
        host.state.composer.set_text("owner draft");
        let source = host.session_id;
        let dir = second_workspace(&fixture);
        let repo = host.runtime.repository.clone();
        open(&mut host, "").await;
        // Also exercise the same precise lookup when another terminal created
        // a chat after the visible page had already been captured.
        let target = saved(&host, &dir, "NEVER_SUBSTITUTE", "test-model");
        let bare = target.id.to_string();
        host.state.handle_paste(&bare);
        assert_eq!(menu(&host).lookup_request, Some(target.id));
        match case {
            "cancel" => host_key_plain(&mut host, KeyCode::Esc).await,
            "owner" => {
                repo.update_session_title(source, "different owner")
                    .unwrap();
            }
            "agent" => {
                repo.set_session_agent(source, Some("different-agent"))
                    .unwrap();
            }
            _ => {}
        }
        host.resolve_chat_lookup();
        if matches!(case, "cancel" | "deny" | "owner" | "agent") {
            assert!(
                !frame(&mut host, 112, 26).contains("NEVER_SUBSTITUTE"),
                "{case}"
            );
            assert!(host.state.choose_workspace(false).is_empty());
        } else {
            assert!(host.state.choose_workspace(false).is_empty());
            assert!(
                frame(&mut host, 112, 26).contains("NEVER_SUBSTITUTE"),
                "{case}"
            );
            let mut effects = host.state.choose_workspace(false);
            assert!(
                matches!(effects.as_slice(),[Effect::OpenScopedSession {id,..}] if *id==target.id)
            );
            match case {
                "changed agent" => {
                    repo.set_session_agent(source, Some("different-agent"))
                        .unwrap();
                }
                "rename" => {
                    repo.update_session_title(target.id, "Changed while choosing")
                        .unwrap();
                }
                "archive" => repo.set_session_archived(target.id, true).unwrap(),
                "resize" => host
                    .state
                    .check_lookup_screen(ratatui::layout::Size::new(34, 9)),
                "retype" => {
                    host_key_plain(&mut host, KeyCode::Backspace).await;
                    host.handle_terminal_event(Event::Paste(bare[bare.len() - 1..].to_owned()))
                        .await;
                }
                "directory" => {
                    std::fs::rename(&dir, dir.with_file_name("replaced")).unwrap();
                    std::fs::create_dir(&dir).unwrap();
                }
                "revoke" => {
                    fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n")
                }
                _ => unreachable!(),
            }
            frame(&mut host, 112, 26);
            host.execute_effect(effects.remove(0)).await;
        }
        assert_eq!(host.session_id, source, "{case}");
        assert_eq!(host.state.composer.text(), "owner draft");
        assert!(!dir.join("startup-ran").exists());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn padded_session_id_retains_its_query_and_scope_and_cannot_open_a_title() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let target = saved(
        &host,
        &second_workspace(&fixture),
        "Actual target",
        "test-model",
    );
    let mimic = saved(
        &host,
        &host.runtime.workspace_root,
        &target.id.to_string(),
        "test-model",
    );
    let padded = format!("\u{2003}{} ", target.id.to_string().to_uppercase());
    host.state.composer.set_text("Preserve this input");
    host.open_sessions();
    host.state.handle_paste(&padded);
    assert_eq!(local(&host), (padded.as_str(), None));
    scope(&mut host).await;
    assert_eq!(menu(&host).query, padded);
    assert_eq!(menu(&host).matches.len(), 1);
    assert_eq!(
        menu(&host).selection().unwrap().target.session,
        Some(target.id)
    );
    assert!(host.state.choose_workspace(false).is_empty());
    frame(&mut host, 116, 27);
    scope(&mut host).await;
    assert_eq!(local(&host), (padded.as_str(), None));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_ne!(host.session_id, mimic.id);
    host.runtime
        .repository
        .set_session_archived(target.id, true)
        .unwrap();
    scope(&mut host).await;
    assert_eq!(menu(&host).query, padded);
    assert!(menu(&host).selection().is_none());
    assert!(frame(&mut host, 116, 27).contains("No matching chats"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, source);
    assert_eq!(host.state.composer.text(), "Preserve this input");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_scope_exact_uuid_ignores_misleading_title_and_preserves_an_empty_filter_result() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let foreign = saved(
        &host,
        &second_workspace(&fixture),
        "Remote only",
        "test-model",
    );
    let id = foreign.id.to_string();
    let spoof = saved(&host, &host.runtime.workspace_root, &id, "test-model");
    host.open_sessions();
    host.state.handle_paste(&id);
    assert_eq!(local(&host), (id.as_str(), None));
    scope(&mut host).await;
    assert_eq!(menu(&host).query, id);
    assert_eq!(menu(&host).matches.len(), 1);
    assert_eq!(
        menu(&host).selection().unwrap().target.session,
        Some(foreign.id)
    );
    scope(&mut host).await;
    assert_eq!(local(&host), (id.as_str(), None));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_ne!(host.session_id, spoof.id);
    host.runtime
        .repository
        .set_session_archived(foreign.id, true)
        .unwrap();
    scope(&mut host).await;
    assert!(menu(&host).matches.is_empty());
    assert!(frame(&mut host, 105, 18).contains("No matching chats"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_scope_refuses_replayed_keys_and_keeps_review_commands_in_their_own_mode() {
    use crate::tui::sessions::SessionAction;
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = host.session_id;
    let row = saved(
        &host,
        &host.runtime.workspace_root,
        "Second local chat",
        "test-model",
    );
    let repo = host.runtime.repository.clone();
    host.state.composer.set_text("unchanged");
    host.open_sessions();
    host.state.handle_paste(&row.id.to_string());
    for (kind, modifiers) in [
        (KeyEventKind::Repeat, KeyModifiers::CONTROL),
        (
            KeyEventKind::Press,
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ),
        (KeyEventKind::Release, KeyModifiers::CONTROL),
    ] {
        let key = KeyEvent::new_with_kind(KeyCode::Char('a'), modifiers, kind);
        assert!(host.state.handle_key(key, Instant::now()).is_empty());
        assert_eq!(local(&host).1, Some(row.id));
    }
    host_key_plain(&mut host, KeyCode::F(2)).await;
    scope(&mut host).await;
    host.state.handle_paste("renamed");
    assert!(matches!(
        &host.state.overlay,
        Overlay::Sessions {
            action: SessionAction::Rename { .. },
            ..
        }
    ));
    host_key_plain(&mut host, KeyCode::Esc).await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    scope(&mut host).await;
    host.state.handle_paste("y\r");
    assert!(matches!(
        &host.state.overlay,
        Overlay::Sessions {
            action: SessionAction::ConfirmDelete { .. },
            ..
        }
    ));
    assert!(repo.get_session(row.id).unwrap().is_some());
    host_key_plain(&mut host, KeyCode::Esc).await;
    scope(&mut host).await;
    assert!(host.delete_review.is_none());
    assert!(menu(&host).list.is_chats());
    host.state.busy = true;
    scope(&mut host).await;
    assert!(menu(&host).list.is_chats());
    host.state.busy = false;
    scope(&mut host).await;
    assert_eq!(local(&host).1, Some(row.id));
    assert_eq!(host.session_id, original);
    assert_eq!(host.state.composer.text(), "unchanged");
    assert_eq!(repo.get_session(row.id).unwrap(), Some(row));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_rejected_filter_overflow_cannot_act_on_the_matching_prefix() {
    use crate::tui::sessions::MAX_SESSION_FILTER_CHARS;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let owner = host.session_id;
    let prefix = "雪".repeat(MAX_SESSION_FILTER_CHARS);
    let row = saved(&host, &host.runtime.workspace_root, &prefix, "test-model");
    host.state.composer.set_text("unchanged");
    host.open_sessions();
    host_type(&mut host, &prefix).await;
    assert_eq!(local(&host), (prefix.as_str(), Some(row.id)));
    host_type(&mut host, "different").await;
    assert_eq!(local(&host), (prefix.as_str(), None));
    let message = frame(&mut host, 107, 25);
    assert!(
        message.contains("Use one line up to 80 characters"),
        "{message}"
    );
    assert!(message.contains("Ctrl+U"), "{message}");
    assert!(!message.contains("No sessions match"), "{message}");
    assert!(!message.contains("different"));
    for code in [
        KeyCode::Enter,
        KeyCode::Delete,
        KeyCode::F(2),
        KeyCode::F(3),
        KeyCode::Tab,
    ] {
        host_key_plain(&mut host, code).await;
        assert_eq!(local(&host), (prefix.as_str(), None));
    }
    host_key_plain(&mut host, KeyCode::Backspace).await;
    assert_eq!(local(&host).1, Some(row.id));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, owner);
    assert_eq!(host.state.composer.text(), "unchanged");
    frame(&mut host, 107, 25);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, row.id);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_rejected_filter_survives_metadata_refresh_scope_and_pin_updates() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let owner = host.session_id;
    let row = saved(
        &host,
        &host.runtime.workspace_root,
        "Pinned chat",
        "test-model",
    );
    host.open_sessions();
    host_type(&mut host, "Pinn").await;
    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    assert_eq!(host.state.pin_slots(), [row.id]);
    let repo = host.runtime.repository.clone();
    let before = repo.list_sessions().unwrap();
    for invalid in ["\nrejected", "\u{1b}", "\u{200b}"] {
        host.state.handle_paste(invalid);
        assert_eq!(local(&host), ("Pinn", None));
        host.state.handle_paste("");
        host.handle_agent_event(AgentEvent::SessionUpdated {
            session_id: owner,
            title: Some("Pinned owner".to_owned()),
            updated_at: opencode_core::now_millis(),
        });
        assert_eq!(local(&host), ("Pinn", None));
        host.refresh_sessions();
        host.load_session_pins(true);
        assert!(host.state.session_overlay_indices().is_empty());
        assert!(!host.state.can_change_session_scope());
        for (code, mods) in [
            (KeyCode::F(5), KeyModifiers::NONE),
            (KeyCode::Char('r'), KeyModifiers::CONTROL),
            (KeyCode::Char('a'), KeyModifiers::CONTROL),
            (KeyCode::Char('f'), KeyModifiers::CONTROL),
            (KeyCode::Char('1'), KeyModifiers::ALT),
            (KeyCode::Enter, KeyModifiers::NONE),
        ] {
            host_key(&mut host, code, mods).await;
            assert_eq!(local(&host), ("Pinn", None));
            assert_eq!(host.session_id, owner);
        }
        let message = frame(&mut host, 107, 25);
        assert!(message.contains("Use one line"), "{message}");
        host.state.handle_paste("ed");
        assert_eq!(local(&host), ("Pinned", Some(row.id)));
        assert!(host.state.accept_overlay_selection().is_empty());
        frame(&mut host, 107, 25);
        host_key_plain(&mut host, KeyCode::Backspace).await;
        host_key_plain(&mut host, KeyCode::Backspace).await;
    }
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.open_sessions();
    host.state.handle_paste(&"x".repeat(81));
    assert_eq!(local(&host), ("", None));
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert_eq!(local(&host), ("", Some(row.id)));
    assert!(host.state.accept_overlay_selection().is_empty());
    frame(&mut host, 107, 25);
    assert_eq!(host.state.pin_slots(), [row.id]);
    assert_eq!(repo.list_sessions().unwrap(), before);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_scope_bounds_paste_and_never_shortens_an_overlong_transferred_query() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = host.session_id;
    host.state.composer.set_text("keep this draft");
    for invalid in [
        "one\ntwo".to_owned(),
        "left\u{202e}right".into(),
        "x".repeat(81),
    ] {
        host.open_sessions();
        host.state.handle_paste(&invalid);
        assert_eq!(local(&host), ("", None));
        assert!(frame(&mut host, 104, 23).contains("Use one line"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(local(&host), ("", None));
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    host.open_sessions();
    host.state.handle_paste("kept");
    host.state.handle_paste(" argument");
    assert_eq!(local(&host).0, "kept argument");
    scope(&mut host).await;
    host.state.handle_paste(&"z".repeat(73));
    let full = menu(&host).query.clone();
    assert!(full.len() > 80);
    scope(&mut host).await;
    assert_eq!(menu(&host).query, full);
    assert!(frame(&mut host, 105, 22).contains("Ctrl+A needs a plain filter"));
    assert_eq!(menu(&host).visible_chat, None);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.session_id, original);
    assert_eq!(host.state.composer.text(), "keep this draft");
    assert!(host.state.composer.history().is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_scope_rejects_stale_rows_owners_archives_filters_and_permissions() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = host.session_id;
    let repo = host.runtime.repository.clone();
    for changed in [
        "refresh",
        "selection",
        "owner",
        "archive",
        "rename",
        "permissions",
    ] {
        let row = saved(
            &host,
            &host.runtime.workspace_root,
            &format!("Saved {changed}"),
            "test-model",
        );
        host.state.composer.set_text("my draft");
        host.open_sessions();
        host.state.handle_paste(&row.id.to_string());
        scope(&mut host).await;
        scope(&mut host).await;
        let screen = frame(&mut host, 104, 23);
        assert!(screen.contains(&row.id.to_string()), "{screen}");
        let mut effects = host.state.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            Instant::now(),
        );
        assert_eq!(effects.len(), 1);
        let effect = effects.pop().unwrap();
        match changed {
            "refresh" => host_key_plain(&mut host, KeyCode::F(5)).await,
            "selection" => host_key_plain(&mut host, KeyCode::Backspace).await,
            "owner" => {
                repo.update_session_title(original, "Changed owner")
                    .unwrap();
            }
            "archive" => repo.set_session_archived(row.id, true).unwrap(),
            "rename" => {
                repo.update_session_title(row.id, "Changed row").unwrap();
            }
            "permissions" => fixture.write_global_config("[permissions]\nread='deny'\n"),
            _ => unreachable!(),
        }
        frame(&mut host, 92, 23);
        host.execute_effect(effect).await;
        assert_eq!(host.session_id, original, "{changed}");
        assert_eq!(host.state.composer.text(), "my draft", "{changed}");
        assert!(repo.load_messages(row.id).unwrap().is_empty());
        host.state.close_overlay();
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_literal_scope_ignores_a_title_that_impersonates_a_foreign_chat() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let current = host.session_id;
    host.state.composer.insert_str("original draft");
    let remote = saved(
        &host,
        &second_workspace(&fixture),
        "Foreign chat",
        "test-model",
    );
    let marker = format!("@session:{}", remote.id);
    let impostor = saved(&host, &host.runtime.workspace_root, &marker, "test-model");
    host.open_sessions();
    host.state.handle_paste(&marker);
    assert_eq!(
        local(&host),
        (marker.as_str(), None),
        "title impostor {}",
        impostor.id
    );
    scope(&mut host).await;
    assert_eq!(menu(&host).query, marker);
    assert_eq!(menu(&host).matches.len(), 1);
    assert_eq!(
        menu(&host).selection().unwrap().target.session,
        Some(remote.id)
    );
    scope(&mut host).await;
    assert_eq!(local(&host), (marker.as_str(), None));
    let _ = frame(&mut host, 100, 23);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, current);
    assert_eq!(host.state.composer.text(), "original draft");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
#[tokio::test]
async fn session_literal_invalid_paste_never_reuses_or_constructs_a_reference() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let current = host.session_id;
    host.rename_session(current, "Author".into());
    host.new_session();
    let active = host.session_id;
    let marker = format!("@session:{current}");
    host.state.composer.insert_str("kept");
    for all in [false, true] {
        for bad in [
            marker.replace(':', ":\n"),
            marker.replace(':', ":\u{200b}"),
            "x".repeat(65537),
        ] {
            for armed in [false, true] {
                if all {
                    host.open_sessions();
                    scope(&mut host).await;
                } else {
                    host.state.browse_tabs(String::new(), None, false);
                }
                if armed {
                    host.state.handle_paste(&marker);
                    let screen = frame(&mut host, 102, 24);
                    assert!(screen.contains(&current.to_string()), "{screen}");
                }
                host.state.handle_paste(&bad);
                let _ = frame(&mut host, 102, 24);
                let previous = if armed { marker.as_str() } else { "" };
                if all {
                    assert_eq!(menu(&host).query, previous);
                    assert!(
                        menu(&host).selection().is_none() && menu(&host).visible_chat.is_none()
                    );
                } else {
                    assert!(
                        matches!(&host.state.overlay,Overlay::Tabs{query,matches,painted:None,..} if query==previous && matches.is_empty())
                    );
                }
                host_key_plain(&mut host, KeyCode::Enter).await;
                assert_eq!(host.session_id, active);
                host_key_plain(&mut host, KeyCode::Esc).await;
                assert_eq!(host.state.composer.text(), "kept");
            }
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_literal_stale_records_and_explicit_denials_cannot_open_a_saved_chat() {
    let provider = MockAnthropic::start().await;
    for change in [
        "geometry",
        "rename",
        "archive",
        "owner",
        "policy",
        "changed_policy",
        "selection",
        "refresh",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        if change == "policy" {
            fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
        }
        let mut host = test_host(&fixture).await;
        let current = host.session_id;
        host.state.composer.insert_str("original");
        let target = saved(
            &host,
            &host.runtime.workspace_root,
            "Review me",
            "test-model",
        );
        let marker = format!("@session:{}", target.id);
        host.open_sessions();
        host.state.handle_paste(&marker);
        assert!(frame(&mut host, 102, 24).contains(&target.id.to_string()));
        let mut effects = host.state.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            Instant::now(),
        );
        assert_eq!(effects.len(), 1);
        let repo = host.runtime.repository.clone();
        match change {
            "geometry" => host
                .state
                .check_lookup_screen(ratatui::layout::Size::new(32, 16)),
            "rename" => {
                repo.update_session_title(target.id, "Changed").unwrap();
            }
            "owner" => {
                repo.update_session_title(current, "Changed owner").unwrap();
            }
            "archive" => repo.set_session_archived(target.id, true).unwrap(),
            "selection" => host_key_plain(&mut host, KeyCode::Backspace).await,
            "refresh" => host_key_plain(&mut host, KeyCode::F(5)).await,
            "changed_policy" => fixture.write_global_config("[permissions]\nread='deny'\n"),
            "policy" => {}
            _ => unreachable!(),
        }
        let _ = frame(&mut host, 102, 24);
        host.execute_effect(effects.remove(0)).await;
        assert_eq!(host.session_id, current, "{change}");
        assert_eq!(host.state.composer.text(), "original", "{change}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
#[tokio::test]
async fn session_literal_project_lookup_only_opens_after_a_fresh_authorized_choice() {
    let provider = MockAnthropic::start().await;
    for case in [
        "ready", "geometry", "resize", "rename", "retype", "archive", "denied",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        if case == "denied" {
            fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
        }
        let mut host = test_host(&fixture).await;
        let original = host.session_id;
        let dir = second_workspace(&fixture);
        let target = saved(&host, &dir, "Other project", "test-model");
        let marker = format!("@session:{}", target.id);
        let _ = saved(&host, &host.runtime.workspace_root, &marker, "test-model");
        host.state.composer.insert_str("keep this");
        host.open_sessions();
        host.state.handle_paste(&marker);
        scope(&mut host).await;
        assert!(host.state.choose_workspace(false).is_empty());
        assert!(frame(&mut host, 112, 31).contains(&target.id.to_string()));
        let mut effects = host.state.choose_workspace(false);
        assert_eq!(effects.len(), 1, "{case}");
        let repo = host.runtime.repository.clone();
        match case {
            "geometry" => host
                .state
                .check_lookup_screen(ratatui::layout::Size::new(30, 12)),
            "resize" => {
                host.handle_terminal_event(Event::Resize(100, 32)).await;
            }
            "rename" => {
                repo.update_session_title(target.id, "Changed").unwrap();
            }
            "archive" => repo.set_session_archived(target.id, true).unwrap(),
            "retype" => {
                host_key_plain(&mut host, KeyCode::Backspace).await;
                host.state.handle_paste(&marker[marker.len() - 1..]);
            }
            "ready" | "denied" => {}
            _ => unreachable!(),
        }
        let _ = frame(&mut host, 112, 31);
        host.execute_effect(effects.remove(0)).await;
        if case == "ready" {
            assert_eq!(host.session_id, target.id);
            assert_eq!(
                normalize_path(&host.runtime.workspace_root),
                normalize_path(&dir)
            );
        } else {
            assert_eq!(host.session_id, original, "{case}");
            assert_eq!(host.state.composer.text(), "keep this", "{case}");
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn local_session_list_opens_on_the_first_result_even_from_an_older_chat() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let current = host.session_id;
    let repo = host.runtime.repository.clone();
    let older = repo.get_session(current).unwrap().unwrap();
    // Establish order independently of the UUID tie-break on fast hosts.
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while opencode_core::now_millis() <= older.updated_at {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let latest = saved_session(&host, "Newest active chat", None);
    assert!(latest.updated_at > older.updated_at);
    host_key(&mut host, KeyCode::Char('l'), KeyModifiers::CONTROL).await;
    let shown = frame(&mut host, 110, 26);
    assert!(shown.contains("Newest active chat"), "{shown}");
    assert_eq!(local(&host), ("", Some(latest.id)));
    assert_eq!(host.session_id, current);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, latest.id);
    assert!(repo.get_session(current).unwrap().is_some());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn picker_submit_checks_painted_workspace_and_local_session_before_switching() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        let original = host.session_id;
        host.state.keymap = serde_json::from_str(r#"{"dialog.select.submit":"f7"}"#).unwrap();
        host.state.composer.set_text("keep me");
        let first = saved(
            &host,
            &host.runtime.workspace_root,
            "First choice",
            "test-model",
        );
        let second = saved(
            &host,
            &host.runtime.workspace_root,
            "Second choice",
            "test-model",
        );
        let key = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        host.open_sessions();
        host_type(&mut host, "First choice").await;
        assert_eq!(host.state.selected_session_record(), Some(&first));
        host.handle_terminal_event(key(KeyCode::F(7))).await;
        assert_eq!(host.session_id, original);
        let visible = frame(&mut host, 110, 26);
        assert!(
            visible.contains("First choice") && visible.contains("F7"),
            "{visible}"
        );
        host.handle_terminal_event(key(KeyCode::Enter)).await;
        assert_eq!(host.session_id, original);
        assert!(matches!(host.state.overlay, Overlay::Sessions { .. }));
        frame(&mut host, 110, 26);
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        host_type(&mut host, "Second choice").await;
        assert_eq!(host.state.selected_session_record(), Some(&second));
        host.handle_terminal_event(key(KeyCode::F(7))).await;
        assert_eq!(host.session_id, original);
        assert_eq!(host.state.composer.text(), "keep me");
        frame(&mut host, 110, 26);
        host.handle_terminal_event(key(KeyCode::F(7))).await;
        assert_eq!(host.session_id, second.id);
        frame(&mut host, 110, 26);
        open(&mut host, &first.id.to_string()).await;
        host.handle_terminal_event(key(KeyCode::F(7))).await;
        assert_eq!(host.session_id, second.id);
        frame(&mut host, 110, 26);
        assert_eq!(menu(&host).visible_chat, Some(first.id));
        host.handle_terminal_event(key(KeyCode::F(7))).await;
        assert_eq!(host.session_id, first.id);
        assert!(host.active_job.is_none());
    }
}
