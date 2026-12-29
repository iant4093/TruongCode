use super::*;
use crate::tui::completions::SlashCommand;
use crossterm::event::{KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use opencode_core::{PermissionAction, PermissionRequest};
use ratatui::{backend::TestBackend, buffer::Buffer, Terminal};

pub(super) const DOWN: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
pub(super) const UP: MouseEventKind = MouseEventKind::Up(MouseButton::Left);
pub(super) fn paint(host: &mut Host, w: u16, h: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let screen = term
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap()
        .area
        .as_size();
    host.paint_completions(screen);
    term.backend().buffer().clone()
}
fn label(frame: &Buffer, name: &str) -> (u16, u16) {
    for y in 0..frame.area.height {
        let text: String = (0..frame.area.width)
            .map(|x| frame[(x, y)].symbol())
            .collect();
        if let Some((before, _)) = text.split_once(&format!("/{name} ")) {
            if before.ends_with("  ") || before.ends_with("▸ ") {
                return (before.chars().count() as u16 + 1, y);
            }
        }
    }
    panic!("missing {name}");
}
fn selected(host: &Host) -> &str {
    let Overlay::Slash {
        matches, selected, ..
    } = &host.state.overlay
    else {
        panic!("lost slash menu")
    };
    &host.state.commands[matches[*selected]].name
}
pub(super) fn event(kind: MouseEventKind, (column, row): (u16, u16)) -> Event {
    Event::Mouse(MouseEvent {
        column,
        row,
        kind,
        modifiers: KeyModifiers::NONE,
    })
}
pub(super) async fn click(host: &mut Host, p: (u16, u16)) {
    for kind in [DOWN, UP] {
        host.handle_terminal_event(event(kind, p)).await;
    }
}
pub(super) async fn key(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

const POPUP_PROFILE: &str = r#"{"keybinds":{
    "prompt.autocomplete.prev":["up","ctrl+p"],
    "prompt.autocomplete.next":["down","ctrl+n"],
    "prompt.autocomplete.hide":"f4",
    "prompt.autocomplete.select":"f5",
    "prompt.autocomplete.complete":"f6"
}}"#;

async fn popup_control(host: &mut Host, ch: char) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char(ch),
        KeyModifiers::CONTROL,
    )))
    .await;
}

#[tokio::test]
async fn autocomplete_profile_navigates_only_painted_rows_and_releases_global_keys() {
    use super::file_search::type_query;
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        host.state.mini_replay = mini.then_some(8);
        host.state.view.mouse_capture = false;
        host.state.keymap = serde_json::from_str(POPUP_PROFILE).unwrap();
        host.state.composer.record_prompt("previous");
        type_query(&mut host, "/").await;
        popup_control(&mut host, 'n').await;
        assert_eq!(selected(&host), "plan");
        let frame = paint(&mut host, 140, 30)
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>();
        assert!(
            frame.contains("F5 choose") && frame.contains("F6 fill"),
            "{frame}"
        );
        popup_control(&mut host, 'n').await;
        let second = selected(&host).to_owned();
        assert_ne!(second, "plan");
        popup_control(&mut host, 'p').await;
        assert_eq!(selected(&host), second);
        paint(&mut host, 140, 30);
        popup_control(&mut host, 'p').await;
        assert_eq!(selected(&host), "plan");
        assert_eq!(host.session_id, id);
        paint(&mut host, 140, 30);
        for disabled in [KeyCode::Tab, KeyCode::Enter, KeyCode::Esc] {
            key(&mut host, disabled).await;
            assert_eq!(selected(&host), "plan");
        }
        key(&mut host, KeyCode::F(4)).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "/");
        key(&mut host, KeyCode::Enter).await;
        assert!(host.active_job.is_none() && host.state.overlay.is_none());
        paint(&mut host, 140, 30);
        popup_control(&mut host, 'p').await;
        assert!(matches!(host.state.overlay, Overlay::Palette(_)));
        key(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "/");
        host.state.composer.clear();
        key(&mut host, KeyCode::Up).await;
        assert_eq!(host.state.composer.text(), "previous");
        assert!(host.active_job.is_none());
    }
}

