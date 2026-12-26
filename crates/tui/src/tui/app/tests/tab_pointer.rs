use super::live_turns::new_tab;
use super::*;
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use MouseButton::{Left, Middle, Right};
use MouseEventKind::{Down, Drag, Moved, Up};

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

fn add_cell(host: &mut Host, vertical: bool) -> (u16, u16) {
    let y = if vertical {
        host.state.tabs.open.len() as u16 + 2
    } else {
        1
    };
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(W, H)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let x = (0..W).find(|x| {
        buffer
            .cell((*x, y))
            .is_some_and(|cell| cell.symbol() == "+")
    });
    (x.expect("missing painted tab add button"), y)
}

#[tokio::test]
async fn tab_search_uses_spare_cells_and_opens_the_keyboard_session_manager_without_switching() {
    let provider = MockAnthropic::start().await;
    for vertical in [true, false] {
        let fixture = TuiFixture::new(&provider.base_url);
        let (mut host, ids @ [_, b, current]) = three(&fixture).await;
        host.restore_open_tabs();
        host.state.view.vertical_tabs = vertical;
        host.state.view.tab_width = 24;
        let saved = host.runtime.repository.list_sessions().unwrap();
        let frame = row(&mut host, 120, H);
        let search = x(&frame, "Search");
        if vertical {
            assert!(frame.concat().contains("Open tabs · 3"));
            assert!(search + 6 <= 23);
        } else {
            assert_eq!(x(&frame, " + "), 96);
            assert!(search > 98);
        }
        at(&mut host, Down(Left), search).await;
        assert!(host.state.overlay.is_none());
        row(&mut host, 120, H);
        at(&mut host, Up(Left), search).await;
        assert!(matches!(host.state.overlay, Overlay::Sessions { .. }));
        assert!(host.awaiting_confirmation_frame());
        for key in [KeyCode::Down, KeyCode::Enter, KeyCode::Delete] {
            host.handle_terminal_event(Event::Key(KeyEvent::new(key, KeyModifiers::NONE)))
                .await;
        }
        assert!(
            matches!(host.state.overlay,Overlay::Sessions{selected:0,ref action,..} if action.is_browse())
        );
        assert_eq!(host.session_id, current);
        assert_eq!(host.state.composer.text(), "private gamma");
        assert_eq!(order(&host), ids);
        let clicked = lines(&mut host, 120, H);
        host_key_plain(&mut host, KeyCode::Esc).await;
        host_key(&mut host, KeyCode::Char('l'), KeyModifiers::CONTROL).await;
        assert_eq!(lines(&mut host, 120, H), clicked);
        host_type(&mut host, "Beta").await;
        assert_eq!(host.state.selected_session_record().unwrap().id, b);
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "private gamma");
        assert_eq!(host.runtime.repository.list_sessions().unwrap(), saved);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_search_keeps_compact_counts_plus_overflow_and_resize_regions_distinct() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let (mut host, ids) = three(&fixture).await;
    host.restore_open_tabs();
    host.state.view.vertical_tabs = true;
    host.state.view.tab_width = 5;
    let compact = row(&mut host, W, H).concat();
    assert!(
        compact.starts_with("Tabs") && !compact.contains("Search"),
        "{compact}"
    );
    host.state.view.tab_width = 24;
    let header = row(&mut host, W, H);
    let search = x(&header, "Search");
    let border = 23;
    for cell in [0, search - 1, search + 6, border - 1] {
        at(&mut host, Down(Left), cell).await;
        at(&mut host, Up(Left), cell).await;
        assert!(host.state.overlay.is_none());
    }
    at(&mut host, Down(Left), border).await;
    at(&mut host, Drag(Left), 30).await;
    let preview = row(&mut host, W, H).concat();
    assert!(
        preview.contains("31 cols") && !preview.contains("Search"),
        "{preview}"
    );
    at(&mut host, Up(Left), search).await;
    // The stale header underneath a discarded width preview cannot
    // receive a second click before a new frame.
    assert!(host.awaiting_confirmation_frame());
    at(&mut host, Down(Left), search).await;
    at(&mut host, Up(Left), search).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.view.tab_width, 24);
    assert!(row(&mut host, W, H).concat().contains("Search"));
    host.state.view.vertical_tabs = false;
    let narrow = row(&mut host, W, H).concat();
    assert!(
        narrow.contains(" + ") && !narrow.contains("Search"),
        "{narrow}"
    );
    let overflow = row(&mut host, 52, H).concat();
    assert!(
        overflow.starts_with("‹1") && !overflow.contains("Search"),
        "{overflow}"
    );
    assert_eq!(order(&host), ids);
    assert_eq!(host.state.composer.text(), "private gamma");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_search_never_opens_from_an_unpainted_hidden_or_modified_click() {
    let provider = MockAnthropic::start().await;
    for case in [
        "unpainted",
        "busy",
        "mouse off",
        "worker",
        "profile",
        "private",
        "shift",
        "middle",
        "right",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let (mut host, ids @ [a, _, c]) = three(&fixture).await;
        host.restore_open_tabs();
        host.state.view.vertical_tabs = true;
        host.state.view.tab_width = 24;
        let mut button = Left;
        let mut modifiers = KeyModifiers::NONE;
        match case {
            "unpainted" => {}
            "busy" => host.state.busy = true,
            "mouse off" => host.state.view.mouse_capture = false,
            "worker" => host.state.worker_parent = Some(a),
            "profile" => host.state.tabs.memory_ready = false,
            "private" => host.state.tabs.redact_titles(|_| false),
            "shift" => modifiers = KeyModifiers::SHIFT,
            "middle" => button = Middle,
            "right" => button = Right,
            _ => unreachable!(),
        }
        if case != "unpainted" {
            let header = row(&mut host, W, H).concat();
            assert_eq!(
                header.contains("Search"),
                matches!(case, "shift" | "middle" | "right"),
                "{case} {header}"
            );
        }
        send(&mut host, Down(button), 15, 1, modifiers).await;
        send(&mut host, Up(button), 15, 1, modifiers).await;
        assert!(host.state.overlay.is_none(), "{case}");
        assert_eq!(order(&host), ids, "{case}");
        assert_eq!(host.session_id, c, "{case}");
        assert_eq!(host.state.composer.text(), "private gamma", "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn hover_close_needs_a_visible_mark_and_preserves_both_parked_drafts() {
    use crate::tui::state::TabAction;
    let provider = MockAnthropic::start().await;
    for vertical in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let (mut host, [a, b, c]) = three(&fixture).await;
        host.restore_open_tabs();
        host.state.view.vertical_tabs = vertical;
        host.state.view.tab_width = 24;
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        let before = host.runtime.repository.list_sessions().unwrap();
        let (x, y) = if vertical { (22, 3) } else { (63, 1) };
        let plain = lines(&mut host, W, H);
        assert!(!plain.concat().contains('✕'));
        assert!(send(&mut host, Moved, x - 2, y, KeyModifiers::NONE).await);
        assert!(host.awaiting_confirmation_frame());
        let hovered = lines(&mut host, W, H);
        assert_eq!(hovered.concat().matches('✕').count(), 1, "{hovered:?}");
        assert_eq!(hovered.concat().replace('✕', " "), plain.concat());
        for _ in 0..32 {
            assert!(!send(&mut host, Moved, x, y, KeyModifiers::NONE).await);
        }
        assert!(send(&mut host, Down(Left), x, y, KeyModifiers::NONE).await);
        assert_eq!(order(&host), [a, b, c]);
        assert_eq!(lines(&mut host, W, H), hovered);
        assert!(send(&mut host, Up(Left), x, y, KeyModifiers::NONE).await);
        assert_eq!(order(&host), [a, c]);
        assert_eq!(host.session_id, c);
        assert_eq!(host.state.composer.text(), "private gamma");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.tabs.recently_closed().unwrap().id, b);
        assert!(host.awaiting_confirmation_frame());
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(!host.state.busy);
        assert!(!lines(&mut host, W, H).concat().contains('✕'));
        host.tab_action(c, TabAction::Reopen).await;
        assert_eq!(order(&host), [a, b, c]);
        assert_eq!(host.session_id, b);
        assert_eq!(host.state.composer.text(), "private beta");
        // Closing the active tab restores its predecessor, including the caret.
        lines(&mut host, W, H);
        assert!(send(&mut host, Moved, x, y, KeyModifiers::NONE).await);
        assert!(lines(&mut host, W, H).concat().contains('✕'));
        send(&mut host, Down(Left), x, y, KeyModifiers::NONE).await;
        send(&mut host, Up(Left), x, y, KeyModifiers::NONE).await;
        assert_eq!(host.session_id, c);
        assert_eq!(host.state.composer.text(), "private gamma");
        assert_eq!(host.state.composer.cursor(), cursor);
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )))
        .await;
        assert!(!host.state.busy);
        assert_eq!(host.runtime.repository.list_sessions().unwrap(), before);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn hover_close_does_not_redeem_unpainted_or_interrupted_input() {
    let provider = MockAnthropic::start().await;
    for case in [
        "unpainted",
        "up only",
        "wrong cell",
        "wrong button",
        "twice",
        "motion",
        "drag",
        "wheel",
        "modified down",
        "modified up",
        "key",
        "blur",
        "resize",
        "stale geometry",
        "other layout",
        "order",
        "changed label",
        "changed title",
        "redacted",
        "profile",
        "permissions",
        "archived",
        "archived destination",
        "model",
        "busy",
        "secret",
        "epoch",
        "worker",
        "overlay",
        "mouse off",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let (mut host, [a, b, c]) = three(&f).await;
        host.restore_open_tabs();
        let repo = host.runtime.repository.clone();
        let col = if case == "archived destination" {
            95
        } else {
            63
        };
        if case == "archived destination" {
            // The active chat's predecessor was archived in another window.
            repo.set_session_archived(b, true).unwrap();
        }
        lines(&mut host, W, H);
        assert!(at(&mut host, Moved, col).await, "{case}");
        if case != "unpainted" {
            assert!(lines(&mut host, W, H)[1].contains('✕'));
        }
        if case != "up only" {
            let modifiers = if case == "modified down" {
                KeyModifiers::SHIFT
            } else {
                KeyModifiers::NONE
            };
            send(&mut host, Down(Left), col, 1, modifiers).await;
        }
        let mut x = col;
        let mut button = Left;
        let mut modifiers = KeyModifiers::NONE;
        match case {
            "unpainted" | "up only" | "modified down" | "archived destination" => {}
            "wrong cell" => x -= 1,
            "wrong button" => button = Right,
            "twice" | "motion" | "drag" | "wheel" => {
                let kind = match case {
                    "twice" => Down(Left),
                    "motion" => Moved,
                    "drag" => Drag(Left),
                    _ => MouseEventKind::ScrollUp,
                };
                at(&mut host, kind, col).await;
            }
            "modified up" => modifiers = KeyModifiers::CONTROL,
            "key" => {
                host.handle_terminal_event(Event::Key(KeyEvent::new(
                    KeyCode::Left,
                    KeyModifiers::NONE,
                )))
                .await;
            }
            "blur" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(W, H - 1)).await;
            }
            "stale geometry" => {
                lines(&mut host, W + 1, H);
            }
            "other layout" => host.state.view.vertical_tabs = true,
            "order" => host.state.tabs.open.swap(0, 1),
            "changed label" => host.state.tabs.open[1].title = "Renamed".into(),
            "changed title" => {
                repo.update_session_title(b, "Elsewhere").unwrap();
            }
            "redacted" => host.state.tabs.redact_titles(|_| false),
            "profile" => host.runtime.loaded.paths.data_dir = f.workspace.clone(),
            "permissions" => {
                f.write_global_config("[permissions.read]\n'history://search'='deny'\n")
            }
            "archived" => repo.set_session_archived(b, true).unwrap(),
            "model" => host.state.model_id = "another".into(),
            "busy" => host.state.busy = true,
            "secret" => changed_title(&mut host, b, "tui-test-key"),
            "epoch" => host.state.transcript_epoch += 1,
            "worker" => host.state.tabs.open[1].parent = Some(a),
            "overlay" => host.state.open_help(),
            "mouse off" => host.state.view.mouse_capture = false,
            _ => unreachable!(),
        }
        let before = repo.list_sessions().unwrap();
        let expected = order(&host);
        send(&mut host, Up(button), x, 1, modifiers).await;
        assert_eq!(order(&host), expected, "{case}");
        assert!(host.state.tabs.recently_closed().is_none(), "{case}");
        assert_eq!(host.session_id, c, "{case}");
        assert_eq!(host.state.composer.text(), "private gamma", "{case}");
        assert!(host.state.tab_pointer.button_press.is_none());
        assert_eq!(repo.list_sessions().unwrap(), before, "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn hover_close_preserves_plain_clicks_right_click_middle_click_and_compact_rails() {
    let provider = MockAnthropic::start().await;
    for button in [Left, Middle, Right] {
        let f = TuiFixture::new(&provider.base_url);
        let (mut host, [a, b, c]) = three(&f).await;
        host.restore_open_tabs();
        host.state.view.vertical_tabs = true;
        host.state.view.tab_width = 5;
        lines(&mut host, W, H);
        send(&mut host, Moved, 3, 3, KeyModifiers::NONE).await;
        let compact = lines(&mut host, W, H).concat();
        assert!(!compact.contains('✕') && !compact.contains("Beta"));
        host.state.view.vertical_tabs = false;
        lines(&mut host, W, H);
        if button != Left {
            assert!(at(&mut host, Moved, 63).await);
            assert!(lines(&mut host, W, H)[1].contains('✕'));
        }
        click(&mut host, button, 63).await;
        match button {
            Left => {
                assert_eq!(host.session_id, b);
                assert_eq!(order(&host), [a, b, c]);
            }
            Right => {
                assert_eq!(host.session_id, c);
                assert!(
                    matches!(&host.state.overlay,Overlay::Tabs{matches,selected,..} if matches[*selected]==b)
                );
            }
            Middle => {
                assert_eq!(host.session_id, c);
                assert_eq!(order(&host), [a, c]);
            }
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_add_opens_a_fresh_chat_or_the_closed_picker_without_spending_the_draft() {
    use crate::tui::state::TabAction;
    let provider = MockAnthropic::start().await;
    for vertical in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let (mut host, [a, b, c]) = three(&f).await;
        host.restore_open_tabs();
        host.state.view.vertical_tabs = vertical;
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        host.tab_action(c, TabAction::Close(b)).await;
        let count = host.runtime.repository.list_sessions().unwrap().len();
        let point = add_cell(&mut host, vertical);
        for (button, fresh) in [(Right, false), (Left, true)] {
            let (x, y) = point;
            assert!(send(&mut host, Down(button), x, y, KeyModifiers::NONE).await);
            assert_eq!(host.session_id, c);
            assert!(host.state.overlay.is_none());
            assert_eq!(host.state.composer.text(), "private gamma");
            assert_eq!(add_cell(&mut host, vertical), point);
            assert!(send(&mut host, Up(button), x, y, KeyModifiers::NONE).await);
            assert!(host.awaiting_confirmation_frame());
            assert_eq!(
                host.runtime.repository.list_sessions().unwrap().len(),
                count + usize::from(fresh)
            );
            // Release and key typeahead cannot create a second session,
            // switch chats or send a draft before a new frame.
            send(&mut host, Up(button), x, y, KeyModifiers::NONE).await;
            host.handle_terminal_event(Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE,
            )))
            .await;
            host.handle_terminal_event(Event::Key(KeyEvent::new(
                KeyCode::Char('n'),
                KeyModifiers::CONTROL,
            )))
            .await;
            assert_eq!(
                host.runtime.repository.list_sessions().unwrap().len(),
                count + usize::from(fresh)
            );
            if fresh {
                let next = host.session_id;
                assert!(![a, b, c].contains(&next));
                assert_eq!(order(&host), [a, c, next]);
                assert!(host.state.composer.is_empty());
                for ch in "/new".chars() {
                    host.handle_terminal_event(Event::Key(KeyEvent::new(
                        KeyCode::Char(ch),
                        KeyModifiers::NONE,
                    )))
                    .await;
                }
                assert!(matches!(host.state.overlay, Overlay::Slash { .. }));
                host_key_plain(&mut host, KeyCode::Enter).await;
                assert_eq!(host.session_id, next);
                assert_eq!(host.state.composer.text(), "/new");
                host.handle_terminal_event(Event::Key(KeyEvent::new(
                    KeyCode::Enter,
                    KeyModifiers::NONE,
                )))
                .await;
                assert_eq!(host.session_id, next);
                assert_eq!(host.state.composer.text(), "/new");
                assert_eq!(
                    host.runtime.repository.list_sessions().unwrap().len(),
                    count + 1
                );
                lines(&mut host, W, H);
                host.handle_terminal_event(Event::Key(KeyEvent::new(
                    KeyCode::Esc,
                    KeyModifiers::NONE,
                )))
                .await;
                host.tab_action(next, TabAction::Select(c)).await;
            } else {
                assert_eq!(host.session_id, c);
                assert!(
                    matches!(&host.state.overlay, Overlay::Tabs{closed:true,matches,..} if matches == &[b])
                );
                assert!(lines(&mut host, W, H).concat().contains("Beta"));
                host.handle_terminal_event(Event::Key(KeyEvent::new(
                    KeyCode::Esc,
                    KeyModifiers::NONE,
                )))
                .await;
                assert_eq!(add_cell(&mut host, vertical), point);
            }
            assert_eq!(host.session_id, c);
            assert_eq!(host.state.composer.text(), "private gamma");
            assert_eq!(host.state.composer.cursor(), cursor);
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_add_rejects_stale_or_interrupted_clicks_before_creating_or_listing() {
    let provider = MockAnthropic::start().await;
    for (button, search) in [(Left, false), (Right, false), (Left, true)] {
        for reason in [
            "release only",
            "second press",
            "other cell",
            "other button",
            "modifier",
            "drag",
            "wheel",
            "motion",
            "resize",
            "repaint",
            "focus",
            "modal",
            "capture",
            "worker",
            "busy",
            "mini",
            "model",
            "epoch",
            "profile",
            "policy",
            "owner",
            "archive",
            "revision",
            "redacted",
            "order",
            "layout",
        ] {
            let f = TuiFixture::new(&provider.base_url);
            let (mut host, [a, _, c]) = three(&f).await;
            host.restore_open_tabs();
            let repo = host.runtime.repository.clone();
            let vertical = button == Right || search;
            host.state.view.vertical_tabs = vertical;
            let (mut x, y) = if search {
                host.state.view.tab_width = 24;
                (x(&row(&mut host, W, H), "Search"), 1)
            } else {
                add_cell(&mut host, vertical)
            };
            if reason != "release only" {
                assert!(send(&mut host, Down(button), x, y, KeyModifiers::NONE).await);
                assert!(host.state.tab_pointer.button_press.is_some(), "{reason}");
            }
            let mut up = button;
            let mut modifiers = KeyModifiers::NONE;
            match reason {
                "release only" => {}
                "second press" | "drag" | "wheel" | "motion" => {
                    let kind = match reason {
                        "second press" => Down(button),
                        "drag" => Drag(button),
                        "wheel" => MouseEventKind::ScrollDown,
                        _ => Moved,
                    };
                    send(&mut host, kind, x, y, KeyModifiers::NONE).await;
                }
                "other cell" => x += 1,
                "other button" => up = if button == Left { Right } else { Left },
                "modifier" => modifiers = KeyModifiers::SHIFT,
                "resize" => {
                    host.handle_terminal_event(Event::Resize(W + 1, H)).await;
                }
                "repaint" => {
                    lines(&mut host, W + 1, H);
                }
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                }
                "modal" => host.state.open_help(),
                "capture" => host.state.view.mouse_capture = false,
                "worker" => host.state.worker_parent = Some(a),
                "busy" => host.state.busy = true,
                "mini" => host.state.mini_replay = Some(3),
                "model" => host.state.model_id = "another".into(),
                "epoch" => host.state.transcript_epoch += 1,
                "profile" => host.runtime.loaded.paths.data_dir = f.workspace.clone(),
                "policy" => {
                    f.write_global_config("[permissions.read]\n'history://search'='deny'\n")
                }
                "owner" => {
                    repo.move_session_to_workspace(c, "other").unwrap();
                }
                "archive" => repo.set_session_archived(c, true).unwrap(),
                "revision" => {
                    repo.update_session_title(a, "changed").unwrap();
                }
                "redacted" => host.state.tabs.redact_titles(|_| false),
                "order" => host.state.tabs.open.swap(0, 1),
                "layout" => host.state.view.vertical_tabs = !vertical,
                _ => unreachable!(),
            }
            let before = repo.list_sessions().unwrap();
            send(&mut host, Up(up), x, y, modifiers).await;
            assert_eq!(repo.list_sessions().unwrap(), before, "{button:?} {reason}");
            assert!(
                !matches!(host.state.overlay, Overlay::Tabs { .. }),
                "{reason}"
            );
            assert!(
                !matches!(host.state.overlay, Overlay::Sessions { .. }),
                "{reason}"
            );
            assert_eq!(host.session_id, c, "{reason}");
            assert_eq!(host.state.composer.text(), "private gamma", "{reason}");
            assert!(host.state.tab_pointer.button_press.is_none());
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_add_uses_only_free_visible_cells_and_keeps_compact_names_hidden() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, _) = three(&f).await;
    host.restore_open_tabs();
    assert!(row(&mut host, W, H).concat().ends_with(" +      "));
    assert!(!row(&mut host, 96, H).concat().contains('+'));
    host.state.view.mouse_capture = false;
    assert!(!row(&mut host, W, H).concat().contains('+'));
    host.state.view.mouse_capture = true;
    host.state.view.vertical_tabs = true;
    assert!(lines(&mut host, W, H)[5].starts_with(" + New chat "));
    host.state.view.tab_width = 5;
    let frame = lines(&mut host, W, H);
    assert!(frame[5].starts_with(" + "));
    assert!(!frame.concat().contains("Beta"));
    host.state.busy = true;
    assert!(!lines(&mut host, W, H)[5].starts_with(" + "));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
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
async fn tab_picker_wheel_changes_only_focus_and_plain_click_opens_that_exact_row() {
    let provider = MockAnthropic::start().await;
    for vertical in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let (mut host, ids @ [a, b, c]) = three(&fixture).await;
        host.restore_open_tabs();
        host.state.view.vertical_tabs = vertical;
        host.state.browse_tabs(String::new(), Some(c), false);
        let before = lines(&mut host, W, H);
        assert!(before[9].contains("Beta"), "{before:?}");
        assert!(before[7].contains("Wheel to browse · Click to switch"));
        send(
            &mut host,
            MouseEventKind::ScrollUp,
            12,
            9,
            KeyModifiers::NONE,
        )
        .await;
        let after = lines(&mut host, W, H);
        assert!(after[9].contains("›  2"), "{after:?}");
        assert_eq!(host.session_id, c);
        assert_eq!(host.state.composer.text(), "private gamma");
        // Clicking an unselected row activates the painted ID, never the
        // current highlight or the same numeric slot in another list.
        assert!(send(&mut host, Down(Left), 12, 8, KeyModifiers::NONE).await);
        assert_eq!(host.session_id, c);
        lines(&mut host, W, H);
        assert!(send(&mut host, Up(Left), 12, 8, KeyModifiers::NONE).await);
        assert_eq!(host.session_id, a);
        assert_eq!(host.state.composer.text(), "private alpha");
        assert_eq!(order(&host), ids);
        assert!(host.state.tabs.find(b).is_some());
        assert!(host.state.overlay.is_none());
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )))
        .await;
        assert_eq!(host.state.composer.text(), "private alpha");
        assert!(!host.state.busy);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_picker_pages_wrap_at_endpoints_and_wait_for_visible_open_or_closed_rows() {
    use crate::tui::state::TabAction;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let (mut host, [a, b, c]) = three(&fixture).await;
    host.restore_open_tabs();
    host.state.browse_tabs(String::new(), Some(b), false);
    lines(&mut host, W, H);
    send(&mut host, Down(Left), 12, 9, KeyModifiers::NONE).await;
    assert!(host.state.tabs.picker.as_ref().unwrap().waiting());
    assert!(host
        .state
        .tab_button_blocks(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE), false));
    lines(&mut host, W, H);
    assert!(host.state.tabs.picker.as_ref().unwrap().waiting());
    for (key, expected) in [
        (KeyCode::PageDown, a),
        (KeyCode::PageUp, c),
        (KeyCode::Home, a),
        (KeyCode::End, c),
        (KeyCode::Up, b),
    ] {
        host_key_plain(&mut host, key).await;
        assert!(
            matches!(&host.state.overlay, Overlay::Tabs { matches, selected, painted:None,.. } if matches[*selected] == expected),
            "{key:?}"
        );
        assert!(host.state.tabs.picker.is_none() && host.state.tabs.action_frame.is_none());
    }
    send(&mut host, Up(Left), 12, 9, KeyModifiers::NONE).await;
    lines(&mut host, 25, H);
    assert!(host.awaiting_confirmation_frame());
    for key in [KeyCode::Enter, KeyCode::Delete, KeyCode::F(2)] {
        host.handle_terminal_event(Event::Key(KeyEvent::new(key, KeyModifiers::NONE)))
            .await;
    }
    assert!(host.state.tabs.rename.is_none());
    assert!(host.state.accept_overlay_selection().is_empty());
    assert_eq!(order(&host), [a, b, c]);
    assert_eq!(host.session_id, c);
    lines(&mut host, W, H);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, b);
    assert_eq!(host.state.composer.text(), "private beta");
    host.tab_action(b, TabAction::Close(a)).await;
    host.tab_action(b, TabAction::Close(c)).await;
    host.state.browse_tabs(String::new(), None, true);
    lines(&mut host, W, H);
    host_key_plain(&mut host, KeyCode::PageUp).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(order(&host), [b]);
    let rows = lines(&mut host, W, H);
    assert!(rows[10].contains('›') && rows[10].contains("Wide"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, a);
    assert_eq!(host.state.composer.text(), "private alpha");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_picker_reopens_only_a_complete_visible_closed_row_after_a_new_gesture() {
    use crate::tui::state::TabAction;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let (mut host, [a, b, c]) = three(&fixture).await;
    host.restore_open_tabs();
    host.tab_action(c, TabAction::Close(a)).await;
    host.tab_action(c, TabAction::Close(b)).await;
    host.state.browse_tabs(String::new(), None, true);
    let rows = lines(&mut host, W, H);
    assert!(
        rows[9].contains("Beta") && rows[10].contains("Wide"),
        "{rows:?}"
    );
    assert!(rows[8].contains("Wheel to browse · Click to reopen"));
    // A wheel burst and buffered click cannot switch sessions before paint.
    for kind in [
        MouseEventKind::ScrollDown,
        MouseEventKind::ScrollDown,
        Down(Left),
        Up(Left),
    ] {
        send(&mut host, kind, 12, 9, KeyModifiers::NONE).await;
    }
    assert!(host.awaiting_confirmation_frame());
    assert_eq!(order(&host), [c]);
    let rows = lines(&mut host, W, H);
    assert!(rows[10].contains('›'), "{rows:?}");
    assert_eq!(host.session_id, c);
    for kind in [Down(Left), Up(Left)] {
        send(&mut host, kind, 12, 10, KeyModifiers::NONE).await;
    }
    assert_eq!(host.session_id, a);
    assert_eq!(order(&host), [a, c]);
    assert_eq!(host.state.composer.text(), "private alpha");
    assert_eq!(host.state.tabs.recently_closed().unwrap().id, b);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_picker_rejects_interrupted_clicks_and_stale_or_hidden_rows() {
    let provider = MockAnthropic::start().await;
    for reason in [
        "unpainted",
        "release only",
        "modified down",
        "modified up",
        "second down",
        "movement",
        "drag",
        "wheel",
        "other button",
        "other cell",
        "filter",
        "focus",
        "resize",
        "stale size",
        "capture",
        "leader",
        "worker",
        "busy",
        "model",
        "epoch",
        "policy",
        "profile",
        "archive",
        "foreign",
        "revision",
        "redacted",
        "renamed",
        "reorder",
        "layout",
        "overlay",
        "escaped",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let (mut host, [a, b, c]) = three(&fixture).await;
        host.restore_open_tabs();
        host.state.browse_tabs(String::new(), Some(c), false);
        let repo = host.runtime.repository.clone();
        if reason != "unpainted" {
            assert!(lines(&mut host, W, H)[9].contains("Beta"));
        }
        if reason != "release only" {
            let modifiers = if reason == "modified down" {
                KeyModifiers::ALT
            } else {
                KeyModifiers::NONE
            };
            send(&mut host, Down(Left), 12, 9, modifiers).await;
            if !matches!(reason, "unpainted" | "modified down") {
                assert!(
                    host.state
                        .tabs
                        .picker
                        .as_ref()
                        .is_some_and(|frame| frame.pressed.is_some()),
                    "{reason}"
                );
            }
        }
        let mut up = Left;
        let mut x = 12;
        let mut modifiers = KeyModifiers::NONE;
        match reason {
            "unpainted" | "release only" | "modified down" => {}
            "modified up" => modifiers = KeyModifiers::SHIFT,
            "other cell" => x += 1,
            "other button" => up = Right,
            "second down" | "movement" | "drag" | "wheel" => {
                let kind = match reason {
                    "second down" => Down(Left),
                    "movement" => Moved,
                    "drag" => Drag(Left),
                    _ => MouseEventKind::ScrollUp,
                };
                send(&mut host, kind, x, 9, KeyModifiers::NONE).await;
            }
            "filter" => host.state.edit_tab_query(Some("B")),
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(W, H - 1)).await;
            }
            "stale size" => {
                lines(&mut host, W + 1, H);
            }
            "capture" => host.state.view.mouse_capture = false,
            "leader" => host.state.leader_at = Some(Instant::now()),
            "worker" => host.state.worker_parent = Some(a),
            "busy" => host.state.busy = true,
            "model" => host.state.model_id = "another".into(),
            "epoch" => host.state.transcript_epoch += 1,
            "policy" => {
                fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n")
            }
            "profile" => host.runtime.loaded.paths.data_dir = fixture.workspace.clone(),
            "archive" => repo.set_session_archived(b, true).unwrap(),
            "foreign" => {
                repo.move_session_to_workspace(b, "elsewhere").unwrap();
            }
            "revision" => {
                repo.update_session_title(a, "Changed elsewhere").unwrap();
            }
            "redacted" => host.state.tabs.redact_titles(|_| false),
            "renamed" => changed_title(&mut host, b, "New title"),
            "reorder" => host.state.tabs.open.swap(0, 1),
            "layout" => host.state.view.vertical_tabs = !host.state.view.vertical_tabs,
            "overlay" => host.state.open_help(),
            "escaped" => {
                host.state.close_overlay();
                host.state.browse_tabs(String::new(), Some(c), false);
                lines(&mut host, W, H);
            }
            _ => unreachable!(),
        }
        send(&mut host, Up(up), x, 9, modifiers).await;
        assert_eq!(host.session_id, c, "{reason}");
        assert_eq!(host.state.composer.text(), "private gamma", "{reason}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_picker_never_browses_from_hidden_rows_padding_rename_or_an_id_lookup() {
    let provider = MockAnthropic::start().await;
    for reason in [
        "query",
        "footer",
        "padding",
        "outside",
        "modifier",
        "tiny",
        "clipped",
        "private",
        "worker",
        "busy",
        "mouse disabled",
        "rename",
        "literal",
        "unpainted",
        "stale epoch",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let (mut host, [a, b, c]) = three(&fixture).await;
        host.restore_open_tabs();
        host.state.browse_tabs(String::new(), Some(c), false);
        let (mut x, mut y, mut width) = (12, 9, W);
        let mut modifiers = KeyModifiers::NONE;
        match reason {
            "query" => y = 7,
            "footer" => y = 11,
            "padding" => x = 90,
            "outside" => x = 1,
            "modifier" => modifiers = KeyModifiers::CONTROL,
            "tiny" => width = 24,
            "clipped" => changed_title(&mut host, b, &LONG.repeat(2)),
            "private" => host.state.tabs.open[1].title = "Private chat".into(),
            "worker" => host.state.tabs.open[1].parent = Some(a),
            "busy" => host.state.busy = true,
            "mouse disabled" => host.state.view.mouse_capture = false,
            "rename" => {
                lines(&mut host, W, H);
                host.handle_terminal_event(Event::Key(KeyEvent::new(
                    KeyCode::F(2),
                    KeyModifiers::NONE,
                )))
                .await;
                assert!(host.state.tabs.rename.is_some());
            }
            "literal" => host.state.edit_tab_query(Some(&format!("@session:{b}"))),
            "unpainted" | "stale epoch" => {}
            _ => unreachable!(),
        }
        if reason != "unpainted" {
            lines(&mut host, width, H);
        }
        if reason == "stale epoch" {
            host.state.transcript_epoch += 1;
        }
        for kind in [MouseEventKind::ScrollUp, Down(Left), Up(Left)] {
            send(&mut host, kind, x, y, modifiers).await;
        }
        lines(&mut host, width, H);
        let expected = if reason == "literal" { b } else { c };
        assert!(
            matches!(&host.state.overlay,Overlay::Tabs{matches,selected,..} if matches[*selected]==expected),
            "{reason}"
        );
        assert_eq!(
            host.state.tabs.rename.is_some(),
            reason == "rename",
            "{reason}"
        );
        assert_eq!(host.session_id, c, "{reason}");
        assert_eq!(host.state.composer.text(), "private gamma", "{reason}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn drag_preview_moves_only_painted_labels_and_commits_against_the_original_slots() {
    let provider = MockAnthropic::start().await;
    for vertical in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let (mut host, ids @ [a, b, c]) = three(&f).await;
        host.restore_open_tabs();
        host.state.view.vertical_tabs = vertical;
        host.state.view.tab_width = 24;
        let position = |slot: u16| {
            if vertical {
                (5, slot + 2)
            } else {
                (slot * 32 + 5, 1)
            }
        };
        let painted = |host: &mut Host| {
            let rows = lines(host, W, H);
            let labels = if vertical {
                rows[2..5].concat()
            } else {
                rows[1].clone()
            };
            let mut order = ["Wide", "Beta", "Gamma"];
            order.sort_by_key(|title| labels.find(title).unwrap_or_else(|| panic!("{labels}")));
            order
        };
        assert_eq!(painted(&mut host), ["Wide", "Beta", "Gamma"]);
        let before = host.runtime.repository.list_sessions().unwrap();
        let (x, y) = position(0);
        assert!(send(&mut host, Down(Left), x, y, KeyModifiers::NONE).await);
        for (slot, expected) in [
            (2, ["Beta", "Gamma", "Wide"]),
            (1, ["Beta", "Wide", "Gamma"]),
            (0, ["Wide", "Beta", "Gamma"]),
            (2, ["Beta", "Gamma", "Wide"]),
        ] {
            let (x, y) = position(slot);
            assert!(send(&mut host, Drag(Left), x, y, KeyModifiers::NONE).await);
            assert_eq!(painted(&mut host), expected);
            assert_eq!(order(&host), ids);
            assert_eq!(host.session_id, c);
            assert_eq!(host.state.composer.text(), "private gamma");
            assert_eq!(host.runtime.repository.list_sessions().unwrap(), before);
            assert!(host.state.tab_pointer.hover_deadline().is_none());
        }
        let (x, y) = position(2);
        assert!(send(&mut host, Up(Left), x, y, KeyModifiers::NONE).await);
        assert_eq!(order(&host), [b, c, a]);
        assert_eq!(painted(&mut host), ["Beta", "Gamma", "Wide"]);
        assert_eq!(host.session_id, c);
        workspace_shortcut(&mut host, '3').await;
        assert_eq!(host.state.composer.text(), "private alpha");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn drag_preview_never_reuses_a_displaced_cell_after_interrupted_input() {
    let provider = MockAnthropic::start().await;
    for case in [
        "middle",
        "right",
        "modifier",
        "away",
        "motion",
        "wheel",
        "focus",
        "resize",
        "modal",
        "renamed",
        "epoch",
        "wrong slot",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let (mut host, ids) = clipped(&f).await;
        let vertical = case == "wheel";
        host.state.view.vertical_tabs = vertical;
        host.state.view.tab_width = 24;
        let (origin, dest) = if vertical {
            ((4, 2), (22, 4))
        } else {
            ((4, 1), (95, 1))
        };
        let plain = KeyModifiers::NONE;
        lines(&mut host, W, H);
        assert!(send(&mut host, Down(Left), origin.0, origin.1, plain).await);
        assert!(send(&mut host, Drag(Left), dest.0, dest.1, plain).await);
        let view = lines(&mut host, W, H);
        assert!(!view.concat().contains('✕') && !view[0].contains(LONG));
        assert!(host.state.tab_pointer.hover_deadline().is_none());
        let (x, y) = dest;
        match case {
            "middle" | "right" => {
                let button = if case == "middle" { Middle } else { Right };
                send(&mut host, Down(button), x, y, plain).await;
                send(&mut host, Up(button), x, y, plain).await;
            }
            "modifier" => {
                send(&mut host, Up(Left), x, y, KeyModifiers::SHIFT).await;
            }
            "away" => {
                send(&mut host, Drag(Left), x, H - 1, plain).await;
            }
            "motion" => {
                send(&mut host, Moved, x, y, plain).await;
            }
            "wheel" => {
                send(&mut host, MouseEventKind::ScrollDown, x, y, plain).await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(W + 2, H)).await;
            }
            "modal" => host.state.open_help(),
            "renamed" => changed_title(&mut host, ids[1], "Changed"),
            "epoch" => host.state.transcript_epoch += 1,
            "wrong slot" => {
                send(&mut host, Up(Left), 45, 1, plain).await;
            }
            _ => unreachable!(),
        }
        // A late release and an entire click before repaint cannot act on
        // the chat previously underneath the provisional title.
        for kind in [Up(Left), Down(Middle), Up(Middle)] {
            send(&mut host, kind, x, y, plain).await;
        }
        assert_eq!(order(&host), ids, "{case}");
        assert_eq!(host.session_id, ids[2], "{case}");
        assert_eq!(host.state.composer.text(), "private gamma", "{case}");
        assert!(host.state.tabs.recently_closed().is_none(), "{case}");
        assert!(
            !matches!(host.state.overlay, Overlay::Tabs { .. }),
            "{case}"
        );
        assert!(host.state.tab_pointer.hover_deadline().is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn drag_preview_in_a_compact_rail_keeps_titles_private_and_status_with_its_tab() {
    use crate::tui::tabs::Unread;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, [a, b, c]) = vertical(&f).await;
    host.state.view.tab_width = 5;
    host.state.tabs.open[0].unread_kind = Some(Unread::Failed);
    let cells = |host: &mut Host| {
        let screen = lines(host, W, H);
        let rows = [2, 3, 4].map(|row: usize| screen[row].chars().take(4).collect::<String>());
        for title in ["Wide", "Beta", "Gamma"] {
            assert!(!rows.concat().contains(title));
        }
        rows
    };
    let [one, two, three] = cells(&mut host);
    assert!(one.contains('×') && three.contains('>'));
    let plain = KeyModifiers::NONE;
    assert!(send(&mut host, Down(Left), 1, 4, plain).await);
    assert!(send(&mut host, Drag(Left), 1, 2, plain).await);
    assert_eq!(cells(&mut host), [three, one, two]);
    assert_eq!(order(&host), [a, b, c]);
    assert!(send(&mut host, Up(Left), 1, 2, plain).await);
    assert_eq!(order(&host), [c, a, b]);
    assert_eq!(host.state.session_id, Some(c));
    assert_eq!(host.state.composer.text(), "private gamma");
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
    host.state.view.vertical_tabs = true;
    let vertical = lines(&mut host, W, H);
    assert!(
        vertical[2].contains(" ? Live") && vertical[2].contains('*'),
        "{:?}",
        vertical[2]
    );
    let full = host.state.view;
    host.state.view.tab_width = 5;
    host.state.view.colors = crate::tui::theme::ColorMode::Never;
    let compact = lines(&mut host, W, H);
    assert!(
        compact[2].starts_with(" 1?") && compact[3].starts_with(">2*"),
        "{compact:?}"
    );
    assert!(!compact.concat().contains("private live draft"));
    host.state.view = full;
    host.state.view.vertical_tabs = false;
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

fn lines(host: &mut Host, width: u16, height: u16) -> Vec<String> {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .chunks(usize::from(width))
        .map(|row| row.iter().map(|cell| cell.symbol()).collect())
        .collect()
}

async fn vertical(f: &TuiFixture) -> (Host, [Uuid; 3]) {
    let (mut host, ids) = three(f).await;
    host.state.view.vertical_tabs = true;
    host.state.view.save(&f.paths.data_dir, None).unwrap();
    (host, ids)
}

const LONG: &str = "Review Unicode additions and integration tests for the final draft";

// A background rename updates the model without a foreground rename
// success notice (which would independently display the entire title).
fn changed_title(host: &mut Host, id: Uuid, title: &str) {
    let row = host
        .runtime
        .repository
        .update_session_title(id, title)
        .unwrap();
    host.state.tabs.rename(&row);
}

async fn clipped(f: &TuiFixture) -> (Host, [Uuid; 3]) {
    let (mut host, ids) = three(f).await;
    host.restore_open_tabs();
    changed_title(&mut host, ids[0], LONG);
    (host, ids)
}

#[tokio::test]
async fn compact_tab_preview_restores_the_original_frame_and_clamps_inside_the_transcript() {
    use crate::tui::tabs::{Activity, RunState};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let (mut host, ids) = clipped(&fixture).await;
    for _ in 0..3 {
        new_tab(&mut host).await;
    }
    let active = host.session_id;
    changed_title(&mut host, active, "Last tab near the bottom");
    host.state.composer.set_text("still editing");
    host.state.view.vertical_tabs = true;
    host.state.view.tab_width = 5;
    host.state.tabs.running.insert(
        ids[0],
        Activity {
            state: RunState::Question,
            queued: 8,
        },
    );
    let title = format!("{}e\u{301}界Private suffix", "x".repeat(50));
    changed_title(&mut host, ids[0], &title);
    for animations in [true, false] {
        host.state.view.animations = animations;
        host.state.view.compact_tab_preview = true;
        let before = lines(&mut host, W, 12);
        assert!(before[2].starts_with(" 1? │"), "{before:?}");
        assert!(!before.concat().contains("xxx"));
        assert!(!send(&mut host, Moved, 2, 2, KeyModifiers::NONE).await);
        let due = host.state.tab_pointer.hover_deadline().unwrap();
        assert!(!send(&mut host, Moved, 3, 2, KeyModifiers::NONE).await);
        assert_eq!(host.state.tab_pointer.hover_deadline(), Some(due));
        assert!(!host.finish_tab_hover_at((W, 12).into(), due - Duration::from_millis(1)));
        assert_eq!(lines(&mut host, W, 12), before);
        assert!(host.finish_tab_hover_at((W, 12).into(), due));
        let shown = lines(&mut host, W, 12);
        assert_eq!(shown[0], before[0]);
        assert!(
            shown[2].contains(&format!("{}e\u{301}…", "x".repeat(50))),
            "{shown:?}"
        );
        assert!(shown[3].contains("Tab 1 · question"));
        assert!(!shown.concat().contains("Private suffix"));
        assert!(!shown.concat().contains("private alpha"));
        assert!(!format!("{:?}", host.state.tab_pointer).contains("xxx"));
        assert!(host.state.tab_pointer.marquee_deadline().is_none());
        assert!(send(&mut host, Moved, 2, 7, KeyModifiers::NONE).await);
        let due = host.state.tab_pointer.hover_deadline().unwrap();
        assert!(host.finish_tab_hover_at((W, 12).into(), due));
        let bottom = lines(&mut host, W, 12);
        assert!(bottom[5].contains("Last tab near the bottom"), "{bottom:?}");
        assert!(bottom[6].contains("Tab 6 · current"), "{bottom:?}");
        assert_eq!(bottom[8..], before[8..]);
        assert!(send(&mut host, Moved, 90, 5, KeyModifiers::NONE).await);
        assert_eq!(lines(&mut host, W, 12), before);
        assert_eq!(host.state.composer.text(), "still editing");
        assert_eq!(host.session_id, active);
    }
}

#[tokio::test]
async fn compact_tab_preview_never_reuses_a_stale_hidden_or_unreviewed_title() {
    for reason in [
        "secret",
        "redacted",
        "worker",
        "blurred",
        "archived",
        "renamed",
        "policy",
        "later-write",
        "setting",
        "modal",
        "mini",
        "resize",
        "reordered",
        "drag",
        "input",
    ] {
        let f = TuiFixture::new("http://127.0.0.1:1");
        let (mut host, ids) = clipped(&f).await;
        let repo = host.runtime.repository.clone();
        host.state.view.vertical_tabs = true;
        host.state.view.tab_width = 5;
        host.state.view.compact_tab_preview = true;
        if reason == "secret" {
            changed_title(&mut host, ids[0], "Review Unicode tui-test-key");
        }
        let frame = lines(&mut host, W, H);
        assert!(!frame.concat().contains("Review Unicode"));
        assert!(!send(&mut host, Moved, 2, 2, KeyModifiers::NONE).await);
        let due = host.state.tab_pointer.hover_deadline().unwrap();
        match reason {
            "redacted" => host.state.tabs.redact_titles(|_| false),
            "worker" => host.state.tabs.open[0].parent = Some(ids[2]),
            "blurred" => host.state.directory_blurred = true,
            "archived" => repo.set_session_archived(ids[0], true).unwrap(),
            "renamed" => {
                repo.update_session_title(ids[0], "Changed title").unwrap();
            }
            "policy" => f.write_global_config("[permissions.read]\n'history://search'='deny'\n"),
            "later-write" => {
                assert!(host.finish_tab_hover_at((W, H).into(), due));
                assert!(lines(&mut host, W, H).concat().contains("Review Unicode"));
                repo.set_session_archived(ids[0], true).unwrap();
                host.expire_compact_preview();
            }
            "setting" => host.state.view.compact_tab_preview = false,
            "modal" => host.state.open_help(),
            "mini" => host.state.mini_replay = Some(0),
            "resize" => {
                assert!(host.finish_tab_hover_at((W - 1, H).into(), due));
            }
            "reordered" => host.state.tabs.open.swap(0, 1),
            "drag" => {
                send(&mut host, Down(Left), 2, 2, KeyModifiers::NONE).await;
                send(&mut host, Drag(Left), 2, 3, KeyModifiers::NONE).await;
            }
            "input" => host_key_plain(&mut host, KeyCode::Char('!')).await,
            _ => {}
        }
        assert!(!host.finish_tab_hover_at((W, H).into(), due), "{reason}");
        let view = lines(&mut host, W, H).concat();
        for private in [
            "Review Unicode",
            "tui-test-key",
            "private alpha",
            "Changed title",
        ] {
            assert!(!view.contains(private), "{reason}: {view}");
        }
        assert!(
            host.state.tab_pointer.compact_revision().is_none(),
            "{reason}"
        );
        assert!(
            host.state.tab_pointer.hover_deadline().is_none(),
            "{reason}"
        );
        assert_eq!(host.session_id, ids[2]);
    }
}

#[tokio::test]
async fn compact_tab_preview_consumes_covered_input_until_repaint_without_grabbing_tab_clicks() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let (mut host, ids) = clipped(&fixture).await;
    host.state.view.vertical_tabs = true;
    host.state.view.tab_width = 5;
    host.state.view.compact_tab_preview = true;
    for _ in 0..30 {
        host.state
            .push_notice(NoticeKind::Info, "Scroll underneath");
    }
    let baseline = lines(&mut host, W, H);
    assert!(!send(&mut host, Moved, 2, 2, KeyModifiers::NONE).await);
    let due = host.state.tab_pointer.hover_deadline().unwrap();
    assert!(host.finish_tab_hover_at((W, H).into(), due));
    assert!(lines(&mut host, W, H)[2].contains("Review Unicode"));
    for kind in [
        Down(Left),
        Drag(Left),
        Up(Left),
        MouseEventKind::ScrollUp,
        Down(Right),
        Up(Right),
    ] {
        assert!(send(&mut host, kind, 12, 2, KeyModifiers::NONE).await);
        assert!(!host.state.selection.active());
        assert_eq!(host.state.scroll_back, 0);
        assert!(host.state.overlay.is_none());
        assert_eq!(host.session_id, ids[2]);
    }
    assert_eq!(lines(&mut host, W, H), baseline);
    assert!(
        send(
            &mut host,
            MouseEventKind::ScrollUp,
            12,
            2,
            KeyModifiers::NONE
        )
        .await
    );
    assert!(host.state.scroll_back > 0);
    lines(&mut host, W, H);
    assert!(!send(&mut host, Moved, 2, 2, KeyModifiers::NONE).await);
    let due = host.state.tab_pointer.hover_deadline().unwrap();
    assert!(host.finish_tab_hover_at((W, H).into(), due));
    assert!(lines(&mut host, W, H)[2].contains("Review Unicode"));
    assert!(send(&mut host, Down(Left), 2, 2, KeyModifiers::NONE).await);
    assert!(!lines(&mut host, W, H)[2].contains("Review Unicode"));
    assert!(send(&mut host, Up(Left), 2, 2, KeyModifiers::NONE).await);
    assert_eq!(host.session_id, ids[0]);
    assert_eq!(host.state.composer.text(), "private alpha");
}

#[tokio::test]
async fn tab_spinner_steps_in_one_cell_without_input_and_keeps_background_waits_static() {
    use crate::tui::tabs::{Activity, RunState};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let (mut host, ids) = three(&fixture).await;
    host.state.view.vertical_tabs = true;
    host.state.view.tab_width = 5;
    host.state.view.mouse_capture = false;
    host.state.view.animations = true;
    let running = Activity {
        state: RunState::Running,
        queued: 0,
    };
    host.state.tabs.running.insert(ids[0], running);
    host.state.tabs.running.insert(ids[1], running);
    let before = lines(&mut host, W, H);
    let mut due = host.state.tabs.spinner.due.unwrap();
    assert!(!host
        .state
        .tabs
        .spinner
        .advance(due - Duration::from_millis(1)));
    for glyph in "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏".chars() {
        let frame = lines(&mut host, W, H);
        assert_eq!(frame[..2], before[..2]);
        assert!(
            frame[2].starts_with(&format!(" 1{glyph} │")),
            "{}",
            frame[2]
        );
        assert!(
            frame[3].starts_with(&format!(" 2{glyph} │")),
            "{}",
            frame[3]
        );
        assert_eq!(frame[4..], before[4..]);
        assert_eq!(host.state.tabs.spinner.due, Some(due));
        assert!(host.state.tabs.spinner.advance(due));
        assert!(!host.state.tabs.spinner.advance(due));
        assert!(host.state.tabs.spinner.due.is_none());
        host.state.tabs.spinner.painted(None, due);
        due += Duration::from_millis(80);
    }
    assert_eq!(lines(&mut host, W, H), before);
    // Only one redraw after a long suspend, no catch-up burst.
    let late = due + Duration::from_secs(90);
    assert!(host.state.tabs.spinner.advance(late));
    assert!(host.state.tabs.spinner.due.is_none());
    host.state.tabs.spinner.painted(None, late);
    assert_eq!(
        host.state.tabs.spinner.due,
        Some(late + Duration::from_millis(80))
    );
    // A draw that takes longer than a frame leaves time for other work.
    assert!(host
        .state
        .tabs
        .spinner
        .advance(late + Duration::from_millis(80)));
    let painted = late + Duration::from_secs(2);
    assert!(!host.state.tabs.spinner.advance(painted));
    host.state.tabs.spinner.painted(None, painted);
    assert_eq!(
        host.state.tabs.spinner.due,
        Some(painted + Duration::from_millis(80))
    );
    host.state.tabs.running.remove(&ids[1]);
    for (state, marker) in [
        (RunState::Input, '?'),
        (RunState::Question, '?'),
        (RunState::Permission, '!'),
    ] {
        host.state
            .tabs
            .running
            .insert(ids[0], Activity { state, queued: 4 });
        let frame = lines(&mut host, W, H);
        assert!(frame[2].starts_with(&format!(" 1{marker} │")));
        assert!(host.state.tabs.spinner.due.is_none());
        assert!(!host
            .state
            .tabs
            .spinner
            .advance(late + Duration::from_secs(1)));
    }
    host.state.tabs.running.clear();
    lines(&mut host, W, H);
    assert!(host.state.tabs.spinner.due.is_none());
    assert_eq!(host.state.composer.text(), "private gamma");
    assert_eq!(host.state.tick, 0);
    assert_eq!(order(&host), ids);
}

#[tokio::test]
async fn tab_spinner_only_ticks_for_visible_focused_rows_with_animations_enabled() {
    use crate::tui::tabs::{Activity, RunState};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let (mut host, ids) = three(&fixture).await;
    host.state.tabs.running.insert(
        ids[0],
        Activity {
            state: RunState::Running,
            queued: 0,
        },
    );
    host.state.view.vertical_tabs = false;
    host.state.view.animations = true;
    let wide = lines(&mut host, W, H);
    assert!(wide[1].contains("⠋ Wide"), "{}", wide[1]);
    assert!(host.state.tabs.spinner.due.is_some());
    for width in [36, 26] {
        let hidden = lines(&mut host, width, H);
        assert!(!hidden[1].contains("Wide"));
        assert!(host.state.tabs.spinner.due.is_none());
    }
    assert_eq!(lines(&mut host, W, H), wide);
    host.state.view.animations = false;
    let reduced = lines(&mut host, W, H);
    assert!(reduced[1].contains("… Wide"));
    assert!(host.state.tabs.spinner.due.is_none());
    host.state.view.vertical_tabs = true;
    host.state.view.tab_width = 5;
    assert!(lines(&mut host, W, H)[2].starts_with(" 1~ │"));
    assert!(host.state.tabs.spinner.due.is_none());
    host.state.view.animations = true;
    assert!(lines(&mut host, W, H)[2].starts_with(" 1⠋ │"));
    assert!(host.state.tabs.spinner.due.is_some());
    host.handle_terminal_event(Event::FocusLost).await;
    assert!(lines(&mut host, W, H)[2].starts_with(" 1~ │"));
    assert!(host.state.tabs.spinner.due.is_none());
    host.handle_terminal_event(Event::FocusGained).await;
    assert!(lines(&mut host, W, H)[2].starts_with(" 1⠋ │"));
    assert!(host.state.tabs.spinner.due.is_some());
    host.state.overlay = Overlay::Help;
    lines(&mut host, W, H);
    assert!(host.state.tabs.spinner.due.is_none());
    host.state.close_overlay();
    lines(&mut host, W, H);
    assert!(host.state.tabs.spinner.due.is_some());
    host.state.tabs.running.clear();
    lines(&mut host, W, H);
    assert!(host.state.tabs.spinner.due.is_none());
}

#[tokio::test]
async fn tab_spinner_keeps_the_hover_receipt_and_advances_independently_of_the_title() {
    use crate::tui::tabs::{Activity, RunState};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let (mut host, ids) = clipped(&fixture).await;
    host.state.tabs.running.insert(
        ids[0],
        Activity {
            state: RunState::Running,
            queued: 0,
        },
    );
    host.state.view.vertical_tabs = true;
    host.state.view.tab_width = 24;
    host.state.view.animations = true;
    let original = lines(&mut host, W, H);
    assert!(original[2].contains("⠋ Review"));
    send(&mut host, Moved, 8, 2, KeyModifiers::NONE).await;
    let hover = host.state.tab_pointer.hover_deadline().unwrap();
    let step = host.state.tabs.spinner.due.unwrap();
    assert!(host.state.tabs.spinner.advance(step));
    let stepped = lines(&mut host, W, H);
    assert_eq!(stepped[2].replace('⠙', "⠋"), original[2]);
    assert_eq!(host.state.tab_pointer.hover_deadline(), Some(hover));
    assert!(host.finish_tab_hover_at((W, H).into(), hover));
    let title = lines(&mut host, W, H);
    assert!(title[0].contains("Tab 1"));
    let marquee = host.state.tab_pointer.marquee_deadline().unwrap();
    assert!(host.finish_tab_hover_at((W, H).into(), marquee));
    assert!(host.state.tabs.spinner.advance(marquee));
    let scrolled = lines(&mut host, W, H);
    assert!(scrolled[2].contains("⠹ eview") && scrolled[2].contains(" │"));
    assert_eq!(scrolled[0], title[0]);
    assert_eq!(scrolled[3..], title[3..]);
    assert_eq!(host.state.composer.text(), "private gamma");
    assert_eq!(order(&host), ids);
}

#[tokio::test]
async fn tab_marquee_advances_whole_graphemes_once_and_leaves_the_header_and_draft_still() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let (mut host, ids) = clipped(&fixture).await;
    let title = "e\u{301}界Read the complete label without cutting the last word";
    changed_title(&mut host, ids[0], title);
    host.state.view.vertical_tabs = true;
    host.state.view.tab_width = 24;
    host.state.view.animations = true;
    let curs = host.state.composer.cursor();
    let before = lines(&mut host, W, H);
    let (prefix, _) = before[2].split_once("e\u{301}").unwrap();
    assert!(prefix.contains('1'));
    assert!(!send(&mut host, Moved, 7, 2, KeyModifiers::NONE).await);
    let initial = host.state.tab_pointer.hover_deadline().unwrap();
    assert!(host.finish_tab_hover_at((W, H).into(), initial));
    let preview = lines(&mut host, W, H);
    assert!(preview[0].contains("Tab 1"));
    assert_eq!(preview[1..], before[1..]);
    let mut frame = host.state.tab_pointer.marquee_deadline().unwrap();
    assert_eq!(frame - initial, Duration::from_millis(380));
    assert!(!host.finish_tab_hover_at((W, H).into(), frame - Duration::from_millis(1)));
    assert!(!send(&mut host, Moved, 8, 2, KeyModifiers::NONE).await);
    assert_eq!(host.state.tab_pointer.marquee_deadline(), Some(frame));
    let mut wrapped = false;
    let cycle = title.chars().count() - 1 + 3;
    for step in 1..=cycle {
        assert_eq!(host.state.tab_pointer.marquee_deadline(), Some(frame));
        assert!(host.finish_tab_hover_at((W, H).into(), frame));
        let current = lines(&mut host, W, H);
        assert_eq!(current[0..2], preview[0..2]);
        assert_eq!(current[3..], preview[3..]);
        assert!(
            current[2].starts_with(prefix) && current[2].contains(" │"),
            "{}",
            current[2]
        );
        if step == 1 {
            assert!(current[2].starts_with(&format!("{prefix}界")));
        } else if step == 2 {
            assert!(current[2].starts_with(&format!("{prefix}Read the")));
        }
        wrapped |= current[2].contains("· e\u{301}");
        frame += Duration::from_millis(80);
    }
    assert!(wrapped);
    assert_eq!(lines(&mut host, W, H), preview);
    assert!(!send(&mut host, Moved, 8, 2, KeyModifiers::NONE).await);
    assert!(host.state.tab_pointer.marquee_deadline().is_none());
    assert!(send(&mut host, Moved, 80, 12, KeyModifiers::NONE).await);
    assert_eq!(lines(&mut host, W, H), before);
    assert_eq!(host.state.composer.text(), "private gamma");
    assert_eq!(host.state.composer.cursor(), curs);
    assert_eq!(order(&host), ids);
    assert_eq!(host.session_id, ids[2]);
}

#[tokio::test]
async fn tab_marquee_only_starts_for_an_authorized_animated_vertical_label() {
    for change in [
        "horizontal",
        "static",
        "archive",
        "policy",
        "rename",
        "owner",
        "secret",
    ] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let (mut host, ids) = clipped(&fixture).await;
        let vertical = change != "horizontal";
        host.state.view.vertical_tabs = vertical;
        host.state.view.animations = change != "static";
        if change == "secret" {
            changed_title(&mut host, ids[0], &format!("{LONG} tui-test-key"));
        }
        lines(&mut host, W, H);
        send(
            &mut host,
            Moved,
            7,
            if vertical { 2 } else { 1 },
            KeyModifiers::NONE,
        )
        .await;
        assert_eq!(host.finish_tab_hover((W, H).into()), change != "secret");
        let screen = lines(&mut host, W, H);
        if matches!(change, "horizontal" | "static" | "secret") {
            assert_eq!(screen[0].contains("Tab 1"), change != "secret");
            assert!(host.state.tab_pointer.marquee_deadline().is_none());
            continue;
        }
        let due = host.state.tab_pointer.marquee_deadline().unwrap();
        match change {
            "archive" => host
                .runtime
                .repository
                .set_session_archived(ids[0], true)
                .unwrap(),
            "policy" => {
                fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n")
            }
            "rename" => {
                host.runtime
                    .repository
                    .update_session_title(ids[0], "elsewhere")
                    .unwrap();
            }
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            _ => unreachable!(),
        }
        assert!(host.finish_tab_hover_at((W, H).into(), due), "{change}");
        assert!(
            host.state.tab_pointer.marquee_deadline().is_none(),
            "{change}"
        );
        assert!(!lines(&mut host, W, H)[0].contains("Tab 1"));
    }
}

#[tokio::test]
async fn tab_marquee_interrupts_on_input_reflow_or_stale_state_without_losing_close_targets() {
    for change in [
        "leave", "focus", "press", "close", "key", "resize", "redact", "archive", "setting",
    ] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let (mut host, ids) = clipped(&fixture).await;
        host.state.view.vertical_tabs = true;
        host.state.view.animations = true;
        host.state.view.tab_width = 24;
        let before = lines(&mut host, W, H);
        send(&mut host, Moved, 7, 2, KeyModifiers::NONE).await;
        assert!(host.finish_tab_hover((W, H).into()));
        let due = host.state.tab_pointer.marquee_deadline().unwrap();
        assert!(host.finish_tab_hover_at((W, H).into(), due));
        let scrolled = lines(&mut host, W, H);
        assert!(scrolled[2].contains("eview Unicode") && !scrolled[2].contains("Review"));
        let next = host.state.tab_pointer.marquee_deadline().unwrap();
        match change {
            "leave" => {
                send(&mut host, Moved, 80, 10, KeyModifiers::NONE).await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "press" => {
                send(&mut host, Down(Left), 8, 2, KeyModifiers::NONE).await;
                send(&mut host, Drag(Left), 8, 3, KeyModifiers::NONE).await;
            }
            "close" => {
                send(&mut host, Moved, 22, 2, KeyModifiers::NONE).await;
                let close = lines(&mut host, W, H);
                assert!(close[2].contains("✕│"));
                assert_eq!(close[2].replace('✕', " "), scrolled[2]);
                assert!(send(&mut host, Down(Left), 22, 2, KeyModifiers::NONE).await);
                assert!(host.state.tab_pointer.marquee_deadline().is_none());
                assert!(lines(&mut host, W, H)[2].contains("✕│"));
                assert!(send(&mut host, Up(Left), 22, 2, KeyModifiers::NONE).await);
                assert_eq!(order(&host), ids[1..]);
                assert_eq!(host.state.composer.text(), "private gamma");
                continue;
            }
            "key" => host_key_plain(&mut host, KeyCode::Left).await,
            "resize" => {
                host.finish_tab_hover_at((W - 1, H).into(), next);
            }
            "redact" => {
                host.state.tabs.redact_titles(|_| false);
            }
            "archive" => {
                host.runtime
                    .repository
                    .set_session_archived(ids[0], true)
                    .unwrap();
            }
            "setting" => host.state.view.animations = false,
            _ => unreachable!(),
        }
        if host.state.tab_pointer.marquee_deadline().is_some() {
            assert!(host.finish_tab_hover_at((W, H).into(), next));
        }
        assert!(
            host.state.tab_pointer.marquee_deadline().is_none(),
            "{change}"
        );
        let after = lines(&mut host, W, H);
        assert!(!after[0].contains("Tab 1"), "{change}");
        if !matches!(change, "press" | "redact") {
            assert_eq!(after[2], before[2], "{change}");
        }
        assert_eq!(host.state.composer.text(), "private gamma");
        assert_eq!(order(&host), ids);
    }
}

#[tokio::test]
async fn clipped_titles_use_only_left_status_cells_and_settle_once_per_hover() {
    let provider = MockAnthropic::start().await;
    for vertical in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let (mut host, ids) = clipped(&f).await;
        host.state.view.vertical_tabs = vertical;
        host.state.auto_approve = true;
        let y = if vertical { 2 } else { 1 };
        let cursor = host.state.composer.cursor();
        let before = lines(&mut host, W, H);
        assert!(before[y].contains("Review") && before[y].contains('…'));
        assert!(!before.join("\n").contains("final draft"));
        assert!(!send(&mut host, Moved, 7, y as u16, KeyModifiers::NONE).await);
        let deadline = host.state.tab_pointer.hover_deadline().unwrap();
        for i in 0..64 {
            assert!(!send(&mut host, Moved, 7 + i % 3, y as u16, KeyModifiers::NONE).await);
            assert_eq!(host.state.tab_pointer.hover_deadline(), Some(deadline));
        }
        assert_eq!(lines(&mut host, W, H), before);
        assert!(host.finish_tab_hover((W, H).into()));
        let preview = lines(&mut host, W, H);
        assert!(
            preview[0].contains("Tab 1") && preview[0].contains(LONG),
            "{}",
            preview[0]
        );
        assert!(preview[0].contains("AUTO"));
        assert_eq!(preview[1..], before[1..]);
        assert!(!format!("{:?}", host.state.tab_pointer).contains("Review"));
        assert!(!send(&mut host, Moved, 10, y as u16, KeyModifiers::NONE).await);
        assert!(host.state.tab_pointer.hover_deadline().is_none());
        assert!(send(&mut host, Moved, 5, 0, KeyModifiers::NONE).await);
        assert_eq!(lines(&mut host, W, H), before);
        let (x, y) = if vertical { (6, 3) } else { (37, 1) };
        assert!(!send(&mut host, Moved, x, y, KeyModifiers::NONE).await);
        assert!(host.state.tab_pointer.hover_deadline().is_none());
        assert_eq!(host.session_id, ids[2]);
        assert_eq!(order(&host), ids);
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.composer.text(), "private gamma");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn title_preview_requires_the_same_visible_authorized_current_row() {
    let provider = MockAnthropic::start().await;
    for case in [
        "focus",
        "resize",
        "geometry",
        "order",
        "owner",
        "workspace",
        "profile",
        "hidden",
        "worker",
        "redacted",
        "credential",
        "archived",
        "archived-active",
        "moved",
        "renamed",
        "policy",
        "policy-changed",
        "modal",
        "mini",
        "mouse-off",
        "modified",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        if case == "policy" {
            f.write_global_config("[permissions.read]\n'history://search'='deny'\n");
        }
        let (mut host, [id, _, active]) = clipped(&f).await;
        if case == "credential" {
            changed_title(&mut host, id, &format!("{LONG} tui-test-key"));
        }
        let frame = row(&mut host, W, H);
        let col = x(&frame, "Review");
        let modifiers = if case == "modified" {
            KeyModifiers::SHIFT
        } else {
            KeyModifiers::NONE
        };
        assert!(!send(&mut host, Moved, col, 1, modifiers).await);
        let repo = host.runtime.repository.clone();
        match case {
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(90, 15)).await;
            }
            "geometry" => {
                assert!(host.finish_tab_hover((W - 1, H).into()));
            }
            "order" => host.state.tabs.open.swap(0, 1),
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "workspace" => host.state.workspace_root.push("elsewhere"),
            "profile" => host.runtime.loaded.paths.data_dir = f.workspace.clone(),
            "hidden" => host
                .state
                .change_view(crate::tui::display::Setting::Tabs, true),
            "worker" => host.state.tabs.open[0].parent = Some(active),
            "redacted" => host.state.tabs.redact_titles(|_| false),
            "archived" => repo.set_session_archived(id, true).unwrap(),
            "archived-active" => repo.set_session_archived(active, true).unwrap(),
            "moved" => {
                repo.move_session_to_workspace(id, "elsewhere").unwrap();
            }
            "renamed" => {
                repo.update_session_title(id, "replacement").unwrap();
            }
            "policy-changed" => {
                f.write_global_config("[permissions.read]\n'history://search'='deny'\n")
            }
            "modal" => host.state.open_help(),
            "mini" => host.state.mini_replay = Some(0),
            "mouse-off" => host.state.view.mouse_capture = false,
            _ => {}
        }
        assert!(!host.finish_tab_hover((W, H).into()), "{case}");
        let view = lines(&mut host, W, H).join("\n");
        assert!(
            !view.contains("final draft") && !view.contains("tui-test-key"),
            "{case}"
        );
        assert!(host.state.tab_pointer.hover_deadline().is_none());
        assert_eq!(host.session_id, active);
        assert_eq!(host.state.composer.text(), "private gamma");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn preview_never_reveals_mini_or_compact_titles_and_does_not_capture_drags() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, [a, b, c]) = clipped(&f).await;
    host.state.view.vertical_tabs = true;
    host.state.view.tab_width = 5;
    for mini in [Some(0), None] {
        host.state.mini_replay = mini;
        let screen = lines(&mut host, W, H).join("\n");
        assert!(!screen.contains("Review Unicode"));
        send(&mut host, Moved, 2, 2, KeyModifiers::NONE).await;
        assert!(host.state.tab_pointer.hover_deadline().is_none());
    }
    host.state.view.vertical_tabs = false;
    let frame = row(&mut host, W, H);
    let source = x(&frame, "Review");
    let destination = x(&frame, "Gamma");
    assert!(!at(&mut host, Moved, source).await);
    assert!(host.finish_tab_hover((W, H).into()));
    assert!(lines(&mut host, W, H)[0].contains(LONG));
    assert!(at(&mut host, Down(Left), source).await);
    assert!(at(&mut host, Drag(Left), destination).await);
    assert!(!lines(&mut host, W, H)[0].contains(LONG));
    assert!(host.state.tab_pointer.hover_deadline().is_none());
    assert!(at(&mut host, Up(Left), destination).await);
    assert_eq!(order(&host), [b, c, a]);
    assert_eq!(host.state.composer.text(), "private gamma");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn visible_preview_sanitizes_unicode_then_clears_on_reflow_overlay_or_input() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, [id, _, _]) = clipped(&f).await;
    changed_title(
        &mut host,
        id,
        &format!("Review \u{202e}\x1b[2J{} FINISH", "旅".repeat(80)),
    );
    for reason in ["resize", "focus", "modal", "key"] {
        let frame = row(&mut host, W, H);
        let start = x(&frame, "Review");
        assert!(!at(&mut host, Moved, start).await);
        assert!(host.finish_tab_hover((W, H).into()));
        let status = &lines(&mut host, W, H)[0];
        assert!(
            status.contains("Review") && status.contains("…") && status.contains("FINISH"),
            "{status}"
        );
        assert!(!status.contains(['\u{202e}', '\x1b']));
        let mut width = W;
        match reason {
            "resize" => width -= 3,
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "modal" => host.state.open_help(),
            _ => host_key_plain(&mut host, KeyCode::Char('!')).await,
        }
        assert!(
            !lines(&mut host, width, H)[0].contains("FINISH"),
            "{reason}"
        );
        if reason == "modal" {
            host_key_plain(&mut host, KeyCode::Esc).await;
        }
        assert!(!lines(&mut host, W, H)[0].contains("FINISH"), "{reason}");
    }
    assert_eq!(host.state.composer.text(), "private gamma!");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn vertical_layout_keeps_sidebar_scrollbar_drafts_and_horizontal_fallback() {
    use crate::tui::display::Setting;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, _) = three(&f).await;
    assert!(!host.state.view.vertical_tabs);
    assert!(lines(&mut host, W, H)[1].contains("Beta"));
    let cursor = host.state.composer.cursor();
    host.state.change_view(Setting::TabLayout, false);
    let frame = lines(&mut host, W, H);
    assert!(frame[1].contains("Open tabs · 3"));
    for (i, name) in ["Wide", "Beta", "Gamma"].iter().enumerate() {
        assert!(
            frame[i + 2].contains(name) && frame[i + 2].contains('*'),
            "{:?}",
            frame[i + 2]
        );
    }
    assert!(frame.concat().contains("private gamma"));
    assert!(!frame.concat().contains("private beta"));
    assert_eq!(host.state.transcript_width, 64);
    host.state.view.scrollbar = true;
    host.state.view.sidebar = true;
    let wide = lines(&mut host, 158, 30);
    assert!(wide[1].contains("Open tabs") && wide[1].contains("Session usage"));
    assert_eq!(host.state.transcript_width, 158 - 42 - 42 - 1);
    let both = lines(&mut host, 131, 30);
    assert!(both[1].contains("Open tabs") && both[1].contains("Session usage"));
    assert_eq!(host.state.transcript_width, 64);
    let fallback = lines(&mut host, 130, 30);
    assert!(!fallback[1].contains("Open tabs"));
    assert!(fallback[1].contains("Gamma") && fallback[2].contains("Session usage"));
    let narrow = lines(&mut host, 88, 24);
    assert!(!narrow[1].contains("Open tabs") && narrow[1].contains("Gamma"));
    assert!(lines(&mut host, 89, 24)[1].contains("Open tabs"));
    host.state.change_view(Setting::Tabs, true);
    assert!(!lines(&mut host, W, H)[1].contains("Open tabs"));
    host.state.change_view(Setting::Tabs, false);
    assert!(lines(&mut host, W, H)[1].contains("Open tabs"));
    host.state.mini_replay = Some(1);
    assert!(!lines(&mut host, W, H)[1].contains("Open tabs"));
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(host.state.composer.text(), "private gamma");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn vertical_rows_support_drag_picker_close_and_keyboard_reopen() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, [a, b, c]) = vertical(&f).await;
    let plain = KeyModifiers::NONE;
    lines(&mut host, W, H);
    for (x, y) in [(5, 0), (5, 1), (5, 5), (39, 2), (40, 3), (W - 1, 4)] {
        assert!(!send(&mut host, Down(Middle), x, y, plain).await);
    }
    assert!(send(&mut host, Down(Left), 8, 2, plain).await);
    assert!(send(&mut host, Drag(Left), 5, 4, plain).await);
    lines(&mut host, W, H);
    assert!(send(&mut host, Up(Left), 5, 4, plain).await);
    assert_eq!(order(&host), [b, c, a]);
    assert_eq!(host.session_id, c);
    lines(&mut host, W, H);
    assert!(send(&mut host, Down(Left), 7, 2, plain).await);
    assert!(send(&mut host, Up(Left), 7, 2, plain).await);
    assert_eq!(host.session_id, b);
    assert_eq!(host.state.composer.text(), "private beta");
    lines(&mut host, W, H);
    assert!(send(&mut host, Down(Right), 7, 4, plain).await);
    assert!(send(&mut host, Up(Right), 7, 4, plain).await);
    assert!(
        matches!(&host.state.overlay, Overlay::Tabs { selected,matches,.. } if matches[*selected] == a)
    );
    lines(&mut host, W, H);
    host_key(&mut host, KeyCode::Left, KeyModifiers::SHIFT).await;
    assert_eq!(order(&host), [b, a, c]);
    host_key_plain(&mut host, KeyCode::Esc).await;
    lines(&mut host, W, H);
    assert!(send(&mut host, Down(Middle), 7, 3, plain).await);
    assert!(send(&mut host, Up(Middle), 7, 3, plain).await);
    assert_eq!(order(&host), [b, c]);
    workspace_shortcut(&mut host, 'u').await;
    assert_eq!(host.session_id, a);
    assert_eq!(host.state.composer.text(), "private alpha");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn vertical_hits_expire_on_resize_obscured_rows_and_layout_changes() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, ids) = vertical(&f).await;
    let plain = KeyModifiers::NONE;
    for n in 0..5 {
        host.state.view.vertical_tabs = true;
        host.state.view.mouse_capture = true;
        lines(&mut host, W, H);
        assert!(send(&mut host, Down(Left), 8, 2, plain).await);
        assert!(send(&mut host, Drag(Left), 8, 4, plain).await);
        match n {
            0 => {
                host.handle_terminal_event(Event::Resize(74, H)).await;
            }
            1 => {
                lines(&mut host, 74, H);
            }
            2 => host.state.view.vertical_tabs = false,
            3 => host.state.view.mouse_capture = false,
            _ => host.state.open_help(),
        }
        send(&mut host, Up(Left), 8, 4, plain).await;
        assert_eq!(order(&host), ids);
        assert_eq!(host.session_id, ids[2]);
    }
    assert!(matches!(host.state.overlay, Overlay::Help));
    assert_eq!(host.state.composer.text(), "private gamma");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn long_tab_columns_follow_key_selection_without_enabling_hidden_rows() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, _) = vertical(&f).await;
    for i in 4..=10 {
        let id = new_tab(&mut host).await;
        host.rename_session(id, format!("Choice {i}"));
    }
    let ids = order(&host);
    let last = lines(&mut host, W, 12);
    assert!(last[1].contains("Open tabs · 10") && last[1].contains('↑'));
    assert!(last.concat().contains("Choice 10"));
    assert!(!last.concat().contains("Beta"));
    host_key(&mut host, KeyCode::Char('5'), KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, ids[4]);
    let middle = lines(&mut host, W, 12);
    assert!(middle[1].contains('↑') && middle.concat().contains('↓'));
    // The status bar also displays the selected title. Check the actual numbered tab.
    assert!(middle[4].contains("5 Choice 5"), "{middle:?}");
    assert!(!send(&mut host, Down(Left), 6, 1, KeyModifiers::NONE).await);
    assert!(!send(&mut host, Down(Left), 6, 7, KeyModifiers::NONE).await);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn many_tabs(f: &TuiFixture, compact: bool) -> Host {
    let (mut host, _) = vertical(f).await;
    for i in 4..=10 {
        let id = new_tab(&mut host).await;
        host.rename_session(id, format!("Choice {i}"));
    }
    if compact {
        host.state.view.tab_width = 5;
    }
    host.state.composer.set_text("leave this draft alone");
    host
}

