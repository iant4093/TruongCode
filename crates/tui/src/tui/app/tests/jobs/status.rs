use super::*;
use crossterm::event::{
    MouseButton::Left,
    MouseEvent,
    MouseEventKind::{self, Down, Up},
};
use ratatui::{backend::TestBackend, style::Modifier, Terminal};

fn hit(host: &mut Host, label: &str) -> u16 {
    let mut terminal = Terminal::new(TestBackend::new(112, 26)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    let b = terminal.backend().buffer();
    let x = (0..b.area.width - label.len() as u16)
        .find(|x| {
            label
                .chars()
                .enumerate()
                .all(|(i, c)| b[(*x + i as u16, 0)].symbol() == c.to_string())
        })
        .unwrap_or_else(|| panic!("{label} missing on status line: {}", screen(host)));
    for i in x..x + label.len() as u16 {
        assert!(b[(i, 0)].modifier.contains(Modifier::UNDERLINED));
    }
    x
}

fn event(kind: MouseEventKind, column: u16) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column,
        row: 0,
        modifiers: KeyModifiers::NONE,
    })
}

#[tokio::test]
async fn shell_count_click_only_opens_the_authorized_jobs_list_in_both_layouts() {
    let server = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&server.base_url);
        fixture.write_global_config(ALLOW);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(4);
        host.state.composer.set_text("untouched draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        let root = host.runtime.workspace_root.clone();
        let first = register(host.session_id, root.clone());
        let second = register(host.session_id, root.clone());
        let nested = register(host.session_id, root.join("nested"));
        let unrelated = register(Uuid::new_v4(), root);
        second.append_output(b"PRIVATE_LOG");
        assert!(host.sync_shell_activity());
        assert!(!host.sync_shell_activity());
        let status = screen(&mut host);
        assert!(status.contains("2 shells"), "{status}");
        for hidden in [first.id(), second.id(), "sensitiveFlag", "PRIVATE_LOG"] {
            assert!(!status.contains(hidden), "{status}");
        }
        assert!(!fork_picker::draw(&mut host, 22, 10).contains("shell"));
        let x = hit(&mut host, "2 shells");
        host.handle_terminal_event(event(Down(Left), x)).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(hit(&mut host, "2 shells"), x);
        host.handle_terminal_event(event(Up(Left), x)).await;
        settle(&mut host).await;
        let list = screen(&mut host);
        assert!(
            list.contains(first.id()) && list.contains(second.id()),
            "{list}"
        );
        assert!(
            !list.contains(nested.id())
                && !list.contains(unrelated.id())
                && !list.contains("PRIVATE_LOG")
        );
        assert!(panel(&host).output.is_none() && panel(&host).confirm.is_none());
        assert!(first.kill_reason().is_none() && second.kill_reason().is_none());
        key(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "untouched draft");
        assert_eq!(host.state.composer.cursor(), cursor);
        finish(&first);
        host.sync_shell_activity();
        hit(&mut host, "1 shell");
        finish(&second);
        finish(&nested);
        finish(&unrelated);
        assert!(host.sync_shell_activity());
        assert!(!screen(&mut host).contains("1 shell"));
    }
    assert!(server.turn_requests().is_empty());
    server.shutdown();
}

#[tokio::test]
async fn status_does_not_disclose_shell_presence_without_a_current_list_and_per_shell_allow() {
    let server = MockAnthropic::start().await;
    for reason in [
        "ask",
        "per-shell",
        "quiet",
        "hidden",
        "agent",
        "child",
        "cancel",
        "overlay",
    ] {
        let fixture = TuiFixture::new(&server.base_url);
        fixture.write_global_config(if reason == "ask" {
            "auto_resume=false\n[permissions]\nshell='ask'\n"
        } else {
            ALLOW
        });
        let mut host = test_host(&fixture).await;
        let entry = register(host.session_id, host.runtime.workspace_root.clone());
        match reason {
            "per-shell" => deny(&mut host, &entry),
            "quiet" => {
                host.state.mini_replay = Some(4);
                host.state.mini_quiet = true;
            }
            "hidden" => host.state.view.hide_tool_details = true,
            "agent" => host.state.active_agent = Some("other".into()),
            "child" => host.state.worker_parent = Some(Uuid::new_v4()),
            "cancel" => host.state.cancelling = true,
            "overlay" => host.state.open_help(),
            _ => {}
        }
        host.sync_shell_activity();
        assert!(host.state.running_shells().is_none(), "{reason}");
        assert!(!screen(&mut host).contains("1 shell"), "{reason}");
        assert!(host.state.pending_permission.is_none() && host.job_review.is_none());
        finish(&entry);
    }
    server.shutdown();
}