#[tokio::test]
async fn autocomplete_profile_slash_alias_fills_only_then_requires_a_fresh_owned_enter() {
    use super::file_search::type_query;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for mini in [false, true] {
        for alias in [KeyCode::F(5), KeyCode::F(6)] {
            let mut host = test_host(&fixture).await;
            host.state.mini_replay = mini.then_some(8);
            host.state.view.mouse_capture = mini;
            host.state.keymap = serde_json::from_str(POPUP_PROFILE).unwrap();
            type_query(&mut host, "/hel").await;
            paint(&mut host, 120, 28);
            assert_eq!(selected(&host), "help");
            key(&mut host, alias).await;
            assert_eq!(host.state.composer.text(), "/help");
            assert_eq!(selected(&host), "help");
            assert!(host.state.command_input.is_none());
            assert!(host.awaiting_confirmation_frame());
            key(&mut host, KeyCode::Enter).await;
            assert_eq!(selected(&host), "help");
            paint(&mut host, 120, 28);
            for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
                host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                    KeyCode::Enter,
                    KeyModifiers::NONE,
                    kind,
                )))
                .await;
                assert_eq!(selected(&host), "help");
            }
            key(&mut host, KeyCode::Tab).await;
            assert_eq!(selected(&host), "help");
            key(&mut host, KeyCode::Enter).await;
            assert!(matches!(host.state.overlay, Overlay::Help));
            assert!(host.state.composer.history().is_empty() && host.active_job.is_none());
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn autocomplete_profile_rejects_changed_or_protected_drafts_and_unpainted_owners() {
    use super::file_search::type_query;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for case in [
        "replace",
        "command",
        "checkout",
        "resize",
        "consent",
        "repeat",
        "paste",
        "hidden",
        "busy",
        "stale confirmation",
    ] {
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = false;
        host.state.keymap = serde_json::from_str(POPUP_PROFILE).unwrap();
        if case == "paste" {
            host.handle_terminal_event(Event::Paste("/hel".into()))
                .await;
        } else {
            type_query(&mut host, "/hel").await;
        }
        paint(&mut host, if case == "hidden" { 4 } else { 120 }, 28);
        let mut event = KeyEvent::from(KeyCode::F(5));
        match case {
            "replace" => {
                host.state.composer.set_text("/hel");
                host.state.refresh_completion_overlay();
            }
            "command" => {
                let Overlay::Slash {
                    matches, selected, ..
                } = &host.state.overlay
                else {
                    panic!()
                };
                host.state.commands[matches[*selected]]
                    .description
                    .push('x');
            }
            "checkout" => host.checkout_owner = Arc::new(()),
            "resize" => {
                host.handle_terminal_event(Event::Resize(120, 29)).await;
            }
            "consent" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "example".into(),
                description: None,
            }),
            "repeat" => event.kind = KeyEventKind::Repeat,
            "busy" => host.state.busy = true,
            "stale confirmation" => {
                key(&mut host, KeyCode::F(5)).await;
                assert_eq!(host.state.composer.text(), "/help");
                host.state.composer.set_text("/help");
                host.state.refresh_completion_overlay();
                paint(&mut host, 120, 28);
                event = KeyEvent::from(KeyCode::Enter);
            }
            _ => {}
        }
        let before = host.state.composer.text();
        host.handle_terminal_event(Event::Key(event)).await;
        assert_eq!(host.state.composer.text(), before, "{case}");
        assert!(!matches!(host.state.overlay, Overlay::Help), "{case}");
        if case == "consent" {
            assert!(host.state.pending_permission.is_some());
        }
        assert!(host.active_job.is_none() && host.state.composer.history().is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn autocomplete_profile_selects_approved_file_rows_and_completes_folders_without_running_cd()
{
    use super::file_search::{finish, paths, selected_path, type_query};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions]\nread=\"ask\"\n");
    fixture.write_workspace_file("choice-one.txt", "PRIVATE_CONTENT");
    fixture.write_workspace_file("choice-two.txt", "PRIVATE_CONTENT");
    std::fs::create_dir_all(fixture.workspace.join("browse/inside")).unwrap();
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(8);
        host.state.view.mouse_capture = false;
        host.state.keymap = serde_json::from_str(POPUP_PROFILE).unwrap();
        type_query(&mut host, "ask @choice").await;
        host.prepare_file_search(true);
        finish(&mut host).await;
        let first = selected_path(&host).to_owned();
        let frame = paint(&mut host, 120, 28)
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>();
        assert!(
            !frame.contains("PRIVATE_CONTENT") && frame.contains("F5 choose"),
            "{frame}"
        );
        popup_control(&mut host, 'n').await;
        let name = selected_path(&host).to_owned();
        assert_ne!(first, name);
        key(&mut host, KeyCode::F(5)).await;
        assert_eq!(host.state.composer.text(), "ask @choice");
        paint(&mut host, 120, 28);
        key(&mut host, KeyCode::F(5)).await;
        assert_eq!(host.state.composer.text(), format!("ask {name} "));
        assert!(host.state.overlay.is_none() && !host.state.has_files());
        assert!(host.state.context_hint().unwrap().contains(&name));
        key(&mut host, KeyCode::Enter).await;
        assert!(host.active_job.is_none() && host.state.pending_permission.is_none());

        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(8);
        host.state.view.mouse_capture = false;
        host.state.keymap = serde_json::from_str(POPUP_PROFILE).unwrap();
        type_query(&mut host, "/cd br").await;
        host.prepare_file_search(true);
        finish(&mut host).await;
        assert_eq!(paths(&host), ["browse/"]);
        paint(&mut host, 120, 28);
        key(&mut host, KeyCode::F(6)).await;
        assert_eq!(host.state.composer.text(), "/cd browse/");
        finish(&mut host).await;
        assert_eq!(paths(&host), ["browse/inside/"]);
        paint(&mut host, 120, 28);
        key(&mut host, KeyCode::F(5)).await;
        assert_eq!(host.state.composer.text(), "/cd browse/inside/");
        assert!(host.state.overlay.is_none());
        assert!(host
            .runtime
            .repository
            .session_directory(host.session_id, &host.runtime.workspace_key)
            .unwrap()
            .is_none());
        assert!(host.state.composer.history().is_empty() && host.active_job.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn autocomplete_profile_does_not_transfer_confirmation_to_another_project_command() {
    use super::file_search::type_query;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_command("zzaction", "FIRST_TEMPLATE");
    fixture.write_command("zzaction2", "SECOND_TEMPLATE");
    let mut host = test_host(&fixture).await;
    host.state.keymap = serde_json::from_str(POPUP_PROFILE).unwrap();
    type_query(&mut host, "/zzact").await;
    paint(&mut host, 120, 28);
    assert_eq!(selected(&host), "zzaction");
    key(&mut host, KeyCode::F(5)).await;
    assert_eq!(host.state.composer.text(), "/zzaction");
    paint(&mut host, 120, 28);
    popup_control(&mut host, 'n').await;
    assert_eq!(selected(&host), "zzaction2");
    paint(&mut host, 120, 28);
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(selected(&host), "zzaction2");
    assert_eq!(host.state.composer.text(), "/zzaction");
    key(&mut host, KeyCode::F(5)).await;
    assert_eq!(host.state.composer.text(), "/zzaction2");
    let frame = paint(&mut host, 120, 28)
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    assert!(
        frame.contains("confirm fill") && !frame.contains("SECOND_TEMPLATE"),
        "{frame}"
    );
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "SECOND_TEMPLATE");
    assert!(
        host.state.overlay.is_none()
            && !host.state.busy
            && host.state.composer.history().is_empty()
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn autocomplete_profile_native_enter_and_tab_still_require_an_actual_key() {
    use super::file_search::type_query;
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for code in [KeyCode::Enter, KeyCode::Tab] {
        let mut host = test_host(&fixture).await;
        host.state.keymap = serde_json::from_str(
            r#"{"keybinds":{
            "prompt.autocomplete.prev":"up,ctrl+p","prompt.autocomplete.next":"down,ctrl+n",
            "prompt.autocomplete.hide":"escape","prompt.autocomplete.select":"return",
            "prompt.autocomplete.complete":"tab"
        }}"#,
        )
        .unwrap();
        type_query(&mut host, "/hel").await;
        key(&mut host, code).await;
        assert_eq!(selected(&host), "help");
        paint(&mut host, 120, 28);
        host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
            code,
            KeyModifiers::NONE,
            KeyEventKind::Repeat,
        )))
        .await;
        assert_eq!(selected(&host), "help");
        key(&mut host, code).await;
        assert!(matches!(host.state.overlay, Overlay::Help));
    }
}

