use super::*;
use crate::tui::state::TabAction;
#[path = "tabs_mention.rs"]
mod mentions;

fn pick_inactive(host: &mut Host, mini: bool) -> Uuid {
    let id = host.session_id;
    host.rename_session(id, "Selected tab".into());
    host.new_session();
    host.restore_open_tabs();
    if mini {
        host.state.mini_replay = Some(10);
    }
    host.state.composer.set_text("UNSENT");
    host.state.composer.move_left();
    host.state.browse_tabs("Selected".into(), Some(id), false);
    id
}

fn tab_screen(host: &mut Host) -> String {
    fork_picker::draw(host, 106, 28)
}

async fn picker_key(host: &mut Host, code: KeyCode, modifiers: KeyModifiers) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, modifiers)))
        .await;
}

async fn copy_picked(host: &mut Host, key: KeyEvent) -> Option<String> {
    let mut text = None;
    host.tab_picker_key(key, false, async |value| {
        assert!(text.replace(value.to_owned()).is_none());
        Ok("Copied.")
    })
    .await;
    text
}

#[tokio::test]
async fn tab_filter_grapheme_repair_clears_stale_pointer_and_copy_frames() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = true;
        let target = pick_inactive(&mut host, mini);
        let original = host.session_id;
        for closed in [false, true] {
            host.state
                .browse_tabs("Selected".into(), Some(target), closed);
            tab_screen(&mut host);
            host.state.handle_paste("👩‍💻e\u{301}");
            for expected in ["Selected👩‍💻", "Selected"] {
                picker_key(&mut host, KeyCode::Backspace, KeyModifiers::NONE).await;
                assert!(
                    matches!(&host.state.overlay,Overlay::Tabs{query,painted:None,..} if query==expected)
                );
                assert!(host.state.tabs.picker.is_none() && host.state.tabs.action_frame.is_none());
            }
            host.state.handle_paste("\u{200b}hidden");
            assert!(
                matches!(&host.state.overlay,Overlay::Tabs{filter_rejected:true,matches,..} if matches.is_empty())
            );
            assert!(!tab_screen(&mut host).contains("hidden"));
            picker_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
            assert_eq!(host.session_id, original);
            assert_eq!(host.state.composer.text(), "UNSENT");
        }
    }
}

