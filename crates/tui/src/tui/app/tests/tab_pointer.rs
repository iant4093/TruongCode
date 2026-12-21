use super::live_turns::new_tab;
use super::*;
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use MouseButton::{Left, Middle, Right};
use MouseEventKind::{Down, Drag, Up};

const W: u16 = 104;
const H: u16 = 20;

fn row(host: &mut Host, cols: u16, rows: u16) -> Vec<String> {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(cols, rows)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    (0..cols)
        .map(|x| {
            terminal
                .backend()
                .buffer()
                .cell((x, 1))
                .map_or_else(String::new, |cell| cell.symbol().to_owned())
        })
        .collect()
}
fn x(row: &[String], label: &str) -> u16 {
    (0..row.len())
        .find(|&index| row[index..].concat().starts_with(label))
        .unwrap_or_else(|| panic!("Missing {label} in {}", row.concat())) as u16
}
async fn send(
    host: &mut Host,
    kind: MouseEventKind,
    col: u16,
    y: u16,
    modifiers: KeyModifiers,
) -> bool {
    host.handle_terminal_event(Event::Mouse(MouseEvent {
        kind,
        column: col,
        row: y,
        modifiers,
    }))
    .await
}
async fn at(host: &mut Host, kind: MouseEventKind, col: u16) -> bool {
    send(host, kind, col, 1, KeyModifiers::NONE).await
}
async fn click(host: &mut Host, button: MouseButton, col: u16) {
    assert!(at(host, Down(button), col).await);
    row(host, W, H);
    assert!(at(host, Up(button), col).await);
}
fn order(host: &Host) -> Vec<Uuid> {
    host.state.tabs.open.iter().map(|tab| tab.id).collect()
}

async fn three(f: &TuiFixture) -> (Host, [Uuid; 3]) {
    let mut host = test_host(f).await;
    let a = host.session_id;
    host.rename_session(a, "Wide 界語".into());
    host.state.composer.set_text("private alpha");
    let b = new_tab(&mut host).await;
    host.rename_session(b, "Beta".into());
    host.state.composer.set_text("private beta");
    let c = new_tab(&mut host).await;
    host.rename_session(c, "Gamma".into());
    host.state.composer.set_text("private gamma");
    host.state.view.mouse_capture = true;
    (host, [a, b, c])
}

