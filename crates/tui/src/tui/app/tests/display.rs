use super::*;
use crate::tui::display::Setting;
#[path = "live_activity.rs"]
mod live_activity;
#[path = "right_padding.rs"]
mod right_padding;

pub(super) async fn press(host: &mut Host, code: KeyCode) {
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
    assert!(matches!(
        host.state.overlay,
        Overlay::Transcript { selected: 18 }
    ));
    assert_eq!(Setting::ALL[18], Setting::PasteSummary);
    let preferences = host.state.view;
    assert!(preferences.keep_position);
    assert!(preferences.terminal_title && !preferences.file_context && !preferences.paste_summary);
    assert!(!preferences.animations && !preferences.prompt_hints && !preferences.mouse_capture);
    assert_eq!(preferences.value(Setting::Speed), "3.25 lines");
    assert_eq!(preferences.value(Setting::Leader), "2250 ms");
    assert_eq!(preferences.value(Setting::Acceleration), "On");
    assert_eq!(preferences.value(Setting::Tabs), "Always");
    assert_eq!(Setting::ALL.len(), 51);
    assert_eq!(Setting::ALL[46], Setting::DiffChat);
    press(&mut host, KeyCode::Home).await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Transcript { selected: 0 }
    ));
    press(&mut host, KeyCode::End).await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Transcript { selected: 50 }
    ));
    assert_eq!(Setting::ALL[50], Setting::Colors);
    press(&mut host, KeyCode::Up).await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Transcript { selected: 49 }
    ));
    assert_eq!(Setting::ALL[49], Setting::TurnSummary);
    for (index, expected) in [
        (48, Setting::EmojiWidth),
        (47, Setting::TurnTokens),
        (46, Setting::DiffChat),
        (45, Setting::DiffSource),
        (44, Setting::CompactTabPreview),
        (43, Setting::DesktopAlerts),
        (42, Setting::TerminalStatus),
        (41, Setting::MiniFooter),
        (40, Setting::MiniReplies),
        (39, Setting::MiniReplay),
        (38, Setting::RememberTabs),
        (37, Setting::FoldPrompts),
        (36, Setting::NewChatLocation),
        (35, Setting::OutputRate),
        (34, Setting::CopySelection),
        (33, Setting::SessionImages),
        (32, Setting::TabWidth),
        (31, Setting::ReviewWrap),
        (30, Setting::CursorBlink),
        (29, Setting::CursorShape),
        (28, Setting::TabLayout),
        (27, Setting::AltArrows),
        (26, Setting::LeaderDigits),
        (25, Setting::ExtraLeader),
    ] {
        press(&mut host, KeyCode::Up).await;
        assert!(
            matches!(host.state.overlay, Overlay::Transcript { selected } if selected == index)
        );
        assert_eq!(Setting::ALL[index], expected);
        assert!(rendered_screen(&host.state).contains(expected.label()));
    }
    press(&mut host, KeyCode::Up).await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Transcript { selected: 24 }
    ));
    assert_eq!(Setting::ALL[24], Setting::Sidebar);
    for (key, index, expected, label) in [
        (KeyCode::Up, 23, Setting::ImagePreviews, "Image previews"),
        (KeyCode::Up, 22, Setting::Bell, "Terminal bell"),
        (KeyCode::Up, 21, Setting::DiffContinuous, "Continuous diff"),
        (KeyCode::Up, 20, Setting::DiffTree, "Diff file tree"),
        (KeyCode::Up, 19, Setting::DiffLayout, "Diff layout"),
        (KeyCode::Up, 18, Setting::PasteSummary, "Paste summary"),
        (KeyCode::Down, 19, Setting::DiffLayout, "Diff layout"),
        (KeyCode::Down, 20, Setting::DiffTree, "Diff file tree"),
        (
            KeyCode::Down,
            21,
            Setting::DiffContinuous,
            "Continuous diff",
        ),
        (KeyCode::Down, 22, Setting::Bell, "Terminal bell"),
        (KeyCode::Down, 23, Setting::ImagePreviews, "Image previews"),
        (KeyCode::Down, 24, Setting::Sidebar, "Session sidebar"),
        (KeyCode::Down, 25, Setting::ExtraLeader, "F11 leader"),
        (KeyCode::Down, 26, Setting::LeaderDigits, "Leader digits"),
        (KeyCode::Down, 27, Setting::AltArrows, "Alt+↑ / ↓"),
        (KeyCode::Down, 28, Setting::TabLayout, "Tab layout"),
        (KeyCode::Down, 29, Setting::CursorShape, "Cursor shape"),
        (KeyCode::Down, 30, Setting::CursorBlink, "Cursor blink"),
        (KeyCode::Down, 31, Setting::ReviewWrap, "Review wrap"),
        (KeyCode::Down, 32, Setting::TabWidth, "Tab width"),
        (KeyCode::Down, 33, Setting::SessionImages, "Session images"),
        (KeyCode::Down, 34, Setting::CopySelection, "Copy selection"),
        (KeyCode::Down, 35, Setting::OutputRate, "Output rate"),
        (
            KeyCode::Down,
            36,
            Setting::NewChatLocation,
            "New chat location",
        ),
        (KeyCode::Down, 37, Setting::FoldPrompts, "Fold prompts"),
        (
            KeyCode::Down,
            38,
            Setting::RememberTabs,
            "Remember open tabs",
        ),
        (KeyCode::Down, 39, Setting::MiniReplay, "Mini replay"),
        (KeyCode::Down, 40, Setting::MiniReplies, "Mini replies"),
        (KeyCode::Down, 41, Setting::MiniFooter, "Mini footer"),
        (
            KeyCode::Down,
            42,
            Setting::TerminalStatus,
            "Terminal status",
        ),
        (KeyCode::Down, 43, Setting::DesktopAlerts, "Desktop alerts"),
        (
            KeyCode::Down,
            44,
            Setting::CompactTabPreview,
            "Compact tab preview",
        ),
        (
            KeyCode::Down,
            45,
            Setting::DiffSource,
            "Default diff source",
        ),
        (KeyCode::Down, 46, Setting::DiffChat, "Diff chat pane"),
        (KeyCode::Down, 47, Setting::TurnTokens, "Turn tokens"),
        (KeyCode::Down, 48, Setting::EmojiWidth, "Prompt emoji width"),
    ] {
        press(&mut host, key).await;
        let Overlay::Transcript { selected } = host.state.overlay else {
            panic!("display settings closed");
        };
        assert_eq!(selected, index);
        assert_eq!(Setting::ALL[selected], expected);
        assert_eq!(Setting::ALL[selected].label(), label);
        assert!(rendered_screen(&host.state).contains(label));
    }
    press(&mut host, KeyCode::Down).await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Transcript { selected: 49 }
    ));
    assert_eq!(Setting::ALL[49], Setting::TurnSummary);
    press(&mut host, KeyCode::End).await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Transcript { selected: 50 }
    ));
    assert_eq!(Setting::ALL[50], Setting::Colors);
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
        Setting::TerminalStatus,
        Setting::DesktopAlerts,
        Setting::FileContext,
        Setting::PasteSummary,
        Setting::DiffLayout,
        Setting::DiffSource,
        Setting::DiffChat,
        Setting::DiffTree,
        Setting::DiffContinuous,
        Setting::ReviewWrap,
        Setting::TabWidth,
        Setting::CompactTabPreview,
        Setting::MiniFooter,
        Setting::CopySelection,
        Setting::OutputRate,
        Setting::TurnTokens,
        Setting::EmojiWidth,
        Setting::NewChatLocation,
        Setting::FoldPrompts,
        Setting::MiniReplay,
        Setting::MiniReplies,
        Setting::SessionImages,
        Setting::Bell,
        Setting::ImagePreviews,
        Setting::TurnSummary,
        Setting::Colors,
        Setting::CursorShape,
        Setting::CursorBlink,
        Setting::Sidebar,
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
async fn repeating_a_folded_paste_sends_one_exact_copy_directly_and_from_the_queue() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.rename_session(host.session_id, "Named".into());
    let direct = "  direct λ\n    code\n    end  ";
    let queued = "  queued 🦀\n    code\n    end  ";
    for (index, block) in [direct, queued].into_iter().enumerate() {
        host.handle_terminal_event(Event::Paste(block.into())).await;
        assert!(rendered_screen(&host.state).contains("[Pasted 3 lines]"));
        host.handle_terminal_event(Event::Paste(block.into())).await;
        let screen = rendered_screen(&host.state);
        assert!(!screen.contains("[Pasted 3 lines]") && screen.contains("Ctrl+X V fold paste"));
        assert_eq!(host.state.composer.text(), block);
        assert_eq!(host.state.composer.cursor(), block.chars().count());
        if index == 0 {
            assert!(provider.turn_requests().is_empty());
            press(&mut host, KeyCode::Enter).await;
        } else {
            host_key(&mut host, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
        }
    }
    for _ in 0..2 {
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    }
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(last_user_text(&request_json(&requests[0])), direct);
    assert_eq!(last_user_text(&request_json(&requests[1])), queued);
    assert_eq!(host.state.composer.history(), [direct, queued]);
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

async fn settings_ctrl(host: &mut Host, ch: char) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char(ch),
        KeyModifiers::CONTROL,
    )))
    .await;
}