fn deny(host: &mut Host, entry: &ShellEntry) {
    host.runtime
        .permission_engine
        .add_rule(opencode_core::PermissionRule {
            action: opencode_core::PermissionAction::Shell,
            pattern: format!("bash_output {}", entry.id()),
            scope: opencode_core::PermissionScope::Project,
            effect: opencode_core::PermissionEffect::Deny,
        })
        .unwrap();
}

#[tokio::test]
async fn same_count_replacements_drag_denial_and_stale_frames_never_reuse_a_shell_press() {
    let server = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&server.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    for change in [
        "resize", "blur", "drag", "space", "owner", "replaced", "denied",
    ] {
        let mut entry = register(host.session_id, host.runtime.workspace_root.clone());
        host.sync_shell_activity();
        let x = hit(&mut host, "1 shell");
        let point = if change == "space" { x + 7 } else { x };
        host.handle_terminal_event(event(Down(Left), point)).await;
        match change {
            "resize" => {
                host.handle_terminal_event(Event::Resize(84, 18)).await;
            }
            "blur" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "drag" => {
                host.handle_terminal_event(event(MouseEventKind::Drag(Left), x + 2))
                    .await;
            }
            "owner" => host.state.transcript_epoch += 1,
            "replaced" => {
                finish(&entry);
                entry = register(host.session_id, host.runtime.workspace_root.clone());
            }
            "denied" => deny(&mut host, &entry),
            _ => {}
        }
        host.handle_terminal_event(event(Up(Left), point)).await;
        assert!(
            host.state.overlay.is_none() && host.job_review.is_none(),
            "{change}"
        );
        assert!(host.state.pending_permission.is_none() && entry.kill_reason().is_none());
        finish(&entry);
    }
    server.shutdown();
}

fn tab(host: &mut Host, label: &str, width: u16, height: u16) -> Option<(u16, u16)> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|f| render::draw_interactive(f, &mut host.state))
        .unwrap();
    let b = terminal.backend().buffer();
    for y in 1..height {
        for x in 0..width.saturating_sub(label.len() as u16) {
            if label.chars().enumerate().all(|(i, c)| {
                let cell = &b[(x + i as u16, y)];
                cell.symbol() == c.to_string() && cell.modifier.contains(Modifier::UNDERLINED)
            }) {
                return Some((x, y));
            }
        }
    }
    None
}

async fn point(host: &mut Host, kind: MouseEventKind, (column, row): (u16, u16)) {
    host.handle_terminal_event(Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }))
    .await;
}

#[tokio::test]
async fn activity_terminals_pointer_only_targets_complete_visible_label_in_either_modal() {
    let server = MockAnthropic::start().await;
    for mini in [false, true] {
        for jobs in [false, true] {
            let fixture = TuiFixture::new(&server.base_url);
            fixture.write_global_config(ALLOW);
            let mut host = test_host(&fixture).await;
            host.state.mini_replay = mini.then_some(4);
            submit_draft(&mut host, if jobs { "/jobs" } else { "/workers" }).await;
            settle(&mut host).await;
            host.state.composer.set_text("preserved");
            let (w, h) = if jobs { (52, 11) } else { (64, 14) };
            let label = "F2 Terminals";
            let (x, y) = tab(&mut host, label, w, h).unwrap();
            let end = x + label.len() as u16;
            for column in [x - 1, end] {
                point(&mut host, Down(Left), (column, y)).await;
                point(&mut host, Up(Left), (column, y)).await;
                assert!(!host.state.terminals.private());
                assert_eq!(tab(&mut host, label, w, h), Some((x, y)));
            }
            let pos = (if jobs { x } else { end - 1 }, y);
            point(&mut host, Down(Left), pos).await;
            assert!(!host.state.terminals.private());
            assert_eq!(tab(&mut host, label, w, h), Some((x, y)));
            point(&mut host, Up(Left), pos).await;
            let shown = screen(&mut host);
            assert!(
                shown.contains("Local terminals") && shown.contains("› + New terminal"),
                "{shown}"
            );
            assert!(!shown.contains("Type OPEN") && !shown.contains("preserved"));
            assert_eq!(host.state.composer.text(), "preserved");
        }
    }
    assert!(server.turn_requests().is_empty());
    server.shutdown();
}