#[tokio::test]
async fn second_column_help_requires_a_new_unmodified_key_after_click_and_repaint() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for mini in [true, false] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(8);
        host_type(&mut host, "/").await;
        let p = label(&paint(&mut host, 140, 20), "help");
        assert!(p.0 > 64);
        assert_eq!(selected(&host), "plan");
        host.handle_terminal_event(event(DOWN, p)).await;
        assert_eq!(selected(&host), "plan");
        paint(&mut host, 140, 20);
        host.handle_terminal_event(event(UP, p)).await;
        assert_eq!(selected(&host), "help");
        assert!(host.awaiting_confirmation_frame());
        for code in [KeyCode::Enter, KeyCode::Tab] {
            key(&mut host, code).await;
            assert_eq!(selected(&host), "help");
            assert_eq!(host.state.composer.text(), "/");
        }
        let shown = paint(&mut host, 140, 20);
        assert_eq!(shown[(p.0 - 3, p.1)].symbol(), "▸");
        assert!(!host.awaiting_confirmation_frame());
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            let mut enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            enter.kind = kind;
            host.handle_terminal_event(Event::Key(enter)).await;
            assert_eq!(selected(&host), "help");
        }
        key(&mut host, if mini { KeyCode::Tab } else { KeyCode::Enter }).await;
        assert!(matches!(host.state.overlay, Overlay::Help));
        assert!(!host.quitting);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn wheel_moves_the_slash_highlight_without_scrolling_the_transcript_or_confirming() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.state.transcript = (0..75)
        .map(|i| TranscriptEntry::User {
            text: format!("row{i}"),
        })
        .collect();
    host.state.scroll_up(9);
    host_type(&mut host, "/").await;
    let p = label(&paint(&mut host, 106, 18), "build");
    let offset = host.state.scroll_back;
    assert!(offset > 0);
    for (kind, name) in [
        (MouseEventKind::ScrollDown, "build"),
        (MouseEventKind::ScrollUp, "plan"),
    ] {
        host.handle_terminal_event(event(kind, p)).await;
        assert_eq!(selected(&host), name);
        assert!(host.awaiting_confirmation_frame());
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(selected(&host), name);
        paint(&mut host, 106, 18);
        assert_eq!(host.state.scroll_back, offset);
        assert_eq!(host.state.mode, AgentMode::Build);
    }
    host.handle_terminal_event(event(MouseEventKind::ScrollDown, p))
        .await;
    host.handle_terminal_event(event(MouseEventKind::ScrollDown, p))
        .await;
    assert_eq!(selected(&host), "compact");
    assert_eq!(host.state.scroll_back, offset);
    host.handle_terminal_event(event(MouseEventKind::ScrollUp, p))
        .await;
    host.handle_terminal_event(event(MouseEventKind::ScrollUp, p))
        .await;
    assert_eq!(selected(&host), "plan");
    paint(&mut host, 106, 18);
    host.handle_terminal_event(event(MouseEventKind::ScrollUp, (1, 2)))
        .await;
    assert_eq!(selected(&host), "plan");
    assert!(host.state.scroll_back > offset);
    key(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "/");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn stale_unpainted_or_crossed_press_cannot_select_a_verb() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for case in [
        "drag",
        "button",
        "release",
        "shift",
        "stale",
        "different",
        "width",
        "resize",
        "owner",
        "scope",
        "epoch",
        "project",
        "query",
        "capture",
        "focus",
        "job",
        "agent",
        "replaced",
        "protected",
    ] {
        let mut host = test_host(&fixture).await;
        host_type(&mut host, "/").await;
        let p = label(&paint(&mut host, 104, 24), "compact");
        let mut press = event(DOWN, p);
        if let Event::Mouse(ref mut mouse) = press {
            match case {
                "shift" => mouse.modifiers = KeyModifiers::SHIFT,
                "button" => mouse.kind = MouseEventKind::Down(MouseButton::Right),
                "release" => mouse.kind = UP,
                _ => {}
            }
        }
        host.handle_terminal_event(press).await;
        match case {
            "drag" => {
                host.handle_terminal_event(event(MouseEventKind::Drag(MouseButton::Left), p))
                    .await;
            }
            "stale" => host.state.commands[2].description.push_str(" changed"),
            "width" => {
                paint(&mut host, 103, 24);
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(104, 24)).await;
            }
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "scope" => host.checkout_owner = Arc::new(()),
            "epoch" => host.state.transcript_epoch += 1,
            "project" => host.state.workspace_root.push("new"),
            "query" => host.state.composer.set_text("/oth"),
            "capture" => host.state.view.mouse_capture = false,
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "job" => host.job_seq += 1,
            "agent" => host.state.active_agent = Some("different".to_owned()),
            "replaced" => host.state.commands.swap(1, 2),
            "protected" => host.state.composer.mark_clipboard_command(),
            _ => {}
        }
        let end = if case == "different" {
            (p.0, p.1 - 1)
        } else {
            p
        };
        host.handle_terminal_event(event(UP, end)).await;
        assert_eq!(selected(&host), "plan", "{case}");
        assert!(!host.quitting && host.active_job.is_none());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn click_requires_an_intact_template_complete_name_and_current_owner_at_confirmation() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for case in ["ok", "changed", "hidden", "blocked", "owner", "denied"] {
        let mut host = test_host(&fixture).await;
        let mut command = SlashCommand::custom(
            "deliberate-command-choice",
            "Local",
            "never send automatically",
        );
        command.agent = Some("coach".into());
        host.state.commands.insert(1, command);
        host_type(&mut host, "/").await;
        let wide = paint(&mut host, 108, 25);
        let p = label(&wide, "deliberate-command-choice");
        if case == "hidden" {
            let narrow = paint(&mut host, 24, 25);
            assert_eq!(narrow[p].symbol(), "d");
            click(&mut host, p).await;
            assert_eq!(selected(&host), "plan");
            continue;
        }
        click(&mut host, p).await;
        assert_eq!(selected(&host), "deliberate-command-choice");
        assert_eq!(host.state.composer.text(), "/");
        paint(&mut host, 108, 25);
        match case {
            "changed" => host.state.commands[1].template = Some("different command".into()),
            "owner" => host.checkout_owner = Arc::new(()),
            "blocked" => {
                paint(&mut host, 24, 25);
            }
            "denied" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "sample".into(),
                description: None,
            }),
            _ => {}
        }
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(
            host.state.composer.text(),
            if case == "ok" {
                "never send automatically"
            } else {
                "/"
            },
            "{case}"
        );
        assert!(!host.quitting && host.active_job.is_none());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