fn settings_screen(host: &mut Host) -> String {
    fork_picker::draw(host, 104, 30)
}

#[tokio::test]
async fn compact_tab_preview_is_local_consent_merged_only_on_an_explicit_change() {
    use crate::tui::display::TranscriptDisplay;
    let f = TuiFixture::new("http://127.0.0.1:1");
    f.write_workspace_file("tui-view.json", r#"{"compact_tab_preview":true}"#);
    let mut host = test_host(&f).await;
    let original = host.state.view;
    assert!(!original.compact_tab_preview);
    host.state.composer.set_text("editable draft");
    for enabled in [true, false] {
        press(&mut host, KeyCode::F(3)).await;
        press(&mut host, KeyCode::Char('/')).await;
        host_type(&mut host, "tab hover").await;
        assert!(settings_screen(&mut host).contains("Compact tab preview"));
        press(&mut host, KeyCode::Enter).await;
        let Overlay::Transcript { selected } = host.state.overlay else {
            panic!("missing selection")
        };
        assert_eq!(Setting::ALL[selected], Setting::CompactTabPreview);
        press(&mut host, KeyCode::Right).await;
        press(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.view.compact_tab_preview, enabled);
        let mut concurrent = original;
        concurrent.tab_width = 5;
        concurrent.save(&f.paths.data_dir, Some(original)).unwrap();
        let saved = TranscriptDisplay::load(&f.paths.data_dir);
        assert_eq!(saved.compact_tab_preview, enabled);
        assert_eq!(saved.tab_width, 5);
        assert_eq!(test_host(&f).await.state.view.compact_tab_preview, enabled);
        assert_eq!(host.state.composer.text(), "editable draft");
        let raw = std::fs::read_to_string(f.paths.data_dir.join("tui-view.json")).unwrap();
        assert_eq!(raw.contains("compact_tab_preview"), enabled);
        assert!(!raw.contains("editable draft"));
    }
}

#[tokio::test]
async fn settings_action_id_identifies_only_exact_or_unique_canonical_settings() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let prefs = fixture.paths.data_dir.join("tui-view.json");
    host.state.composer.set_text("keep the draft λ");
    host.state.composer.move_left();
    let draft = host.state.composer.clone();
    let view = host.state.view;
    let matches = |query| {
        Setting::ALL
            .into_iter()
            .filter(|s| s.score(query).is_some())
            .collect::<Vec<_>>()
    };
    for (query, expected) in [
        ("session.toggle.exploration_grouping", Setting::Exploration),
        ("session.toggle.expl", Setting::Exploration),
        ("session.toggle.scrollbar", Setting::Scrollbar),
        ("session.toggle.sc", Setting::Scrollbar),
        ("session.verbosity.cycle", Setting::Verbosity),
        ("session.verb", Setting::Verbosity),
    ] {
        assert_eq!(matches(query), [expected], "{query}");
        press(&mut host, KeyCode::F(3)).await;
        press(&mut host, KeyCode::Char('/')).await;
        host_type(&mut host, query).await;
        let screen = settings_screen(&mut host);
        assert!(screen.contains(expected.label()), "{screen}");
        press(&mut host, KeyCode::Enter).await;
        let Overlay::Transcript { selected } = host.state.overlay else {
            panic!("expected settings for {query}")
        };
        assert_eq!(Setting::ALL[selected], expected, "{query}");
        press(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.view, view);
    }
    for query in [
        "session.",
        "session.toggle.",
        "session.toggle.thinking",
        "session.toggle.scrollbar.extra",
        "session.verbosity..cycle",
        "session.toggle.exploration_groupinGG",
    ] {
        assert!(matches(query).is_empty(), "{query}");
    }
    assert_eq!(host.state.composer.text(), draft.text());
    assert_eq!(host.state.composer.cursor(), draft.cursor());
    assert!(!prefs.exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn visibility_shortcuts_apply_only_the_configured_setting_and_persist_that_change() {
    use crate::tui::display::TranscriptDisplay;
    let f = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&f).await;
    let mut expected = host.state.view;
    host.state.composer.set_text("draft λ");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    for (profile, first, second) in [
        ("{}", 6, 7),
        (
            r#"{"session.thinking.toggle":"f7","session.tool.details":"f6"}"#,
            7,
            6,
        ),
        (
            r#"{"session.toggle.thinking":"f4","session.tool.details":"f5"}"#,
            4,
            5,
        ),
    ] {
        host.state.keymap = serde_json::from_str(profile).unwrap();
        press(&mut host, KeyCode::F(3)).await;
        let screen = settings_screen(&mut host);
        assert!(screen.contains(&format!("Thinking · F{first}")));
        assert!(screen.contains(&format!("Tool details · F{second}")));
        press(&mut host, KeyCode::F(first)).await;
        expected.hide_thinking = !expected.hide_thinking;
        assert_eq!(host.state.view, expected);
        assert_eq!(TranscriptDisplay::load(&f.paths.data_dir), expected);
        press(&mut host, KeyCode::F(second)).await;
        expected.hide_tool_details = !expected.hide_tool_details;
        assert_eq!(host.state.view, expected);
        assert_eq!(TranscriptDisplay::load(&f.paths.data_dir), expected);

        press(&mut host, KeyCode::Char('/')).await;
        host_type(&mut host, "session.thinking.toggle").await;
        assert!(settings_screen(&mut host).contains("1 match"));
        press(&mut host, KeyCode::F(first)).await;
        assert!(settings_screen(&mut host).contains("1 match"));
        settings_ctrl(&mut host, 'r').await;
        assert!(settings_screen(&mut host).contains("Reset one setting"));
        press(&mut host, KeyCode::F(second)).await;
        assert!(settings_screen(&mut host).contains("Reset one setting"));
        press(&mut host, KeyCode::Esc).await;
        press(&mut host, KeyCode::F(3)).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.view, expected);
        assert_eq!(TranscriptDisplay::load(&f.paths.data_dir), expected);
        assert_eq!(host.state.composer.text(), "draft λ");
        assert_eq!(host.state.composer.cursor(), cursor);
    }
}

