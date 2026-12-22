use super::fork_picker::draw;
use super::*;
use crate::tui::{
    aside::Phase,
    display::{Setting, TranscriptDisplay},
    editor::ProtectedValues,
    export::{document, Format},
    find,
};
use opencode_core::permission::{PermissionAction, PermissionRequest};

fn prompt(text: impl Into<String>) -> TranscriptEntry {
    TranscriptEntry::User { text: text.into() }
}

fn answer() -> TranscriptEntry {
    TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "visible answer".into(),
    }
}

#[test]
fn unbroken_prompts_bypass_wrapping_and_scanning_and_short_rows_stay_unchanged() {
    let mut state = AppState::new(".");
    state.transcript = vec![
        prompt("a".repeat(1024)),
        prompt("b".repeat(1025)),
        prompt("eight\n".repeat(8)),
        prompt("nine\n".repeat(9)),
        prompt("Ω".repeat(2 * 1024 * 1024)),
        answer(),
    ];
    assert!((0..6).all(|i| !state.prompt_folded(i)));
    state.change_view(Setting::FoldPrompts, false);
    assert_eq!(
        (0..6)
            .filter(|&i| state.prompt_folded(i))
            .collect::<Vec<_>>(),
        [1, 3, 4]
    );
    let page = rendered_screen(&state);
    assert!(page.contains("Folded prompt") && !page.contains("Ω"));
    assert!(find::search(&state, false, "Ω", 40).is_empty());
    assert!(find::search(&state, true, "Ω", 40).is_empty());
    assert_eq!(find::search(&state, true, "", 40).len(), 5);
    let export = document(&state, Format::Plain, &ProtectedValues::default()).unwrap();
    assert!(export.text.contains("eight") && !export.text.contains("nine"));
    assert!(export.text.contains("visible answer") && !export.text.contains("Ω"));
}

#[tokio::test]
async fn inspect_one_prompt_from_the_timeline_reanchors_without_a_draft_or_history_edit() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        host.state.mini_quiet = mini;
        host.state.transcript = vec![
            prompt("OLDER_λ\n".repeat(34)),
            answer(),
            prompt("NEWER_猫\n".repeat(26)),
            answer(),
        ];
        let original = host.state.transcript.clone();
        assert!(!host.state.view.fold_prompts);
        submit_draft(&mut host, "/settings fold prompts").await;
        assert!(draw(&mut host, 112, 29).contains("Fold prompts"));
        super::display::press(&mut host, KeyCode::Right).await;
        super::display::press(&mut host, KeyCode::F(3)).await;
        assert!(host.state.overlay.is_none());
        let dir = &host.runtime.loaded.paths.data_dir;
        assert!(TranscriptDisplay::load(dir).fold_prompts);
        let prefs = std::fs::read_to_string(dir.join("tui-view.json")).unwrap();
        assert!(!prefs.contains("NEWER") && !prefs.contains(&host.session_id.to_string()));
        host.state.composer.set_text("private draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        let page = draw(&mut host, 102, 28);
        assert!(page.contains("Folded prompt") && page.contains("Ctrl+X J"));
        assert!(!page.contains("OLDER") && !page.contains("NEWER"));
        host.state.open_navigation(true, "");
        let menu = draw(&mut host, 112, 26);
        assert!(menu.contains("Folded prompt") && !menu.contains("NEWER"));
        host_key_plain(&mut host, KeyCode::Down).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.navigation_cursor, Some(0));
        workspace_shortcut(&mut host, 'j').await;
        for (w, h) in [(110, 27), (45, 12), (82, 22)] {
            let page = draw(&mut host, w, h);
            assert!(
                page.contains("OLDER_λ") && !page.contains("NEWER"),
                "{page}"
            );
            assert_eq!(host.state.viewport_entry, Some(0));
        }
        assert_eq!(find::search(&host.state, false, "older_λ", 80).len(), 1);
        host.state.adjacent_prompt(true);
        workspace_shortcut(&mut host, 'j').await;
        let page = draw(&mut host, 104, 24);
        assert!(page.contains("NEWER_猫") && !page.contains("OLDER"));
        assert!(host.state.prompt_folded(0));
        host.state.scroll_down(2);
        draw(&mut host, 68, 15);
        workspace_shortcut(&mut host, 'j').await;
        assert!(host.state.prompt_folded(2));
        assert_eq!(host.state.pending_jump, Some(2));
        assert!(find::search(&host.state, false, "newer", 80).is_empty());
        assert_eq!(host.state.transcript, original);
        assert_eq!(host.state.composer.text(), "private draft");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert!(host.state.composer.history().is_empty());
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn folding_controls_side_question_and_export_content_without_unfolding_on_search() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let body = "PRIVATE_λ\n".repeat(12);
    host.state.view.fold_prompts = true;
    host.state.transcript = vec![prompt(body), answer()];
    for show in [false, true, false] {
        let protected = ProtectedValues::default();
        for format in [Format::Plain, Format::Json, Format::Markdown] {
            let doc = document(&host.state, format, &protected).unwrap();
            assert_eq!(doc.text.contains("PRIVATE_λ"), show);
            assert!(!doc.text.contains("Folded prompt"));
            assert!(doc.text.contains("visible answer"));
        }
        submit_draft(&mut host, "/btw ask separately").await;
        let Phase::Review(review) = &host.state.displayed_aside().unwrap().phase else {
            panic!("expected context review")
        };
        assert!(review.body.contains("visible answer"));
        assert_eq!(review.body.contains("PRIVATE_λ"), show);
        host_key_plain(&mut host, KeyCode::Esc).await;
        host.state.composer.clear();
        host.state.follow_latest();
        workspace_shortcut(&mut host, 'j').await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn replay_settings_and_interrupted_shortcuts_revoke_or_preserve_private_prompt_state() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let row = host
        .runtime
        .repository
        .get_session(host.session_id)
        .unwrap()
        .unwrap();
    let messages = [Message::text(
        host.session_id,
        Role::User,
        "PRIVATE\n".repeat(12),
        1,
    )];
    host.state.view.fold_prompts = true;
    host.state.begin_session(&row, &messages);
    workspace_shortcut(&mut host, 'j').await;
    assert!(!host.state.prompt_folded(0));
    host.state.change_view(Setting::FoldPrompts, false);
    host.state.change_view(Setting::FoldPrompts, false);
    assert!(host.state.prompt_folded(0));
    workspace_shortcut(&mut host, 'j').await;
    assert!(!host.state.prompt_folded(0));
    host.state.begin_session(&row, &messages);
    assert!(host.state.prompt_folded(0));
    host.state.transcript.extend([prompt("short"), answer()]);
    for index in [1, 2] {
        host.state.jump_to_entry(index);
        workspace_shortcut(&mut host, 'j').await;
        assert!(host.state.prompt_folded(0));
        assert_eq!(host.state.navigation_cursor, Some(index));
    }
    host.state.follow_latest();
    host.state.selected_tool = Some(0);
    workspace_shortcut(&mut host, 'j').await;
    assert!(host.state.prompt_folded(0));
    host.state.selected_tool = None;
    host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "workspace".into(),
        description: None,
    });
    host_key_plain(&mut host, KeyCode::Char('j')).await;
    assert!(host.state.pending_permission.is_some());
    assert!(host.state.prompt_folded(0));
    assert!(!draw(&mut host, 100, 30).contains("PRIVATE"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
