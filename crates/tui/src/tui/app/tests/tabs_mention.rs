use super::*;
use crossterm::event::KeyEventKind;

async fn select(host: &mut Host) {
    workspace_shortcut(host, 't').await;
    host_type(host, "Referent").await;
    assert!(
        matches!(&host.state.overlay,Overlay::Tabs{closed:false,matches,..} if matches.len()==1)
    );
}

async fn press(host: &mut Host) {
    assert!(
        host.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)))
            .await
    );
}

fn frame(host: &mut Host) -> String {
    fork_picker::draw(host, 106, 28)
}

fn prepare(host: &mut Host) -> Uuid {
    let id = host.session_id;
    host.rename_session(id, "Referent chat".into());
    host.runtime
        .repository
        .append_message(&Message::text(
            id,
            Role::Assistant,
            "NOT_INSERTED",
            opencode_core::now_millis(),
        ))
        .unwrap();
    host.new_session();
    assert_ne!(host.session_id, id);
    id
}

#[tokio::test]
async fn tab_mentions_insert_only_the_selected_uuid_at_the_cursor_and_never_submit_or_switch() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let target = prepare(&mut host);
        if mini {
            host.state.mini_replay = Some(15);
        }
        let session = host.session_id;
        let repo = host.runtime.repository.clone();
        let before = repo.load_messages(target).unwrap();
        let token = format!("@session:{target}");
        let original = "確認 👩‍💻café";
        host.state.composer.insert_str(original);
        for _ in 0..4 {
            host.state.composer.move_left();
        }
        let cursor = host.state.composer.cursor();
        select(&mut host).await;
        let screen = frame(&mut host);
        assert!(
            screen.contains("Tab inserts @session:ID") && screen.contains("Referent chat"),
            "{screen}"
        );
        assert!(!screen.contains("NOT_INSERTED"));
        press(&mut host).await;
        let expected = format!("確認 👩‍💻 {token} café");
        assert_eq!(host.state.composer.text(), expected);
        assert_eq!(host.state.composer.cursor(), expected.chars().count() - 4);
        assert!(host.state.overlay.is_none());
        assert!(host.state.clipboard_barrier && host.awaiting_confirmation_frame());
        let mode = host.state.mode;
        assert!(host
            .state
            .handle_key(
                KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
                Instant::now()
            )
            .is_empty());
        assert_eq!(host.state.mode, mode);
        assert!(host
            .state
            .handle_key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                Instant::now()
            )
            .is_empty());
        assert_eq!(host.state.composer.text(), expected);
        assert!(!host.state.busy && host.active_job.is_none());
        assert_eq!(host.session_id, session);
        let shown = frame(&mut host);
        assert!(
            shown.contains(&token) && !shown.contains("NOT_INSERTED"),
            "{shown}"
        );
        assert!(!host.state.clipboard_barrier);
        host.state.composer.undo_edit(false);
        assert_eq!(host.state.composer.text(), original);
        assert_eq!(host.state.composer.cursor(), cursor);
        host.state.composer.undo_edit(true);
        assert_eq!(host.state.composer.text(), expected);
        assert_eq!(repo.load_messages(target).unwrap(), before);
        assert!(repo.load_messages(session).unwrap().is_empty());
        assert!(host.state.composer.history().is_empty());
        assert!(!host.state.has_files());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_mentions_require_a_fresh_visible_primary_row_and_current_owner() {
    let provider = MockAnthropic::start().await;
    for case in [
        "unpainted",
        "tiny",
        "resize",
        "size_changed",
        "rename",
        "move",
        "archive",
        "archive_current",
        "changed_epoch",
        "model",
        "owner",
        "query",
        "title",
        "draft",
        "cursor",
        "repeat",
        "pastetab",
        "focus",
        "closed",
        "worker",
        "policy",
        "changed_policy",
        "bad_policy",
        "busy",
        "permission",
        "job",
        "selected",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        if case == "policy" {
            fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
        }
        let mut host = test_host(&fixture).await;
        let target = prepare(&mut host);
        let session = host.session_id;
        let repo = host.runtime.repository.clone();
        host.state.composer.insert_str("original words");
        select(&mut host).await;
        if case != "unpainted" {
            assert!(
                frame(&mut host).contains("Tab inserts @session:ID"),
                "{case}"
            );
        }
        match case {
            "tiny" => {
                let _ = fork_picker::draw(&mut host, 30, 6);
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(104, 30)).await;
            }
            "size_changed" => {
                let _ = fork_picker::draw(&mut host, 19, 27);
            }
            "rename" => {
                repo.update_session_title(target, "Another chat").unwrap();
            }
            "move" => {
                repo.move_session_to_workspace(target, "different-workspace")
                    .unwrap();
            }
            "archive" => {
                repo.set_session_archived(target, true).unwrap();
            }
            "archive_current" => {
                repo.set_session_archived(session, true).unwrap();
            }
            "changed_epoch" => host.state.transcript_epoch += 1,
            "model" => host.state.active_agent = Some("another".into()),
            "owner" => host.state.workspace_root.push("changed"),
            "query" => host.state.edit_tab_query(Some(" ")),
            "title" => {
                host.state
                    .tabs
                    .open
                    .iter_mut()
                    .find(|tab| tab.id == target)
                    .unwrap()
                    .title = "another".into()
            }
            "draft" => host.state.composer.set_text("original wordx"),
            "cursor" => host.state.composer.move_left(),
            "pastetab" => {
                assert!(host.handle_terminal_event(Event::Paste("\t".into())).await);
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "closed" => {
                if let Overlay::Tabs { closed, .. } = &mut host.state.overlay {
                    *closed = true;
                }
            }
            "worker" => host.state.worker_parent = Some(target),
            "busy" => host.state.busy = true,
            "changed_policy" => fixture.write_global_config(&format!(
                "[permissions.read]\n'history://{target}'='deny'\n"
            )),
            "bad_policy" => fixture.write_global_config("[permissions.\n"),
            "permission" => host
                .state
                .present_permission(opencode_core::PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: session,
                    action: opencode_core::PermissionAction::Read,
                    target: "PRIVATE".into(),
                    description: None,
                }),
            "job" => host.active_job = Some(19),
            "selected" => host.state.move_overlay_selection(1),
            _ => {}
        }
        let draft = host.state.composer.text();
        let cursor = host.state.composer.cursor();
        if case == "repeat" {
            host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::Tab,
                KeyModifiers::NONE,
                KeyEventKind::Repeat,
            )))
            .await;
        } else {
            press(&mut host).await;
        }
        assert_eq!(host.state.composer.text(), draft, "{case}");
        assert_eq!(host.state.composer.cursor(), cursor, "{case}");
        assert_eq!(host.session_id, session, "{case}");
        assert_eq!(host.active_job, (case == "job").then_some(19), "{case}");
        assert!(repo.load_messages(session).unwrap().is_empty(), "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_mentions_reject_commands_selection_and_external_drafts_without_changing_them() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let target = prepare(&mut host);
    for case in [
        "shell",
        "slash",
        "external",
        "selection",
        "recalled",
        "paste",
        "three_lines",
        "pasted_shell",
        "pasted_slash",
        "clipboard",
        "secret",
        "protected",
        "marked_path",
        "marked_middle",
    ] {
        host.state.composer.clear();
        match case {
            "shell" => host.state.composer.set_text("  !echo "),
            "slash" => host.state.composer.set_text("/copy "),
            "external" => host.state.composer.set_external_prompt("external"),
            "selection" => {
                host.state.composer.insert_str("selected");
                host_key(&mut host, KeyCode::Left, KeyModifiers::SHIFT).await;
                assert!(host.state.composer.selection().is_some());
            }
            "recalled" => {
                host.state.composer.record_prompt("saved");
                assert!(host.state.composer.history_prev());
            }
            "paste" => host.state.handle_paste(&"é".repeat(151)),
            "three_lines" => host.state.handle_paste("a\nb\nc"),
            "pasted_shell" => host.state.handle_paste("  !echo "),
            "pasted_slash" => host.state.handle_paste("/copy "),
            "clipboard" => {
                host.state.handle_paste("native");
                host.state.composer.mark_clipboard_command();
            }
            "secret" => {
                host.state.composer.set_text("rejected");
                host.state.composer.rejected_setup = true;
            }
            "protected" => {
                host.state.composer.start_shell_edit();
                host.state.composer.insert_str("private");
            }
            "marked_path" => {
                host.state.composer.insert_str("@src/path with spaces.rs ");
                host.state
                    .composer
                    .note_file(0, "src/path with spaces.rs", false);
                host.state.composer.move_left();
                host.state.composer.move_left();
            }
            "marked_middle" => {
                host.state.composer.insert_str("see @src/main.rs");
                host.state.composer.move_left();
            }
            _ => unreachable!(),
        }
        let draft = host.state.composer.text();
        let cursor = host.state.composer.cursor();
        let selection = host.state.composer.selection();
        if case == "secret" {
            assert!(!host.state.leader_available());
            // Even a stale picker left on screen must not authorize editing.
            host.state
                .browse_tabs("Referent".into(), Some(target), false);
            assert!(
                matches!(&host.state.overlay,Overlay::Tabs{closed:false,matches,..} if matches.len()==1)
            );
        } else {
            select(&mut host).await;
        }
        assert!(
            !frame(&mut host).contains("Tab inserts @session:ID"),
            "{case}"
        );
        press(&mut host).await;
        assert_eq!(host.state.composer.text(), draft, "{case}");
        assert_eq!(host.state.composer.cursor(), cursor, "{case}");
        assert_eq!(host.state.composer.selection(), selection, "{case}");
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    host.state.composer.clear();
    host.state.composer.insert_str("ab c");
    host.state.composer.move_left();
    host.state.composer.move_left();
    select(&mut host).await;
    let screen = fork_picker::draw(&mut host, 38, 10);
    assert!(screen.contains("Tab inserts @session:ID"), "{screen}");
    press(&mut host).await;
    assert_eq!(
        host.state.composer.text(),
        format!("ab @session:{target} c")
    );
    assert_eq!(
        host.state.composer.cursor(),
        host.state.composer.chars().len() - 1
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_mentions_allow_unmarked_pastes_and_undo_exactly_one_insertion() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let target = prepare(&mut host);
    for plain in [
        "a fresh paste".to_string(),
        "a\nb".to_string(),
        "é".repeat(150),
        format!("see @session:{target}"),
    ] {
        host.state.composer.clear();
        host.state.handle_paste(&plain);
        let cursor = host.state.composer.cursor();
        select(&mut host).await;
        assert!(frame(&mut host).contains("Tab inserts @session:ID"));
        press(&mut host).await;
        assert_eq!(
            host.state.composer.text(),
            format!("{plain} @session:{target} ")
        );
        assert!(frame(&mut host).contains("@session:"));
        host.state.composer.undo_edit(false);
        assert_eq!(host.state.composer.text(), plain);
        assert_eq!(host.state.composer.cursor(), cursor);
        host.state.composer.undo_edit(false);
        assert!(host.state.composer.text().is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_mentions_never_trigger_file_completion_when_moving_through_the_token() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let target = prepare(&mut host);
    host.state.composer.insert_str("see");
    select(&mut host).await;
    assert!(frame(&mut host).contains("Tab inserts @session:ID"));
    press(&mut host).await;
    let token = format!("@session:{target}");
    let text = format!("see {token} ");
    assert_eq!(host.state.composer.text(), text);
    let _ = frame(&mut host);
    for _ in 0..=token.len() {
        host_key_plain(&mut host, KeyCode::Left).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), text);
    }
    for suffix in [".", ",", ")", "🍣"] {
        host.state.composer.set_text(&format!("{token}{suffix}"));
        host.state.refresh_completion_overlay();
        assert!(host.state.overlay.is_none());
    }
    for path in [
        format!("{token}/dir"),
        format!("{token}-next"),
        format!("{token}a"),
        "@session:README.md".into(),
        "@src/main.rs".into(),
    ] {
        host.state.composer.set_text(&path);
        host.state.refresh_completion_overlay();
        assert!(matches!(host.state.overlay, Overlay::Files { .. }));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn literal_tab_rows(closed: bool) {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let target = prepare(&mut host);
    let marker = format!("@session:{target}");
    let impostor = host.session_id;
    host.rename_session(impostor, marker.clone());
    host.new_session();
    let current = host.session_id;
    host.state.composer.insert_str("kept draft");
    if closed {
        host.tab_action(current, TabAction::Close(target)).await;
        host.tab_action(current, TabAction::Close(impostor)).await;
    }
    host.state.browse_tabs(String::new(), None, closed);
    host.state.handle_paste(&marker);
    let Overlay::Tabs { matches, .. } = &host.state.overlay else {
        panic!("tabs unavailable")
    };
    assert_eq!(matches.as_slice(), [target], "title impostor {impostor}");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, current);
    assert!(frame(&mut host).contains("Referent chat"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, target);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_literal_open_tabs_ignore_a_title_impostor() {
    literal_tab_rows(false).await;
}

#[tokio::test]
async fn session_literal_closed_tabs_ignore_a_title_impostor() {
    literal_tab_rows(true).await;
}
#[tokio::test]
async fn session_literal_tab_activation_requires_current_size_metadata_access_and_lookup() {
    let provider = MockAnthropic::start().await;
    for case in [
        "narrow", "geometry", "resize", "focus", "policy", "rename", "archive", "owner", "refresh",
        "repeat", "retype",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        if case == "policy" {
            fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
        }
        let mut host = test_host(&fixture).await;
        let target = prepare(&mut host);
        let active = host.session_id;
        let marker = format!("@session:{target}");
        host.state.composer.insert_str("initial draft");
        host.state.browse_tabs(String::new(), None, false);
        host.state.handle_paste(&marker);
        assert!(frame(&mut host).contains(&marker));
        let repo = host.runtime.repository.clone();
        if case == "narrow" {
            assert!(fork_picker::draw(&mut host, 51, 24).contains("Widen for chat ID"));
        }
        let mut key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        if case == "repeat" {
            key.kind = KeyEventKind::Repeat;
        }
        let effects = host.state.handle_key(key, Instant::now());
        if matches!(case, "repeat" | "narrow") {
            assert!(effects.is_empty());
        } else {
            assert_eq!(effects.len(), 1);
            match case {
                "geometry" => host
                    .state
                    .check_lookup_screen(ratatui::layout::Size::new(51, 24)),
                "resize" => {
                    host.handle_terminal_event(Event::Resize(92, 28)).await;
                }
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                }
                "rename" => {
                    repo.update_session_title(target, "renamed").unwrap();
                }
                "archive" => repo.set_session_archived(target, true).unwrap(),
                "owner" => host.state.workspace_root.push("replaced"),
                "refresh" => host_key_plain(&mut host, KeyCode::F(5)).await,
                "retype" => {
                    host.state.edit_tab_query(None);
                    host.state.edit_tab_query(Some(&marker[marker.len() - 1..]));
                }
                "policy" => {}
                _ => unreachable!(),
            }
            let _ = frame(&mut host);
            for effect in effects {
                host.execute_effect(effect).await;
            }
        }
        assert_eq!(host.session_id, active, "{case}");
        assert_eq!(host.state.composer.text(), "initial draft", "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
#[tokio::test]
async fn session_literal_tab_command_rejects_control_filtered_ids_and_accepts_an_exact_filter() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let target = prepare(&mut host);
    let current = host.session_id;
    let invalid = format!("@session:\n{target}");
    host.state.composer.set_text(&format!("/tabs {invalid}"));
    assert!(host.state.tab_command(&invalid).is_empty());
    assert_eq!(host.state.composer.text(), format!("/tabs {invalid}"));
    let valid = format!("@session:{target}");
    host.state.composer.set_text(&format!("/tabs {valid}"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(frame(&mut host).contains(&valid));
    assert_eq!(host.session_id, current);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