#[tokio::test]
async fn remapped_visibility_labels_and_exact_search_ids_only_navigate() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.keymap = serde_json::from_str(
        r#"{"session.toggle.thinking":"f4","session.tool.details":"<leader>z"}"#,
    )
    .unwrap();
    host.state.view.hide_thinking = true;
    host.state.view.hide_tool_details = true;
    let view = host.state.view;
    host.state.composer.set_text("preserve draft λ");
    host.state.composer.move_left();
    let before = host.state.composer.clone();
    for (id, label, setting) in [
        (
            "session.thinking.toggle",
            "Thinking · F4",
            Setting::Thinking,
        ),
        (
            "session.toggle.thinking",
            "Thinking · F4",
            Setting::Thinking,
        ),
        (
            "session.tool.details",
            "Tool details · Ctrl+X Z",
            Setting::Tools,
        ),
    ] {
        press(&mut host, KeyCode::F(3)).await;
        let screen = settings_screen(&mut host);
        assert!(screen.contains(label), "{screen}");
        assert!(!screen.contains("Thinking · F6") && !screen.contains("Tool details · F7"));
        press(&mut host, KeyCode::Char('/')).await;
        host_type(&mut host, id).await;
        let screen = settings_screen(&mut host);
        assert!(
            screen.contains("1 match") && screen.contains(label),
            "{screen}"
        );
        settings_ctrl(&mut host, 'r').await;
        assert!(settings_screen(&mut host).contains(label));
        let narrow = fork_picker::draw(&mut host, 24, 12);
        assert!(narrow.contains("Enlarge window"), "{narrow}");
        press(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.view, view);
        assert!(settings_screen(&mut host).contains("Reset one setting"));
        press(&mut host, KeyCode::Esc).await;
        assert!(settings_screen(&mut host).contains(label));
        press(&mut host, KeyCode::Enter).await;
        assert!(
            matches!(host.state.overlay, Overlay::Transcript { selected } if Setting::ALL[selected] == setting)
        );
        press(&mut host, KeyCode::Esc).await;
        settings_ctrl(&mut host, 'p').await;
        host_type(&mut host, id).await;
        if setting == Setting::Tools {
            let narrow = fork_picker::draw(&mut host, 26, 20);
            assert!(
                narrow.contains("Tool details") && !narrow.contains("Tool details ·"),
                "{narrow}"
            );
        }
        let screen = settings_screen(&mut host);
        assert!(screen.contains(label), "{screen}");
        press(&mut host, KeyCode::Enter).await;
        assert!(
            matches!(host.state.overlay, Overlay::Transcript { selected } if Setting::ALL[selected] == setting)
        );
        press(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.view, view);
    }
    press(&mut host, KeyCode::F(3)).await;
    press(&mut host, KeyCode::Char('/')).await;
    host_type(&mut host, "f4").await;
    assert!(settings_screen(&mut host).contains("Thinking · F4"));
    host.state.keymap =
        serde_json::from_str(r#"{"session.thinking.toggle":"none","session.tool.details":"none"}"#)
            .unwrap();
    assert!(settings_screen(&mut host).contains("No matching settings"));
    settings_ctrl(&mut host, 'u').await;
    host_type(&mut host, "thinking").await;
    let screen = settings_screen(&mut host);
    assert!(
        screen.contains("Thinking") && !screen.contains("Thinking ·"),
        "{screen}"
    );
    press(&mut host, KeyCode::Esc).await;
    press(&mut host, KeyCode::Esc).await;
    for query in [
        "session.tool.detai",
        "session.thinking.tog",
        "session.toggle.thinking.extra",
        "f6",
        "f7",
    ] {
        press(&mut host, KeyCode::F(3)).await;
        press(&mut host, KeyCode::Char('/')).await;
        host_type(&mut host, query).await;
        assert!(
            settings_screen(&mut host).contains("No matching settings"),
            "{query}"
        );
        press(&mut host, KeyCode::Esc).await;
        press(&mut host, KeyCode::Esc).await;
    }
    assert_eq!(host.state.composer.text(), before.text());
    assert_eq!(host.state.composer.cursor(), before.cursor());
    assert!(!fixture.paths.data_dir.join("tui-view.json").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[test]
fn builtin_help_shortcut_search_matches_only_current_native_descriptions() {
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    state.composer.set_text("keep this draft");
    state.keymap = serde_json::from_str(
        r#"{"leader":"f11","prompt.skills":"<leader>z","session.find":"f4","settings.open":"none","diagnostics.list":"none","model.list":"<leader>e"}"#
    ).unwrap();
    assert!(press_key(&mut state, KeyCode::F(1)).is_empty());
    assert!(press_key(&mut state, KeyCode::Char('/')).is_empty());
    let mut search = |query: &str| {
        assert!(state
            .handle_key(
                KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
                Instant::now()
            )
            .is_empty());
        type_into(&mut state, query);
        rendered_screen(&state)
    };
    for (query, current) in [
        ("F11 Z", "Insert a skill mention · F11 Z or /skills filter"),
        ("F4 or", "Find messages in this chat · F4 or /find text"),
        ("/view", "Display and input · /settings [filter]"),
        (
            "language-server",
            "Search language-server issues · /problems",
        ),
        ("worktrees", "Browse Git worktrees · F11 W"),
        ("save visible", "Save visible prompts and replies · F11 X"),
        ("browse attachments", "Browse attachments · F11 I"),
        ("edit a draft", "Edit a draft in VISUAL or EDITOR"),
        ("/agent", "Switch the active primary agent"),
    ] {
        let page = search(query);
        assert!(page.contains(current), "{query}: {page}");
        assert!(
            !page.contains("EDITOR ·") && !page.contains("(T98)"),
            "{page}"
        );
    }
    for stale in [
        "F5 or /skills",
        "Ctrl+F or /find",
        "F3 or /settings",
        "Ctrl+X L or /problems",
        "Ctrl+X E",
        "(T98)",
    ] {
        let page = search(stale);
        assert!(page.contains("No matches"), "{stale}: {page}");
    }
    assert!(press_key(&mut state, KeyCode::Esc).is_empty());
    assert!(press_key(&mut state, KeyCode::Esc).is_empty());
    assert!(state.overlay.is_none());
    assert_eq!(state.composer.text(), "keep this draft");
}

#[test]
fn remapped_visibility_never_offers_partial_or_displaced_keys() {
    let mut state = AppState::new(".");
    state.view.hide_thinking = true;
    state.transcript.push(TranscriptEntry::Reasoning {
        message_id: Uuid::new_v4(),
        text: "SECRET_REASONING".into(),
    });
    for (keys, expected) in [
        ("{}", "F6"),
        (
            r#"{"leader":"f11","session.toggle.thinking":"<leader>j"}"#,
            "F11 J",
        ),
        (r#"{"session.thinking.toggle":"none"}"#, "Ctrl+P thinking"),
        (r#"{"session.list":"f6"}"#, "Ctrl+P thinking"),
    ] {
        state.keymap = serde_json::from_str(keys).unwrap();
        let label = "┄ thinking hidden";
        let full = format!("{label} · {expected}");
        for width in 0..=full.chars().count() + 1 {
            let rows =
                render::transcript_lines(&state, width, &crate::tui::theme::Theme::default()).0;
            let shown = rows[0].to_string();
            assert_eq!(
                shown,
                if width >= full.chars().count() {
                    full.as_str()
                } else {
                    label
                },
                "{keys} width {width}"
            );
        }
    }
}

#[tokio::test]
async fn settings_reset_requires_the_actual_docked_chat_width_to_show_the_review() {
    use crate::tui::terminal_pane::Panel;
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(4);
        let default = host.state.view;
        host.state.view.mouse_capture = !default.mouse_capture;
        let before = host.state.view;
        let selected = Setting::ALL
            .iter()
            .position(|s| *s == Setting::Mouse)
            .unwrap();
        host.state.overlay = Overlay::Transcript { selected };
        assert!(host
            .state
            .settings_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL)));
        let whole = fork_picker::draw(&mut host, 112, 12);
        assert!(whole.contains("Enter Reset this setting"), "{whole}");
        let (panel, _receiver) = Panel::docked_fixture();
        host.state.terminals = panel;
        let split = fork_picker::draw(&mut host, 112, 12);
        assert!(
            split.contains("Enlarge window") && !split.contains("Enter Reset this setting"),
            "{split}"
        );
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        assert!(host.state.settings_key(enter));
        assert_eq!(host.state.view, before);
        assert!(
            matches!(&host.state.overlay,Overlay::Settings(menu) if !menu.visible && menu.review.is_some())
        );
        let grown = fork_picker::draw(&mut host, 140, 16);
        assert!(grown.contains("Enter Reset this setting"), "{grown}");
        assert!(host.state.settings_key(enter));
        assert_eq!(host.state.view, default);
        assert!(host.state.terminals.shutdown().await);
    }
}

#[tokio::test]
async fn settings_heading_shares_room_with_the_count_and_keeps_complete_graphemes() {
    use crossterm::event::KeyEventKind;
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(4);
        host.state.composer.set_text("unsent");
        let view = host.state.view;
        press(&mut host, KeyCode::F(3)).await;
        press(&mut host, KeyCode::Char('/')).await;
        host.state.handle_paste("session.toggle.sc");
        let page = settings_screen(&mut host);
        assert!(
            page.contains("Search settings · 1 match · Find › session.toggle.sc▏"),
            "{page}"
        );
        assert_eq!(page.matches("Find ›").count(), 1);
        let narrow = fork_picker::draw(&mut host, 44, 28);
        assert!(
            narrow.contains("Search settings · 1 match")
                && narrow.contains("Find › session.toggle.sc▏")
        );
        assert!(!narrow.contains("1 match · Find") && narrow.contains("› Scrollbar"));
        host.state.handle_paste("👩‍💻e\u{301}");
        assert!(settings_screen(&mut host).contains("No matching settings"));
        for query in ["session.toggle.sc👩‍💻", "session.toggle.sc"] {
            press(&mut host, KeyCode::Backspace).await;
            let Overlay::Settings(menu) = &host.state.overlay else {
                panic!()
            };
            assert_eq!(menu.query, query);
            assert!(!menu.visible);
        }
        press(&mut host, KeyCode::Enter).await;
        assert!(settings_screen(&mut host).contains("› Scrollbar"));
        host.state.handle_paste("invalid\npaste");
        assert!(settings_screen(&mut host).contains("Use one line"));
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            let mut key = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
            key.kind = kind;
            assert!(host.state.settings_key(key));
            let Overlay::Settings(menu) = &host.state.overlay else {
                panic!()
            };
            assert!(menu.invalid && menu.query == "session.toggle.sc");
        }
        settings_ctrl(&mut host, 'u').await;
        host.state
            .handle_paste(&format!("{}界e\u{301}", "x".repeat(80)));
        let clipped = fork_picker::draw(&mut host, 44, 26);
        assert!(
            clipped.contains("Find › …") && clipped.contains("界 e\u{301}▏"),
            "{clipped}"
        );
        settings_ctrl(&mut host, 'u').await;
        assert!(settings_screen(&mut host).contains("matches · Find › ▏"));
        press(&mut host, KeyCode::Esc).await;
        press(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.view, view);
        assert_eq!(host.state.composer.text(), "unsent");
        assert!(!fixture.paths.data_dir.join("tui-view.json").exists());
    }
}

