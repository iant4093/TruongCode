use super::*;
use crate::tui::display::Setting;

async fn press(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

#[tokio::test]
async fn terminal_settings_persist_bounded_values_and_preserve_drafts_across_shortcuts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file(
        "tui-view.json",
        r#"{"leader_ms":500,"mouse_capture":false}"#,
    );
    let mut host = test_host(&fixture).await;
    assert!(host.state.view.mouse_capture);
    assert_eq!(host.state.view.value(Setting::Leader), "2000 ms");
    host.state.composer.set_text("private unsent text");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    press(&mut host, KeyCode::F(3)).await;
    press(&mut host, KeyCode::PageDown).await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Transcript { selected: 8 }
    ));
    let screen = rendered_screen(&host.state);
    for text in [
        "Scroll on send",
        "Animations",
        "Shortcut hints",
        "Mouse capture",
        "Tab strip",
        "Scroll acceleration",
        "Scroll speed",
        "Ctrl+X timeout",
        "Terminal title",
        "File context",
        "Paste summary",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    for i in 0..11 {
        if i > 0 {
            press(&mut host, KeyCode::Down).await;
        }
        press(&mut host, KeyCode::Right).await;
    }
    let preferences = host.state.view;
    assert!(preferences.keep_position);
    assert!(preferences.terminal_title && !preferences.file_context && !preferences.paste_summary);
    assert!(!preferences.animations && !preferences.prompt_hints && !preferences.mouse_capture);
    assert_eq!(preferences.value(Setting::Speed), "3.25 lines");
    assert_eq!(preferences.value(Setting::Leader), "2250 ms");
    assert_eq!(preferences.value(Setting::Acceleration), "On");
    assert_eq!(preferences.value(Setting::Tabs), "Always");
    press(&mut host, KeyCode::Home).await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Transcript { selected: 0 }
    ));
    press(&mut host, KeyCode::End).await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Transcript { selected: 18 }
    ));
    press(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(host.state.composer.text(), "private unsent text");
    let path = host.runtime.loaded.paths.data_dir.join("tui-view.json");
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("private") && !raw.contains(&host.session_id.to_string()));
    drop(host);
    let mut reopened = test_host(&fixture).await;
    assert_eq!(reopened.state.view, preferences);
    submit_draft(&mut reopened, "/settings").await;
    assert!(matches!(
        reopened.state.overlay,
        Overlay::Transcript { selected: 0 }
    ));
    press(&mut reopened, KeyCode::Char('r')).await;
    press(&mut reopened, KeyCode::Esc).await;
    assert_eq!(reopened.state.view, Default::default());
    assert!(reopened.state.composer.history().is_empty());
    drop(reopened);
    assert_eq!(test_host(&fixture).await.state.view, Default::default());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn settings_alias_honors_custom_commands_and_never_hides_the_tabs_picker() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_command(
        "settings",
        "---\ndescription: Custom settings\n---\nCustom settings prompt",
    );
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/settings").await;
    assert_eq!(host.state.composer.text().trim(), "Custom settings prompt");
    host.state.composer.clear();
    let first = host.session_id;
    host.rename_session(first, "First title".into());
    host.new_session();
    let second = host.session_id;
    assert!(rendered_screen(&host.state).contains("First title"));
    host.state.change_view(Setting::Tabs, true);
    assert!(!rendered_screen(&host.state).contains("First title"));
    workspace_shortcut(&mut host, 't').await;
    assert!(rendered_screen(&host.state).contains("First title"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, first);
    assert_ne!(first, second);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn palette_finds_display_toggles_without_editing_or_sending_drafts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("unsent");
    host.state.composer.move_left();
    for setting in [
        Setting::Animations,
        Setting::Title,
        Setting::FileContext,
        Setting::PasteSummary,
    ] {
        let before = host.state.view;
        host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
        host_type(
            &mut host,
            &format!("toggle {}", setting.label().to_lowercase()),
        )
        .await;
        press(&mut host, KeyCode::Enter).await;
        let Overlay::Transcript { selected } = host.state.overlay else {
            panic!("expected a setting")
        };
        assert_eq!(Setting::ALL[selected], setting);
        assert_eq!(host.state.view, before);
        press(&mut host, KeyCode::Enter).await;
        assert_ne!(host.state.view.value(setting), before.value(setting));
        press(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "unsent");
        assert_eq!(host.state.composer.cursor(), 5);
    }
    let view = host.state.view;
    drop(host);
    assert_eq!(test_host(&fixture).await.state.view, view);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn folded_paste_sends_exact_text_directly_and_from_the_followup_queue() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.rename_session(host.session_id, "Named".into());
    let direct = "    fn main() {\n        print!(\"λ\");\n    }\n";
    host.handle_terminal_event(Event::Paste(direct.into()))
        .await;
    let screen = rendered_screen(&host.state);
    assert!(screen.contains("[Pasted 4 lines]") && screen.contains("Ctrl+X V"));
    assert!(!screen.contains("fn main()"));
    workspace_shortcut(&mut host, 'v').await;
    assert!(rendered_screen(&host.state).contains("fn main()"));
    workspace_shortcut(&mut host, 'v').await;
    assert!(rendered_screen(&host.state).contains("[Pasted 4 lines]"));
    assert_eq!(host.state.composer.text(), direct);
    assert_eq!(host.state.composer.cursor(), direct.chars().count());
    assert!(provider.turn_requests().is_empty());
    press(&mut host, KeyCode::Enter).await;
    let queued = "    queued\n    [Pasted 4 lines]\n    end  ";
    host.handle_terminal_event(Event::Paste(queued.into()))
        .await;
    assert!(rendered_screen(&host.state).contains("[Pasted 3 lines]"));
    host_key(&mut host, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
    for _ in 0..2 {
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    }
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(last_user_text(&request_json(&requests[0])), direct);
    assert_eq!(last_user_text(&request_json(&requests[1])), queued);
    assert_eq!(host.state.composer.history(), [direct, queued]);
    assert!(host.state.context_hint().is_none());
    provider.shutdown();
}

#[tokio::test]
async fn docs_is_offline_until_a_deliberate_key_and_honors_custom_commands() {
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/docs").await;
    assert!(matches!(host.state.overlay, Overlay::Help));
    let screen = rendered_screen(&host.state);
    assert!(screen.contains("Keymap") && screen.contains("README online"));
    host.handle_terminal_event(Event::Paste("o".into())).await;
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        let key = KeyEvent::new_with_kind(KeyCode::Char('o'), KeyModifiers::NONE, kind);
        assert!(host.state.handle_key(key, Instant::now()).is_empty());
    }
    let actions = press_key(&mut host.state, KeyCode::Char('o'));
    assert!(matches!(actions.as_slice(),[Effect::OpenDocs(id)] if *id==host.session_id));
    press(&mut host, KeyCode::Esc).await;
    // No browser is launched by either stale dispatch below.
    for effect in actions {
        host.execute_effect(effect).await;
    }
    host.state.composer.set_text("unsent");
    press(&mut host, KeyCode::F(1)).await;
    host.execute_effect(Effect::OpenDocs(Uuid::new_v4())).await;
    assert!(matches!(host.state.overlay, Overlay::Help));
    press(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "unsent");
    drop(host);
    fixture.write_command(
        "docs",
        "---\ndescription: Custom docs\n---\nCustom docs prompt",
    );
    let mut custom = test_host(&fixture).await;
    submit_draft(&mut custom, "/docs").await;
    assert_eq!(custom.state.composer.text().trim(), "Custom docs prompt");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
