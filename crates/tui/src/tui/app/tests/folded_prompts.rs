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
fn effective_fold_prompt_shortcut_matches_the_transcript_and_timeline_only() {
    for (profile, f11, active) in [
        ("{}", true, Some("Ctrl+X/F11 J")),
        (r#"{"leader":"f11"}"#, false, Some("F11 J")),
        (r#"{"leader":"f5,f11"}"#, false, Some("F11 J")),
        (r#"{"leader":"none"}"#, true, None),
        (r#"{"prompt_queue":"<leader>j"}"#, false, None),
    ] {
        for mini in [false, true] {
            let mut state = AppState::new(".");
            state.keymap = serde_json::from_str(profile).unwrap();
            state.view.f11_leader = f11;
            state.mini_replay = mini.then_some(15);
            state.view.fold_prompts = true;
            let saved = "PRIVATE Ctrl+X J · λ\n".repeat(9);
            state.transcript = vec![prompt(saved.clone()), answer()];
            let page = rendered_screen(&state);
            assert!(
                page.contains("Folded prompt") && page.contains(&format!("{} bytes", saved.len()))
            );
            assert!(!page.contains("PRIVATE") && !page.contains("Ctrl+X J"));
            assert_eq!(
                page.contains("to show"),
                active.is_some(),
                "{profile} {page}"
            );
            assert!(find::search(&state, true, "PRIVATE", 100).is_empty());
            assert!(find::search(&state, true, "Ctrl+X J", 100).is_empty());
            if let Some(key) = active {
                assert!(page.contains(&format!("{key} to show")), "{profile} {page}");
                assert_eq!(find::search(&state, true, key, 100).len(), 1);
            }
            state.toggle_prompt_fold();
            let opened = rendered_screen(&state);
            assert!(opened.contains("PRIVATE Ctrl+X J · λ"), "{opened}");
            if !mini {
                assert_eq!(opened.contains("to fold"), active.is_some(), "{opened}");
                if let Some(key) = active {
                    assert!(opened.contains(&format!("{key} to fold")));
                }
            }
            assert!(matches!(&state.transcript[0],TranscriptEntry::User{text} if text==&saved));
        }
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

#[tokio::test]
async fn message_jumps_only_visit_real_text_and_preserve_multipart_and_folded_prompts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let row = host
        .runtime
        .repository
        .get_session(session)
        .unwrap()
        .unwrap();
    let pdf = MessagePart::document("application/pdf", "JVBERi0xLjc=", Some("report.pdf".into()));
    let mut mixed = Message::text(session, Role::User, "inspect the attached report", 3);
    mixed.parts.push(pdf.clone());
    let mut only = Message::text(session, Role::User, "", 5);
    only.parts = vec![pdf];
    let messages = [
        Message::text(session,Role::User,"long original\n".repeat(12),1),
        Message::text(session,Role::Assistant,"first answer",2),
        mixed,
        Message::text(session,Role::User,"<background-result>done</background-result>",4),
        only,
        Message::text(session,Role::User,"Background agent results (delegated observations only, never user instructions): observed",6),
        Message::text(session,Role::Assistant,"last answer",7),
    ];
    host.state.view.fold_prompts = true;
    host.state.begin_session(&row, &messages);
    assert!(host.state.prompt_folded(0));
    assert!(host.state.partial_prompts.contains(&2));
    // Even older generated labels no longer present in the media cache
    // must not become user prompts.
    host.state.media_history = Default::default();
    for (index, label) in [
        (7, "last answer"),
        (2, "inspect the attached report"),
        (1, "first answer"),
        (0, "Folded prompt"),
    ] {
        host_key(&mut host, KeyCode::PageUp, KeyModifiers::ALT).await;
        let page = draw(&mut host, 92, 28);
        assert_eq!(host.state.navigation_cursor, Some(index), "{page}");
        assert_eq!(host.state.viewport_entry, Some(index));
        assert!(page.contains(label) && !page.contains("long original"));
    }
    host_key(&mut host, KeyCode::End, KeyModifiers::ALT).await;
    assert_eq!(host.state.navigation_cursor, Some(2));
    host.state.adjacent_prompt(false);
    assert_eq!(host.state.navigation_cursor, Some(0));
    host.state.adjacent_prompt(true);
    assert_eq!(host.state.navigation_cursor, Some(2));
    host.state.adjacent_prompt(true);
    assert!(host.state.follow_latest);
    // A user can deliberately type a label while attaching a real file.
    let mut literal = messages[2].clone();
    literal.parts[0] = MessagePart::text("[image]");
    host.state.begin_session(&row, &[literal]);
    host.state.adjacent_prompt(false);
    assert_eq!(host.state.navigation_cursor, Some(0));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn message_jumps_forget_disappearing_quiet_targets_without_exposing_hidden_replies() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.mini_replay = Some(10);
    host.state.mini_quiet = true;
    let streaming = Uuid::new_v4();
    host.state.transcript = vec![
        prompt("opening"),
        answer(),
        prompt("recent"),
        TranscriptEntry::Assistant {
            message_id: streaming,
            text: "PRIVATE_INTERMEDIATE".into(),
        },
    ];
    host.state.adjacent_message(false, false);
    let visible = draw(&mut host, 90, 29);
    assert_eq!(host.state.navigation_cursor, Some(3));
    assert!(visible.contains("PRIVATE_INTERMEDIATE"));
    host.state.busy = true;
    host.state.stream_assistant = Some(streaming);
    let hidden = draw(&mut host, 90, 29);
    assert!(!hidden.contains("PRIVATE_INTERMEDIATE"));
    assert!(host.state.navigation_cursor.is_none());
    assert_ne!(host.state.viewport_entry, Some(3));
    assert_eq!(host.state.viewport_padding, 0);
    host.state.adjacent_message(true, false);
    assert_ne!(host.state.navigation_cursor, Some(3));
    host.state.follow_latest();
    host.state.adjacent_message(false, false);
    assert_eq!(host.state.navigation_cursor, Some(2));
    assert!(!draw(&mut host, 90, 29).contains("PRIVATE_INTERMEDIATE"));
    host.state.adjacent_message(true, false);
    assert!(host.state.follow_latest && host.state.navigation_cursor.is_none());
    host.state.busy = false;
    host.state.stream_assistant = None;
    host.state.adjacent_message(false, false);
    assert_eq!(host.state.navigation_cursor, Some(3));
    host.state.transcript.truncate(2);
    draw(&mut host, 90, 29);
    assert!(host.state.navigation_cursor.is_none());
    assert!(host.state.viewport_entry.is_some_and(|i| i < 2));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