#[tokio::test]
async fn settings_filter_matches_palette_keywords_without_saving_or_touching_a_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let prefs = fixture.paths.data_dir.join("tui-view.json");
    host.state.composer.set_text("keep the draft and cursor");
    host.state.composer.move_left();
    let before = host.state.composer.clone();
    press(&mut host, KeyCode::F(3)).await;
    press(&mut host, KeyCode::Char('/')).await;
    host_type(&mut host, "reasoning").await;
    let result = settings_screen(&mut host);
    for label in [
        "Search settings",
        "Thinking · F6",
        "Default",
        "Low verbosity",
    ] {
        assert!(result.contains(label), "{label}");
    }
    assert!(!format!("{:?}", host.state.overlay).contains("reasoning"));
    press(&mut host, KeyCode::Enter).await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Transcript { selected: 4 }
    ));
    settings_ctrl(&mut host, 'f').await;
    host.handle_terminal_event(Event::Paste("leader prefix".into()))
        .await;
    assert!(settings_screen(&mut host).contains("Ctrl+X timeout"));
    press(&mut host, KeyCode::Enter).await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Transcript { selected: 15 }
    ));
    press(&mut host, KeyCode::Esc).await;
    settings_ctrl(&mut host, 'p').await;
    host_type(&mut host, "settings leader prefix").await;
    press(&mut host, KeyCode::Enter).await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Transcript { selected: 15 }
    ));
    press(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), before.text());
    assert_eq!(host.state.composer.cursor(), before.cursor());
    assert_eq!(format!("{:?}", host.state.composer), format!("{before:?}"));
    assert!(host.state.composer.history().is_empty());
    assert!(!prefs.exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn settings_reset_requires_visible_review_and_preserves_concurrent_unrelated_changes() {
    use crate::tui::display::TranscriptDisplay;
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    press(&mut host, KeyCode::F(6)).await;
    press(&mut host, KeyCode::F(7)).await;
    let before = host.state.view;
    let file = fixture.paths.data_dir.join("tui-view.json");
    let saved = std::fs::read(&file).unwrap();
    assert!(before.hide_tool_details && before.hide_thinking);
    submit_draft(&mut host, "/settings reasoning").await;
    assert!(settings_screen(&mut host).contains("Thinking · F6"));
    settings_ctrl(&mut host, 'r').await;
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.view, before);
    for (width, height) in [(2, 2), (22, 16), (90, 6)] {
        fork_picker::draw(&mut host, width, height);
        press(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.view, before);
    }
    let review = settings_screen(&mut host);
    for label in [
        "Reset one setting",
        "Current · Hidden",
        "Default · Shown",
        "Enter Reset this setting",
    ] {
        assert!(review.contains(label), "{label}");
    }
    for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
        let mut event = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        event.kind = kind;
        host.handle_terminal_event(Event::Key(event)).await;
        assert_eq!(host.state.view, before);
    }
    press(&mut host, KeyCode::Esc).await;
    assert!(settings_screen(&mut host).contains("Search settings"));
    assert_eq!(std::fs::read(&file).unwrap(), saved);
    let mut concurrent = before;
    concurrent.terminal_title = true;
    concurrent
        .save(&fixture.paths.data_dir, Some(before))
        .unwrap();
    settings_ctrl(&mut host, 'r').await;
    settings_screen(&mut host);
    press(&mut host, KeyCode::Enter).await;
    let mut expected = before;
    expected.hide_thinking = false;
    assert_eq!(host.state.view, expected);
    expected.terminal_title = true;
    assert_eq!(TranscriptDisplay::load(&fixture.paths.data_dir), expected);
    assert!(!std::fs::read_to_string(&file)
        .unwrap()
        .contains("reasoning"));
    assert!(host.state.composer.history().is_empty() && host.state.composer.is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn settings_invalid_queries_empty_matches_and_interruptions_do_not_fall_through() {
    use opencode_core::permission::{PermissionAction, PermissionRequest};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    press(&mut host, KeyCode::F(3)).await;
    press(&mut host, KeyCode::Down).await;
    settings_ctrl(&mut host, 'f').await;
    for invalid in ["bad\nr".to_owned(), "bad\u{202e}".into(), "x".repeat(97)] {
        host.handle_terminal_event(Event::Paste(invalid)).await;
        assert!(settings_screen(&mut host).contains("Use one line"));
        press(&mut host, KeyCode::Enter).await;
        settings_ctrl(&mut host, 'u').await;
    }
    host_type(&mut host, "absent setting").await;
    assert!(settings_screen(&mut host).contains("No matching settings"));
    settings_ctrl(&mut host, 'r').await;
    press(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Settings(_)));
    settings_ctrl(&mut host, 'u').await;
    host_type(&mut host, "mouse wheel").await;
    settings_screen(&mut host);
    host.state
        .handle_mouse(crossterm::event::MouseEventKind::ScrollDown);
    settings_screen(&mut host);
    let Overlay::Settings(menu) = &host.state.overlay else {
        panic!("search closed");
    };
    assert_eq!(menu.choice(), Some(Setting::Acceleration));
    press(&mut host, KeyCode::Esc).await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Transcript { selected: 1 }
    ));
    settings_ctrl(&mut host, 'r').await;
    assert!(settings_screen(&mut host).contains("Already at default"));
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "file".into(),
        description: None,
    });
    assert!(!host.state.overlay.is_modal());
    assert!(host.state.pending_permission.is_some());
    assert!(host.state.composer.history().is_empty());
    assert!(!fixture.paths.data_dir.join("tui-view.json").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn settings_arrows_change_only_the_visible_result_and_keep_the_filter() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let before = host.state.view;
    submit_draft(&mut host, "/settings leader prefix").await;
    press(&mut host, KeyCode::Right).await;
    assert_eq!(host.state.view, before);
    let first = settings_screen(&mut host);
    assert!(first.contains("2000 ms") && first.contains("leader prefix"));
    press(&mut host, KeyCode::Right).await;
    assert_eq!(host.state.view.value(Setting::Leader), "2250 ms");
    let updated = settings_screen(&mut host);
    assert!(updated.contains("2250 ms") && updated.contains("leader prefix"));
    press(&mut host, KeyCode::Left).await;
    assert_eq!(host.state.view, before);
    press(&mut host, KeyCode::F(3)).await;
    assert!(host.state.overlay.is_none());
    assert!(host.state.composer.history().is_empty() && provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn navigation_shortcuts_are_searchable_local_reversible_and_survive_restart() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let before = host.state.view;
    for (query, setting) in [
        ("f11", Setting::ExtraLeader),
        ("leader digits", Setting::LeaderDigits),
        ("alt arrows", Setting::AltArrows),
    ] {
        submit_draft(&mut host, &format!("/settings {query}")).await;
        let page = settings_screen(&mut host);
        assert!(page.contains(setting.label()), "{page}");
        press(&mut host, KeyCode::Right).await;
        assert_ne!(host.state.view.value(setting), before.value(setting));
        press(&mut host, KeyCode::F(3)).await;
    }
    let saved = host.state.view;
    assert!(saved.alt_arrow_tabs && saved.leader_pins && saved.f11_leader);
    drop(host);
    let mut host = test_host(&fixture).await;
    assert_eq!(host.state.view, saved);
    host.state.composer.set_text("local draft");
    press(&mut host, KeyCode::F(3)).await;
    press(&mut host, KeyCode::Char('r')).await;
    press(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.view, before);
    assert_eq!(host.state.composer.text(), "local draft");
    assert_eq!(
        crate::tui::display::TranscriptDisplay::load(&fixture.paths.data_dir),
        before
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn mini_startup_preferences_only_apply_to_future_launches() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.options.mini_replay = Some(10);
    host.state.mini_replay = Some(10);
    host.state.composer.set_text("keep this private draft");
    let initial = host.state.composer.clone();
    for (query, label) in [
        ("mini replay", "Mini replay"),
        ("fold prompts", "Fold prompts"),
        ("mini replies", "Mini replies"),
    ] {
        settings_ctrl(&mut host, 'p').await;
        host_type(&mut host, &format!("settings {query}")).await;
        press(&mut host, KeyCode::Enter).await;
        assert!(settings_screen(&mut host).contains(label));
        press(&mut host, KeyCode::Right).await;
        press(&mut host, KeyCode::Esc).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.mini_replay, Some(10));
        assert_eq!(host.options.mini_replay, Some(10));
        assert!(
            !host.state.mini_quiet && !host.options.mini_quiet && !host.options.mini_scrollback
        );
        assert_eq!(host.state.composer.text(), initial.text());
        assert_eq!(host.state.composer.cursor(), initial.cursor());
        assert_eq!(host.state.composer.history(), initial.history());
    }
    assert_eq!(
        crate::tui::mini_defaults(&fixture.paths.data_dir, true),
        (500, true)
    );
    let saved = std::fs::read_to_string(fixture.paths.data_dir.join("tui-view.json")).unwrap();
    assert!(!saved.contains("private") && !saved.contains("scrollback"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[test]
fn mini_typing_clips_to_six_rows_and_keeps_the_caret_through_reflow() {
    use ratatui::{backend::TestBackend, layout::Position, Terminal};
    let draw = |state: &mut AppState, width, height, x, y| {
        let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
        term.draw(|frame| render::draw_interactive(frame, state))
            .unwrap();
        let backend = term.backend();
        assert!(backend.cursor_visible());
        assert_eq!(backend.cursor_position(), Position::new(x, y));
        backend
            .buffer()
            .content()
            .chunks_exact(usize::from(width))
            .map(|line| {
                line.iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
                    .trim()
                    .to_owned()
            })
            .collect::<Vec<_>>()
    };
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    state.mini_replay = Some(10);
    let draft = "ROW1\nROW2\nROW3\nROW4\nROW5\nROW6\nROW7";
    state.composer.set_text(draft);
    let full = draw(&mut state, 60, 20, 6, 18);
    assert_eq!(
        &full[13..19],
        ["› ROW2", "ROW3", "ROW4", "ROW5", "ROW6", "ROW7"]
    );
    assert!(!full.iter().any(|line| line.contains("ROW1")));
    let short = draw(&mut state, 60, 5, 6, 3);
    assert_eq!(&short[1..4], ["› ROW5", "ROW6", "ROW7"]);
    assert_eq!(draw(&mut state, 60, 20, 6, 18)[13..19], full[13..19]);
    state.mini_replay = None;
    let regular = draw(&mut state, 60, 20, 5, 17);
    assert!(!regular.iter().any(|line| line.contains("ROW2")));
    for (i, line) in regular[13..18].iter().enumerate() {
        assert!(line.contains(&format!("ROW{}", i + 3)));
    }
    assert_eq!(state.composer.text(), draft);
    assert_eq!(state.composer.cursor(), draft.len());

    state.mini_replay = Some(10);
    let wrapped = format!("{}Z", "x".repeat(58 * 6));
    state.composer.set_text(&wrapped);
    let rows = draw(&mut state, 60, 20, 3, 18);
    assert_eq!(rows[13], format!("› {}", "x".repeat(58)));
    assert!(rows[14..18].iter().all(|row| row == &"x".repeat(58)));
    assert_eq!(rows[18], "Z");
    let wide = draw(&mut state, 118, 20, 3, 18);
    assert_eq!(wide[15], format!("› {}", "x".repeat(116)));
    assert_eq!(wide[18], "Z");
    assert_eq!(state.composer.text(), wrapped);
    assert_eq!(state.composer.cursor(), wrapped.len());
}

#[tokio::test]
async fn mini_typing_drag_across_six_rows_selects_only_the_painted_range() {
    use super::slash_pointer::{event, paint, DOWN, UP};
    use crossterm::event::{MouseButton, MouseEventKind};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.mini_replay = Some(10);
    let text = "offscreen\nfirst\nsecond\nthird\nfourth\nfifth\nsixth";
    host.state.composer.insert_str(text);
    let drag = MouseEventKind::Drag(MouseButton::Left);
    for (kind, point) in [(DOWN, (2, 13)), (drag, (6, 18)), (UP, (6, 18))] {
        let frame = paint(&mut host, 60, 20);
        host.paint_paste_labels(frame.area.as_size());
        assert_eq!(frame[(2, 13)].symbol(), "f");
        assert_eq!(frame[(6, 18)].symbol(), "h");
        host.handle_terminal_event(event(kind, point)).await;
    }
    assert_eq!(
        host.state.composer.selection(),
        Some("offscreen\n".len()..text.len())
    );
    host_type(&mut host, "Z").await;
    assert_eq!(host.state.composer.text(), "offscreen\nZ");
    host_key(&mut host, KeyCode::Char('-'), KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), text);
    assert!(!host.state.busy);
}

#[test]
fn ttfd_starts_after_host_paint_and_stays_out_of_transcript_views() {
    use crate::tui::{find, theme::Theme};
    let draw = |state: &mut AppState, width, height| {
        let mut term =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        term.draw(|frame| render::draw_interactive(frame, state))
            .unwrap();
        term.backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>()
    };
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    state.mini_replay = Some(10);
    state.composer.set_text("private prefilled draft");
    let cursor = state.composer.cursor();
    assert!(!state.debug.finish_startup());
    state.debug.startup_started = Some(Instant::now());
    let first = draw(&mut state, 60, 10);
    assert!(first.contains("private prefilled draft") && !first.contains("startup "));
    assert!(state.debug.startup_elapsed.is_none());
    assert!(state.debug.finish_startup());
    let elapsed = state.debug.startup_elapsed.unwrap();
    let label = format!("startup {}ms", elapsed.as_millis());
    let visible = draw(&mut state, 60, 10);
    assert_eq!(visible.matches(&label).count(), 1, "{visible}");
    assert_eq!(state.composer.cursor(), cursor);
    assert!(!state.debug.finish_startup());
    assert_eq!(state.debug.startup_elapsed, Some(elapsed));
    for (width, height) in [(1, 1), (8, 10), (60, 4)] {
        assert!(!draw(&mut state, width, height).contains("startup "));
    }
    assert!(draw(&mut state, 120, 30).contains(&label));
    assert!(state.transcript.is_empty());
    assert!(find::search(&state, false, &label, 60).is_empty());
    let (lines, cards) = render::transcript_lines(&state, 60, &Theme::default());
    assert!(cards.is_empty() && !lines.iter().any(|line| line.to_string().contains(&label)));
    assert!(!rendered_screen(&state).contains(&label));
    state.push_notice(NoticeKind::Warning, "MCP server unavailable");
    let warning = draw(&mut state, 60, 10);
    assert!(warning.contains(&label) && warning.contains("MCP server unavailable"));
    let short = draw(&mut state, 60, 4);
    assert!(
        !short.contains(&label) && short.contains("MCP server unavailable"),
        "{short}"
    );
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "actual answer".into(),
    });
    assert!(!draw(&mut state, 60, 10).contains(&label));
    state.transcript.clear();
    state.debug.reset_session();
    assert!(!state.debug.finish_startup());
    assert!(!draw(&mut state, 60, 10).contains(&label));
    state.debug.startup_started = Some(Instant::now());
    state.debug.start();
    assert!(!state.debug.finish_startup());
    assert!(state.debug.startup_elapsed.is_none());
}

#[test]
fn reference_links_follow_the_current_reply_in_tables_find_and_source_mode() {
    use crate::tui::{find, theme::Theme};
    use ratatui::style::Modifier;
    let prose="Two spots by the lake:\n\n| Spot | Why |\n| --- | --- |\n| Harbor | [nearby café][cafes] |\n| Pier | [forecast][weather] |\n\nTry the [nearby café][cafes] first.";
    let answer = format!(
        "{prose}\n\n[cafes]: https://example.com/cafes\n[weather]: https://example.com/weather"
    );
    for mini in [false, true] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.mini_replay = mini.then_some(10);
        let id = Uuid::new_v4();
        state.transcript.push(TranscriptEntry::Assistant {
            message_id: id,
            text: format!("{prose}\n\n[cafes]: https://"),
        });
        state.stream_assistant = Some(id);
        state.busy = true;
        let first = rendered_screen(&state);
        assert!(first.contains("[nearby café][cafes]"), "{first}");
        state.transcript[0] = TranscriptEntry::Assistant {
            message_id: id,
            text: answer.clone(),
        };
        let screen = rendered_screen(&state);
        assert_eq!(
            screen
                .matches("nearby café (https://example.com/cafes)")
                .count(),
            2,
            "{screen}"
        );
        assert!(screen.contains("forecast (https://example.com/weather)"));
        assert!(!screen.contains("[cafes]") && !screen.contains("[weather]"));
        state.stream_assistant = None;
        state.busy = false;
        let (rows, cards) = render::transcript_lines(&state, 120, &Theme::default());
        assert!(cards.is_empty());
        let labels = rows.iter().flat_map(|row| &row.spans).filter(|s| {
            s.content == "nearby café" && s.style.add_modifier.contains(Modifier::UNDERLINED)
        });
        assert_eq!(labels.count(), 2);
        let hits = find::search(&state, false, "https://example.com/cafes", 120);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].count, 2);
        assert!(find::search(&state, false, "[cafes]", 120).is_empty());
        state.view.markdown_source = true;
        let screen = rendered_screen(&state);
        assert!(screen.contains("[cafes]: https://example.com/cafes"));
        assert_eq!(screen.matches("[nearby café][cafes]").count(), 2);
        assert_eq!(find::search(&state, false, "[cafes]", 120)[0].count, 3);
        assert!(
            matches!(&state.transcript[0],TranscriptEntry::Assistant {text,..} if text==&answer)
        );
    }
}