#[tokio::test]
async fn tab_buttons_use_the_painted_cells_keep_drafts_and_open_the_correct_picker_row() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, [a, b, c]) = three(&f).await;
    assert!(!at(&mut host, Down(Middle), 4).await);
    let frame = row(&mut host, W, H);
    let alpha = x(&frame, "Wide");
    let beta = x(&frame, "Beta");
    assert!(!format!("{:?}", host.state.tab_pointer).contains("Beta"));
    click(&mut host, Left, beta).await;
    assert_eq!(host.session_id, b);
    assert_eq!(host.state.composer.text(), "private beta");
    row(&mut host, W, H);
    click(&mut host, Right, alpha).await;
    assert_eq!(host.session_id, b);
    assert!(
        matches!(&host.state.overlay,Overlay::Tabs{selected,matches,closed:false,..} if matches[*selected]==a)
    );
    row(&mut host, 16, 4);
    host_key(&mut host, KeyCode::Right, KeyModifiers::SHIFT).await;
    assert_eq!(order(&host), [a, b, c]);
    let view = super::fork_picker::draw(&mut host, W, H);
    assert!(view.contains("Drag to move") && view.contains("Middle-click closes"));
    host_key(&mut host, KeyCode::Right, KeyModifiers::SHIFT).await;
    assert_eq!(order(&host), [b, a, c]);
    assert!(
        matches!(&host.state.overlay,Overlay::Tabs{selected,matches,closed:false,..} if matches[*selected]==a)
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    let frame = row(&mut host, W, H);
    click(&mut host, Middle, x(&frame, "Wide")).await;
    assert_eq!(order(&host), [b, c]);
    assert_eq!(host.session_id, b);
    workspace_shortcut(&mut host, 'u').await;
    assert_eq!(order(&host), [b, a, c]);
    assert_eq!(host.session_id, a);
    assert_eq!(host.state.composer.text(), "private alpha");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_drag_reorders_only_on_release_without_rewriting_focus_or_visit_history() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, [a, b, c]) = three(&f).await;
    let frame = row(&mut host, W, H);
    let from = x(&frame, "Wide");
    let to = x(&frame, "Gamma");
    assert!(at(&mut host, Down(Left), from).await);
    assert!(at(&mut host, Drag(Left), to).await);
    row(&mut host, W, H);
    assert_eq!(order(&host), [a, b, c]);
    assert!(at(&mut host, Up(Left), to).await);
    assert_eq!(order(&host), [b, c, a]);
    assert_eq!(host.session_id, c);
    assert_eq!(host.state.composer.text(), "private gamma");
    workspace_shortcut(&mut host, '{').await;
    assert_eq!(host.session_id, b);
    assert_eq!(host.state.composer.text(), "private beta");
    workspace_shortcut(&mut host, '3').await;
    assert_eq!(host.session_id, a);
    assert_eq!(host.state.composer.text(), "private alpha");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stale_changed_or_obscured_cells_cannot_select_close_or_open_the_wrong_tab() {
    let provider = MockAnthropic::start().await;
    for reason in [
        "workspace",
        "profile",
        "archived",
        "order",
        "overlay",
        "resize",
        "epoch",
        "mouse-off",
        "owner",
        "permission",
        "hidden",
        "worker",
        "focus",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let (mut host, [a, _, c]) = three(&f).await;
        let frame = row(&mut host, W, H);
        let col = x(&frame, "Wide");
        let button = match reason {
            "archived" => Right,
            "order" | "permission" | "mouse-off" => Middle,
            _ => Left,
        };
        assert!(at(&mut host, Down(button), col).await);
        match reason {
            "workspace" => host.state.workspace_root = f.workspace.join("elsewhere"),
            "profile" => host.runtime.loaded.paths.data_dir = f.workspace.clone(),
            "archived" => host
                .runtime
                .repository
                .set_session_archived(a, true)
                .unwrap(),
            "order" => host.state.tabs.open.swap(0, 1),
            "overlay" => host.state.open_help(),
            "resize" => {
                host.handle_terminal_event(Event::Resize(90, 15)).await;
            }
            "epoch" => host.state.transcript_epoch += 1,
            "mouse-off" => host.state.view.mouse_capture = false,
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "permission" => host
                .state
                .present_permission(opencode_core::PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: c,
                    action: opencode_core::PermissionAction::Read,
                    target: "file".into(),
                    description: None,
                }),
            "hidden" => host
                .state
                .change_view(crate::tui::display::Setting::Tabs, true),
            "worker" => host.state.tabs.open[0].parent = Some(Uuid::new_v4()),
            _ => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
        }
        at(&mut host, Up(button), col).await;
        assert_eq!(host.session_id, c, "{reason}");
        assert_eq!(host.state.composer.text(), "private gamma", "{reason}");
        assert!(
            !matches!(host.state.overlay, Overlay::Tabs { .. }),
            "{reason}"
        );
        assert!(host.state.tabs.recently_closed().is_none(), "{reason}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn modifiers_wheels_and_mismatched_releases_never_finish_a_tab_drag() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, ids) = three(&f).await;
    for reason in [
        "shift",
        "alt",
        "ctrl",
        "wheel",
        "mismatch",
        "left",
        "right",
        "away",
        "target",
        "wrong-button",
    ] {
        let frame = row(&mut host, W, H);
        let a = x(&frame, "Wide");
        let b = x(&frame, "Beta");
        let c = x(&frame, "Gamma");
        let modifier = match reason {
            "shift" => KeyModifiers::SHIFT,
            "alt" => KeyModifiers::ALT,
            "ctrl" => KeyModifiers::CONTROL,
            _ => KeyModifiers::NONE,
        };
        if !modifier.is_empty() {
            send(&mut host, Down(Left), a, 1, modifier).await;
            at(&mut host, Up(Left), a).await;
            assert_eq!(host.session_id, ids[2]);
        }
        assert!(at(&mut host, Down(Left), a).await);
        match reason {
            "wheel" => {
                at(&mut host, MouseEventKind::ScrollDown, a).await;
            }
            "left" => {
                at(&mut host, MouseEventKind::ScrollLeft, a).await;
            }
            "right" => {
                at(&mut host, MouseEventKind::ScrollRight, a).await;
            }
            "away" => {
                send(&mut host, Drag(Left), b, 3, modifier).await;
            }
            "target" => {
                at(&mut host, Drag(Left), b).await;
            }
            _ => {}
        }
        let button = if reason == "wrong-button" {
            Middle
        } else {
            Left
        };
        let release = match reason {
            "target" => c,
            "mismatch" => b,
            _ => a,
        };
        send(&mut host, Up(button), release, 1, modifier).await;
        assert_eq!(order(&host), ids, "{reason}");
        assert_eq!(host.session_id, ids[2], "{reason}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn only_full_slots_in_the_visible_tab_window_receive_events() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, ids) = three(&f).await;
    for (w, h) in [(1, 1), (29, H), (W, 11)] {
        row(&mut host, w, h);
        assert!(!at(&mut host, Down(Left), 4).await);
    }
    let narrow = row(&mut host, 30, H);
    assert!(narrow.concat().contains("Gamma"));
    assert!(!narrow.concat().contains("Beta"));
    assert!(!at(&mut host, Down(Middle), 0).await);
    assert!(!at(&mut host, Down(Middle), 29).await);
    let pair = row(&mut host, 52, H);
    assert!(!pair.concat().contains("Wide"));
    let b = x(&pair, "Beta");
    assert!(at(&mut host, Down(Left), b).await);
    row(&mut host, 30, H);
    at(&mut host, Up(Left), b).await;
    assert_eq!(host.session_id, ids[2]);
    row(&mut host, 52, H);
    assert!(at(&mut host, Down(Left), b).await);
    assert!(at(&mut host, Up(Left), b).await);
    assert_eq!(host.session_id, ids[1]);
    host.state.view.mouse_capture = false;
    let frame = row(&mut host, W, H);
    assert!(!at(&mut host, Down(Left), x(&frame, "Wide")).await);
    host.state.view.mouse_capture = true;
    host.state.mini_replay = Some(1);
    row(&mut host, W, H);
    assert!(!at(&mut host, Down(Left), 4).await);
    assert_eq!(order(&host), ids);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn moving_a_waiting_tab_preserves_its_runner_and_the_pending_question() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse("guarded", "question", &question_args_one()),
        text_sse("done"),
    ])
    .await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let left = host.session_id;
    host.rename_session(left, "Live".into());
    submit_draft(&mut host, "ask now").await;
    host.state.composer.set_text("private live draft");
    let running = host.turn_runner.clone().unwrap();
    let job = host.active_job.unwrap();
    let right = new_tab(&mut host).await;
    host.rename_session(right, "Other".into());
    host.state.composer.set_text("private idle draft");
    super::live_turns::wait_for_tab(&mut host, left, true).await;
    let request = host.live_tabs[&left]
        .state
        .pending_question
        .as_ref()
        .unwrap()
        .question_id;
    let frame = row(&mut host, W, H);
    let from = x(&frame, "Live");
    let to = x(&frame, "Other");
    click(&mut host, Middle, from).await;
    assert_eq!(order(&host), [left, right]);
    row(&mut host, W, H);
    assert!(at(&mut host, Down(Left), from).await);
    assert!(at(&mut host, Drag(Left), to).await);
    assert!(at(&mut host, Up(Left), to).await);
    assert_eq!(order(&host), [right, left]);
    assert_eq!(host.session_id, right);
    assert_eq!(host.state.composer.text(), "private idle draft");
    let frame = row(&mut host, W, H);
    click(&mut host, Left, x(&frame, "Live")).await;
    assert_eq!(host.session_id, left);
    assert_eq!(host.active_job, Some(job));
    assert!(!running.is_cancelled());
    assert_eq!(host.state.composer.text(), "private live draft");
    row(&mut host, W, H);
    assert!(!at(&mut host, Down(Middle), from).await);
    assert_eq!(
        host.state.pending_question.as_ref().unwrap().question_id,
        request
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}