fn top(host: &mut Host) -> usize {
    let frame = lines(host, W, 12);
    frame[2]
        .trim_start()
        .trim_start_matches('>')
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap_or_else(|_| panic!("missing tab number {frame:?}"))
}

#[tokio::test]
async fn horizontal_overflow_wheel_keeps_the_transcript_draft_and_active_session_in_place() {
    use MouseEventKind::{ScrollDown, ScrollLeft, ScrollRight, ScrollUp};
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = many_tabs(&f, false).await;
    host.state.view.vertical_tabs = false;
    let ids = order(&host);
    host.state
        .transcript
        .extend((0..40).map(|n| TranscriptEntry::User {
            text: format!("line {n}"),
        }));
    host.state.follow_latest();
    host.state.scroll_up(8);
    let initial = row(&mut host, W, H);
    assert!(initial.concat().contains("‹6") && initial.concat().contains("Choice 10"));
    let old = x(&initial, "Choice 7");
    assert!(at(&mut host, ScrollUp, old).await);
    assert_eq!(host.state.scroll_back, 8);
    assert!(at(&mut host, ScrollLeft, old).await);
    assert!(host.awaiting_confirmation_frame());
    // Buffered input still belongs to the last frame, never to the new slot.
    at(&mut host, Down(Middle), old).await;
    at(&mut host, Up(Middle), old).await;
    let previous = row(&mut host, W, H).concat();
    assert!(
        previous.contains("‹4") && previous.contains("2›") && previous.contains("Choice 5"),
        "{previous}"
    );
    assert!(!previous.contains("Choice 10"));
    assert!(at(&mut host, ScrollRight, old).await);
    assert!(at(&mut host, ScrollDown, old).await);
    assert_eq!(row(&mut host, W, H), initial);
    assert!(!at(&mut host, ScrollDown, old).await);
    assert!(!send(&mut host, ScrollUp, old, 1, KeyModifiers::SHIFT).await);
    assert_eq!(host.state.scroll_back, 8);
    assert_eq!(host.session_id, ids[9]);
    assert_eq!(order(&host), ids);
    assert_eq!(host.state.composer.text(), "leave this draft alone");
    assert!(host.state.tabs.recently_closed().is_none());
    assert!(send(&mut host, ScrollUp, old, 4, KeyModifiers::NONE).await);
    assert!(host.state.scroll_back > 8);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn horizontal_overflow_arrows_reveal_one_slot_even_on_a_single_title_strip() {
    let provider = MockAnthropic::start().await;
    for width in [30, 52] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = many_tabs(&f, true).await;
        // At this width even a compact vertical rail falls back to a strip.
        let ids = order(&host);
        let original = row(&mut host, width, H);
        let first = if width == 30 { "‹9" } else { "‹8" };
        let latest = x(&original, first);
        assert_eq!(latest, 0);
        for offset in [0, 1] {
            assert!(at(&mut host, Down(Left), latest + offset).await);
            assert_eq!(row(&mut host, width, H), original);
            assert!(at(&mut host, Up(Left), latest + offset).await);
            assert!(host.awaiting_confirmation_frame());
            let previous = row(&mut host, width, H);
            assert!(
                previous.concat().contains("Choice 9") && !previous.concat().contains("Choice 10")
            );
            let next = x(&previous, "1›");
            assert!(at(&mut host, Down(Left), next + offset).await);
            assert!(at(&mut host, Up(Left), next + offset).await);
            assert_eq!(row(&mut host, width, H), original);
            assert_eq!(host.session_id, ids[9]);
            assert_eq!(host.state.composer.text(), "leave this draft alone");
            assert_eq!(host.state.scroll_back, 0);
        }
        assert!(at(&mut host, MouseEventKind::ScrollUp, latest).await);
        let previous = row(&mut host, width, H);
        let nine = x(&previous, "Choice 9");
        assert!(at(&mut host, Down(Left), nine).await);
        assert!(at(&mut host, Up(Left), nine).await);
        assert_eq!(host.session_id, ids[8]);
        assert!(row(&mut host, width, H).concat().contains("Choice 9"));
        host_key(&mut host, KeyCode::Char('0'), KeyModifiers::CONTROL).await;
        assert_eq!(host.session_id, ids[9]);
        assert_eq!(row(&mut host, width, H), original);
        assert_eq!(host.state.composer.text(), "leave this draft alone");
        assert_eq!(order(&host), ids);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn horizontal_overflow_rejects_interrupted_clicks_and_requires_a_fresh_layout() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = many_tabs(&f, false).await;
    host.state.view.vertical_tabs = false;
    let ids = order(&host);
    let original = row(&mut host, W, H);
    assert_eq!(x(&original, "‹6"), 0);
    for case in [
        "up only",
        "other",
        "repeat",
        "wrong cell",
        "modified",
        "move",
        "drag",
        "focus",
        "resize",
        "epoch",
        "layout",
    ] {
        if case != "up only" {
            assert!(at(&mut host, Down(Left), 0).await, "{case}");
        }
        match case {
            "other" => {
                at(&mut host, Up(Right), 0).await;
            }
            "repeat" => {
                at(&mut host, Down(Left), 0).await;
            }
            "wrong cell" => {
                at(&mut host, Up(Left), 1).await;
            }
            "modified" => {
                send(&mut host, Up(Left), 0, 1, KeyModifiers::CONTROL).await;
            }
            "move" => {
                at(&mut host, Moved, 5).await;
            }
            "drag" => {
                at(&mut host, Drag(Left), 0).await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "resize" => {
                row(&mut host, 52, H);
            }
            "epoch" => host.state.transcript_epoch += 1,
            "layout" => {
                host.state.view.vertical_tabs = true;
                lines(&mut host, W, H);
                host.state.view.vertical_tabs = false;
            }
            "up only" => {}
            _ => unreachable!(),
        }
        at(&mut host, Up(Left), 0).await;
        assert_eq!(row(&mut host, W, H), original, "{case}");
        assert_eq!(host.session_id, ids[9], "{case}");
    }
    // A round-trip scroll burst must not turn a buffered click into a close.
    assert!(at(&mut host, MouseEventKind::ScrollUp, 4).await);
    assert!(at(&mut host, MouseEventKind::ScrollDown, 4).await);
    assert!(host.awaiting_confirmation_frame());
    at(&mut host, Down(Middle), 4).await;
    at(&mut host, Up(Middle), 4).await;
    assert_eq!(row(&mut host, W, H), original);
    assert!(at(&mut host, MouseEventKind::ScrollLeft, 5).await);
    assert!(row(&mut host, W, H).concat().contains("‹5"));
    host.state.view.vertical_tabs = true;
    assert_eq!(top(&mut host), 6);
    host.state.view.vertical_tabs = false;
    assert_eq!(row(&mut host, W, H), original);
    assert!(host.state.tabs.recently_closed().is_none());
    assert_eq!(order(&host), ids);
    assert_eq!(host.state.composer.text(), "leave this draft alone");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn vertical_wheel_scrolls_only_the_column_even_in_bursts_and_at_either_edge() {
    use MouseEventKind::{ScrollDown, ScrollUp};
    let provider = MockAnthropic::start().await;
    for compact in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = many_tabs(&f, compact).await;
        let ids = order(&host);
        let plain = KeyModifiers::NONE;
        assert_eq!(top(&mut host), 6);
        if !compact {
            assert!(lines(&mut host, W, 12)[7].contains("Ctrl+X T all tabs · Wheel"));
        }
        assert!(!send(&mut host, ScrollDown, 2, 3, plain).await);
        assert_eq!(host.state.scroll_back, 0);
        for row in [1, 3, 7] {
            assert!(send(&mut host, ScrollUp, 2, row, plain).await);
        }
        assert!(host.state.tab_pointer.awaiting_scroll());
        assert!(host.awaiting_confirmation_frame());
        // A press from before the scroll was painted cannot select either
        // the old first row (6) or the still-invisible new first row (3).
        send(&mut host, Down(Left), 2, 2, plain).await;
        send(&mut host, Up(Left), 2, 2, plain).await;
        assert_eq!(host.session_id, ids[9]);
        assert_eq!(top(&mut host), 3);
        assert!(!host.state.tab_pointer.awaiting_scroll());
        assert_eq!(host.state.composer.text(), "leave this draft alone");
        assert_eq!(host.state.scroll_back, 0);
        assert_eq!(ids, order(&host));
        assert!(send(&mut host, ScrollUp, 2, 2, plain).await);
        assert!(send(&mut host, ScrollUp, 2, 2, plain).await);
        assert_eq!(top(&mut host), 1);
        assert!(!send(&mut host, ScrollUp, 2, 2, plain).await);
        assert!(!send(&mut host, ScrollDown, 2, 3, KeyModifiers::SHIFT).await);
        assert_eq!(host.state.scroll_back, 0);
        assert_eq!(top(&mut host), 1);
        assert!(send(&mut host, ScrollDown, 2, 4, plain).await);
        assert_eq!(top(&mut host), 2);
        assert!(send(&mut host, Down(Left), 2, 2, plain).await);
        assert!(send(&mut host, Up(Left), 2, 2, plain).await);
        assert_eq!(host.session_id, ids[1]);
        assert_eq!(host.state.composer.text(), "private beta");
        assert_eq!(top(&mut host), 1);
        for _ in 0..4 {
            assert!(send(&mut host, ScrollDown, 2, 4, plain).await);
        }
        assert_eq!(top(&mut host), 5);
        host_key(&mut host, KeyCode::Char('2'), KeyModifiers::CONTROL).await;
        assert_eq!(host.session_id, ids[1]);
        assert_eq!(top(&mut host), 1);
        host_key(&mut host, KeyCode::Char('9'), KeyModifiers::CONTROL).await;
        assert_eq!(host.session_id, ids[8]);
        assert_eq!(top(&mut host), 6);
        assert_eq!(order(&host), ids);
    }
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn vertical_wheel_preserves_pointer_authority_and_ignores_stale_rows_after_reflow() {
    use MouseEventKind::{ScrollDown, ScrollUp};
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = many_tabs(&f, false).await;
    let ids = order(&host);
    let plain = KeyModifiers::NONE;
    assert_eq!(top(&mut host), 6);
    assert!(host
        .state
        .tab_pointer
        .moved_screen(ratatui::layout::Size::new(W, 13)));
    assert!(!host
        .state
        .tab_pointer
        .moved_screen(ratatui::layout::Size::new(W, 12)));
    assert!(send(&mut host, Down(Left), 4, 2, plain).await);
    assert!(send(&mut host, Drag(Left), 4, 4, plain).await);
    assert!(send(&mut host, ScrollUp, 4, 2, plain).await);
    assert_eq!(top(&mut host), 5);
    send(&mut host, Up(Left), 4, 4, plain).await;
    assert_eq!(order(&host), ids);
    assert_eq!(host.session_id, ids[9]);
    // The separator is owned by this column too, but a wheel cannot
    // finish a resize or leave a stale hit when the viewport changes.
    let border = lines(&mut host, W, 12)[1]
        .chars()
        .position(|c| c == '│')
        .unwrap() as u16;
    assert!(send(&mut host, Down(Left), border, 3, plain).await);
    assert!(send(&mut host, Drag(Left), 8, 3, plain).await);
    assert!(send(&mut host, ScrollUp, border, 3, plain).await);
    assert_eq!(top(&mut host), 4);
    send(&mut host, Up(Left), 8, 3, plain).await;
    assert_eq!(host.state.view.tab_width, 0);
    assert!(send(&mut host, Down(Middle), 4, 2, plain).await);
    host.handle_terminal_event(Event::Resize(W, 24)).await;
    lines(&mut host, W, 24);
    send(&mut host, Up(Middle), 4, 2, plain).await;
    assert_eq!(order(&host), ids);
    assert!(!send(&mut host, ScrollUp, 4, 2, plain).await);
    assert!(!send(&mut host, ScrollDown, 4, 5, plain).await);
    assert_eq!(host.state.scroll_back, 0);
    assert_eq!(top(&mut host), 6);
    host.state.view.mouse_capture = false;
    assert!(!send(&mut host, ScrollUp, 3, 3, plain).await);
    assert_eq!(host.state.scroll_back, 0);
    host.state.view.mouse_capture = true;
    assert_eq!(top(&mut host), 6);
    assert!(send(&mut host, ScrollUp, 3, 3, plain).await);
    assert_eq!(top(&mut host), 5);
    assert!(send(&mut host, ScrollUp, W - 1, 3, plain).await);
    assert!(host.state.scroll_back > 0);
    assert_eq!(top(&mut host), 5);
    host.state
        .transcript
        .extend((0..32).map(|n| crate::tui::state::TranscriptEntry::User {
            text: format!("line {n}"),
        }));
    host.state.follow_latest();
    host.state.scroll_up(8);
    assert_eq!(top(&mut host), 5);
    assert_eq!(host.state.scroll_back, 8);
    assert!(send(&mut host, ScrollDown, 4, 5, plain).await);
    assert_eq!(top(&mut host), 6);
    assert_eq!(host.state.scroll_back, 8);

    // With a horizontal fallback, the same column number is chat again.
    assert!(!lines(&mut host, 80, 12)[1].contains("Open tabs"));
    assert!(send(&mut host, ScrollUp, 4, 3, plain).await);
    assert!(host.state.scroll_back > 8);
    host.state.follow_latest();
    host.state.open_help();
    lines(&mut host, W, 12);
    assert!(host
        .state
        .scroll_tabs(MouseEvent {
            kind: ScrollUp,
            column: 3,
            row: 3,
            modifiers: plain
        })
        .is_none());
    assert_eq!(order(&host), ids);
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn vertical_width_drag_previews_before_commit_and_preserves_profiles_and_drafts() {
    use crate::tui::display::TranscriptDisplay;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, ids) = vertical(&f).await;
    let plain = KeyModifiers::NONE;
    let previous = host.state.view;
    let mut concurrent = previous;
    concurrent.terminal_title = true;
    concurrent.save(&f.paths.data_dir, Some(previous)).unwrap();
    let cursor = host.state.composer.cursor();
    lines(&mut host, W, H);
    assert!(send(&mut host, Down(Left), 39, 3, plain).await);
    assert!(send(&mut host, Drag(Left), 0, 3, plain).await);
    assert!(lines(&mut host, W, H)[1].contains("5 cols"));
    assert_eq!(host.state.view, previous);
    assert_eq!(TranscriptDisplay::load(&f.paths.data_dir), concurrent);
    assert!(send(&mut host, Up(Left), 0, 3, plain).await);
    assert_eq!(host.state.view.tab_width, 5);
    concurrent.tab_width = 5;
    assert_eq!(TranscriptDisplay::load(&f.paths.data_dir), concurrent);
    let compact = lines(&mut host, W, H);
    assert!(
        compact[1].starts_with("Tabs│") && compact[4].starts_with(">3*"),
        "{compact:?}"
    );
    assert!(compact[2].starts_with(" 1*") && !compact[2].contains("Wide"));
    assert_eq!(host.state.transcript_width, 99);
    assert_eq!(host.state.composer.text(), "private gamma");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(order(&host), ids);
    assert_eq!(host.session_id, ids[2]);
    for kind in [Down(Left), Up(Left)] {
        assert!(send(&mut host, kind, 1, 3, plain).await);
    }
    assert_eq!(host.session_id, ids[1]);
    assert_eq!(host.state.composer.text(), "private beta");
    lines(&mut host, 173, 30);
    assert!(at(&mut host, Down(Left), 4).await);
    assert!(at(&mut host, Drag(Left), 131).await);
    assert!(lines(&mut host, 173, 30)[1].starts_with("↔72"));
    assert!(at(&mut host, Up(Left), 131).await);
    assert_eq!(host.state.view.tab_width, 72);
    assert!(lines(&mut host, 173, 30)[1].contains("Open tabs"));
    assert_eq!(host.state.transcript_width, 101);
    host.state.view.sidebar = true;
    host.state.view.scrollbar = true;
    let limited = lines(&mut host, 131, 30);
    assert!(limited[1].contains("Open tabs") && limited[1].contains("Session usage"));
    assert_eq!(host.state.transcript_width, 64);
    let narrow = lines(&mut host, 69, 20);
    assert!(narrow[1].contains("Beta"));
    assert_eq!(host.state.view.tab_width, 72);
    assert_eq!(order(&host), ids);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_resize_requires_an_uninterrupted_matching_press_drag_and_release() {
    use crate::tui::workspace::DirectoryId;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, ids) = vertical(&f).await;
    let file = f.paths.data_dir.join("tui-view.json");
    let original = std::fs::read(&file).unwrap();
    let plain = KeyModifiers::NONE;
    for reason in 0..14 {
        lines(&mut host, W, H);
        assert!(send(&mut host, Down(Left), 39, 3, plain).await);
        if reason != 0 {
            assert!(send(&mut host, Drag(Left), 4, 3, plain).await);
        }
        let mut release = Up(Left);
        let mut modifiers = plain;
        let mut x = 4;
        match reason {
            0 => x = 39,
            1 => x = 5,
            2 => release = Up(Right),
            3 => modifiers = KeyModifiers::SHIFT,
            4 => {
                host.handle_terminal_event(Event::Resize(W, H)).await;
            }
            5 => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            6 => {
                lines(&mut host, W + 10, H);
            }
            7 => {
                send(&mut host, MouseEventKind::ScrollDown, 4, 3, plain).await;
            }
            8 => host.state.view.mouse_capture = false,
            9 => host.state.view.alt_arrow_tabs = true,
            10 => {
                send(&mut host, Drag(Left), 4, H - 1, plain).await;
            }
            11 => {
                let event = MouseEvent {
                    kind: Up(Left),
                    column: 4,
                    row: 3,
                    modifiers: plain,
                };
                assert_eq!(
                    host.state.tab_mouse(event, || Some(DirectoryId {
                        device: u64::MAX,
                        file: u64::MAX
                    })),
                    Some(Vec::new())
                );
            }
            12 => {
                host.state.transcript_epoch = host.state.transcript_epoch.wrapping_add(1);
            }
            _ => host.state.open_help(),
        }
        send(&mut host, release, x, 3, modifiers).await;
        host.state.view.mouse_capture = true;
        host.state.view.alt_arrow_tabs = false;
        assert_eq!(
            host.state.view.tab_width, 0,
            "unexpected resize at {reason}"
        );
        assert_eq!(std::fs::read(&file).unwrap(), original);
        assert_eq!(order(&host), ids);
        assert_eq!(host.session_id, ids[2]);
    }
    assert_eq!(host.state.composer.text(), "private gamma");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tab_width_is_keyboard_accessible_without_mouse_and_keeps_numeric_status() {
    use crate::tui::display::Setting;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, ids) = vertical(&f).await;
    host.state.view.mouse_capture = false;
    host.state.composer.clear();
    submit_draft(&mut host, "/settings tab width").await;
    assert!(
        matches!(&host.state.overlay,Overlay::Settings(menu) if menu.choice()==Some(Setting::TabWidth))
    );
    assert!(lines(&mut host, W, H).concat().contains("Tab width"));
    super::display::press(&mut host, KeyCode::Right).await;
    super::display::press(&mut host, KeyCode::F(3)).await;
    let compact = lines(&mut host, 69, H);
    assert!(
        compact[1].starts_with("Tabs│") && compact[4].starts_with(">3"),
        "{compact:?}"
    );
    assert_eq!(host.state.transcript_width, 64);
    assert_eq!(host.state.view.tab_width, 5);
    assert!(!at(&mut host, Down(Left), 4).await);
    host_key(&mut host, KeyCode::Char('2'), KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, ids[1]);
    assert_eq!(host.state.composer.text(), "private beta");
    assert!(lines(&mut host, 69, H)[3].starts_with(">2*"));
    drop(host);
    assert_eq!(test_host(&f).await.state.view.tab_width, 5);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