#[tokio::test]
async fn escaped_prose_quotes_use_rendered_offsets_for_find_but_preserve_raw_copy() {
    use crate::tui::{clipboard, find, state::CopyTarget, theme::Theme};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let host = test_host(&fixture).await;
    let guard = Guard::new(&host.runtime, &host.secret_store).unwrap();
    let answer = r#"[shell] hello-again

Invalid arguments for tool \"prune\".
Then \"café 界\" and \"prune\".
```
\"literal\"
```"#;
    for mini in [false, true] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.mini_replay = mini.then_some(10);
        let id = Uuid::new_v4();
        state.transcript.extend([
            TranscriptEntry::User {
                text: r#"typed \"unchanged\""#.into(),
            },
            TranscriptEntry::Assistant {
                message_id: id,
                text: answer.into(),
            },
        ]);
        for source in [false, true, false] {
            state.view.markdown_source = source;
            let query = if source { r#"\"prune\""# } else { r#""prune""# };
            let other = if source { r#""prune""# } else { r#"\"prune\""# };
            let screen = rendered_screen(&state);
            assert_eq!(screen.matches(query).count(), 2, "{screen}");
            assert!(screen.contains(r#"typed \"unchanged\""#), "{screen}");
            assert!(screen.contains(r#"\"literal\""#), "{screen}");
            for width in [19, 53, 120] {
                let hits = find::search(&state, false, query, width);
                assert_eq!(hits.iter().map(|hit| hit.count).sum::<usize>(), 2);
                assert!(find::search(&state, false, other, width).is_empty());
                let (rows, _) = render::transcript_lines(&state, width, &Theme::default());
                assert!(rows.iter().any(|row| row.to_string().contains("café")));
            }
            let copy = clipboard::checked(&state, CopyTarget::Reply, &guard).unwrap();
            assert_eq!(copy.as_str(), answer);
        }
    }
}

#[tokio::test]
async fn held_formula_is_private_to_the_live_answer_and_preserves_source_copy() {
    use crate::tui::{clipboard, find, state::CopyTarget};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let host = test_host(&fixture).await;
    let guard = Guard::new(&host.runtime, &host.secret_store).unwrap();
    let formula = "Math:\n\n```latex\nx^2";
    for mini in [false, true] {
        let mut state = AppState::new(".");
        let session_id = Uuid::new_v4();
        let message_id = Uuid::new_v4();
        state.session_id = Some(session_id);
        state.mini_replay = mini.then_some(10);
        state.busy = true;
        state.apply_event(&AgentEvent::TextDelta {
            session_id,
            message_id,
            delta: formula.into(),
        });
        let screen = rendered_screen(&state);
        assert!(screen.contains("x²"), "{screen}");
        assert!(!screen.contains("x^2"));
        assert_eq!(find::search(&state, false, "x²", 100).len(), 1);
        assert!(find::search(&state, false, "x^2", 100).is_empty());
        assert_eq!(
            clipboard::checked(&state, CopyTarget::Reply, &guard)
                .unwrap()
                .as_str(),
            formula
        );
        state.view.markdown_source = true;
        let source = rendered_screen(&state);
        assert!(source.contains("```latex") && source.contains("x^2"));
        assert!(find::search(&state, false, "x²", 100).is_empty());
        state.view.markdown_source = false;
        state.cancelling = true;
        assert!(rendered_screen(&state).contains("x^2"));
        state.cancelling = false;
        state.busy = false;
        assert!(rendered_screen(&state).contains("x^2"));
        assert!(find::search(&state, false, "x²", 100).is_empty());
        assert!(
            matches!(state.transcript.as_slice(),[TranscriptEntry::Assistant{text,..}] if text==formula)
        );
    }
}

#[test]
fn held_formula_switches_back_to_source_on_the_first_unsupported_update() {
    use crate::tui::{find, theme::Theme};
    for mini in [false, true] {
        let mut state = AppState::new(".");
        let session_id = Uuid::new_v4();
        let message_id = Uuid::new_v4();
        state.session_id = Some(session_id);
        state.mini_replay = mini.then_some(10);
        state.busy = true;
        let chunks = [
            "Math:\n\n```latex\nx^2",
            " + \\unsupported{x}\n```",
            "\n\nDone.",
        ];
        for (step, delta) in chunks.into_iter().enumerate() {
            state.apply_event(&AgentEvent::TextDelta {
                session_id,
                message_id,
                delta: delta.to_owned(),
            });
            let screen = rendered_screen(&state);
            assert_eq!(screen.contains("x²"), step == 0);
            assert_eq!(screen.contains("x^2 + \\unsupported{x}"), step != 0);
            assert_eq!(screen.contains("Done."), step == 2);
            assert_eq!(
                find::search(&state, false, "unsupported", 100).is_empty(),
                step == 0
            );
            for width in [14, 20, 87] {
                let (rows, _) = render::transcript_lines(&state, width, &Theme::default());
                assert!(rows.last().unwrap().to_string().ends_with('▌'));
                assert!(rows.iter().all(|row| row.width() <= width), "{rows:?}");
            }
        }
        assert!(
            matches!(state.transcript.as_slice(),[TranscriptEntry::Assistant{text,..}] if text==&chunks.concat())
        );
    }
}

#[test]
fn held_formula_needs_the_actual_last_stream_entry_in_both_find_projections() {
    use crate::tui::{display::DiffWrap, find, theme::Theme};
    let text = "~~~TeX\nx^2 + y^2 = z^2\n";
    for mini in [false, true] {
        let id = Uuid::new_v4();
        let mut state = AppState::new(".");
        state.mini_replay = mini.then_some(12);
        state.busy = true;
        for _ in 0..2 {
            state.transcript.push(TranscriptEntry::Assistant {
                message_id: id,
                text: text.into(),
            });
        }
        for wrap in [DiffWrap::Word, DiffWrap::Off] {
            state.view.diff_wrap = wrap;
            state.stream_assistant = Some(Uuid::new_v4());
            assert!(find::search(&state, false, "x²", 112).is_empty());
            state.stream_assistant = Some(id);
            let screen = rendered_screen(&state);
            assert_eq!(screen.matches("x² + y² = z²").count(), 1, "{screen}");
            assert_eq!(screen.matches("x^2 + y^2 = z^2").count(), 1);
            let hits = find::search(&state, false, "x²", 112);
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].index, 1);
            let raw = find::search(&state, false, "x^2", 112);
            assert_eq!(raw.len(), 1);
            assert_eq!(raw[0].index, 0);
            for width in [14, 16, 33] {
                let (rows, _) = render::transcript_lines(&state, width, &Theme::default());
                assert!(rows.last().unwrap().to_string().ends_with('▌'));
                assert!(rows.iter().all(|row| row.width() <= width));
            }
        }
        state.transcript.push(TranscriptEntry::Reasoning {
            message_id: id,
            text: text.into(),
        });
        state.stream_reasoning = Some(id);
        assert!(!rendered_screen(&state).contains("x²"));
        assert!(find::search(&state, false, "x²", 112).is_empty());
    }
}

#[test]
fn held_formula_keeps_malformed_and_over_budget_input_visible() {
    use crate::tui::{find, theme::Theme};
    let mut state = AppState::new(".");
    let id = Uuid::new_v4();
    state.busy = true;
    state.stream_assistant = Some(id);
    let long = format!("~~~math\nx^2{} + y", " ".repeat(2050));
    let many = format!("~~~tex\nx^2{}\n+ y", "\n+y".repeat(24));
    for text in [
        "```latex\nx^2 + \\bad{x}",
        "~~~tex\nx^2 + y^",
        "~~~math\nx^2 + \\sqrt{1",
        "```math\nx^2 +",
        "~~~tex\nx^2 + (y",
        "~~~latex\nx^2\n~~",
        "```latex\nx^2\n\nmore",
        "~~~tex info\nx^2",
        "~~~txt\nx^2",
        "~~~tex\nx^2\u{7}",
        "~~~tex\nx^2 + y}",
        &long,
        &many,
    ] {
        state.transcript = vec![TranscriptEntry::Assistant {
            message_id: id,
            text: text.into(),
        }];
        let (rows, _) = render::transcript_lines(&state, 80, &Theme::default());
        let shown = rows.iter().map(ToString::to_string).collect::<String>();
        assert!(shown.contains("x^2"), "{text}");
        assert!(!shown.contains("x²") && !shown.contains('\u{7}'));
        assert!(find::search(&state, false, "x²", 80).is_empty());
        assert_eq!(find::search(&state, false, "x^2", 80).len(), 1);
    }
}

#[test]
fn table_gap_and_paragraph_spacing_are_stable_across_every_stream_cut_and_reflow() {
    use crate::tui::theme::Theme;
    let theme = Theme::default();
    for mini in [true, false] {
        for text in [
            "Packing list:\n\n| Item | Qty |\n| --- | --- |\n| Tent | 1 |\n| Stove | 2 |\n\nDone.",
            "One.\n\nTwo.\n\nThree.",
        ] {
            let table = text.contains('|');
            let id = Uuid::new_v4();
            let message_id = Uuid::new_v4();
            let fresh = || {
                let mut state = AppState::new(".");
                state.mini_replay = mini.then_some(4);
                state.session_id = Some(id);
                state
            };
            let mut replay = fresh();
            replay.transcript.push(TranscriptEntry::Assistant {
                message_id,
                text: text.into(),
            });
            let paint = |state: &AppState, width| render::transcript_lines(state, width, &theme).0;
            let widths = [120, 22, 60];
            let expected = widths.map(|width| paint(&replay, width));
            for rows in &expected {
                let body = rows
                    .iter()
                    .skip(usize::from(!mini))
                    .map(ToString::to_string)
                    .collect::<Vec<_>>();
                assert_eq!(body.iter().filter(|row| row.trim().is_empty()).count(), 2);
                assert!(body[1].trim().is_empty());
                assert!(body[body.len() - 2].trim().is_empty());
                if table {
                    assert!(body[0].contains("Packing list:"));
                    assert!(body[2].trim_start().starts_with('┌'));
                    assert!(body[body.len() - 3].trim_start().starts_with('└'));
                    assert_eq!(body.last().unwrap().trim(), "Done.");
                } else {
                    assert_eq!(body.len(), 5);
                    assert!(body[0].contains("One."));
                    assert_eq!(body[2].trim(), "Two.");
                    assert_eq!(body[4].trim(), "Three.");
                }
            }
            // Exercise the same reducer the stream uses. Include cuts in
            // the delimiter row, after single line breaks and in cells.
            for cut in 1..text.len() {
                let mut state = fresh();
                state.busy = true;
                for part in [&text[..cut], &text[cut..]] {
                    state.apply_event(&AgentEvent::TextDelta {
                        session_id: id,
                        message_id,
                        delta: part.into(),
                    });
                    let interim = paint(&state, 22);
                    assert!(interim.last().unwrap().to_string().ends_with('▌'));
                }
                state.busy = false;
                state.stream_assistant = None;
                for (width, want) in widths.into_iter().zip(&expected) {
                    assert_eq!(
                        &paint(&state, width),
                        want,
                        "mini {mini}, cut {cut}, width {width}"
                    );
                }
                assert!(
                    matches!(state.transcript.as_slice(),[TranscriptEntry::Assistant {text:source,..}] if source==text)
                );
            }
        }
    }
}

#[test]
fn strikethrough_mutes_nested_answer_content_keeps_reasoning_and_tracks_source_mode() {
    use crate::tui::{find, theme::Theme};
    use ratatui::style::Modifier;
    let theme = Theme::default();
    let answer =
        "Answer a ~~gone~~ b.\n~~**bold** and `code` with [label](https://example.com)~~ tail";
    for mini in [false, true] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.mini_replay = mini.then_some(10);
        let id = Uuid::new_v4();
        state.transcript.extend([
            TranscriptEntry::Reasoning {
                message_id: id,
                text: "Thinking a ~~gone~~ thought.".into(),
            },
            TranscriptEntry::Assistant {
                message_id: id,
                text: answer.into(),
            },
        ]);
        let view = rendered_screen(&state);
        assert!(view.contains("Answer a gone b.") && view.contains("Thinking a gone thought."));
        assert!(!view.contains("~~"));
        let (rows, cards) = render::transcript_lines(&state, 120, &theme);
        assert!(cards.is_empty());
        let spans = rows.iter().flat_map(|row| &row.spans).collect::<Vec<_>>();
        let gone = spans
            .iter()
            .filter(|s| s.content == "gone")
            .collect::<Vec<_>>();
        assert_eq!(gone.len(), 2);
        assert_eq!(gone[0].style.fg, Some(theme.reasoning));
        assert!(gone[0]
            .style
            .add_modifier
            .contains(Modifier::ITALIC | Modifier::CROSSED_OUT));
        assert_eq!(gone[1].style.fg, Some(theme.muted));
        for (label, extra) in [
            ("gone", Modifier::empty()),
            ("bold", Modifier::BOLD),
            ("code", Modifier::BOLD),
            ("label", Modifier::UNDERLINED),
            ("example.com", Modifier::ITALIC),
        ] {
            let span = spans
                .iter()
                .rev()
                .find(|s| s.content.contains(label))
                .unwrap();
            assert!(
                span.style
                    .add_modifier
                    .contains(extra | Modifier::CROSSED_OUT),
                "{label}"
            );
            assert_eq!(span.style.fg, Some(theme.muted), "{label}");
        }
        for label in ["Answer a", "tail"] {
            let span = spans.iter().find(|s| s.content.contains(label)).unwrap();
            assert!(!span.style.add_modifier.contains(Modifier::CROSSED_OUT));
        }
        let hits = find::search(&state, false, "gone", 120);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].count, 1);
        assert!(find::search(&state, false, "~~", 120).is_empty());
        state.view.markdown_source = true;
        let source = rendered_screen(&state);
        assert!(
            source.contains("Answer a ~~gone~~ b.")
                && source.contains("Thinking a ~~gone~~ thought.")
        );
        assert_eq!(find::search(&state, false, "~~gone~~", 120).len(), 1);
        assert!(
            matches!(&state.transcript[1],TranscriptEntry::Assistant {text,..} if text==answer)
        );
    }
}

