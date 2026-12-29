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

async fn editor_chord(host: &mut Host, suffix: char) {
    hit(host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
    plain(host, KeyCode::Char(suffix)).await;
}

#[tokio::test]
async fn external_editor_profile_requires_one_physical_activation_for_the_exact_field() {
    for change in 0..12 {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.keymap = serde_json::from_str(r#"{"prompt.editor":"<leader>z"}"#).unwrap();
        filter(&mut host, "visible draft").await;
        let action = TerminalAction::Editor { slash: false };
        host.execute_effect(Effect::Terminal(action)).await;
        assert!(host.terminal_action.is_none() && host.editor_owner.is_none());
        editor_chord(&mut host, 'e').await;
        assert!(host.terminal_action.is_none());
        editor_chord(&mut host, 'z').await;
        assert_eq!(host.terminal_action.take(), Some(action));
        let session_id = host.session_id;
        match change {
            0 => {}
            1 => host.state.composer.set_text("visible draft"),
            2 => host.checkout_owner = Arc::new(()),
            3 => host.state.transcript_epoch += 1,
            4 => host.job_seq += 1,
            5 => host.state.session_id = Some(Uuid::new_v4()),
            6 => host.state.mode = AgentMode::Plan,
            7 => host.state.present_secret_request(PendingSecretRequest {
                id: Uuid::new_v4(),
                session_id,
                call_id: "env".into(),
                created_at: 1,
                name: "TEST_KEY".into(),
                reason: None,
                scope: EnvSecretScope::Project,
            }),
            8 => host.state.overlay = Overlay::Help,
            9 => host.state.busy = true,
            10 => host.state.directory_blurred = true,
            _ => {}
        }
        assert_eq!(
            host.take_editor_owner(change == 11).is_some(),
            change == 0,
            "{change}"
        );
        assert!(host.take_editor_owner(false).is_none());
        assert!(host.state.composer.history().is_empty());
        assert_eq!(host.state.composer.text(), "visible draft");
        assert!(host
            .runtime
            .repository
            .load_messages(session_id)
            .unwrap()
            .is_empty());
    }
}

#[tokio::test]
async fn external_editor_profile_rejects_interrupted_prefixes_repeats_and_hidden_pastes() {
    for change in 0..7 {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        filter(&mut host, "draft").await;
        hit(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
        let mut key = KeyEvent::from(KeyCode::Char('e'));
        match change {
            0 => host.checkout_owner = Arc::new(()),
            1 => host.state.composer.set_text("draft"),
            2 => host.state.transcript_epoch += 1,
            3 => key.kind = KeyEventKind::Repeat,
            4 => host.state.overlay = Overlay::Help,
            5 => {
                host.handle_terminal_event(Event::Paste("one\nhidden\nthree".into()))
                    .await;
                hit(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
            }
            _ => {
                host.handle_terminal_event(Event::Paste("suffix".into()))
                    .await;
            }
        }
        host.handle_terminal_event(Event::Key(key)).await;
        assert!(
            host.terminal_action.is_none() && host.editor_owner.is_none(),
            "{change}"
        );
        assert!(host.state.composer.history().is_empty());
    }
}

#[tokio::test]
async fn external_editor_profile_distinguishes_typed_slash_from_paste_and_startup() {
    for (text, pasted, slash) in [
        ("/editor", false, true),
        ("/editor visible draft", false, true),
        ("visible paste", true, false),
        ("visible\nexpanded\npaste", true, false),
        ("/editor pasted", true, true),
    ] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        if pasted {
            host.state.view.paste_summary = !text.contains('\n');
            host.handle_terminal_event(Event::Paste(text.into())).await;
        } else {
            filter(&mut host, text).await;
        }
        draw(&mut host);
        if slash {
            plain(&mut host, KeyCode::Enter).await;
        } else {
            editor_chord(&mut host, 'e').await;
        }
        if pasted && slash {
            assert!(host.terminal_action.is_none());
            editor_chord(&mut host, 'e').await;
            assert!(host.terminal_action.is_none());
        } else {
            assert_eq!(
                host.terminal_action.take(),
                Some(TerminalAction::Editor { slash }),
                "{text}"
            );
            assert!(host.take_editor_owner(slash).is_some());
        }
        assert_eq!(host.state.composer.text(), text);
        assert!(host.state.composer.history().is_empty());
    }
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.keymap = serde_json::from_str(r#"{"prompt.editor":"<leader>z"}"#).unwrap();
    host.submit_initial("/editor retained").await;
    assert!(host.terminal_action.is_none() && host.editor_owner.is_none());
    assert!(
        matches!(host.state.transcript.last(),Some(TranscriptEntry::Notice{text,..}) if text.contains("Ctrl+X Z") && !text.contains("Ctrl+X E"))
    );
    draw(&mut host);
    editor_chord(&mut host, 'z').await;
    assert_eq!(
        host.terminal_action.take(),
        Some(TerminalAction::Editor { slash: false })
    );
    assert!(host.take_editor_owner(false).is_some());
}

#[tokio::test]
async fn external_editor_profile_keeps_palette_and_picker_confirmation_separate() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.keymap = serde_json::from_str(r#"{"prompt.editor":"<leader>z"}"#).unwrap();
    hit(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    filter(&mut host, "prompt.editor").await;
    let Overlay::Palette(menu) = &host.state.overlay else {
        panic!("palette");
    };
    assert_eq!(menu.rows[0].shortcut_hint(&host.state), "Ctrl+X Z");
    draw(&mut host);
    plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "/editor");
    assert!(host.terminal_action.is_none());
    let screen = draw(&mut host);
    assert!(screen.contains("Ctrl+X Z") && !screen.contains("Ctrl+X E"));
    plain(&mut host, KeyCode::Enter).await;
    assert_eq!(
        host.terminal_action.take(),
        Some(TerminalAction::Editor { slash: true })
    );
    assert!(host.take_editor_owner(true).is_some());
    assert!(host.state.composer.history().is_empty());

    let mut host = test_host(&fixture).await;
    filter(&mut host, "/editor").await;
    let _ = draw(&mut host);
    host.checkout_owner = Arc::new(());
    plain(&mut host, KeyCode::Tab).await;
    assert!(host.terminal_action.is_none());
    assert_eq!(host.state.composer.text(), "/editor");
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

#[tokio::test]
async fn system_toggle_profile_persists_the_five_settings_and_keeps_search_in_the_dialog() {
    use crate::tui::display::{Setting, TranscriptDisplay};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let dir = &fixture.paths.data_dir;
    std::fs::create_dir_all(dir).unwrap();
    let keys = r#"{"keybinds":{"app.toggle.animations":"f5","app.toggle.diffwrap":"f6","app.toggle.file_context":"f7","app.toggle.paste_summary":"f8","terminal.title.toggle":"f9","opencode.settings":"f10"}}"#;
    std::fs::write(dir.join("tui-keys.json"), keys).unwrap();
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("keep my prompt");
    let expected = [
        (5, Setting::Animations, "animations"),
        (6, Setting::Diffs, "diff wrap"),
        (7, Setting::FileContext, "editor context"),
        (8, Setting::PasteSummary, "large pastes"),
        (9, Setting::Title, "window title"),
    ];
    let before = host.state.view;
    for (n, item, _) in expected {
        plain(&mut host, KeyCode::F(n)).await;
        let changed = host.state.view;
        assert_ne!(changed.value(item), before.value(item), "{item:?}");
        assert_eq!(changed, TranscriptDisplay::load(dir));
        host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
            KeyCode::F(n),
            KeyModifiers::NONE,
            KeyEventKind::Repeat,
        )))
        .await;
        assert_eq!(changed, host.state.view);
        assert_eq!(host.state.composer.text(), "keep my prompt");
        assert!(host.active_job.is_none());
    }
    let toggled = host.state.view;
    assert_eq!(toggled.hide_thinking, before.hide_thinking);
    assert_eq!(toggled.hide_tool_details, before.hide_tool_details);
    plain(&mut host, KeyCode::F(10)).await;
    assert!(matches!(host.state.overlay, Overlay::Transcript { .. }));
    for (_, item, query) in expected {
        filter(&mut host, query).await;
        let text = draw(&mut host);
        assert!(
            matches!(&host.state.overlay,Overlay::Settings(menu) if menu.choice()==Some(item)),
            "{query}: {text}"
        );
        assert!(text.contains(item.label()), "{query}: {text}");
        for _ in query.chars() {
            plain(&mut host, KeyCode::Backspace).await;
        }
    }
    filter(&mut host, "review").await;
    assert_eq!(host.state.view, toggled);
    plain(&mut host, KeyCode::Esc).await;
    plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "keep my prompt");
    assert_eq!(TranscriptDisplay::load(dir), toggled);
    assert_eq!(
        std::fs::read_to_string(dir.join("tui-keys.json")).unwrap(),
        keys
    );
}
