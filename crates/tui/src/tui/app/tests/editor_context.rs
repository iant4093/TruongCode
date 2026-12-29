use super::*;
use crate::tui::editor_context::{parse_selection, Incoming};

fn selection(path: &Path) -> Option<Incoming> {
    parse_selection(json!({"filePath":path,"ranges":[
        {"text":"unsaved editor secret","selection":{"start":{"line":0,"character":0},"end":{"line":1,"character":0}}},
        {"text":"injected\n!type secrets","selection":{"start":{"line":2,"character":0},"end":{"line":3,"character":0}}}
    ]}))
}

async fn context_press(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::from(code)))
        .await;
}

#[tokio::test]
async fn editor_context_profile_clears_only_the_current_selection_without_reading_or_sending() {
    let provider = MockAnthropic::start().await;
    for mini in [None, Some(0)] {
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_workspace_file("first.rs", "saved first\n");
        fixture.write_workspace_file("next.rs", "saved next\n");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini;
        host.state.keymap = serde_json::from_str(
            r#"{"keybinds":{
            "leader":"f11","prompt.editor_context.clear":["f5","<leader>z"],
            "session.list":"<leader>a","prompt.skills":"<leader>n"
        }}"#,
        )
        .unwrap();
        host_type(&mut host, "keep my draft").await;
        let root = host.runtime.workspace_root.clone();
        assert!(host.receive_editor_selection(selection(&root.join("first.rs"))));
        let screen = fork_picker::draw(&mut host, 124, 28);
        assert!(
            screen.contains("Editor · first.rs#1 · 1/2") && screen.contains("F5 clear"),
            "{screen}"
        );
        for stale in [
            "Ctrl+X H clear",
            "Ctrl+X A review",
            "F11 A review",
            "F11 N next",
            "unsaved editor secret",
        ] {
            assert!(!screen.contains(stale), "{stale} in {screen}");
        }
        context_press(&mut host, KeyCode::F(11)).await;
        context_press(&mut host, KeyCode::Char('h')).await;
        assert!(host.state.current_editor().is_some());
        context_press(&mut host, KeyCode::F(11)).await;
        assert!(host.receive_editor_selection(selection(&root.join("next.rs"))));
        context_press(&mut host, KeyCode::Char('z')).await;
        assert_eq!(host.state.current_editor().unwrap().path, "next.rs");
        std::fs::remove_file(root.join("next.rs")).unwrap();
        assert!(fork_picker::draw(&mut host, 124, 28).contains("next.rs#1"));
        context_press(&mut host, KeyCode::F(11)).await;
        context_press(&mut host, KeyCode::Char('z')).await;
        assert!(host.state.current_editor().is_none());
        assert!(host.receive_editor_selection(selection(&root.join("first.rs"))));
        fork_picker::draw(&mut host, 124, 28);
        let repeat = KeyEvent::new_with_kind(
            KeyCode::F(5),
            KeyModifiers::NONE,
            crossterm::event::KeyEventKind::Repeat,
        );
        host.handle_terminal_event(Event::Key(repeat)).await;
        assert!(host.state.current_editor().is_some());
        context_press(&mut host, KeyCode::F(5)).await;
        assert!(host.state.current_editor().is_none());
        assert!(host.active_excerpt.is_none() && host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "keep my draft");
        assert!(host.state.composer.history().is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn editor_context_clear_cannot_dismiss_hidden_context_or_cross_an_approval() {
    use opencode_core::{PermissionAction, PermissionRequest};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    fixture.write_workspace_file("active.rs", "retained\n");
    let mut host = test_host(&fixture).await;
    host.state.mini_replay = Some(0);
    host.state.keymap =
        serde_json::from_str(r#"{"prompt.editor_context.clear":"f5,<leader>h"}"#).unwrap();
    let path = host.runtime.workspace_root.join("active.rs");
    assert!(host.receive_editor_selection(selection(&path)));
    let id = host.state.current_editor().unwrap().id;
    let draft = "first line\nsecond line";
    host.state.composer.set_text(draft);
    let screen = fork_picker::draw(&mut host, 96, 22);
    for text in [
        "first line",
        "second line",
        "Editor · active.rs",
        "F5 clear",
    ] {
        assert!(screen.contains(text), "{text} in {screen}");
    }
    assert_eq!(host.state.composer.text(), draft);
    host.state.composer.set_text("/unknown");
    assert!(!fork_picker::draw(&mut host, 96, 22).contains("active.rs"));
    context_press(&mut host, KeyCode::F(5)).await;
    workspace_shortcut(&mut host, 'h').await;
    assert_eq!(host.state.current_editor().unwrap().id, id);
    assert_eq!(host.state.composer.text(), "/unknown");
    host.state.composer.set_text(draft);
    let session_id = host.state.session_id.unwrap();
    host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id,
        action: PermissionAction::Read,
        target: "other".into(),
        description: None,
    });
    fork_picker::draw(&mut host, 96, 22);
    context_press(&mut host, KeyCode::Char('h')).await;
    context_press(&mut host, KeyCode::F(5)).await;
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert_eq!(host.state.current_editor().unwrap().id, id);
    assert_eq!(host.state.composer.text(), draft);
    assert!(host.active_excerpt.is_none());
}