#[test]
fn reasoning_markdown_styles_only_visible_thoughts_and_keeps_the_source_private() {
    use crate::tui::{find, theme::Theme};
    use ratatui::style::Modifier;

    let source = "**Reading the parser**\n\n1. `next` checks *twice*\n\n| case | result |\n| --- | --- |\n| 界 | ✓ |";
    let theme = Theme::default();
    for mini in [false, true] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.mini_replay = mini.then_some(10);
        let message_id = Uuid::new_v4();
        state.transcript.push(TranscriptEntry::Reasoning {
            message_id,
            text: source.into(),
        });
        let screen = rendered_screen(&state);
        for text in ["Reading the parser", "1. next checks twice", "┬", "界", "✓"] {
            assert!(screen.contains(text), "missing {text} in {screen}");
        }
        assert!(!screen.contains("**") && !screen.contains("`next`"));
        assert!(find::search(&state, false, "parser", 120).is_empty());
        let (rows, cards) = render::transcript_lines(&state, 80, &theme);
        assert!(cards.is_empty());
        let heading = &rows[1].spans;
        assert_eq!(heading[0].content, "│ ");
        assert_eq!(heading[0].style, theme.muted_style());
        assert!(heading.iter().any(|span| {
            span.content == "Reading the parser"
                && span.style.fg == Some(theme.reasoning)
                && span
                    .style
                    .add_modifier
                    .contains(Modifier::BOLD | Modifier::ITALIC)
        }));

        state.view.markdown_source = true;
        let screen = rendered_screen(&state);
        assert!(screen.contains("**Reading the parser**"));
        assert!(screen.contains("| --- | --- |"));
        assert!(find::search(&state, false, "parser", 120).is_empty());
        state.view.hide_thinking = true;
        let screen = rendered_screen(&state);
        assert!(screen.contains("thinking hidden") && !screen.contains("parser"));
        state.view.hide_thinking = false;
        state.view.markdown_source = false;
        state.change_view(Setting::Verbosity, true);
        let completed = rendered_screen(&state);
        assert!(completed.contains("Activity · 1 thought") && !completed.contains("parser"));
        state.busy = true;
        state.stream_reasoning = Some(message_id);
        let screen = rendered_screen(&state);
        assert!(screen.contains("thinking…") && !screen.contains("parser"));
        state.busy = false;
        state.stream_reasoning = None;
        if mini {
            state.change_view(Setting::Verbosity, false);
            state.mini_quiet = true;
            let screen = rendered_screen(&state);
            assert!(!screen.contains("thinking") && !screen.contains("parser"));
        }
        assert!(
            matches!(&state.transcript[0], TranscriptEntry::Reasoning {text, ..} if text == source)
        );
    }
}

