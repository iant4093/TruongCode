use super::*;
use crate::tui::keymap::Keymap;
use crossterm::event::KeyEventKind;

fn draw(host: &mut Host) -> String {
    fork_picker::draw(host, 110, 28)
}
async fn hit(host: &mut Host, code: KeyCode, mods: KeyModifiers) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, mods)))
        .await;
}
async fn plain(host: &mut Host, code: KeyCode) {
    hit(host, code, KeyModifiers::NONE).await;
}
async fn filter(host: &mut Host, query: &str) {
    for c in query.chars() {
        plain(host, KeyCode::Char(c)).await;
    }
}
async fn open(host: &mut Host) {
    plain(host, KeyCode::F(3)).await;
    hit(host, KeyCode::Char('k'), KeyModifiers::CONTROL).await;
    assert!(draw(host).contains("Keyboard shortcuts"));
    filter(host, "find sessions").await;
    assert!(draw(host).contains("Default · Find sessions"));
}
async fn review(host: &mut Host) {
    plain(host, KeyCode::Enter).await;
    assert!(draw(host).contains("Press a shortcut"));
    plain(host, KeyCode::F(7)).await;
    let page = draw(host);
    for line in [
        "Replace shortcut",
        "New · F7",
        "Toggle tool details · F7 → Unbound",
        "Enter save",
    ] {
        assert!(page.contains(line), "missing {line} in {page}");
    }
}

#[tokio::test]
async fn recorder_requires_fresh_record_and_save_frames_and_keeps_the_prompt() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let path = fixture.paths.data_dir.join("tui-keys.json");
    let mut host = test_host(&fixture).await;
    host_type(&mut host, "retain this draft").await;
    open(&mut host).await;
    plain(&mut host, KeyCode::Enter).await;
    assert!(host.awaiting_confirmation_frame());
    plain(&mut host, KeyCode::F(4)).await;
    assert!(draw(&mut host).contains("Press a shortcut"));
    plain(&mut host, KeyCode::F(7)).await;
    plain(&mut host, KeyCode::Enter).await;
    assert!(!path.exists());
    assert!(draw(&mut host).contains("New · F7"));
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Enter,
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    )))
    .await;
    assert!(!path.exists());
    plain(&mut host, KeyCode::Enter).await;
    assert!(host.keys_saved);
    assert!(draw(&mut host).contains("Saved for this user"));
    assert_eq!(
        Keymap::read(&fixture.paths.data_dir, &host.runtime.workspace_root).as_ref(),
        Some(&host.state.keymap)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap(),
        serde_json::json!({"session.list":"f7"})
    );
    plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "retain this draft");
    plain(&mut host, KeyCode::F(7)).await;
    assert!(matches!(host.state.overlay, Overlay::Sessions { .. }));
    assert_eq!(host.state.composer.text(), "retain this draft");
}

#[tokio::test]
async fn recorder_disarms_on_paste_focus_resize_interruption_and_external_edits() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let path = fixture.paths.data_dir.join("tui-keys.json");
    let mut host = test_host(&fixture).await;
    open(&mut host).await;
    for n in 0..6 {
        review(&mut host).await;
        match n {
            0 => {
                host.handle_terminal_event(Event::Paste("PRIVATE_KEY_INPUT\r".into()))
                    .await;
            }
            1 => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            2 => {
                host.handle_terminal_event(Event::Resize(79, 25)).await;
            }
            3 => {
                let Overlay::Settings(menu) = &mut host.state.overlay else {
                    panic!()
                };
                menu.check_keys(ratatui::layout::Size::new(110, 27));
            }
            4 => {
                host.state.cancelling = true;
                draw(&mut host);
                host.state.cancelling = false;
            }
            _ => {
                assert!(fork_picker::draw(&mut host, 31, 9).contains("Enlarge"));
                plain(&mut host, KeyCode::Enter).await;
                assert!(!path.exists());
                assert!(draw(&mut host).contains("Enter save"));
                plain(&mut host, KeyCode::Esc).await;
            }
        }
        plain(&mut host, KeyCode::Enter).await;
        assert!(!path.exists());
        let page = draw(&mut host);
        assert!(!page.contains("PRIVATE_KEY_INPUT"));
        assert!(page.contains("Enter replace"), "{page}");
        assert_eq!(host.state.keymap, Keymap::default());
    }
    review(&mut host).await;
    let changed = br#"{"session.new":"ctrl+u"}"#;
    std::fs::write(&path, changed).unwrap();
    plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Not saved"));
    assert_eq!(std::fs::read(path).unwrap(), changed);
    assert_eq!(host.state.keymap, Keymap::default());
    assert!(!host.keys_saved);
}

#[tokio::test]
async fn settings_keys_records_chords_and_resets_one_command_without_losing_others() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let path = fixture.paths.data_dir.join("tui-keys.json");
    host_type(&mut host, "/settings keys").await;
    plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Keyboard shortcuts"));
    assert!(host.state.composer.text().is_empty());
    filter(&mut host, "draft start").await;
    assert!(draw(&mut host).contains("Draft start"));
    plain(&mut host, KeyCode::Enter).await;
    draw(&mut host);
    hit(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
    assert!(draw(&mut host).contains("press the next key"));
    plain(&mut host, KeyCode::Char('y')).await;
    assert!(draw(&mut host).contains("New · Ctrl+X Y"));
    plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Saved for this user"));
    plain(&mut host, KeyCode::Char('+')).await;
    draw(&mut host);
    hit(&mut host, KeyCode::Home, KeyModifiers::CONTROL).await;
    assert!(draw(&mut host).contains("Ctrl+X Y / Ctrl+Home"));
    plain(&mut host, KeyCode::Enter).await;
    draw(&mut host);
    plain(&mut host, KeyCode::Char('-')).await;
    assert!(draw(&mut host).contains("Remove last shortcut"));
    plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Saved for this user"));
    hit(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    filter(&mut host, "draft end").await;
    draw(&mut host);
    plain(&mut host, KeyCode::Enter).await;
    draw(&mut host);
    hit(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
    draw(&mut host);
    plain(&mut host, KeyCode::Char('y')).await;
    assert!(draw(&mut host).contains("Used by Draft start"));
    plain(&mut host, KeyCode::Delete).await;
    assert!(draw(&mut host).contains("Disable shortcuts"));
    plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Saved for this user"));
    hit(&mut host, KeyCode::Char('r'), KeyModifiers::CONTROL).await;
    assert!(draw(&mut host).contains("Restore defaults"));
    plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Saved for this user"));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap(),
        serde_json::json!({"input.buffer.home":"<leader>y"})
    );
}