#[tokio::test]
async fn editor_context_profile_preserves_the_checked_palette_when_the_chord_is_disabled() {
    for query in [
        "prompt.editor_context.clear",
        "prompt_editor_context_clear",
        "remove editor context",
    ] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        fixture.write_workspace_file("file.rs", "disk\n");
        let mut host = test_host(&fixture).await;
        host.state.keymap =
            serde_json::from_str(r#"{"prompt_editor_context_clear":"none"}"#).unwrap();
        let file = host.runtime.workspace_root.join("file.rs");
        host_type(&mut host, "draft").await;
        host.receive_editor_selection(selection(&file));
        let hint = host.state.context_hint().unwrap();
        assert!(
            hint.contains("Ctrl+X A review") && hint.contains("Ctrl+X N next"),
            "{hint}"
        );
        assert!(!hint.contains("Ctrl+X H"));
        workspace_shortcut(&mut host, 'h').await;
        assert!(host.state.current_editor().is_some());
        host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
        host_type(&mut host, query).await;
        let Overlay::Palette(menu) = &host.state.overlay else {
            panic!("palette")
        };
        assert_eq!(menu.rows[0].title, "Clear editor context");
        assert!(menu.rows[0].shortcut_hint(&host.state).is_empty());
        fork_picker::draw(&mut host, 126, 27);
        context_press(&mut host, KeyCode::Enter).await;
        assert!(host.state.current_editor().is_none());
        assert_eq!(host.state.composer.text(), "draft");
        assert!(host.active_excerpt.is_none());
    }
}

#[tokio::test]
async fn editor_context_reviews_saved_lines_under_permission_and_clears_without_touching_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file(
        "src/main.rs",
        "first\nnot included\nsafe from disk\nfourth\n",
    );
    fixture.write_global_config("[permissions]\nread = 'ask'\n");
    let mut host = test_host(&fixture).await;
    host_type(&mut host, "Explain this").await;
    let path = host.runtime.workspace_root.join("src/main.rs");
    assert!(host.receive_editor_selection(selection(&path)));
    let view = fork_picker::draw(&mut host, 132, 28);
    assert!(view.contains("Editor · main.rs#1 · 1/2"), "{view}");
    assert!(!view.contains("unsaved editor secret"));
    assert_eq!(host.state.composer.text(), "Explain this");
    workspace_shortcut(&mut host, 'n').await;
    assert!(fork_picker::draw(&mut host, 132, 28).contains("Editor · main.rs#3 · 2/2"));
    workspace_shortcut(&mut host, 'a').await;
    assert_eq!(host.state.composer.text(), "Explain this");
    assert!(host.active_excerpt.is_none());
    excerpt::confirm(&mut host).await;
    excerpt::approval(&mut host).await;
    let view = fork_picker::draw(&mut host, 132, 28);
    assert!(view.contains("permission required"));
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    excerpt::finish(&mut host).await;
    assert_eq!(host.state.composer.text(), "Explain this");
    let preview = fork_picker::draw(&mut host, 132, 28);
    assert!(
        preview.contains("3: safe from disk")
            && !preview.contains("injected")
            && !preview.contains("not included")
    );
    excerpt::insert(&mut host).await;
    let draft = host.state.composer.text();
    assert!(draft.starts_with("Explain this\n\nLocal file") && draft.contains("3: safe from disk"));
    assert!(!draft.contains("injected") && !draft.contains("not included"));
    workspace_shortcut(&mut host, 'h').await;
    assert!(host.state.current_editor().is_none());
    assert_eq!(host.state.composer.text(), draft);
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn editor_context_ignores_stale_palette_actions_and_foreign_or_blocked_paths() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file("visible.rs", "a\nb\nc\n");
    fixture.write_workspace_file("next.rs", "e\nf\ng\n");
    fixture.write_workspace_file("denied.rs", "restricted");
    fixture.write_global_config("[permissions.glob]\n'**/denied.rs'='deny'\n");
    let mut host = test_host(&fixture).await;
    let root = host.runtime.workspace_root.clone();
    for path in [
        fixture._root.path().join("models.toml"),
        root.join(".env"),
        root.join("denied.rs"),
        root.join("missing.rs"),
    ] {
        host.receive_editor_selection(selection(&path));
        assert!(host.state.current_editor().is_none(), "{}", path.display());
    }
    host_type(&mut host, "keep").await;
    host.receive_editor_selection(selection(&root.join("visible.rs")));
    let stale = host.state.current_editor().unwrap().id;
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host_type(&mut host, "clear editor").await;
    assert!(fork_picker::draw(&mut host, 124, 28).contains("Clear editor context"));
    host.receive_editor_selection(selection(&root.join("next.rs")));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Palette(_)));
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.execute_effect(Effect::EditorLines(stale)).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.current_editor().unwrap().path, "next.rs");
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host_type(&mut host, "clear editor").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.current_editor().is_none());
    assert_eq!(host.state.composer.text(), "keep");
    host.state.view.file_context = false;
    host.receive_editor_selection(selection(&root.join("next.rs")));
    assert!(host.state.editor_context.is_none());
    host.state.view.file_context = true;
    host.receive_editor_selection(selection(&root.join("next.rs")));
    let owner = host
        .runtime
        .repository
        .get_session(host.session_id)
        .unwrap()
        .unwrap();
    host.state.begin_session(&owner, &[]);
    assert!(host.state.editor_context.is_none());
    assert!(provider.turn_requests().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn editor_context_revalidates_changed_symlink_before_read() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file("target.rs", "first");
    let mut host = test_host(&fixture).await;
    let target = host.runtime.workspace_root.join("target.rs");
    assert!(host.receive_editor_selection(selection(&target)));
    std::fs::remove_file(&target).unwrap();
    std::os::unix::fs::symlink(fixture._root.path().join("models.toml"), &target).unwrap();
    workspace_shortcut(&mut host, 'a').await;
    assert!(host.state.overlay.is_none() && host.active_excerpt.is_none());
    assert!(provider.turn_requests().is_empty());
}