#[test]
fn reasoning_markdown_links_and_controls_never_become_transcript_actions() {
    use crate::tui::clipboard::selection::Action;
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use ratatui::{backend::TestBackend, Terminal};

    for mini in [false, true] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.mini_replay = mini.then_some(8);
        let message_id = Uuid::new_v4();
        state.transcript.extend([
            TranscriptEntry::Reasoning {
                message_id,
                text: "[PRIVATE_LINK](https://example.invalid/)\n![PRIVATE_IMG](file:///image)\n\x1b]8;;ignored\x07".into(),
            },
            TranscriptEntry::Assistant {
                message_id,
                text: "ACTUAL_REPLY".into(),
            },
        ]);
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        term.draw(|frame| render::draw_interactive(frame, &mut state))
            .unwrap();
        let painted: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(!painted.chars().any(char::is_control));
        let pointer = |label: &str, kind: MouseEventKind, offset: u16| {
            let cell = painted[..painted.find(label).unwrap()].chars().count();
            Event::Mouse(MouseEvent {
                kind,
                column: (cell % 120) as u16 + offset,
                row: (cell / 120) as u16,
                modifiers: KeyModifiers::NONE,
            })
        };
        let down = |label| pointer(label, MouseEventKind::Down(MouseButton::Left), 0);
        let drag = |label| pointer(label, MouseEventKind::Drag(MouseButton::Left), 3);
        for label in ["PRIVATE_LINK", "PRIVATE_IMG"] {
            assert!(matches!(state.selection_action(&down(label)), Action::Skip));
            assert!(matches!(state.selection_action(&drag(label)), Action::Skip));
            assert!(!state.selection.active());
        }
        assert!(matches!(
            state.selection_action(&down("ACTUAL_REPLY")),
            Action::Changed
        ));
        assert!(matches!(
            state.selection_action(&drag("ACTUAL_REPLY")),
            Action::Changed
        ));
        assert!(state.selection.active());
    }
}

