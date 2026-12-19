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
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    for i in 0..8 {
        if i > 0 {
            press(&mut host, KeyCode::Down).await;
        }
        press(&mut host, KeyCode::Right).await;
    }
    let preferences = host.state.view;
    assert!(preferences.keep_position);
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
        Overlay::Transcript { selected: 15 }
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