#[tokio::test]
async fn activity_terminals_pointer_rejects_modal_stale_drag_and_unpainted_hits() {
    let server = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&server.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    entry.append_output(b"inspection\n");
    submit_draft(&mut host, "/jobs").await;
    settle(&mut host).await;
    let label = "F2 Terminals";
    let pos = tab(&mut host, label, 104, 26).unwrap();
    for case in 0..8 {
        assert_eq!(tab(&mut host, label, 104, 26), Some(pos));
        point(&mut host, Down(Left), pos).await;
        match case {
            0 => point(&mut host, MouseEventKind::Drag(Left), pos).await,
            1 => point(&mut host, MouseEventKind::Moved, pos).await,
            2 => host.state.transcript_epoch += 1,
            3 => {
                host.handle_terminal_event(Event::FocusLost).await;
                host.handle_terminal_event(Event::FocusGained).await;
            }
            4 => assert!(tab(&mut host, label, 51, 10).is_none()),
            5 => host.state.view.hide_tool_details = true,
            6 => host.state.view.mouse_capture = false,
            7 => host.state.busy = true,
            _ => unreachable!(),
        }
        point(&mut host, Up(Left), pos).await;
        assert!(!host.state.terminals.private(), "case {case}");
        if case == 7 {
            // The old idle Jobs menu expires when another turn starts.
            assert!(host.state.overlay.is_none());
            host.state.busy = false;
            submit_draft(&mut host, "/jobs").await;
            settle(&mut host).await;
        }
        assert!(
            matches!(host.state.overlay, Overlay::Jobs(_)),
            "case {case}"
        );
        host.state.view.mouse_capture = true;
        host.state.view.hide_tool_details = false;
    }
    assert_eq!(tab(&mut host, label, 104, 26), Some(pos));
    key(&mut host, KeyCode::Enter).await;
    settle(&mut host).await;
    assert!(tab(&mut host, label, 104, 26).is_none());
    point(&mut host, Down(Left), pos).await;
    point(&mut host, Up(Left), pos).await;
    assert!(panel(&host).output.is_some());
    key(&mut host, KeyCode::Esc).await;
    assert_eq!(tab(&mut host, label, 104, 26), Some(pos));
    ctrl(&mut host, 'd').await;
    assert!(tab(&mut host, label, 104, 26).is_none());
    point(&mut host, Down(Left), pos).await;
    point(&mut host, Up(Left), pos).await;
    assert!(!host.state.terminals.private() && entry.kill_reason().is_none());
    assert!(server.turn_requests().is_empty());
    finish(&entry);
    server.shutdown();
}

#[tokio::test]
async fn activity_tab_click_switches_only_between_visible_lists_in_both_layouts() {
    let server = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&server.base_url);
        fixture.write_global_config(ALLOW);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(4);
        host.state.composer.set_text("still mine");
        let entry = register(host.session_id, host.runtime.workspace_root.clone());
        entry.append_output(b"PRIVATE_OUTPUT\n");
        assert!(host.sync_shell_activity());
        let x = hit(&mut host, "1 shell");
        host.handle_terminal_event(event(Down(Left), x)).await;
        host.handle_terminal_event(event(Up(Left), x)).await;
        settle(&mut host).await;
        let worker_tab = tab(&mut host, "Workers", 104, 26).unwrap();
        assert!(tab(&mut host, "Jobs", 104, 26).is_none());
        point(&mut host, Down(Left), worker_tab).await;
        assert!(matches!(host.state.overlay, Overlay::Jobs(_)));
        assert_eq!(tab(&mut host, "Workers", 104, 26), Some(worker_tab));
        point(&mut host, Up(Left), worker_tab).await;
        assert!(screen(&mut host).contains("No active workers"));
        let jobs_tab = tab(&mut host, "Jobs", 64, 14).unwrap();
        point(&mut host, Down(Left), jobs_tab).await;
        point(&mut host, Up(Left), jobs_tab).await;
        settle(&mut host).await;
        let shown = screen(&mut host);
        assert!(shown.contains(entry.id()) && !shown.contains("PRIVATE_OUTPUT"));
        key(&mut host, KeyCode::Enter).await;
        settle(&mut host).await;
        assert!(tab(&mut host, "Workers", 104, 26).is_none());
        point(&mut host, Down(Left), worker_tab).await;
        point(&mut host, Up(Left), worker_tab).await;
        assert!(panel(&host).output.is_some());
        key(&mut host, KeyCode::Esc).await;
        screen(&mut host);
        ctrl(&mut host, 'd').await;
        assert!(panel(&host).confirm.is_some());
        assert!(tab(&mut host, "Workers", 104, 26).is_none());
        assert_eq!(host.state.composer.text(), "still mine");
        assert!(entry.kill_reason().is_none() && !entry.notice_claimed());
        finish(&entry);
    }
    assert!(server.turn_requests().is_empty());
    server.shutdown();
}