#[test]
fn mono_transcript_stream_cues_do_not_rewrite_replies_or_reasoning() {
    use crate::tui::theme::{ColorMode, Theme};
    let theme = Theme::default();
    let mut state = AppState::new(".");
    let session_id = Uuid::new_v4();
    state.session_id = Some(session_id);
    state.mini_replay = Some(20);
    state.colors.choice = Some(ColorMode::Never);
    state.busy = true;
    let message_id = Uuid::new_v4();
    state.apply_event(&AgentEvent::ReasoningDelta {
        session_id,
        message_id,
        delta: "123456".into(),
    });
    let lines = |state: &AppState, width| render::transcript_lines(state, width, &theme).0;
    let rows = lines(&state, 8);
    assert_eq!(rows[0].to_string(), "- thinking");
    assert_eq!(rows[1].to_string(), "| 123456");
    assert_eq!(rows[2].to_string(), "| |");
    state.apply_event(&AgentEvent::ReasoningDelta {
        session_id,
        message_id,
        delta: "\nRAW │ ▌ ┄ · ⟳ café 界".into(),
    });
    for width in [1, 2, 3, 4, 8, 14, 90] {
        let rows = lines(&state, width);
        assert!(rows[1..].iter().all(|row| row.width() <= width));
        assert!(rows.last().unwrap().to_string().ends_with('|'));
    }
    let text = |state: &AppState| {
        lines(state, 90)
            .into_iter()
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(text(&state).contains("| RAW │ ▌ ┄ · ⟳ café 界|"));
    state.view.hide_thinking = true;
    assert_eq!(text(&state), "- thinking hidden - F6");
    state.view.hide_thinking = false;
    state.change_view(Setting::Verbosity, true);
    assert_eq!(text(&state), "- thinking~");
    state.change_view(Setting::Verbosity, false);
    state.mini_quiet = true;
    assert!(!text(&state).contains("RAW"));
    state.mini_quiet = false;

    let reply = "answer ▌ · │ café";
    state.apply_event(&AgentEvent::TextDelta {
        session_id,
        message_id,
        delta: reply.into(),
    });
    for source in [false, true] {
        state.view.markdown_source = source;
        assert!(text(&state).contains("| RAW │ ▌ ┄ · ⟳ café 界\n* answer ▌ · │ café|"));
    }
    state.colors.choice = Some(ColorMode::Always);
    assert!(text(&state).contains("│ RAW │ ▌ ┄ · ⟳ café 界"));
    assert!(text(&state).ends_with("answer ▌ · │ café▌"));
    state.mini_replay = None;
    state.colors.choice = Some(ColorMode::Never);
    assert!(text(&state).contains("┄ thinking"));
    assert!(text(&state).ends_with("answer ▌ · │ café▌"));
    assert!(
        matches!(state.transcript.last(), Some(TranscriptEntry::Assistant { text, .. }) if text == reply)
    );
}

#[test]
fn mono_transcript_notices_keep_multiline_output_literal() {
    use crate::tui::{
        state::NoticeKind,
        theme::{ColorMode, Theme},
    };
    for (kind, normal, ascii) in [
        (NoticeKind::Info, "·", "."),
        (NoticeKind::Success, "✓", "+"),
        (NoticeKind::Warning, "!", "!"),
        (NoticeKind::Error, "✗", "x"),
    ] {
        let mut state = AppState::new(".");
        state.mini_replay = Some(20);
        state.push_notice(kind, "status ✓ · ✗\nraw ▌ │ ⟳");
        for (mode, marker) in [(ColorMode::Never, ascii), (ColorMode::Always, normal)] {
            state.colors.choice = Some(mode);
            let (lines, _) = render::transcript_lines(&state, 90, &Theme::default());
            assert_eq!(lines[0].to_string(), format!("{marker} status ✓ · ✗"));
            assert_eq!(lines[1].to_string(), "  raw ▌ │ ⟳");
        }
    }
}

#[test]
fn reasoning_markdown_keeps_a_stream_cursor_on_full_rows_and_across_fence_redraws() {
    use crate::tui::theme::Theme;
    let theme = Theme::default();
    let mut state = AppState::new(".");
    let session_id = Uuid::new_v4();
    state.session_id = Some(session_id);
    state.busy = true;
    let message_id = Uuid::new_v4();
    for delta in [
        "123456",
        "\n```rust\nlet 界 = \"e\u{301}\";",
        "\n```\n---\n**done**",
    ] {
        state.apply_event(&AgentEvent::ReasoningDelta {
            session_id,
            message_id,
            delta: delta.into(),
        });
        if delta == "123456" {
            let (rows, _) = render::transcript_lines(&state, 8, &theme);
            assert_eq!(rows[1].to_string(), "│ 123456");
            assert_eq!(rows[2].to_string(), "│ ▌");
        }
        for width in [120, 1, 2, 3, 4, 5, 8, 13, 27, 80] {
            let (lines, _) = render::transcript_lines(&state, width, &theme);
            let body = &lines[1..];
            assert!(
                body.iter().all(|line| line.width() <= width),
                "{width}: {body:?}"
            );
            assert!(body.last().unwrap().to_string().ends_with('▌'));
            if width >= 4 {
                assert!(body.iter().all(|line| line.to_string().starts_with("│ ")));
            }
            if width >= 80 && delta != "123456" {
                assert!(body
                    .iter()
                    .any(|line| line.to_string().contains("let 界 = \"e\u{301}\";")));
                assert!(!body.iter().any(|line| line.to_string().contains("```")));
            }
        }
    }
    state.apply_event(&AgentEvent::TextDelta {
        session_id,
        message_id,
        delta: "answer".into(),
    });
    let (rows, _) = render::transcript_lines(&state, 80, &theme);
    assert!(rows.iter().any(|row| row.to_string() == "│ done"));
    assert!(rows.iter().any(|row| row.to_string().contains("answer▌")));
    assert_eq!(
        rows.iter()
            .filter(|row| row.to_string().contains('▌'))
            .count(),
        1
    );
}

#[test]
fn only_typed_shell_input_gets_the_secondary_prompt_color_and_local_marker() {
    use crate::tui::theme::Theme;
    use ratatui::{backend::TestBackend, Terminal};
    let theme = Theme::default();
    let draw = |state: &mut AppState, width, height| {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| render::draw_interactive(frame, state))
            .unwrap();
        terminal.backend().buffer().clone()
    };
    for mini in [false, true] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.mini_replay = mini.then_some(4);
        let bang = KeyEvent::new(KeyCode::Char('!'), KeyModifiers::NONE);
        let _ = state.handle_key(bang, Instant::now());
        assert_eq!(state.user_shell, UserShell::Editing);
        state.composer.set_text("pwd");
        let painted = draw(&mut state, 90, 24);
        let marker = painted
            .content()
            .iter()
            .position(|cell| cell.symbol() == "!" && cell.fg == theme.secondary)
            .unwrap();
        if mini {
            assert_eq!(painted.content()[marker + 2].symbol(), "p");
        } else {
            let cells = painted.content();
            let label = cells[marker..marker + 20]
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>();
            assert!(label.starts_with("! shell · local only"), "{label}");
            assert_eq!(cells[marker + 2].fg, theme.secondary);
            assert_eq!(cells[marker - marker % 90].fg, theme.secondary);
        }
        let _ = state.handle_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            Instant::now(),
        );
        assert_eq!(state.user_shell, UserShell::Off);
        state.handle_paste("!pwd");
        let chat = draw(&mut state, 90, 24);
        let cells = chat.content();
        assert_eq!(state.user_shell, UserShell::Off);
        assert!(cells
            .iter()
            .any(|c| c.symbol() == if mini { "›" } else { "◆" } && c.fg == theme.accent));
        assert!(!cells
            .iter()
            .any(|c| c.symbol() == "!" && c.fg == theme.secondary));
    }
}