#[tokio::test]
async fn literal_aliases_and_direct_completion_verbs_remain_keyboard_owned() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for (draft, name) in [
        ("/docs", "help"),
        ("/q", "exit"),
        ("/atta", "attach"),
        ("/goa", "goal"),
        ("/copy", "copy"),
    ] {
        let mut host = test_host(&fixture).await;
        host_type(&mut host, draft).await;
        let screen = paint(&mut host, 114, 28);
        let p = label(&screen, name);
        assert_eq!(screen[(p.0 - 3, p.1)].symbol(), "▸", "{draft}");
        assert_eq!(selected(&host), name, "{draft}");
        let before = host.state.composer.text();
        let typed = host.state.composer.goal_id();
        for _ in 0..2 {
            click(&mut host, p).await;
            assert!(host.awaiting_confirmation_frame());
            key(&mut host, KeyCode::Enter).await;
            paint(&mut host, 114, 28);
            assert_eq!(host.state.composer.text(), before);
            assert_eq!(host.state.composer.goal_id(), typed);
            assert!(
                matches!(host.state.overlay, Overlay::Slash { .. }),
                "after queued Enter {draft}"
            );
            assert_eq!(selected(&host), name);
            assert!(!host.quitting && host.active_job.is_none() && host.active_clipboard.is_none());
        }
        let modified = KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT);
        host.handle_terminal_event(Event::Key(modified)).await;
        assert!(
            matches!(host.state.overlay, Overlay::Slash { .. }),
            "after modified Tab {draft}"
        );
        assert_eq!(selected(&host), name);
        if name == "help" {
            key(&mut host, KeyCode::Enter).await;
            assert!(matches!(host.state.overlay, Overlay::Help));
        } else {
            key(&mut host, KeyCode::Esc).await;
            assert_eq!(host.state.composer.text(), before);
            assert!(!host.quitting);
        }
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn pasted_suffix_or_editor_input_never_redeems_a_pending_mouse_choice() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for paste in [true, false] {
        let mut host = test_host(&fixture).await;
        host_type(&mut host, "/").await;
        let p = label(&paint(&mut host, 114, 27), "help");
        click(&mut host, p).await;
        if paste {
            host.handle_terminal_event(Event::Paste("exit".into()))
                .await;
        } else {
            key(&mut host, KeyCode::Char('q')).await;
        }
        for ctrl in ['s', 'q'] {
            host.handle_terminal_event(Event::Key(KeyEvent::new(
                KeyCode::Char(ctrl),
                KeyModifiers::CONTROL,
            )))
            .await;
        }
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(
            host.state.composer.text(),
            if paste { "/exit" } else { "/q" }
        );
        assert!(!host.quitting && host.active_job.is_none());
        if paste {
            host.state.refresh_completion_overlay();
            let p = label(&paint(&mut host, 114, 27), "exit");
            click(&mut host, p).await;
            assert!(!host.awaiting_confirmation_frame());
        }
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn a_new_question_owns_enter_even_with_a_slash_selection_behind_it() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host_type(&mut host, "/").await;
    let p = label(&paint(&mut host, 115, 29), "help");
    click(&mut host, p).await;
    assert_eq!(selected(&host), "help");
    let prompts: Vec<crate::questions::QuestionPrompt> =
        serde_json::from_value(question_args_one()["questions"].clone()).unwrap();
    let wait = host
        .questions
        .ask(
            host.session_id,
            "question".to_owned(),
            crate::questions::validate_questions(&prompts).unwrap(),
        )
        .unwrap();
    pump_question_events(&mut host);
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    let frame = paint(&mut host, 115, 29);
    assert!(frame
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>()
        .contains("Which area"));
    assert!(host.can_answer_question());
    key(&mut host, KeyCode::Enter).await;
    pump_question_events(&mut host);
    assert!(host.questions.pending().is_empty());
    let crate::questions::QuestionOutcome::Answered(answers) =
        wait.into_receiver().1.try_recv().unwrap()
    else {
        panic!("expected the question answer")
    };
    assert_eq!(answers[0].selected, vec![0]);
    assert_eq!(host.state.composer.text(), "/");
    assert!(!matches!(host.state.overlay, Overlay::Help));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
