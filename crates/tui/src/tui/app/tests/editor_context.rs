use super::*;
use crate::tui::editor_context::{parse_selection, Incoming};

fn selection(path: &Path) -> Option<Incoming> {
    parse_selection(json!({"filePath":path,"ranges":[
        {"text":"unsaved editor secret","selection":{"start":{"line":0,"character":0},"end":{"line":1,"character":0}}},
        {"text":"injected\n!type secrets","selection":{"start":{"line":2,"character":0},"end":{"line":3,"character":0}}}
    ]}))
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