#[tokio::test]
async fn cancelling_an_older_image_read_cannot_also_authorize_a_picker_action() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let target = pick_inactive(&mut host, false);
    host.state.close_overlay();
    host.start_clipboard(host.session_id, false, |_| std::future::pending());
    assert!(host.active_clipboard.is_some());
    host.state
        .browse_tabs("Selected".into(), Some(target), false);
    assert!(tab_screen(&mut host).contains("copy ID"));
    picker_key(&mut host, KeyCode::F(2), KeyModifiers::NONE).await;
    assert!(host.active_clipboard.is_none());
    assert!(host.state.tabs.rename.is_none());
    assert!(host.awaiting_confirmation_frame());
    assert_eq!(host.state.composer.text(), "UNSENT");
    tab_screen(&mut host);
    picker_key(&mut host, KeyCode::F(2), KeyModifiers::NONE).await;
    assert!(host.state.tabs.rename.is_some());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn picker_copies_only_the_painted_tab_id_without_switching_or_consuming_input() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let target = pick_inactive(&mut host, mini);
        let here = host.session_id;
        let before = host.runtime.repository.list_sessions().unwrap();
        let cursor = host.state.composer.cursor();
        let copy = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
        assert!(host.awaiting_confirmation_frame());
        assert_eq!(copy_picked(&mut host, copy).await, None);
        let screen = tab_screen(&mut host);
        assert!(
            screen.contains("Selected tab") && screen.contains("copy ID"),
            "{screen}"
        );
        assert!(!screen.contains(&target.to_string()));
        assert_eq!(copy_picked(&mut host, copy).await, Some(target.to_string()));
        assert_eq!(copy_picked(&mut host, copy).await, None);
        assert_eq!(host.session_id, here);
        assert_eq!(host.state.composer.text(), "UNSENT");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert!(host.state.overlay.is_none() && host.state.clipboard_barrier);
        assert_eq!(host.runtime.repository.list_sessions().unwrap(), before);
        assert!(!tab_screen(&mut host).contains(&target.to_string()));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn rename_edits_the_inactive_row_only_after_a_fresh_visible_enter() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let target = pick_inactive(&mut host, mini);
        let here = host.session_id;
        let repo = host.runtime.repository.clone();
        let active = repo.get_session(here).unwrap().unwrap();
        let before = repo.get_session(target).unwrap().unwrap();
        let cursor = host.state.composer.cursor();
        picker_key(&mut host, KeyCode::F(2), KeyModifiers::NONE).await;
        assert!(host.state.tabs.rename.is_none());
        let screen = tab_screen(&mut host);
        assert!(
            screen.contains("F2") && screen.contains("rename"),
            "{screen}"
        );
        picker_key(&mut host, KeyCode::F(2), KeyModifiers::NONE).await;
        assert!(host.state.tabs.rename.is_some() && host.awaiting_confirmation_frame());
        assert!(tab_screen(&mut host).contains("Rename › Selected tab"));
        picker_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        tab_screen(&mut host);
        picker_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(tab_screen(&mut host).contains("Session title cannot be empty"));
        for ch in " Revised name  ".chars() {
            picker_key(&mut host, KeyCode::Char(ch), KeyModifiers::NONE).await;
        }
        picker_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert_eq!(repo.get_session(target).unwrap().unwrap(), before);
        assert!(tab_screen(&mut host).contains("Revised name"));
        picker_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert_eq!(
            repo.get_session(target).unwrap().unwrap().title,
            "Revised name"
        );
        assert_eq!(host.state.tabs.find(target).unwrap().title, "Revised name");
        assert_eq!(repo.get_session(here).unwrap().unwrap(), active);
        assert_eq!(host.session_id, here);
        assert_eq!(host.state.composer.text(), "UNSENT");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert!(host.state.overlay.is_none() && host.state.clipboard_barrier);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn current_tab_actions_keep_the_live_title_and_support_ordinary_technical_names() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.restore_open_tabs();
    let id = host.session_id;
    host.rename_session(id, "Review token handling".into());
    host.state.composer.set_text("active chat draft");
    host.state.browse_tabs(String::new(), Some(id), false);
    assert!(tab_screen(&mut host).contains("Review token handling"));
    picker_key(&mut host, KeyCode::F(2), KeyModifiers::NONE).await;
    assert!(host.state.tabs.rename.is_some());
    picker_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    host_type(&mut host, "更新 cookie handling").await;
    tab_screen(&mut host);
    picker_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
    assert_eq!(host.state.session_title, "更新 cookie handling");
    assert_eq!(
        host.runtime
            .repository
            .get_session(id)
            .unwrap()
            .unwrap()
            .title,
        host.state.session_title
    );
    tab_screen(&mut host);
    host.state.browse_tabs(String::new(), Some(id), false);
    tab_screen(&mut host);
    let key = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    assert_eq!(copy_picked(&mut host, key).await, Some(id.to_string()));
    assert_eq!(host.session_id, id);
    assert_eq!(host.state.composer.text(), "active chat draft");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stale_clipped_or_unreviewed_picker_rows_never_copy_or_rename() {
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    for rename in [false, true] {
        for reason in [
            "focus",
            "resize",
            "tiny",
            "ownership",
            "permissions",
            "profile",
            "worker",
            "closed",
            "model",
            "agent",
            "order",
            "filter",
            "selection",
            "epoch",
            "archive",
            "archive-active",
            "move",
            "title",
            "busy",
            "repeat",
            "modified",
            "secret",
            "paste",
            "modal",
            "another-workspace",
        ] {
            let f = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&f).await;
            let id = pick_inactive(&mut host, false);
            let current = host.session_id;
            let repo = host.runtime.repository.clone();
            tab_screen(&mut host);
            if rename {
                picker_key(&mut host, KeyCode::F(2), KeyModifiers::NONE).await;
                picker_key(&mut host, KeyCode::Char('x'), KeyModifiers::NONE).await;
                assert!(tab_screen(&mut host).contains("Selected tabx"));
            }
            let mut key = if rename {
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
            } else {
                KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)
            };
            match reason {
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                }
                "resize" => {
                    host.handle_terminal_event(Event::Resize(94, 22)).await;
                }
                "tiny" => {
                    fork_picker::draw(&mut host, 34, 7);
                }
                "ownership" => host.state.session_id = Some(Uuid::new_v4()),
                "permissions" => {
                    f.write_global_config("[permissions.read]\n'history://search'='deny'\n")
                }
                "profile" => host.runtime.loaded.paths.data_dir = f.workspace.clone(),
                "worker" => host.state.tabs.open[0].parent = Some(current),
                "model" => host.state.model_id = "other".into(),
                "agent" => host.state.active_agent = Some("other".into()),
                "order" => host.state.tabs.open.swap(0, 1),
                "filter" => {
                    if let Overlay::Tabs { query, .. } = &mut host.state.overlay {
                        query.clear();
                    }
                }
                "closed" => {
                    if let Overlay::Tabs { closed, .. } = &mut host.state.overlay {
                        *closed = true;
                    }
                }
                "selection" => {
                    if let Overlay::Tabs { matches, .. } = &mut host.state.overlay {
                        matches[0] = current;
                    }
                }
                "epoch" => host.state.transcript_epoch += 1,
                "archive" => repo.set_session_archived(id, true).unwrap(),
                "archive-active" => repo.set_session_archived(current, true).unwrap(),
                "move" => {
                    repo.move_session_to_workspace(id, "elsewhere").unwrap();
                }
                "title" => {
                    repo.update_session_title(id, "Another window").unwrap();
                }
                "busy" => host.state.busy = true,
                "repeat" => key.kind = KeyEventKind::Repeat,
                "modified" => key.modifiers |= KeyModifiers::ALT,
                "secret" => host.state.tabs.redact_titles(|_| false),
                "paste" => {
                    host.handle_terminal_event(Event::Paste("do not apply".into()))
                        .await;
                }
                "modal" => host.state.open_help(),
                "another-workspace" => host.state.workspace_root.push("elsewhere"),
                _ => unreachable!(),
            }
            let before = repo.list_sessions().unwrap();
            assert!(copy_picked(&mut host, key).await.is_none(), "{reason}");
            assert_eq!(repo.list_sessions().unwrap(), before, "{reason} {rename}");
            assert_eq!(host.session_id, current, "{reason}");
            assert_eq!(host.state.composer.text(), "UNSENT", "{reason}");
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_rename_cancel_unchanged_and_protected_values_never_commit() {
    let provider = MockAnthropic::start().await;
    for reason in [
        "escape",
        "same",
        "empty",
        "sensitive",
        "too-long",
        "paste",
        "invalid-key",
        "clipboard-error",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let id = pick_inactive(&mut host, false);
        let repo = host.runtime.repository.clone();
        let before = repo.list_sessions().unwrap();
        tab_screen(&mut host);
        if reason == "clipboard-error" {
            let mut count = 0;
            host.tab_picker_key(
                KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
                false,
                async |text| {
                    assert_eq!(text, id.to_string());
                    count += 1;
                    Err(std::io::Error::other("private failure"))
                },
            )
            .await;
            assert_eq!(count, 1);
            let screen = tab_screen(&mut host);
            assert!(
                screen.contains("Clipboard unavailable") && !screen.contains("private failure")
            );
        } else {
            picker_key(&mut host, KeyCode::F(2), KeyModifiers::NONE).await;
            host.state
                .handle_mouse(crossterm::event::MouseEventKind::ScrollUp);
            match reason {
                "escape" => picker_key(&mut host, KeyCode::Char('!'), KeyModifiers::NONE).await,
                "empty" => picker_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await,
                "sensitive" => host_type(&mut host, " tui-test-key").await,
                "too-long" => host_type(&mut host, &"x".repeat(121)).await,
                "invalid-key" => {
                    picker_key(&mut host, KeyCode::Char('\u{202e}'), KeyModifiers::NONE).await
                }
                "paste" => {
                    host.handle_terminal_event(Event::Paste("NEW TITLE".into()))
                        .await;
                }
                _ => {}
            }
            let screen = tab_screen(&mut host);
            assert!(
                !screen.contains('\u{202e}')
                    && !screen.contains("NEW TITLE")
                    && !screen.contains("tui-test-key")
            );
            let key = if reason == "escape" {
                KeyCode::Esc
            } else {
                KeyCode::Enter
            };
            picker_key(&mut host, key, KeyModifiers::NONE).await;
            if matches!(reason, "same" | "escape" | "invalid-key") {
                assert!(host.state.tabs.rename.is_none());
                assert!(
                    matches!(&host.state.overlay,Overlay::Tabs{selected,matches,query,..}
                    if matches.get(*selected)==Some(&id) && query=="Selected")
                );
            }
        }
        assert_eq!(repo.list_sessions().unwrap(), before, "{reason}");
        assert_eq!(host.state.composer.text(), "UNSENT", "{reason}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tabs_restore_unsent_text_cursor_file_snapshots_and_per_chat_history() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let repo = host.runtime.repository.clone();
    let first = host.session_id;
    host.rename_session(first, "First".to_owned());
    submit_draft(&mut host, "history alpha").await;
    next_turn(&mut host).await;
    fixture.write_workspace_file("saved.pdf", "%PDF-1.7\noriginal\n%%EOF");
    submit_draft(&mut host, "/attach saved.pdf").await;
    std::fs::remove_file(fixture.workspace.join("saved.pdf")).unwrap();
    host.state.composer.set_text("alpha draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    let second = host.session_id;
    assert_ne!(second, first);
    host.rename_session(second, "Second".to_owned());
    assert!(host.state.composer.is_empty() && host.state.composer.history().is_empty());
    assert!(!host.state.has_files());
    submit_draft(&mut host, "history beta").await;
    next_turn(&mut host).await;
    host.state.composer.set_text("unsent beta");
    assert!(host.state.composer.history_prev());
    let screen = rendered_screen(&host.state);
    assert!(
        screen.contains("First") && screen.contains("Second"),
        "{screen}"
    );
    assert!(!screen.contains("alpha draft"));
    assert!(!format!("{:?}", host.state.tabs).contains("alpha draft"));
    host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, first);
    assert_eq!(host.state.composer.text(), "alpha draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(host.state.composer.history(), ["history alpha"]);
    assert_eq!(host.state.file_labels().next(), Some(("PDF", "saved.pdf")));
    workspace_shortcut(&mut host, 'd').await;
    assert_eq!(host.session_id, second);
    assert_eq!(host.state.composer.text(), "history beta");
    assert_eq!(host.state.composer.history(), ["history beta"]);
    assert!(host.state.composer.history_next());
    assert_eq!(host.state.composer.text(), "unsent beta");
    assert!(!host.state.has_files());
    assert_eq!(repo.list_sessions().unwrap().len(), 2);
    workspace_shortcut(&mut host, 'u').await;
    assert_eq!(host.session_id, first);
    assert_eq!(host.state.tabs.open[0].id, first);
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(host.state.composer.text(), "alpha draft");
    assert!(host.state.has_files());
    workspace_shortcut(&mut host, ']').await;
    assert_eq!(host.session_id, second);
    assert_eq!(host.state.composer.text(), "unsent beta");
    workspace_shortcut(&mut host, '[').await;
    assert_eq!(host.session_id, first);
    for (width, height) in [(1, 1), (12, 7), (30, 12), (70, 16)] {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| render::draw_interactive(frame, &mut host.state))
            .unwrap();
    }
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn tabs_filter_refresh_close_inactive_restore_slot_and_reject_stale_targets() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let repo = host.runtime.repository.clone();
    let first = host.session_id;
    host.rename_session(first, "Alpha subject".into());
    host.new_session();
    let second = host.session_id;
    host.rename_session(second, "Beta subject".into());
    host.new_session();
    let third = host.session_id;
    host.state.composer.set_text("never send me");
    workspace_shortcut(&mut host, 't').await;
    host.state.handle_paste("Beta");
    repo.update_session_title(second, "Beta renamed".to_owned())
        .unwrap();
    host_key_plain(&mut host, KeyCode::F(5)).await;
    let screen = rendered_screen(&host.state);
    assert!(
        screen.contains("Open tabs") && screen.contains("Beta renamed"),
        "{screen}"
    );
    // The top strip still shows all open tabs while the picker filters.
    assert!(
        matches!(&host.state.overlay, Overlay::Tabs {matches,..} if matches.as_slice() == [second])
    );
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert_eq!(host.session_id, third);
    assert_eq!(host.state.composer.text(), "never send me");
    assert_eq!(host.state.tabs.open.len(), 2);
    assert!(repo.get_session(second).unwrap().is_some());
    host_key(
        &mut host,
        KeyCode::Char('T'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )
    .await;
    assert_eq!(host.session_id, second);
    assert_eq!(host.state.tabs.open[1].id, second);
    submit_draft(&mut host, "/tabs 3").await;
    assert_eq!(host.session_id, third);
    assert_eq!(host.state.composer.text(), "never send me");
    repo.delete_session(first).unwrap();
    workspace_shortcut(&mut host, '1').await;
    assert_eq!(
        host.session_id, third,
        "slot must not retarget after a stale row disappears"
    );
    assert_eq!(host.state.composer.text(), "never send me");
    assert!(host.state.tabs.find(first).is_none());
    workspace_shortcut(&mut host, '1').await;
    assert_eq!(host.session_id, second);
    assert!(host.state.composer.is_empty());
    submit_draft(&mut host, "/tabs close").await;
    assert_eq!(host.session_id, third);
    assert!(repo.get_session(second).unwrap().is_some());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn failed_unread_stays_on_its_chat_until_visit_or_a_new_turn_settles() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let failed = host.session_id;
        host.rename_session(failed, "Review".into());
        host.new_session();
        let updated = host.session_id;
        host.rename_session(updated, "Design".into());
        host.new_session();
        let current = host.session_id;
        if mini {
            host.state.mini_replay = Some(3);
        }
        host.state.composer.set_text("UNSENT");
        let finish = |session_id, reason| AgentEvent::TurnFinished {
            session_id,
            steps: 1,
            reason,
        };
        host.handle_agent_event(finish(failed, TurnStopReason::Error));
        host.handle_agent_event(AgentEvent::Error {
            session_id: Some(updated),
            message: "PRIVATE_RETRY_DETAIL".into(),
            fatal: false,
        });
        host.handle_agent_event(AgentEvent::TextDelta {
            session_id: failed,
            message_id: Uuid::new_v4(),
            delta: "PRIVATE_DELTA".into(),
        });
        host.state.tabs.mark_unread(failed);
        let rows = host.runtime.repository.list_sessions().unwrap();
        host.state.tabs.refresh(&rows, current);
        host.state.browse_tabs(String::new(), None, false);
        let screen = tab_screen(&mut host);
        assert!(screen.contains("[failed]  Review"), "{screen}");
        assert!(screen.contains("[unread]  Design"), "{screen}");
        assert!(!screen.contains("PRIVATE_"));
        host.state.close_overlay();
        host.handle_agent_event(finish(updated, TurnStopReason::Cancelled));
        host.tab_action(current, TabAction::Select(updated)).await;
        assert_eq!(host.session_id, updated);
        host.state.browse_tabs(String::new(), None, false);
        let screen = tab_screen(&mut host);
        assert!(screen.contains("[failed]  Review"));
        assert!(!screen.contains("[unread]"));
        host.state.close_overlay();
        host.handle_agent_event(finish(failed, TurnStopReason::Completed));
        host.state.browse_tabs(String::new(), None, false);
        let screen = tab_screen(&mut host);
        assert!(screen.contains("[unread]  Review") && !screen.contains("[failed]"));
        host.state.close_overlay();
        host.handle_agent_event(AgentEvent::Error {
            session_id: Some(failed),
            message: "PRIVATE_FAILURE_DETAIL".into(),
            fatal: true,
        });
        host.state.browse_tabs(String::new(), None, false);
        let screen = tab_screen(&mut host);
        assert!(screen.contains("[failed]  Review") && !screen.contains("PRIVATE_"));
        host.state.close_overlay();
        host.tab_action(
            updated,
            TabAction::Cycle {
                reverse: false,
                unread: true,
            },
        )
        .await;
        assert_eq!(host.session_id, failed);
        host.tab_action(failed, TabAction::Select(current)).await;
        assert_eq!(host.state.composer.text(), "UNSENT");
        host.state.browse_tabs(String::new(), None, false);
        let screen = tab_screen(&mut host);
        assert!(
            !screen.contains("[failed]") && !screen.contains("[unread]"),
            "{screen}"
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn unread_navigation_observes_activity_without_mixing_text_or_claiming_jobs() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("auto_resume = false\n");
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    host.new_session();
    let second = host.session_id;
    host.handle_agent_event(AgentEvent::TextDelta {
        session_id: first,
        message_id: Uuid::new_v4(),
        delta: "hidden inactive answer".into(),
    });
    assert!(host.state.tabs.find(first).unwrap().unread());
    assert!(!rendered_screen(&host.state).contains("hidden inactive answer"));
    host_key(
        &mut host,
        KeyCode::Up,
        KeyModifiers::ALT | KeyModifiers::SHIFT,
    )
    .await;
    assert_eq!(host.session_id, first);
    assert!(!host.state.tabs.find(first).unwrap().unread());
    let entry = finish_shell(&host, "job completed", false);
    workspace_shortcut(&mut host, '2').await;
    assert_eq!(host.session_id, second);
    host.handle_background(Background::ShellCompleted { session_id: first })
        .await;
    assert!(host.state.tabs.find(first).unwrap().unread());
    assert!(!host.state.busy && !entry.notice_claimed());
    submit_draft(&mut host, "/tabs unread").await;
    assert_eq!(host.session_id, first);
    assert!(!entry.notice_claimed());
    BackgroundShells::global().remove_finished(first);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_actions_keep_the_foreground_owner_and_worker_policy_intact() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    let child = saved_session(&host, "Worker", Some(first));
    host.state.composer.set_text("root draft");
    host.load_session(child.id).await;
    assert_eq!(host.state.worker_parent, Some(first));
    assert!(host.state.composer.is_empty());
    workspace_shortcut(&mut host, '1').await;
    assert_eq!(host.session_id, first);
    assert_eq!(host.state.composer.text(), "root draft");
    let close = Effect::Tab {
        session: first,
        action: TabAction::Close(first),
    };
    host.state.open_help();
    host.execute_effect(close.clone()).await;
    assert!(matches!(host.state.overlay, Overlay::Help));
    host.state.close_overlay();
    host.active_job = Some(77);
    host.execute_effect(close.clone()).await;
    host.execute_effect(Effect::LoadSession(child.id)).await;
    host.execute_effect(Effect::NewSession).await;
    assert_eq!(host.active_job, Some(77));
    assert!(!host.runner.is_cancelled());
    assert_eq!(host.session_id, first);
    host.active_job = None;
    host.state.cancelling = true;
    workspace_shortcut(&mut host, '2').await;
    assert_eq!(host.session_id, first);
    host.state.cancelling = false;
    host.state.user_shell = UserShell::Editing;
    host.execute_effect(close.clone()).await;
    assert_eq!(host.session_id, first);
    host.state.user_shell = UserShell::Off;
    workspace_shortcut(&mut host, '2').await;
    assert_eq!(host.session_id, child.id);
    host.execute_effect(close).await;
    assert_eq!(host.state.tabs.open.len(), 2);
    submit_draft(&mut host, "cannot send").await;
    assert!(!host.state.busy && host.state.worker_parent == Some(first));
    workspace_shortcut(&mut host, 'd').await;
    assert_eq!(host.session_id, first);
    assert_eq!(host.state.composer.text(), "root draft");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tabs_remain_project_local_through_reload_and_workspace_roundtrip() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let target = second_workspace(&fixture);
    let mut host = test_host(&fixture).await;
    let repo = host.runtime.repository.clone();
    let foreign = repo
        .create_session(&NewSession::new(
            opencode_core::normalize_path(&target),
            "test-cheap",
        ))
        .unwrap();
    let first = host.session_id;
    host.rename_session(first, "Original first".into());
    host.state.composer.set_text("private alpha");
    host.new_session();
    let second = host.session_id;
    host.rename_session(second, "Original second".into());
    host.state.composer.set_text("private beta");
    workspace_shortcut(&mut host, 'r').await;
    assert_eq!(host.state.tabs.open.len(), 2);
    workspace_shortcut(&mut host, 'p').await;
    host_type(&mut host, "second project").await;
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, foreign.id);
    assert_eq!(host.state.tabs.open.len(), 1);
    assert!(host.state.tabs.find(first).is_none());
    assert!(host.state.composer.is_empty());
    assert!(!rendered_screen(&host.state).contains("Original"));
    workspace_shortcut(&mut host, 'p').await;
    host_type(&mut host, "Original second").await;
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, second);
    assert_eq!(host.state.tabs.open.len(), 2);
    assert_eq!(host.state.composer.text(), "private beta");
    workspace_shortcut(&mut host, '1').await;
    assert_eq!(host.session_id, first);
    assert_eq!(host.state.composer.text(), "private alpha");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn closing_final_tab_keeps_the_chat_and_reopening_does_not_send_a_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = host.session_id;
    host.state.composer.set_text("final tab draft");
    workspace_shortcut(&mut host, 'd').await;
    assert_ne!(host.session_id, original);
    assert_eq!(host.state.tabs.open.len(), 1);
    assert!(host
        .runtime
        .repository
        .get_session(original)
        .unwrap()
        .is_some());
    submit_draft(&mut host, "/tabs reopen").await;
    assert_eq!(host.session_id, original);
    assert_eq!(host.state.composer.text(), "final tab draft");
    assert!(host.state.composer.history().is_empty());
    let repeated = KeyEvent::new_with_kind(
        KeyCode::Enter,
        KeyModifiers::NONE,
        crossterm::event::KeyEventKind::Repeat,
    );
    assert!(host.state.handle_key(repeated, Instant::now()).is_empty());
    assert!(!host.state.busy && provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn word_delete_stays_in_the_live_editor_without_closing_a_tab() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.new_session();
    let session = host.session_id;
    host.state
        .composer
        .set_text("previous line\nalpha résumé  β");
    host.state.composer.move_left();
    host_key(&mut host, KeyCode::Char('w'), KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), "previous line\nalpha β");
    host_key(&mut host, KeyCode::Backspace, KeyModifiers::ALT).await;
    assert_eq!(host.state.composer.text(), "previous line\nβ");
    host_key(&mut host, KeyCode::Backspace, KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), "previous lineβ");
    assert_eq!(host.session_id, session);
    assert_eq!(host.state.tabs.open.len(), 2);
    host.state.composer.clear();
    host_type(&mut host, "!echo private").await;
    host_key(&mut host, KeyCode::Char('w'), KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), "echo ");
    assert_eq!(host.state.user_shell, UserShell::Editing);
    assert_eq!(host.session_id, session);
    assert!(host.state.composer.history().is_empty() && provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tabs_replay_again_if_first_title_arrives_between_list_and_switch() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let host = test_host(&f).await;
    let repo = &host.runtime.repository;
    let previous = repo.get_session(host.session_id).unwrap().unwrap();
    let target = saved_session(&host, "", None);
    let reply = Message::new(
        target.id,
        Role::Assistant,
        vec![MessagePart::Text {
            text: "latest".into(),
        }],
        opencode_core::now_millis(),
    );
    let mut loads = Vec::new();
    let (messages, row) = tab_host::load_checked_tab(repo, &target, |candidate| {
        loads.push(candidate.title.clone());
        let messages = load_replay(repo, candidate, None).unwrap();
        if loads.len() == 1 {
            repo.update_session_title(previous.id, "First chat")
                .unwrap();
            repo.append_message(&reply).unwrap();
            repo.update_session_title(target.id, "Second chat").unwrap();
        }
        Ok(messages)
    })
    .unwrap();
    assert_eq!(loads, ["", "Second chat"]);
    assert_eq!(row.title, "Second chat");
    assert_eq!(messages, [reply]);
    assert_eq!(
        tab_host::confirmed_row(repo, &previous).unwrap().title,
        "First chat"
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tabs_never_accept_an_unrelated_change_as_a_first_title() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let host = test_host(&f).await;
    let repo = &host.runtime.repository;
    for change in [
        "mode",
        "model",
        "move",
        "archive",
        "delete",
        "rename",
        "second rename",
        "time only",
        "replaced",
    ] {
        let saved = saved_session(&host, if change == "rename" { "named" } else { "" }, None);
        let mut expected = saved.clone();
        if change == "replaced" {
            expected.created_at -= 1;
        }
        let mut count = 0;
        let opened = tab_host::load_checked_tab(repo, &expected, |_| {
            count += 1;
            if count == 1 {
                if change != "time only" {
                    repo.update_session_title(saved.id, "New title").unwrap();
                }
                match change {
                    "mode" => {
                        repo.update_session_mode(saved.id, AgentMode::Plan).unwrap();
                    }
                    "model" => {
                        repo.update_session_model(saved.id, "another-model")
                            .unwrap();
                    }
                    "move" => {
                        repo.move_session_to_workspace(saved.id, "/other").unwrap();
                    }
                    "archive" => repo.set_session_archived(saved.id, true).unwrap(),
                    "delete" => assert!(repo.delete_session(saved.id).unwrap()),
                    "time only" => {
                        repo.update_session_title(saved.id, "").unwrap();
                    }
                    _ => {}
                }
            } else if change == "second rename" {
                repo.update_session_title(saved.id, "Different title")
                    .unwrap();
            }
            Ok(())
        });
        assert!(opened.is_err(), "{change}");
        assert!(count <= 2);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