#[tokio::test]
async fn activity_tab_stale_drag_resize_or_blur_never_bypass_fresh_shell_approval() {
    let server = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&server.base_url);
    fixture.write_global_config("auto_resume=false\n[permissions]\nshell=\"ask\"\n");
    let mut host = test_host(&fixture).await;
    key(&mut host, KeyCode::Down).await;
    let clean = screen(&mut host);
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    assert_eq!(clean, screen(&mut host));
    let pos = tab(&mut host, "Jobs", 104, 26).unwrap();
    for interruption in [MouseEventKind::Drag(Left), MouseEventKind::Moved] {
        point(&mut host, Down(Left), pos).await;
        point(&mut host, interruption, pos).await;
        point(&mut host, Up(Left), pos).await;
        assert!(matches!(host.state.overlay, Overlay::Workers(_)));
        assert_eq!(tab(&mut host, "Jobs", 104, 26), Some(pos));
    }
    point(&mut host, Down(Left), pos).await;
    assert!(tab(&mut host, "Jobs", 63, 13).is_none());
    tab(&mut host, "Jobs", 104, 26).unwrap();
    point(&mut host, Up(Left), pos).await;
    point(&mut host, Down(Left), pos).await;
    host.handle_terminal_event(Event::FocusLost).await;
    assert!(tab(&mut host, "Jobs", 104, 26).is_none());
    host.handle_terminal_event(Event::FocusGained).await;
    tab(&mut host, "Jobs", 104, 26).unwrap();
    point(&mut host, Up(Left), pos).await;
    point(&mut host, Down(Left), pos).await;
    host.state.transcript_epoch += 1;
    point(&mut host, Up(Left), pos).await;
    assert!(host.job_review.is_none() && host.state.pending_permission.is_none());
    assert!(matches!(host.state.overlay, Overlay::Workers(_)));
    assert_eq!(tab(&mut host, "Jobs", 104, 26), Some(pos));
    point(&mut host, Down(Left), pos).await;
    point(&mut host, Up(Left), pos).await;
    consent(&mut host, "bash_output list", 'y').await;
    consent(&mut host, &format!("bash_output {}", entry.id()), 'y').await;
    settle(&mut host).await;
    assert!(screen(&mut host).contains(entry.id()));
    assert!(entry.kill_reason().is_none() && !entry.notice_claimed());
    assert!(server.turn_requests().is_empty());
    finish(&entry);
    server.shutdown();
}

#[tokio::test]
async fn native_shell_count_disappears_when_list_or_individual_access_is_revoked() {
    use crate::tui::mini::tests::measured_footer;
    let server = MockAnthropic::start().await;
    for list in [false, true] {
        let fixture = TuiFixture::new(&server.base_url);
        fixture.write_global_config(ALLOW);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = Some(0);
        let first = register(host.session_id, host.runtime.workspace_root.clone());
        let second = register(host.session_id, host.runtime.workspace_root.clone());
        let other = register(Uuid::new_v4(), host.runtime.workspace_root.clone());
        first.append_output(b"PRIVATE_FRAGMENT");
        assert!(host.sync_shell_activity());
        let public = measured_footer(&host.state, 120);
        assert!(public.contains("2 shells active"), "{public}");
        for private in [
            first.id(),
            second.id(),
            other.id(),
            "PRIVATE_",
            "sensitiveFlag",
        ] {
            assert!(!public.contains(private));
        }
        if list {
            host.runtime
                .permission_engine
                .add_rule(opencode_core::PermissionRule {
                    action: opencode_core::PermissionAction::Shell,
                    pattern: "bash_output list".into(),
                    scope: opencode_core::PermissionScope::Project,
                    effect: opencode_core::PermissionEffect::Deny,
                })
                .unwrap();
        } else {
            deny(&mut host, &second);
        }
        assert!(host.sync_shell_activity());
        assert!(host.state.running_shells().is_none());
        assert!(!measured_footer(&host.state, 120).contains("shell"));
        assert!(host.state.pending_permission.is_none() && host.job_review.is_none());
        assert!(first.kill_reason().is_none() && second.kill_reason().is_none());
        for entry in [&first, &second, &other] {
            finish(entry);
        }
        host.runtime.shutdown().await;
    }
    assert!(server.turn_requests().is_empty());
    server.shutdown();
}

#[tokio::test]
async fn shell_activity_revalidates_saved_denials_and_current_chat_before_click_or_list() {
    use crate::tui::mini::tests::measured_footer;
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        for change in ["list", "item", "project", "archive", "requester"] {
            let fixture = TuiFixture::new(&provider.base_url);
            fixture.write_global_config(ALLOW);
            let mut host = test_host(&fixture).await;
            host.state.mini_replay = mini.then_some(0);
            let entry = register(host.session_id, host.runtime.workspace_root.clone());
            assert!(host.sync_shell_activity());
            assert!(screen(&mut host).contains("1 shell"));
            if mini {
                assert!(measured_footer(&host.state, 120).contains("1 shell active"));
            }
            let x = hit(&mut host, "1 shell");
            host.handle_terminal_event(event(Down(Left), x)).await;
            narrow_jobs(&mut host, &fixture, &entry, change);
            host.handle_terminal_event(event(Up(Left), x)).await;
            assert!(
                host.state.overlay.is_none() && host.job_review.is_none(),
                "{change}"
            );
            host.sync_shell_activity();
            assert!(host.state.running_shells().is_none(), "{change}");
            assert!(!screen(&mut host).contains("1 shell"));
            if mini {
                assert!(!measured_footer(&host.state, 120).contains("shell"));
            }
            submit_draft(&mut host, "/jobs").await;
            assert!(
                host.job_review.is_none() && host.state.pending_permission.is_none(),
                "{change}"
            );
            assert!(panel(&host).rows.is_empty() && panel(&host).output.is_none());
            assert!(!screen(&mut host).contains(entry.id()));
            assert!(entry.kill_reason().is_none() && !entry.notice_claimed());
            finish(&entry);
            host.runtime.shutdown().await;
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn visible_pending_shell_results_open_only_the_same_authorized_list() {
    use crate::tui::mini::tests::measured_footer;
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config(ALLOW);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(0);
        host.state.composer.set_text("untouched");
        let session = host.session_id;
        let running = register(session, host.runtime.workspace_root.clone());
        let pending = finish_shell(&host, "PRIVATE_SHELL_CONTENT\n", false);
        let nested = register(session, host.runtime.workspace_root.join("nested"));
        let complete = |entry: &ShellEntry| {
            entry.finish(ShellCompletion {
                status: ShellStatus::Exited,
                exit_code: Some(37),
                signal: None,
                completed_at: opencode_core::now_millis(),
            })
        };
        complete(&nested);
        assert!(host.sync_shell_activity());
        assert!(host.state.shell_results().is_none());
        let x = hit(&mut host, "1 shell");
        host.handle_terminal_event(event(Down(Left), x)).await;
        complete(&running);
        host.handle_terminal_event(event(Up(Left), x)).await;
        assert!(host.state.overlay.is_none() && host.job_review.is_none());
        assert!(host.state.running_shells().is_none());
        assert_eq!(host.state.shell_results(), Some(2));
        let visible = screen(&mut host);
        assert!(visible.contains("2 shell results"), "{visible}");
        assert!(!fork_picker::draw(&mut host, 22, 10).contains("shell"));
        let native = if mini {
            measured_footer(&host.state, 120)
        } else {
            String::new()
        };
        if mini {
            assert!(native.contains("2 shell results   /jobs"));
        }
        for hidden in [
            running.id(),
            pending.id(),
            nested.id(),
            "TUI_AUTO_DONE",
            "PRIVATE_",
            "exit 37",
            "sensitiveFlag",
        ] {
            assert!(!visible.contains(hidden) && !native.contains(hidden));
        }
        let x = hit(&mut host, "2 shell results");
        host.handle_terminal_event(event(Down(Left), x)).await;
        assert_eq!(hit(&mut host, "2 shell results"), x);
        host.handle_terminal_event(event(Up(Left), x)).await;
        settle(&mut host).await;
        let shown = screen(&mut host);
        assert!(shown.contains(pending.id()) && shown.contains(running.id()));
        assert!(!shown.contains(nested.id()) && !shown.contains("PRIVATE_"));
        assert!(panel(&host).output.is_none() && panel(&host).confirm.is_none());
        key(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "untouched");
        assert!(!pending.notice_claimed() && !running.notice_claimed());
        assert!(running.claim_notice());
        host.sync_shell_activity();
        let x = hit(&mut host, "1 shell result");
        host.handle_terminal_event(event(Down(Left), x)).await;
        assert!(pending.claim_notice());
        let replacement = finish_shell(&host, "PRIVATE_REPLACEMENT\n", false);
        host.handle_terminal_event(event(Up(Left), x)).await;
        assert!(host.state.overlay.is_none() && host.job_review.is_none());
        assert_eq!(host.state.shell_results(), Some(1));
        assert!(replacement.claim_notice());
        assert!(host.sync_shell_activity());
        assert!(host.state.visible_shells().is_none());
        BackgroundShells::global().remove_finished(session);
        host.runtime.shutdown().await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn shell_results_do_not_flash_for_auto_resume_or_its_debounced_batch() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("auto_resume=true\n[permissions]\nshell=\"allow\"\n");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(0);
        let normal = finish_shell(&host, "PRIVATE_NORMAL\n", false);
        assert!(!host.sync_shell_activity());
        assert!(host.state.visible_shells().is_none() && normal.claim_notice());
        ctrl(&mut host, 'p').await;
        assert!(screen(&mut host).contains("Commands"));
        let held = finish_shell(&host, "PRIVATE_HELD\n", false);
        assert!(!host.sync_shell_activity());
        key(&mut host, KeyCode::Esc).await;
        host.sync_jobs();
        assert!(host.sync_shell_activity());
        assert_eq!(host.state.shell_results(), Some(1));
        assert!(screen(&mut host).contains("1 shell result"));
        let next = finish_shell(&host, "PRIVATE_NEXT\n", false);
        assert!(host.sync_shell_activity());
        assert!(host.state.visible_shells().is_none());
        assert!(!held.notice_claimed() && !next.notice_claimed());
        assert!(!host.state.busy && host.job_review.is_none());
        BackgroundShells::global().remove_finished(host.session_id);
        host.runtime.shutdown().await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn pending_shell_results_stay_hidden_on_denial_blur_or_owner_change() {
    use crate::tui::mini::tests::measured_footer;
    let provider = MockAnthropic::start().await;
    for change in [
        "list",
        "item",
        "archive",
        "project",
        "requester",
        "ask",
        "hidden",
        "quiet",
        "blur",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config(if change == "ask" {
            "auto_resume=false\n[permissions]\nshell=\"ask\"\n"
        } else {
            ALLOW
        });
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = Some(0);
        let entry = finish_shell(&host, "PRIVATE_HIDDEN\n", false);
        if change != "ask" {
            assert!(host.sync_shell_activity());
            let x = hit(&mut host, "1 shell result");
            host.handle_terminal_event(event(Down(Left), x)).await;
            match change {
                "hidden" => host.state.view.hide_tool_details = true,
                "quiet" => host.state.mini_quiet = true,
                "blur" => host.state.directory_blurred = true,
                _ => narrow_jobs(&mut host, &fixture, &entry, change),
            }
            host.handle_terminal_event(event(Up(Left), x)).await;
        }
        host.sync_shell_activity();
        assert!(host.state.visible_shells().is_none(), "{change}");
        assert!(host.state.overlay.is_none() && host.job_review.is_none());
        assert!(!screen(&mut host).contains("shell result"));
        assert!(!measured_footer(&host.state, 120).contains("/jobs"));
        assert!(host.state.pending_permission.is_none() && !entry.notice_claimed());
        BackgroundShells::global().remove_finished(host.session_id);
        host.runtime.shutdown().await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
