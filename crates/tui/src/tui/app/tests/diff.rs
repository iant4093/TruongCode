use super::*;
#[path = "diff_find.rs"]
mod diff_find;
#[path = "diff_turn.rs"]
mod diff_turn;
use crate::tui::state::diff::Menu;
use opencode_core::{PermissionAction, PermissionRequest};

const PATCH: &str = "\
--- a/src/café.rs\n+++ b/src/café.rs\n@@ -1,3 +1,3 @@\n shared\n--- a/lookalike.rs\n+++ b/lookalike.rs\n unchanged\n\
@@ -19 +19 @@\n-old value\n+新的 value\n\\ No newline at end of file\n\
--- /dev/null\n+++ b/empty.txt\n\
--- a/removed.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-retired\n";
const EDIT: &str = "--- a/file.rs\n+++ b/file.rs\n@@ -1 +1 @@\n-before\n+after\n";

fn events(session_id: Uuid, name: &str, diff: &str) -> (AgentEvent, AgentEvent) {
    let message_id = Uuid::new_v4();
    let call_id = Uuid::new_v4().to_string();
    (
        AgentEvent::ToolCallStarted {
            session_id,
            message_id,
            call_id: call_id.clone(),
            name: name.into(),
            arguments: json!({"path":"private arguments"}),
        },
        AgentEvent::ToolCallCompleted {
            session_id,
            message_id,
            call_id,
            name: name.into(),
            output: "private result".into(),
            is_error: false,
            cancelled: false,
            exit_code: None,
            truncated: false,
            diff: Some(diff.into()),
            images: vec![],
        },
    )
}

fn change(host: &mut Host, name: &str, diff: &str) {
    let (start, finish) = events(host.session_id, name, diff);
    host.handle_agent_event(start);
    host.handle_agent_event(finish);
}

fn panel(host: &Host) -> &Menu {
    host.state.displayed_diff().expect("live diff viewer")
}

async fn key(host: &mut Host, ch: char) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char(ch),
        KeyModifiers::NONE,
    )))
    .await;
}

fn screen(host: &mut Host) -> String {
    screen_at(host, 120, 24)
}

fn screen_at(host: &mut Host, width: u16, height: u16) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    // Skip continuation cells occupied by a preceding wide glyph, preserving
    // the actual row breaks for assertions about split layout.
    let mut out = String::new();
    for row in terminal
        .backend()
        .buffer()
        .content()
        .chunks(usize::from(width))
    {
        let mut skip = 0;
        for cell in row {
            if skip != 0 {
                skip -= 1;
                continue;
            }
            out.push_str(cell.symbol());
            skip = ratatui::text::Span::raw(cell.symbol())
                .width()
                .saturating_sub(1);
        }
        out.push('\n');
    }
    out
}

#[tokio::test]
async fn hidden_diff_shortcut_uses_the_prompt_binding_and_leaves_the_draft_and_review_alone() {
    let provider = MockAnthropic::start().await;
    let fallback = "Use Ctrl+P and search for Tool details.";
    for (keys, guide) in [
        ("{}", "Press F7 before reviewing changes."),
        (
            r#"{"session.tool.details":"f4"}"#,
            "Press F4 before reviewing changes.",
        ),
        (
            r#"{"leader":"f11","session.tool.details":"<leader>z"}"#,
            "Press F11 Z before reviewing changes.",
        ),
        (r#"{"session.tool.details":"none"}"#, fallback),
        (r#"{"session.list":"f7"}"#, fallback),
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.keymap = serde_json::from_str(keys).unwrap();
        host.state.view.hide_tool_details = true;
        change(&mut host, "apply_patch", PATCH);
        type_into(&mut host.state, "/diff session");
        let draft = host.state.composer.clone();
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert!(
            matches!(
                host.state.transcript.last(),
                Some(TranscriptEntry::Notice { text, .. })
                    if text == &format!("Tool details are hidden. {guide}")
            ),
            "{keys}"
        );
        let shown = screen(&mut host);
        assert!(shown.contains(guide), "{shown}");
        for hidden in [
            "src/café.rs",
            "private arguments",
            "private result",
            "Live file changes",
        ] {
            assert!(!shown.contains(hidden), "{shown}");
        }
        assert!(host.state.overlay.is_none());
        assert!(host.state.displayed_diff().is_none() && host.state.view.hide_tool_details);
        assert_eq!(host.state.composer.text(), draft.text());
        assert_eq!(host.state.composer.cursor(), draft.cursor());
        assert!(!fixture.paths.data_dir.join("tui-view.json").exists());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_diff_visits_real_hunks_tracks_local_reviews_and_preserves_focus_on_resize() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    change(&mut host, "apply_patch", PATCH);
    assert!(host.state.overlay.is_none());
    submit_draft(&mut host, "/diff").await;
    let initial = screen(&mut host);
    for label in [
        "Live file changes",
        "apply_patch",
        "src/café.rs",
        "+2 -2",
        "新的 value",
        "⟨no newline⟩",
        "Unified",
    ] {
        assert!(initial.contains(label), "{label} missing from {initial}");
    }
    for hidden in ["private arguments", "private result"] {
        assert!(!initial.contains(hidden));
    }
    assert_eq!(panel(&host).files.len(), 3);
    assert_eq!(panel(&host).files[0].pairs.len(), 6);
    key(&mut host, ']').await;
    assert_eq!(panel(&host).cursor, 5);
    assert_eq!(panel(&host).files[0].rows[5].text, "@@ -19 +19 @@");
    key(&mut host, 'v').await;
    let split = screen(&mut host);
    assert!(split.contains("Split · before / after"));
    assert!(split
        .lines()
        .any(|row| row.contains("old value") && row.contains("新的 value")));
    assert!(panel(&host).side_by_side);
    assert_eq!(panel(&host).files[0].position(true, panel(&host).cursor), 4);
    let narrow = fork_picker::draw(&mut host, 43, 11);
    assert!(narrow.contains("Unified · narrow"));
    assert_eq!(panel(&host).cursor, 5);
    assert_eq!(panel(&host).files[0].rows[5].text, "@@ -19 +19 @@");
    assert!(!panel(&host).side_by_side);
    key(&mut host, '[').await;
    assert_eq!(panel(&host).cursor, 0);
    key(&mut host, 'm').await;
    assert!(screen(&mut host).contains("[x] apply_patch"));
    key(&mut host, 'n').await;
    key(&mut host, 'm').await;
    assert!(!panel(&host).files[1].reviewed);
    assert!(screen(&mut host).contains("Empty file"));
    key(&mut host, 'n').await;
    assert!(screen(&mut host).contains("deleted +0 -1"));
    key(&mut host, 'n').await;
    assert_eq!(panel(&host).selected, 0);
    key(&mut host, 'b').await;
    assert!(!screen(&mut host).contains("empty.txt"));
    key(&mut host, '?').await;
    assert!(screen(&mut host).contains("keyboard shortcuts"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(panel(&host).files[0].reviewed);
    key(&mut host, 'q').await;
    assert!(host.state.overlay.is_none());
    submit_draft(&mut host, "/diff").await;
    assert!(panel(&host).files.iter().all(|f| !f.reviewed));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_diff_requires_exact_paired_live_events_and_ignores_arbitrary_results() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let bad = EDIT.replace("after", "must-not-render");
    for name in ["bash", "subagent", "mcp__edit", "EDIT"] {
        change(&mut host, name, &bad);
    }
    let (start, finish) = events(Uuid::new_v4(), "write", &bad);
    host.handle_agent_event(start);
    host.handle_agent_event(finish);
    for reason in [
        "owner",
        "name",
        "orphan",
        "error",
        "truncated",
        "duplicate",
        "late",
    ] {
        let (start, mut finish) = events(session, "edit", &bad);
        if reason != "orphan" {
            host.handle_agent_event(start.clone());
        }
        if reason == "duplicate" {
            host.handle_agent_event(start);
        }
        let AgentEvent::ToolCallCompleted {
            message_id,
            name,
            is_error,
            truncated,
            ..
        } = &mut finish
        else {
            unreachable!()
        };
        match reason {
            "owner" => *message_id = Uuid::new_v4(),
            "name" => *name = "other".to_owned(),
            "error" => *is_error = true,
            "truncated" => *truncated = true,
            _ => {}
        }
        host.handle_agent_event(finish.clone());
        if reason == "late" {
            host.handle_agent_event(finish);
        }
    }
    change(&mut host, "edit", EDIT);
    change(&mut host, "write", &EDIT.replace("after", "latest"));
    submit_draft(&mut host, "/diff").await;
    let shown = screen(&mut host);
    assert_eq!(panel(&host).files.len(), 2);
    assert!(panel(&host).omitted >= 7 && shown.contains("Partial"));
    assert!(shown.contains("latest") && !shown.contains("must-not-render"));
    key(&mut host, 'p').await;
    let previous = screen(&mut host);
    assert!(previous.contains("after") && !previous.contains("must-not-render"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_diff_hides_credentials_long_lines_and_controls_before_render_or_pan() {
    use opencode_integrations::env_secrets::EnvSecretScope;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "REVIEW_FIXTURE",
            "topfragment\nbottomfragment",
            EnvSecretScope::Project,
        )
        .unwrap();
    let payload = format!("--- /dev/null\n+++ b/readme.md\n@@ -0,0 +1,9 @@\n+visible\n+tui-test-key\n+topfragment\n+bottomfragment\n+Authorization: Bearer should-hide\n+\\r\u{1b}[2Jhijack\n+\u{202e}spoof\n+{}\n+\tcafé 🦊\n","z".repeat(5000));
    change(&mut host, "write", &payload);
    submit_draft(&mut host, "/diff").await;
    let shown = screen(&mut host);
    assert!(
        shown.contains("visible") && shown.contains("café") && shown.contains("🦊"),
        "{shown}"
    );
    assert_eq!(panel(&host).files[0].hidden, 7);
    key(&mut host, 'm').await;
    assert!(!panel(&host).files[0].reviewed);
    host_key_plain(&mut host, KeyCode::Right).await;
    let panned = screen(&mut host);
    key(&mut host, 'w').await;
    let wrapped = screen_at(&mut host, 38, 28);
    key(&mut host, 'm').await;
    assert!(!panel(&host).files[0].reviewed && panel(&host).wrap);
    let debug = format!("{:?}", host.state.overlay);
    for fragment in [
        "tui-test-key",
        "topfragment",
        "bottomfragment",
        "should-hide",
        "hijack",
        "spoof",
        "\u{202e}",
        "zzzzzz",
    ] {
        assert!(
            !shown.contains(fragment)
                && !panned.contains(fragment)
                && !debug.contains(fragment)
                && !wrapped.contains(fragment)
        );
    }
    host_key_plain(&mut host, KeyCode::F(7)).await;
    assert!(host.state.view.hide_tool_details && host.state.overlay.is_none());
    submit_draft(&mut host, "/diff").await;
    assert!(host.state.displayed_diff().is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_diff_preserves_palette_draft_custom_commands_and_pending_decisions() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    change(&mut host, "edit", EDIT);
    host.submit_initial("/diff").await;
    assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
    submit_draft(&mut host, "/diff ../file").await;
    assert_eq!(host.state.composer.text(), "/diff ../file");
    host.state.composer.clear();
    fixture.write_workspace_file("paper.pdf", "%PDF-1.7\nfixture\n%%EOF");
    submit_draft(&mut host, "/attach paper.pdf").await;
    host.state.composer.set_text("keep this text");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.handle_terminal_event(Event::Paste("diff".into()))
        .await;
    assert!(screen(&mut host).contains("Review live file changes"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(panel(&host).files.len(), 1);
    host.handle_terminal_event(Event::Paste("not a command".into()))
        .await;
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "waiting".into(),
        description: None,
    });
    assert!(host.state.displayed_diff().is_none());
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(host.state.composer.text(), "keep this text");
    assert!(host.state.has_files());
    assert!(host.state.composer.history().is_empty());
    fixture.write_command("diff", "custom diff");
    let mut custom = test_host(&fixture).await;
    type_into(&mut custom.state, "/diff");
    assert!(!custom.state.native_diff("/diff"));
    assert!(custom.state.typed_diff().is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_diff_rejects_malformed_sections_and_caps_entire_calls_without_prefix_leaks() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    for path in [
        "../outside",
        "/absolute",
        "trick\u{202e}path",
        "a\\..\\other",
        ".env.local",
        "key.pem",
        "tui-test-key",
    ] {
        change(&mut host, "write", &EDIT.replace("file.rs", path));
    }
    for broken in [
        EDIT.replace("@@ -1 +1 @@", "@@ -1,12 +1 @@"),
        EDIT.replace("b/file.rs", "b/other.rs"),
        EDIT.replace("@@ -1 +1 @@", "@@ -4294967295 +1 @@"),
        EDIT.trim_end().to_string(),
        format!("{EDIT}--- a/truncated.rs\n"),
        format!("{EDIT}{EDIT}"),
    ] {
        change(&mut host, "edit", &broken);
    }
    change(
        &mut host,
        "apply_patch",
        &format!("{EDIT}{}", "a".repeat(513 * 1024)),
    );
    change(
        &mut host,
        "apply_patch",
        &format!("{EDIT}{}", "+x\n".repeat(8200)),
    );
    change(
        &mut host,
        "write",
        "--- /dev/null\n+++ b/safe.txt\n@@ -0,0 +1 @@\n+shown\r\n",
    );
    submit_draft(&mut host, "/diff").await;
    let view = screen(&mut host);
    assert!(view.contains("limit reached") && view.contains("shown") && !view.contains("file.rs"));
    assert_eq!(panel(&host).files.len(), 1);
    assert_eq!(panel(&host).omitted, 13);
    assert!(panel(&host).limited);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_diff_rejects_reused_tickets_replaced_workspace_and_unreadable_credentials() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    change(&mut host, "edit", EDIT);
    let stale = host.state.request_diff(false).pop().unwrap();
    host_key_plain(&mut host, KeyCode::Esc).await;
    let next = host.state.request_diff(false).pop().unwrap();
    host.execute_effect(stale).await;
    assert!(panel(&host).files.is_empty() && panel(&host).pending.is_some());
    let root = host.state.workspace_root.clone();
    host.state.workspace_root = fixture.state_root.clone();
    host.execute_effect(next).await;
    assert!(host.state.overlay.is_none());
    host.state.workspace_root = root;
    std::fs::write(&fixture.paths.auth_file, "not valid toml").unwrap();
    submit_draft(&mut host, "/diff").await;
    assert!(host.state.overlay.is_none());
    assert!(rendered_screen(&host.state).contains("Could not verify credentials"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_diff_split_numbers_follow_each_side_and_pan_stops_on_a_whole_grapheme() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let text=format!("--- a/task-name.rs\n+++ b/task-name.rs\n@@ -7,2 +7,3 @@\n-before\n+inserted\n+{}\n next row\n",
        "🦊".repeat(32)+"end");
    change(&mut host, "edit", &text);
    submit_draft(&mut host, "/diff").await;
    key(&mut host, 'v').await;
    let split = screen(&mut host);
    let pair = split.lines().find(|row| row.contains("next row")).unwrap();
    assert!(
        pair.contains("8   next row") && pair.contains("9   next row"),
        "{pair}"
    );
    assert!(!split.contains("end"));
    for _ in 0..10 {
        host_key_plain(&mut host, KeyCode::Right).await;
    }
    assert_eq!(panel(&host).offset, 32);
    assert!(screen(&mut host).contains("+ end"));
    key(&mut host, 'G').await;
    assert_eq!(panel(&host).cursor, 4);
    key(&mut host, 'g').await;
    key(&mut host, 'g').await;
    assert_eq!(panel(&host).cursor, 0);
    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    assert_eq!(panel(&host).cursor, 4);
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert_eq!(panel(&host).cursor, 0);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_diff_auto_resizes_without_moving_the_cursor_or_writing_transient_toggles() {
    use crate::tui::display::{DiffLayout, Setting};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/settings split diff").await;
    assert!(
        matches!(&host.state.overlay,Overlay::Settings(menu) if menu.choice()==Some(Setting::DiffLayout))
    );
    assert!(fork_picker::draw(&mut host, 102, 28).contains("Diff layout"));
    super::display::press(&mut host, KeyCode::Right).await;
    assert_eq!(host.state.view.diff_layout, DiffLayout::Auto);
    super::display::press(&mut host, KeyCode::Esc).await;
    super::display::press(&mut host, KeyCode::Esc).await;
    let path = fixture.paths.data_dir.join("tui-view.json");
    let saved = std::fs::read(&path).unwrap();
    drop(host);
    let mut host = test_host(&fixture).await;
    assert_eq!(host.state.view.diff_layout, DiffLayout::Auto);
    change(&mut host, "apply_patch", PATCH);
    submit_draft(&mut host, "/diff").await;
    key(&mut host, ']').await;
    for (width, split, tree) in [
        (112, true, true),
        (111, false, true),
        (80, false, true),
        (79, false, false),
        (42, false, false),
        (150, true, true),
    ] {
        let text = fork_picker::draw(&mut host, width, 21);
        assert_eq!(panel(&host).side_by_side, split, "{width}: {text}");
        assert_eq!(text.contains("›[ ] café.rs"), tree, "{width}: {text}");
        assert_eq!(panel(&host).cursor, 5);
    }
    key(&mut host, 'v').await;
    assert!(screen(&mut host).contains("Unified"));
    assert_eq!(panel(&host).layout, DiffLayout::Unified);
    key(&mut host, 'b').await;
    assert!(!screen(&mut host).contains("›[ ] café.rs"));
    key(&mut host, 'q').await;
    submit_draft(&mut host, "/diff").await;
    let text = fork_picker::draw(&mut host, 100, 24);
    assert!(text.contains("Unified") && text.contains("›[ ] café.rs"));
    key(&mut host, 'b').await;
    assert!(fork_picker::draw(&mut host, 84, 24).contains("Split · before / after"));
    assert!(fork_picker::draw(&mut host, 83, 24).contains("Unified"));
    key(&mut host, 'b').await;
    assert!(fork_picker::draw(&mut host, 100, 24).contains("Unified"));
    key(&mut host, 'v').await;
    let text = fork_picker::draw(&mut host, 100, 24);
    assert!(text.contains("Split · before / after") && !text.contains("›[ ] café.rs"));
    assert_eq!(panel(&host).layout, DiffLayout::Split);
    key(&mut host, 'q').await;
    assert_eq!(std::fs::read(&path).unwrap(), saved);
    assert!(host.state.composer.history().is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn continuous_diff_scrolls_across_empty_files_and_keeps_the_selected_source_row() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    change(&mut host, "apply_patch", PATCH);
    submit_draft(&mut host, "/diff").await;
    let initial = screen(&mut host);
    assert!(!panel(&host).continuous && !initial.contains("retired"));
    assert!(initial.contains("s One/all") && initial.contains("d Source"));
    key(&mut host, 's').await;
    let all = screen(&mut host);
    assert!(
        all.contains("All files") && all.contains("retired") && all.contains("Empty file"),
        "{all}"
    );
    assert!(!all.contains("private arguments") && !all.contains("private result"));
    key(&mut host, ']').await;
    key(&mut host, 'v').await;
    assert!(screen(&mut host).contains("Split · before / after"));
    assert_eq!(panel(&host).cursor, 5);
    host_key_plain(&mut host, KeyCode::Down).await;
    let anchored = panel(&host).cursor;
    assert_eq!(panel(&host).files[0].rows[anchored].text, "old value");
    let thin = fork_picker::draw(&mut host, 35, 10);
    assert!(
        thin.contains("old value") && thin.contains("Unified"),
        "{thin}"
    );
    assert_eq!(panel(&host).cursor, anchored);
    key(&mut host, 's').await;
    assert_eq!(panel(&host).cursor, anchored);
    assert!(!screen(&mut host).contains("retired"));
    key(&mut host, 's').await;
    host_key_plain(&mut host, KeyCode::Down).await;
    assert_eq!((panel(&host).selected, panel(&host).cursor), (1, 0));
    key(&mut host, 'm').await;
    assert!(!panel(&host).files[1].reviewed);
    let page = screen(&mut host);
    assert!(
        page.contains("old value") && page.contains("› Empty file") && page.contains("retired"),
        "{page}"
    );
    key(&mut host, 'm').await;
    assert!(panel(&host).files[1].reviewed);
    host_key_plain(&mut host, KeyCode::Down).await;
    assert_eq!((panel(&host).selected, panel(&host).cursor), (2, 0));
    key(&mut host, '[').await;
    assert_eq!((panel(&host).selected, panel(&host).cursor), (0, 5));
    key(&mut host, ']').await;
    assert_eq!((panel(&host).selected, panel(&host).cursor), (2, 0));
    host_key_plain(&mut host, KeyCode::End).await;
    assert_eq!((panel(&host).selected, panel(&host).cursor), (2, 1));
    host_key_plain(&mut host, KeyCode::Home).await;
    assert_eq!((panel(&host).selected, panel(&host).cursor), (0, 0));
    assert!(screen(&mut host).contains("[x] apply_patch  empty.txt"));
    key(&mut host, 'q').await;
    submit_draft(&mut host, "/diff").await;
    assert!(!panel(&host).continuous && !host.state.view.diff_continuous);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn diff_source_picker_needs_a_visible_row_and_keeps_marks_and_drafts_when_cancelled() {
    use opencode_storage::review::ReviewSource;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    change(&mut host, "edit", EDIT);
    host.state.composer.set_text("draft review comment");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    let [Effect::Diff(id)] = host.state.request_diff(false)[..] else {
        panic!("expected review ticket")
    };
    host.open_diff(id);
    screen(&mut host);
    key(&mut host, 'm').await;
    key(&mut host, 's').await;
    key(&mut host, 'd').await;
    let picker = screen(&mut host);
    for label in [
        "Change diff source",
        "Session",
        "Worktree",
        "Branch",
        "Switch clears marks",
    ] {
        assert!(picker.contains(label), "{picker}");
    }
    for private in ["file.rs", "before", "after", "draft review comment"] {
        assert!(!picker.contains(private), "{picker}");
    }
    host_key_plain(&mut host, KeyCode::Down).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(panel(&host).choice, Some(ReviewSource::Uncommitted));
    assert_eq!(panel(&host).source, ReviewSource::Session);
    assert!(fork_picker::draw(&mut host, 18, 6).contains("Enlarge"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(panel(&host).loading.is_none() && panel(&host).visible_choice.is_none());
    let narrow = fork_picker::draw(&mut host, 24, 9);
    assert!(
        narrow.contains("› Worktree") && narrow.contains("Esc Back"),
        "{narrow}"
    );
    host.state.busy = true;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(screen(&mut host).contains("Git waits for idle"));
    host.state.busy = false;
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(panel(&host).choice.is_none());
    assert!(panel(&host).continuous && panel(&host).files[0].reviewed);
    key(&mut host, 'd').await;
    screen(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(panel(&host).choice.is_none() && panel(&host).files[0].reviewed);
    assert!(host.bg_rx.try_recv().is_err());
    key(&mut host, 'd').await;
    key(&mut host, 'j').await;
    screen(&mut host);
    host.state.session_id = Some(Uuid::new_v4());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "draft review comment");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(host.bg_rx.try_recv().is_err());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn continuous_diff_filters_neighboring_files_and_yields_to_a_permission_request() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    change(
        &mut host,
        "write",
        "--- /dev/null\n+++ b/change.txt\n@@ -0,0 +1,2 @@\n+visible neighbor\n+tui-test-key\n",
    );
    change(&mut host, "edit", EDIT);
    submit_draft(&mut host, "/diff").await;
    key(&mut host, 's').await;
    for _ in 0..2 {
        let page = screen(&mut host);
        assert!(
            page.contains("visible neighbor") && page.contains("[!] write"),
            "{page}"
        );
        assert!(!page.contains("tui-test-key"));
        key(&mut host, 'v').await;
    }
    key(&mut host, 'n').await;
    screen(&mut host);
    key(&mut host, 'm').await;
    assert!(!panel(&host).files[1].reviewed);
    key(&mut host, 'd').await;
    key(&mut host, 'j').await;
    screen(&mut host);
    assert!(panel(&host).visible_choice.is_some());
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "waiting".into(),
        description: None,
    });
    assert!(host.state.displayed_diff().is_none());
    assert!(host.state.confirm_diff_source().is_empty());
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert!(host.bg_rx.try_recv().is_err());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

fn text_location(screen: &str, needle: &str) -> (u16, u16) {
    screen
        .lines()
        .enumerate()
        .find_map(|(row, text)| {
            let (before, _) = text.split_once(needle)?;
            Some((ratatui::text::Span::raw(before).width() as u16, row as u16))
        })
        .unwrap_or_else(|| panic!("Missing {needle:?} in {screen}"))
}

async fn file_pointer(
    host: &mut Host,
    kind: crossterm::event::MouseEventKind,
    (column, row): (u16, u16),
) -> bool {
    host.handle_terminal_event(Event::Mouse(crossterm::event::MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }))
    .await
}

#[tokio::test]
async fn file_navigation_uses_painted_tree_and_header_hits_and_confirms_each_review_mark() {
    use crossterm::event::{MouseButton, MouseEventKind};
    let left = MouseEventKind::Down(MouseButton::Left);
    let right = MouseEventKind::Down(MouseButton::Right);
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    change(&mut host, "apply_patch", PATCH);
    submit_draft(&mut host, "/diff").await;
    let text = screen(&mut host);
    let empty = text_location(&text, "[ ] empty.txt");
    let removed = text_location(&text, "[ ] removed.txt");
    assert!(!file_pointer(&mut host, left, text_location(&text, "old value")).await);
    assert!(!file_pointer(&mut host, left, (2, 19)).await);
    assert!(file_pointer(&mut host, left, empty).await);
    assert_eq!(panel(&host).selected, 1);
    assert!(!file_pointer(&mut host, right, removed).await);
    assert!(screen(&mut host).contains("Empty file"));
    assert!(file_pointer(&mut host, right, removed).await);
    assert_eq!(panel(&host).confirm, Some(2));
    let menu = screen(&mut host);
    let mark = text_location(&menu, "Mark reviewed");
    assert!(menu.contains("retired"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(panel(&host).confirm.is_none() && !panel(&host).files[2].reviewed);
    assert!(!file_pointer(&mut host, left, mark).await);
    screen(&mut host);
    assert!(file_pointer(&mut host, right, removed).await);
    assert!(file_pointer(&mut host, left, mark).await);
    assert!(!panel(&host).files[2].reviewed);
    screen(&mut host);
    assert!(file_pointer(&mut host, right, removed).await);
    let mark = text_location(&screen(&mut host), "Mark reviewed");
    assert!(file_pointer(&mut host, left, mark).await);
    assert!(panel(&host).files[2].reviewed);
    assert!(!file_pointer(&mut host, left, mark).await);
    screen(&mut host);
    key(&mut host, 'M').await;
    assert!(screen(&mut host).contains("Mark incomplete"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!panel(&host).files[2].reviewed);
    key(&mut host, 's').await;
    key(&mut host, 'b').await;
    let all = screen(&mut host);
    let first = text_location(&all, "1/3 [ ] apply_patch");
    assert!(file_pointer(&mut host, left, first).await);
    assert_eq!(panel(&host).selected, 0);
    let second = text_location(&screen(&mut host), "2/3 [ ] apply_patch");
    assert!(file_pointer(&mut host, left, second).await);
    assert_eq!(panel(&host).selected, 1);
    assert!(host.bg_rx.try_recv().is_err());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn remaining_file_picker_keeps_occurrences_private_and_requires_repaint_before_selection() {
    use crossterm::event::{MouseButton, MouseEventKind};
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let hidden = EDIT.replace("+after", "+tui-test-key");
    change(&mut host, "edit", &hidden);
    change(&mut host, "edit", EDIT);
    change(&mut host, "apply_patch", PATCH);
    change(&mut host, "edit", EDIT);
    submit_draft(&mut host, "/diff").await;
    let start = screen(&mut host);
    assert!(start.contains("1/6 [ ]"), "{start}");
    key(&mut host, 'm').await;
    key(&mut host, '/').await;
    host.handle_terminal_event(Event::Paste("FiLe RS".into()))
        .await;
    let all = screen(&mut host);
    assert!(
        all.contains("Find file · 3/6") && all.contains("Ctrl+R Show remaining"),
        "{all}"
    );
    let old = text_location(&all, "1 [x] file.rs");
    let left = MouseEventKind::Down(MouseButton::Left);
    host_key(&mut host, KeyCode::Char('r'), KeyModifiers::CONTROL).await;
    assert!(!file_pointer(&mut host, left, old).await);
    file_pointer(&mut host, MouseEventKind::ScrollDown, old).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(panel(&host).filter.is_some());
    let filtered = screen_at(&mut host, 24, 9);
    for expected in [
        "Remaining · 2/5",
        "› 5 [ ] file.rs",
        "1/6 reviewed",
        "Ctrl+R Show all",
        "Esc Back",
    ] {
        assert!(
            filtered.contains(expected),
            "{expected} missing from {filtered}"
        );
    }
    let pending = screen(&mut host);
    assert!(pending.contains("6 [!] file.rs") && !pending.contains("tui-test-key"));
    let row = text_location(&pending, "5 [ ] file.rs");
    host_key_plain(&mut host, KeyCode::Down).await;
    assert!(!file_pointer(&mut host, left, row).await);
    assert!(screen(&mut host).contains("› 6 [!] file.rs"));
    host_key(&mut host, KeyCode::Char('r'), KeyModifiers::CONTROL).await;
    let again = screen(&mut host);
    assert!(again.contains("› 6 [!] file.rs") && again.contains("1 [x] file.rs"));
    host_key(&mut host, KeyCode::Char('r'), KeyModifiers::CONTROL).await;
    screen(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(panel(&host).selected, 5);
    screen(&mut host);
    key(&mut host, 'm').await;
    assert!(!panel(&host).files[5].reviewed);
    key(&mut host, 'n').await;
    assert_eq!(panel(&host).selected, 0);
    key(&mut host, '/').await;
    assert!(screen(&mut host).contains("Find file · 6/6"));
    host_key(&mut host, KeyCode::Char('r'), KeyModifiers::CONTROL).await;
    let point = text_location(&screen(&mut host), "5 [ ] file.rs");
    host.handle_terminal_event(Event::Resize(34, 12)).await;
    assert!(!file_pointer(&mut host, left, point).await);
    let point = text_location(&screen(&mut host), "5 [ ] file.rs");
    assert!(file_pointer(&mut host, left, point).await);
    assert_eq!(panel(&host).selected, 4);
    assert!(panel(&host).files[0].reviewed && !panel(&host).files[4].reviewed);
    assert!(host.bg_rx.try_recv().is_err());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn file_navigation_disambiguates_shared_names_and_filters_only_the_current_review() {
    use crossterm::event::{MouseButton, MouseEventKind};
    let left = MouseEventKind::Down(MouseButton::Left);
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    for i in 0..32 {
        change(
            &mut host,
            "edit",
            &EDIT.replace("file.rs", &format!("area{i:02}/src/lib.rs")),
        );
    }
    host.state.composer.set_text("keep unfinished comment");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    let [Effect::Diff(id)] = host.state.request_diff(false)[..] else {
        panic!("ticket")
    };
    host.open_diff(id);
    let text = screen(&mut host);
    for label in ["[ ] area31/src/lib.rs", "[ ] area30/src/lib.rs", "/ Find"] {
        assert!(text.contains(label), "{text}");
    }
    key(&mut host, '/').await;
    let list = screen(&mut host);
    let obsolete = text_location(&list, "area30/src/lib.rs");
    assert!(list.contains("32/32"));
    host_key_plain(&mut host, KeyCode::End).await;
    assert!(!file_pointer(&mut host, left, obsolete).await);
    assert!(screen(&mut host).contains("area00/src/lib.rs"));
    host.handle_terminal_event(Event::Paste("area05 LIB".into()))
        .await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(panel(&host).filter.is_some());
    let filtered = screen(&mut host);
    assert!(
        filtered.contains("1/32")
            && filtered.contains("area05/src/lib.rs")
            && !filtered.contains("area04/"),
        "{filtered}"
    );
    host.handle_terminal_event(Event::Paste("unsafe\nquery".into()))
        .await;
    assert!(!screen(&mut host).contains("unsafe"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(panel(&host).current().unwrap().path, "area05/src/lib.rs");
    key(&mut host, '/').await;
    key(&mut host, 'q').await;
    assert!(screen(&mut host).contains("No matching files"));
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    let reset = screen(&mut host);
    assert!(reset.contains("32/32"));
    let chosen = text_location(&reset, "area27/src/lib.rs");
    assert!(file_pointer(&mut host, left, chosen).await);
    assert_eq!(panel(&host).current().unwrap().path, "area27/src/lib.rs");
    key(&mut host, '/').await;
    key(&mut host, 'x').await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(panel(&host).filter.is_none());
    assert_eq!(panel(&host).current().unwrap().path, "area27/src/lib.rs");
    key(&mut host, 'q').await;
    assert_eq!(host.state.composer.text(), "keep unfinished comment");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(host.bg_rx.try_recv().is_err());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn file_navigation_rejects_stale_resized_hidden_and_obscured_targets() {
    use crossterm::event::{MouseButton, MouseEventKind};
    let right = MouseEventKind::Down(MouseButton::Right);
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    change(&mut host, "edit", &EDIT.replace("+after", "+tui-test-key"));
    change(&mut host, "apply_patch", PATCH);
    submit_draft(&mut host, "/diff").await;
    let text = screen(&mut host);
    let hidden = text_location(&text, "[!] file.rs");
    let other = text_location(&text, "[ ] removed.txt");
    assert!(file_pointer(&mut host, right, hidden).await);
    assert!(panel(&host).confirm.is_none() && !panel(&host).files[3].reviewed);
    screen(&mut host);
    host.state.view.mouse_capture = false;
    assert!(!file_pointer(&mut host, right, other).await);
    host.state.view.mouse_capture = true;
    assert!(!file_pointer(&mut host, right, other).await);
    screen(&mut host);
    file_pointer(&mut host, MouseEventKind::ScrollDown, other).await;
    assert!(!file_pointer(&mut host, right, other).await);
    assert_eq!(panel(&host).selected, 0);
    screen(&mut host);
    host.handle_terminal_event(Event::Resize(69, 15)).await;
    assert!(!file_pointer(&mut host, right, other).await);
    fork_picker::draw(&mut host, 69, 15);
    assert!(!file_pointer(&mut host, right, other).await);
    screen(&mut host);
    key(&mut host, '?').await;
    screen(&mut host);
    assert!(!file_pointer(&mut host, right, other).await);
    host_key_plain(&mut host, KeyCode::Esc).await;
    screen(&mut host);
    key(&mut host, 'd').await;
    screen(&mut host);
    assert!(!file_pointer(&mut host, right, other).await);
    host_key_plain(&mut host, KeyCode::Esc).await;
    screen(&mut host);
    assert!(file_pointer(&mut host, right, other).await);
    let mark = text_location(&screen(&mut host), "Mark reviewed");
    host.handle_terminal_event(Event::Resize(90, 21)).await;
    assert!(!file_pointer(&mut host, MouseEventKind::Down(MouseButton::Left), mark).await);
    assert!(!panel(&host).files[2].reviewed);
    screen(&mut host);
    let id = host.session_id;
    host.session_id = Uuid::new_v4();
    assert!(!file_pointer(&mut host, right, other).await);
    host.session_id = id;
    assert!(!file_pointer(&mut host, right, other).await);
    screen(&mut host);
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "waiting".into(),
        description: None,
    });
    assert!(!file_pointer(&mut host, right, other).await);
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert!(host.bg_rx.try_recv().is_err());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn file_navigation_cannot_mark_a_truncated_path_or_log_a_private_filter() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    change(
        &mut host,
        "edit",
        &EDIT.replace("file.rs", "some/really/long/folder/name/a-file.rs"),
    );
    submit_draft(&mut host, "/diff").await;
    fork_picker::draw(&mut host, 27, 10);
    host_key(&mut host, KeyCode::Char('m'), KeyModifiers::SHIFT).await;
    assert!(fork_picker::draw(&mut host, 27, 10).contains("Widen to review"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!panel(&host).files[0].reviewed);
    key(&mut host, '/').await;
    host.handle_terminal_event(Event::Paste("private-filter-".repeat(7) + "終わり"))
        .await;
    let filtered = screen_at(&mut host, 30, 10);
    assert!(
        filtered.contains("…") && filtered.contains("終わり"),
        "{filtered}"
    );
    let before = panel(&host).filter.as_ref().unwrap().query.clone();
    host.handle_terminal_event(Event::Paste("x".repeat(129)))
        .await;
    assert_eq!(panel(&host).filter.as_ref().unwrap().query, before);
    assert!(!format!("{:?}", host.state.overlay).contains("private-filter"));
    host_key_plain(&mut host, KeyCode::F(7)).await;
    assert!(host.state.overlay.is_none() && host.state.view.hide_tool_details);
    assert!(host.state.composer.history().is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn review_wrap_follows_unicode_continuations_and_preserves_draft_marks_and_pan() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let long = format!(
        "BEGIN\t{} LAST_MARK",
        "界 e\u{301} 👩\u{200d}🔬  ".repeat(60)
    );
    change(&mut host, "edit", &EDIT.replace("after", &long));
    host.state.composer.set_text("unfinished review comment");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    let [Effect::Diff(id)] = host.state.request_diff(false)[..] else {
        panic!("review ticket")
    };
    host.open_diff(id);
    let initial = screen_at(&mut host, 80, 15);
    assert!(!panel(&host).wrap && !initial.contains("LAST_MARK"));
    assert!(initial.contains("w Wrap"));
    host_key_plain(&mut host, KeyCode::Right).await;
    assert_eq!(panel(&host).offset, 8);
    use crossterm::event::KeyEventKind;
    for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
        let event = KeyEvent::new_with_kind(KeyCode::Char('w'), KeyModifiers::NONE, kind);
        host.handle_terminal_event(Event::Key(event)).await;
        assert!(!panel(&host).wrap);
    }
    key(&mut host, 'w').await;
    let full = screen_at(&mut host, 90, 36);
    assert!(
        full.contains("Wrap · Unified") && full.contains("LAST_MARK"),
        "{full}"
    );
    assert_eq!(full.matches("👩\u{200d}🔬").count(), 60);
    assert_eq!(full.matches("e\u{301}").count(), 60);
    assert_eq!(full.matches("1 + BEGIN").count(), 1);
    assert!(!full.contains("offset 8"));
    assert!(!host.state.view.review_wrap);
    key(&mut host, 'm').await;
    assert!(panel(&host).files[0].reviewed);
    screen_at(&mut host, 37, 10);
    key(&mut host, 'G').await;
    let end = screen_at(&mut host, 37, 10);
    assert!(end.contains("LAST_MARK") && end.contains("›"), "{end}");
    let rows = panel(&host).flow.len(0, &panel(&host).files[0], false);
    assert!(
        rows > 10 && end.contains(&format!("Wrap · Unified · {rows}/{rows}")),
        "{end}"
    );
    let before = panel(&host).anchor;
    assert!(before > 100 && panel(&host).cursor == 2);
    let row = &panel(&host).files[0].rows[2];
    assert_eq!(row.text, long.replace('\t', "    "));
    assert!(row.text.is_char_boundary(before));
    for (w, h) in [(15, 5), (110, 10), (46, 14), (28, 11), (37, 10)] {
        let changed = screen_at(&mut host, w, h);
        if w >= 24 {
            assert!(changed.contains("LAST_MARK"), "{changed}");
        }
        assert_eq!((panel(&host).cursor, panel(&host).anchor), (2, before));
    }
    host_key_plain(&mut host, KeyCode::PageUp).await;
    assert!(panel(&host).anchor < before && panel(&host).anchor > 0);
    host_key_plain(&mut host, KeyCode::PageDown).await;
    assert_eq!(panel(&host).anchor, before);
    host_key_plain(&mut host, KeyCode::Left).await;
    assert_eq!(panel(&host).offset, 8);
    key(&mut host, 'w').await;
    assert!(screen(&mut host).contains("offset 8"));
    assert!(panel(&host).files[0].reviewed && !panel(&host).wrap);
    key(&mut host, 'w').await;
    assert!(screen_at(&mut host, 37, 10).contains("LAST_MARK"));
    assert_eq!(panel(&host).anchor, before);
    key(&mut host, 'q').await;
    assert_eq!(host.state.composer.text(), "unfinished review comment");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn split_wrapping_aligns_asymmetric_edits_context_and_empty_sections() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let patch=format!("--- a/a.rs\n+++ b/a.rs\n@@ -9999,2 +6,2 @@\n-BEFORE\n+FIRST {} END_NEW\n SAME {} END_CONTEXT\n--- /dev/null\n+++ b/empty.txt\n",
        "wide 界 ".repeat(16),"context row ".repeat(7));
    change(&mut host, "apply_patch", &patch);
    submit_draft(&mut host, "/diff").await;
    for option in ['w', 'v', 's'] {
        key(&mut host, option).await;
    }
    let split = screen_at(&mut host, 121, 35);
    assert!(
        split.contains("Wrap · Split") && split.contains("Empty file"),
        "{split}"
    );
    assert_eq!(split.matches("9999 - BEFORE").count(), 1);
    assert_eq!(split.matches("6 + FIRST").count(), 1);
    assert!(
        split
            .lines()
            .any(|line| line.contains("10000   SAME") && line.contains("7   SAME")),
        "{split}"
    );
    assert!(
        split
            .lines()
            .any(|line| line.matches("END_CONTEXT").count() == 2),
        "{split}"
    );
    assert!(split.contains("END_NEW"));
    host_key_plain(&mut host, KeyCode::Down).await;
    assert_eq!((panel(&host).cursor, panel(&host).anchor), (1, 0));
    host_key_plain(&mut host, KeyCode::Down).await;
    let anchor = panel(&host).anchor;
    assert_eq!(panel(&host).cursor, 2);
    assert!(anchor > 0);
    let unified = screen_at(&mut host, 61, 14);
    assert!(
        unified.contains("Wrap · Unified") && unified.contains("wide"),
        "{unified}"
    );
    assert_eq!((panel(&host).cursor, panel(&host).anchor), (2, anchor));
    screen_at(&mut host, 121, 35);
    key(&mut host, 'G').await;
    assert_eq!(
        (
            panel(&host).selected,
            panel(&host).cursor,
            panel(&host).anchor
        ),
        (1, 0, 0)
    );
    let empty = screen_at(&mut host, 121, 35);
    assert!(empty.contains("› Empty file"), "{empty}");
    host_key_plain(&mut host, KeyCode::Up).await;
    assert_eq!((panel(&host).selected, panel(&host).cursor), (0, 3));
    assert!(panel(&host).anchor > 0);
    key(&mut host, '[').await;
    assert_eq!((panel(&host).cursor, panel(&host).anchor), (0, 0));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn review_wrap_setting_is_searchable_and_independent_of_inline_diff_preferences() {
    use crate::tui::display::Setting;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let initial = host.state.view;
    submit_draft(&mut host, "/settings review wrap").await;
    assert!(
        matches!(&host.state.overlay,Overlay::Settings(menu) if menu.choice()==Some(Setting::ReviewWrap))
    );
    assert!(screen(&mut host).contains("Review wrap"));
    super::display::press(&mut host, KeyCode::Right).await;
    super::display::press(&mut host, KeyCode::F(3)).await;
    assert!(host.state.view.review_wrap);
    assert_eq!(host.state.view.diff_wrap, initial.diff_wrap);
    drop(host);
    let mut host = test_host(&f).await;
    assert!(host.state.view.review_wrap);
    change(&mut host, "edit", EDIT);
    submit_draft(&mut host, "/diff").await;
    assert!(panel(&host).wrap);
    assert!(rendered_screen(&host.state).contains("Wrap · Unified"));
    key(&mut host, 'w').await;
    assert!(!panel(&host).wrap);
    key(&mut host, 'q').await;
    submit_draft(&mut host, "/diff").await;
    assert!(panel(&host).wrap && host.state.view.review_wrap);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn review_chat_is_explicit_transient_and_preserves_review_focus_through_resizes() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.transcript.push(TranscriptEntry::User {
        text: "request 質問".into(),
    });
    host.state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "**shown** reply".into(),
    });
    change(&mut host, "apply_patch", PATCH);
    submit_draft(&mut host, "/diff").await;
    host.state.composer.set_text("unsent draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    let before = host.state.view;
    assert!(!screen_at(&mut host, 119, 24).contains("f Chat"));
    key(&mut host, 'f').await;
    let standalone = screen(&mut host);
    assert!(standalone.contains("f Chat") && !standalone.contains("request 質問"));
    key(&mut host, ']').await;
    key(&mut host, 'm').await;
    key(&mut host, 'w').await;
    key(&mut host, 'v').await;
    assert!(screen(&mut host).contains("Split · before / after"));
    key(&mut host, 'f').await;
    key(&mut host, 'm').await;
    let combined = screen(&mut host);
    for label in [
        "Recent chat",
        "request 質問",
        "shown reply",
        "Live file changes",
        "f Full",
        "Unified · narrow",
    ] {
        assert!(combined.contains(label), "{label} missing from {combined}");
    }
    for hidden in [
        "unsent draft",
        "private arguments",
        "private result",
        "**shown**",
    ] {
        assert!(!combined.contains(hidden), "{hidden} in {combined}");
    }
    let mut repeated = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE);
    repeated.kind = crossterm::event::KeyEventKind::Repeat;
    host.handle_terminal_event(Event::Key(repeated)).await;
    for (w, h, chat, split) in [
        (180, 26, true, true),
        (119, 22, false, true),
        (122, 10, false, true),
        (120, 24, true, false),
        (174, 22, true, true),
    ] {
        host.handle_terminal_event(Event::Resize(w, h)).await;
        let page = screen_at(&mut host, w, h);
        assert_eq!(page.contains("Recent chat"), chat, "{page}");
        assert_eq!(page.contains("request 質問"), chat, "{page}");
        let menu = panel(&host);
        assert!(menu.chat.enabled && menu.files[0].reviewed && menu.wrap);
        assert_eq!(menu.side_by_side, split);
        assert_eq!(menu.cursor, 5);
    }
    key(&mut host, '?').await;
    assert!(screen(&mut host).contains("Chat beside diff"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    screen(&mut host);
    key(&mut host, 'f').await;
    assert!(!screen(&mut host).contains("Recent chat"));
    key(&mut host, 'f').await;
    assert!(screen(&mut host).contains("Recent chat"));
    key(&mut host, 'q').await;
    assert_eq!(host.state.view, before);
    assert_eq!(host.state.composer.text(), "unsent draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    host.state.composer.clear();
    submit_draft(&mut host, "/diff").await;
    assert!(!screen(&mut host).contains("Recent chat"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn review_chat_scrolls_independently_and_only_painted_file_targets_can_change_review() {
    use crossterm::event::{
        MouseButton,
        MouseEventKind::{Down, ScrollDown, ScrollUp},
    };
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let text = (0..72)
        .map(|i| format!("response{i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    host.state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text,
    });
    change(&mut host, "apply_patch", PATCH);
    submit_draft(&mut host, "/diff").await;
    let scroll = host.state.scroll_back;
    let separate = screen(&mut host);
    let old = text_location(&separate, "[ ] removed.txt");
    key(&mut host, 'f').await;
    let right = Down(MouseButton::Right);
    assert!(!file_pointer(&mut host, right, old).await);
    let chat = screen(&mut host);
    assert!(chat.contains("response71") && chat.contains("Alt+PgUp/PgDn"));
    let visible = text_location(&chat, "[ ] removed.txt");
    assert_eq!(visible.0, old.0 + 40);
    assert!(file_pointer(&mut host, right, old).await);
    assert_eq!(panel(&host).selected, 0);
    assert!(panel(&host).confirm.is_none());
    assert!(file_pointer(&mut host, ScrollUp, (1, 5)).await);
    assert_eq!(panel(&host).chat.back, 3);
    let above = screen(&mut host);
    assert!(above.contains("response68") && !above.contains("response69"));
    host_key(&mut host, KeyCode::PageUp, KeyModifiers::ALT).await;
    assert!(screen(&mut host).contains("response47"));
    assert_eq!(panel(&host).chat.back, 24);
    assert_eq!(panel(&host).cursor, 0);
    host_key(&mut host, KeyCode::PageDown, KeyModifiers::ALT).await;
    screen(&mut host);
    assert!(file_pointer(&mut host, ScrollDown, (14, 11)).await);
    assert_eq!(panel(&host).chat.back, 0);
    assert_eq!(host.state.scroll_back, scroll);
    assert!(file_pointer(&mut host, ScrollDown, (48, 8)).await);
    assert_eq!(panel(&host).cursor, 3);
    assert_eq!(panel(&host).chat.back, 0);
    let page = screen(&mut host);
    let target = text_location(&page, "[ ] removed.txt");
    assert!(file_pointer(&mut host, right, target).await);
    assert_eq!(panel(&host).confirm, Some(2));
    let menu = screen(&mut host);
    let mark = text_location(&menu, "Mark reviewed");
    assert!(file_pointer(&mut host, Down(MouseButton::Left), (11, 8)).await);
    assert_eq!(panel(&host).confirm, Some(2));
    host.handle_terminal_event(Event::Resize(116, 16)).await;
    assert!(!file_pointer(&mut host, Down(MouseButton::Left), mark).await);
    assert!(!file_pointer(&mut host, ScrollUp, old).await);
    assert!(!panel(&host).files[2].reviewed);
    assert!(screen_at(&mut host, 150, 20).contains("response71"));
    key(&mut host, '/').await;
    key(&mut host, 'f').await;
    assert!(panel(&host).chat.enabled);
    assert_eq!(panel(&host).filter.as_ref().unwrap().query, "f");
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "waiting".into(),
        description: None,
    });
    let consent = screen(&mut host);
    assert!(!consent.contains("Recent chat") && !consent.contains("Live file changes"));
    assert!(!file_pointer(&mut host, right, target).await);
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert!(host.bg_rx.try_recv().is_err());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn review_chat_in_mini_omits_hidden_fragments_media_background_and_input() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.mini_replay = Some(15);
    host.state.mini_quiet = true;
    let (start, end) = events(host.session_id, "edit", EDIT);
    let AgentEvent::ToolCallStarted { message_id, .. } = &start else {
        unreachable!()
    };
    host.state.view.fold_prompts = true;
    host.state.transcript = vec![
        TranscriptEntry::User {
            text: "private folded prompt\n".repeat(9),
        },
        TranscriptEntry::User {
            text: "asked query".into(),
        },
        TranscriptEntry::User {
            text: "[PDF: private.pdf]".into(),
        },
        TranscriptEntry::User {
            text: "<background-result>private child</background-result>".into(),
        },
        TranscriptEntry::Reasoning {
            message_id: *message_id,
            text: "private reasoning".into(),
        },
        TranscriptEntry::Assistant {
            message_id: *message_id,
            text: "private interaction".into(),
        },
    ];
    let prior = *message_id;
    host.handle_agent_event(start);
    host.handle_agent_event(end);
    host.state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "visible answer".into(),
    });
    submit_draft(&mut host, "/diff").await;
    host.state.composer.set_text("private draft");
    assert!(host.state.quiet_mini());
    screen(&mut host);
    key(&mut host, 'f').await;
    let chat = screen(&mut host);
    for shown in ["Recent chat", "asked query", "visible answer", "after"] {
        assert!(chat.contains(shown), "{shown} missing from {chat}");
    }
    assert!(!chat.contains("private"), "{chat}");
    // A call and a second fragment of the same assistant can straddle
    // the panel's bounded tail. Both remain hidden in quiet mode.
    for _ in 0..128 {
        host.state.push_notice(NoticeKind::Info, "private log");
    }
    host.state.transcript.push(TranscriptEntry::Assistant {
        message_id: prior,
        text: "private continuation".into(),
    });
    host.state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "visible tail".into(),
    });
    let chat = screen(&mut host);
    assert!(
        chat.contains("visible tail") && !chat.contains("private") && !chat.contains("asked query"),
        "{chat}"
    );
    host.state.workspace_root = f.workspace.join("unrelated");
    let stale = screen(&mut host);
    assert!(!stale.contains("Recent chat") && !stale.contains("Live file changes"));
    key(&mut host, 'f').await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "private draft");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn saved_change_hint_points_once_to_the_session_without_asserting_a_cache_hit() {
    const HINT: &str = "check /diff session";
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let calls = ["write", "edit", "apply_patch"];
    host.state.load_messages(&[
        Message::new(
            id,
            Role::Assistant,
            calls
                .iter()
                .map(|&name| MessagePart::tool_call(name, name, json!({"path":"PRIVATE_TARGET"})))
                .collect(),
            1,
        ),
        Message::new(
            id,
            Role::Tool,
            calls
                .iter()
                .rev()
                .map(|&name| MessagePart::tool_result(name, name, "PRIVATE_RESULT", false, false))
                .collect(),
            2,
        ),
    ]);
    let visible = screen(&mut host);
    assert_eq!(visible.matches(HINT).count(), 1, "{visible}");
    assert!(visible
        .lines()
        .any(|line| line.contains("apply_patch") && line.contains(HINT)));
    assert!(!visible.contains("PRIVATE_"));
    let mut seen = false;
    for width in 23..76 {
        let frame = screen_at(&mut host, width, 24);
        assert_eq!(
            frame.contains("check"),
            frame.contains(HINT),
            "{width} {frame}"
        );
        assert!(!frame.contains("PRIVATE_"));
        seen |= frame.contains(HINT);
    }
    assert!(seen);
    host.state.view.hide_tool_details = true;
    assert!(!screen(&mut host).contains(HINT));
    host.state.view.hide_tool_details = false;
    host.state.worker_parent = Some(Uuid::new_v4());
    assert!(!screen(&mut host).contains(HINT));
    host.state.worker_parent = None;
    host.state.session_id = Some(Uuid::new_v4());
    assert!(!screen(&mut host).contains(HINT));
    host.state.session_id = Some(id);
    host.state.workspace_root.push("other");
    assert!(!screen(&mut host).contains(HINT));
    host.state.workspace_root.pop();
    host.state.mini_replay = Some(3);
    host.state.mini_quiet = true;
    assert!(!screen(&mut host).contains(HINT));
    host.state.mini_quiet = false;
    assert!(screen(&mut host).contains(HINT));
    // Message parts cannot create a local proof. The explicit reviewer
    // still has to fetch and authorize any stored body.
    submit_draft(&mut host, "/diff session").await;
    assert!(panel(&host).files.is_empty());
    assert!(!screen(&mut host).contains("PRIVATE_"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    let index = host
        .state
        .transcript
        .iter()
        .position(|e| matches!(e, TranscriptEntry::Tool(c) if c.name == "apply_patch"))
        .unwrap();
    host.state.paired_outputs.remove(&index);
    assert!(!screen(&mut host).contains(HINT));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn saved_change_hint_rejects_missing_ambiguous_or_incomplete_pairs_and_live_changes() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    for (name, error, truncated, duplicate) in [
        ("write", true, false, false),
        ("edit", false, true, false),
        ("apply_patch", false, false, true),
        ("unknown_edit", false, false, false),
    ] {
        let call = MessagePart::tool_call("a", name, json!({}));
        let calls = if duplicate {
            vec![call.clone(), call]
        } else {
            vec![call]
        };
        host.state.load_messages(&[
            Message::new(id, Role::Assistant, calls, 1),
            Message::new(
                id,
                Role::Tool,
                vec![MessagePart::tool_result(
                    "a", name, "private", error, truncated,
                )],
                2,
            ),
        ]);
        assert!(!screen(&mut host).contains("/diff session"));
    }
    host.state.load_messages(&[Message::new(
        id,
        Role::Assistant,
        vec![MessagePart::tool_call("b", "write", json!({}))],
        5,
    )]);
    change(&mut host, "write", EDIT);
    assert!(!screen(&mut host).contains("/diff session"));
    provider.shutdown();
}

#[tokio::test]
async fn saved_change_requires_visible_call_and_current_permission_on_every_review() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse(
            "again",
            "write",
            &json!({"path":"notes.txt","content":"new note\n"}),
        ),
        text_sse("All done"),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(
        "[permissions]\nread = \"allow\"\nedit = \"allow\"\nglob = \"allow\"\n",
    );
    fixture.write_workspace_file("notes.txt", "unique prior text\n");
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    submit_draft(&mut host, "Change notes").await;
    next_turn(&mut host).await;
    assert_eq!(
        std::fs::read_to_string(fixture.workspace.join("notes.txt")).unwrap(),
        "new note\n"
    );
    assert!(!provider
        .turn_requests()
        .iter()
        .any(|s| s.contains("-unique prior text")));
    drop(host);

    // A normal restart, an explicitly limited Mini and a Mini that never
    // replayed the owning call must have separate review boundaries.
    for (mini, visible) in [
        (None, true),
        (Some(2), true),
        (Some(1), false),
        (Some(0), false),
    ] {
        let mut options = fixture.options();
        options.mini_replay = mini;
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let owner = runtime.repository.get_session(id).unwrap().unwrap();
        let mut host = Host::open(runtime, options, Some(owner), None).unwrap();
        assert!(!screen(&mut host).contains("unique prior text"));
        assert!(host
            .state
            .transcript
            .iter()
            .all(|e| !matches!(e,crate::tui::state::TranscriptEntry::Tool(c) if c.diff.is_some())));
        submit_draft(&mut host, "/diff").await;
        let review = screen(&mut host);
        assert_eq!(
            panel(&host).files.len(),
            usize::from(visible),
            "mini={mini:?} {review}"
        );
        assert_eq!(
            review.contains("unique prior text"),
            visible,
            "mini={mini:?} {review}"
        );
        assert_eq!(review.contains("Chat file changes"), visible);
        if visible {
            assert_eq!(panel(&host).files[0].source, "saved write");
        }
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(!screen(&mut host).contains("unique prior text"));
    }
    let mut host = test_host(&fixture).await;
    host.load_session(id).await;
    assert_eq!(host.session_id, id);
    submit_draft(&mut host, "/diff").await;
    assert_eq!(panel(&host).files.len(), 1);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.runtime
        .repository
        .set_session_archived(id, true)
        .unwrap();
    submit_draft(&mut host, "/diff").await;
    assert!(panel(&host).files.is_empty());
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.runtime
        .repository
        .set_session_archived(id, false)
        .unwrap();
    submit_draft(&mut host, "/diff").await;
    assert_eq!(panel(&host).files.len(), 1);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.runtime
        .repository
        .upsert_approval(
            &host.runtime.workspace_key,
            PermissionAction::Read,
            "notes.txt",
            opencode_core::PermissionEffect::Deny,
        )
        .unwrap();
    submit_draft(&mut host, "/diff").await;
    assert!(panel(&host).files.is_empty());
    assert!(!screen(&mut host).contains("unique prior text"));
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn diff_shortcuts_apply_only_to_the_loaded_view_and_keep_nested_reviews_in_control() {
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.keymap = serde_json::from_str(
        r#"{"keybinds":{
        "diff.next_hunk":"h","diff.mark_reviewed":"x","diff.next_file":"z",
        "diff.help":"t","diff.close":"f5","session.new":"f5","diff.switch_source":"r"
    }}"#,
    )
    .unwrap();
    change(&mut host, "apply_patch", PATCH);
    submit_draft(&mut host, "/diff").await;
    assert!(screen(&mut host).contains("F1 Keys"));
    key(&mut host, ']').await;
    assert_eq!(panel(&host).cursor, 0);
    key(&mut host, 'h').await;
    assert_eq!(panel(&host).cursor, 5);
    key(&mut host, 'm').await;
    assert!(!panel(&host).files[0].reviewed);
    key(&mut host, 'x').await;
    assert!(panel(&host).files[0].reviewed);
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Char('x'),
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    )))
    .await;
    assert!(panel(&host).files[0].reviewed);
    key(&mut host, 't').await;
    let help = screen_at(&mut host, 102, 16);
    assert!(
        help.contains("keyboard shortcuts") && help.contains("Esc / F5"),
        "{help}"
    );
    host_key_plain(&mut host, KeyCode::End).await;
    let more = screen_at(&mut host, 102, 16);
    assert!(
        more.contains("Mark reviewed") && more.contains("F1 / t"),
        "{more}"
    );
    key(&mut host, 'x').await;
    assert!(panel(&host).files[0].reviewed);
    host_key_plain(&mut host, KeyCode::Esc).await;
    key(&mut host, '/').await;
    key(&mut host, 'x').await;
    key(&mut host, 'z').await;
    assert!(panel(&host).filter.is_some());
    assert!(panel(&host).files[0].reviewed);
    assert_eq!(panel(&host).selected, 0);
    host_key_plain(&mut host, KeyCode::Esc).await;
    key(&mut host, 'r').await;
    assert!(panel(&host).choice.is_some());
    key(&mut host, 'z').await;
    assert_eq!(panel(&host).selected, 0);
    host_key_plain(&mut host, KeyCode::Esc).await;
    key(&mut host, 'z').await;
    assert_eq!(panel(&host).selected, 1);
    let id = host.session_id;
    key(&mut host, 'q').await;
    assert!(host.state.displayed_diff().is_some());
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.session_id, id);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn replayed_multi_file_patch_reviews_all_changed_paths_and_honors_revoked_access() {
    const PATCH_BODY: &str = "*** Begin Patch\n*** Update File: change.txt\n@@\n--- a/fake.txt\n+++ b/fake.txt\n*** Delete File: past.txt\n*** Add File: present.txt\n+current value\n*** End Patch";
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse("patch-call", "apply_patch", &json!({"patch":PATCH_BODY})),
        text_sse("Done"),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(
        "[permissions]\nread = \"allow\"\nedit = \"allow\"\nglob = \"allow\"\n",
    );
    fixture.write_workspace_file("change.txt", "-- a/fake.txt\n");
    fixture.write_workspace_file("past.txt", "historical value\n");
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    submit_draft(&mut host, "Change three files").await;
    next_turn(&mut host).await;
    assert_eq!(
        std::fs::read_to_string(fixture.workspace.join("change.txt")).unwrap(),
        "++ b/fake.txt\n"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.workspace.join("present.txt")).unwrap(),
        "current value\n"
    );
    assert!(!fixture.workspace.join("past.txt").exists());
    submit_draft(&mut host, "/diff").await;
    assert_eq!(panel(&host).files.len(), 3, "{}", screen(&mut host));
    assert!(panel(&host).files.iter().all(|f| f.source == "apply_patch"));
    drop(host);
    for (limit, visible) in [(Some(1), false), (Some(2), true), (None, true)] {
        let mut options = fixture.options();
        options.mini_replay = limit;
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let owner = runtime.repository.get_session(id).unwrap().unwrap();
        let mut host = Host::open(runtime, options, Some(owner), None).unwrap();
        let transcript = screen(&mut host);
        assert!(!transcript.contains("historical value"));
        assert!(!transcript.contains("fake.txt"));
        submit_draft(&mut host, "/diff").await;
        let view = screen(&mut host);
        let files = &panel(&host).files;
        if !visible {
            assert!(files.is_empty(), "{view}");
            continue;
        }
        assert_eq!(
            files
                .iter()
                .map(|f| (f.path.as_str(), f.operation, f.source))
                .collect::<Vec<_>>(),
            [
                ("change.txt", "modified", "saved apply_patch"),
                ("past.txt", "deleted", "saved apply_patch"),
                ("present.txt", "created", "saved apply_patch")
            ],
            "{view}"
        );
        if limit.is_none() {
            host_key_plain(&mut host, KeyCode::Esc).await;
            host.runtime
                .repository
                .upsert_approval(
                    &host.runtime.workspace_key,
                    PermissionAction::Read,
                    "past.txt",
                    opencode_core::PermissionEffect::Deny,
                )
                .unwrap();
            submit_draft(&mut host, "/diff").await;
            assert!(panel(&host).files.is_empty());
            assert!(!screen(&mut host).contains("historical value"));
        }
    }
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

fn visible_patch_headers(host: &mut Host, width: u16) -> String {
    for entry in &mut host.state.transcript {
        if let crate::tui::state::TranscriptEntry::Tool(card) = entry {
            card.expanded = false;
        }
    }
    screen_at(host, width, 28)
        .lines()
        .filter(|row| row.contains("apply_patch"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn checked_live_patch_headings_keep_complete_names_or_just_an_accurate_file_count() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    change(&mut host, "apply_patch", PATCH);
    let wide = visible_patch_headers(&mut host, 156);
    assert!(
        wide.contains("updated src/café.rs · added empty.txt · deleted removed.txt"),
        "{wide}"
    );
    assert!(!wide.contains("lookalike") && !wide.contains("private"));
    let small = visible_patch_headers(&mut host, 56);
    assert!(
        small.contains("3 files") && !small.contains("café"),
        "{small}"
    );
    host.state.view.hide_tool_details = true;
    let hidden = visible_patch_headers(&mut host, 156);
    assert!(!hidden.contains("café") && !hidden.contains("files"));
    host.state.view.hide_tool_details = false;
    let original = host.state.workspace_root.clone();
    host.state.workspace_root = fixture.state_root.clone();
    assert!(!visible_patch_headers(&mut host, 156).contains("café"));
    host.state.workspace_root = original;
    host.state.paired_outputs.clear();
    assert!(!visible_patch_headers(&mut host, 156).contains("café"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn native_patch_rows_keep_whole_line_counts_after_checked_labels_at_every_width() {
    use crate::tui::theme::{ColorMode, Theme};
    let provider = MockAnthropic::start().await;
    for mono in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mono.then_some(20);
        host.state.colors.choice = Some(if mono {
            ColorMode::Never
        } else {
            ColorMode::Always
        });
        // PATCH includes two header-shaped source lines, two hunks and
        // a missing newline annotation. Only actual edits contribute.
        change(&mut host, "apply_patch", PATCH);
        let separator = if mono { " - " } else { " · " };
        let suffix = format!("{separator}+2/-3 lines");
        let wide = visible_patch_headers(&mut host, 162);
        assert!(
            wide.contains(&format!("deleted removed.txt{suffix}")),
            "{wide}"
        );
        let mut exact = false;
        let mut fallback = false;
        for width in 1..=155 {
            let (lines, _) = render::transcript_lines(&host.state, width, &Theme::default());
            let header = lines
                .iter()
                .find(|line| line.to_string().contains("apply_patch"));
            let Some(header) = header else {
                continue;
            };
            let body = header.to_string();
            assert!(header.width() <= width, "{width}: {body}");
            if body.contains('+') && body.contains(&format!("{separator}+")) {
                assert!(body.ends_with(&suffix), "{width}: {body}");
                assert!(
                    body.contains("3 files") || body.contains("updated src/café.rs"),
                    "{width}: {body}"
                );
                exact |= header.width() == width && body.contains("deleted removed.txt");
            }
            fallback |= body.contains("3 files") && !body.contains("updated");
        }
        assert!(exact && fallback);
        host.state.view.hide_tool_details = true;
        assert!(!visible_patch_headers(&mut host, 162).contains(&suffix));
        host.state.view.hide_tool_details = false;
        host.state.mini_replay = Some(20);
        host.state.mini_quiet = true;
        assert!(!visible_patch_headers(&mut host, 162).contains("+2/-3"));
        host.state.mini_quiet = false;
        host.state.paired_outputs.clear();
        assert!(!visible_patch_headers(&mut host, 162).contains("+2/-3"));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn native_patch_rows_distinguish_deletions_creations_and_incomplete_or_hidden_changes() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let deleted = format!(
        "--- a/古い.txt\n+++ /dev/null\n@@ -1,12 +0,0 @@\n{}",
        "-old\n".repeat(12)
    );
    change(&mut host, "apply_patch", &deleted);
    change(
        &mut host,
        "apply_patch",
        "--- /dev/null\n+++ b/new.rs\n@@ -0,0 +1 @@\n+content\n",
    );
    change(&mut host, "apply_patch", "--- /dev/null\n+++ b/empty.txt\n");
    let headers = visible_patch_headers(&mut host, 156);
    assert!(
        headers.contains("deleted 古い.txt · -12 lines"),
        "{headers}"
    );
    assert!(headers.contains("added new.rs · +1 line"), "{headers}");
    assert!(headers.contains("added empty.txt") && !headers.contains("+0"));
    for diff in [
        deleted.replace("-1,12", "-1,11"),
        deleted.replace("-1,12", "-1,13"),
        deleted.replace("-1,12", "-1,999999999999"),
        deleted.replace("-old", "-tui-test-key"),
        format!("{PATCH}{}", deleted.replace("-old", "-tui-test-key")),
        format!("{deleted}{deleted}"),
        deleted.replace("古い.txt", ".env"),
    ] {
        let mut host = test_host(&fixture).await;
        change(&mut host, "apply_patch", &diff);
        let header = visible_patch_headers(&mut host, 156);
        assert!(
            header.contains("apply_patch")
                && !header.contains(" line")
                && !header.contains("tui-test-key"),
            "{header}"
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn untrusted_or_incomplete_changes_do_not_authorize_partial_patch_headings() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for path in [
        ".env",
        "nested/.config",
        "auth.json",
        "tui-test-key",
        "a?x=1",
        "a\u{2066}b",
        "../elsewhere",
        "client.pem",
        "a/API_KEY",
    ] {
        let mut host = test_host(&fixture).await;
        change(
            &mut host,
            "apply_patch",
            &PATCH.replace("removed.txt", path),
        );
        let header = visible_patch_headers(&mut host, 156);
        assert!(
            header.contains("apply_patch")
                && !header.contains("updated")
                && !header.contains("files")
                && !header.contains(path),
            "{header}"
        );
    }
    for body in [
        PATCH.trim_end().to_owned(),
        PATCH.replace("@@ -1,3", "@@ -1,2"),
        format!("{PATCH}{PATCH}"),
    ] {
        let mut host = test_host(&fixture).await;
        change(&mut host, "apply_patch", &body);
        let header = visible_patch_headers(&mut host, 156);
        assert!(
            header.contains("apply_patch")
                && !header.contains("updated")
                && !header.contains("files"),
            "{header}"
        );
    }
    for case in [
        "missing",
        "duplicate",
        "wrong owner",
        "failed",
        "truncated",
        "hidden",
        "cancelled",
        "missing guard",
    ] {
        let mut host = test_host(&fixture).await;
        let (start, mut finish) = events(host.session_id, "apply_patch", PATCH);
        if case != "missing" {
            host.handle_agent_event(start.clone());
        }
        if case == "duplicate" {
            host.handle_agent_event(start);
        }
        if let AgentEvent::ToolCallCompleted {
            is_error,
            truncated,
            message_id,
            cancelled,
            ..
        } = &mut finish
        {
            *cancelled = case == "cancelled";
            *is_error = case == "failed";
            *truncated = case == "truncated";
            if case == "wrong owner" {
                *message_id = Uuid::new_v4();
            }
        }
        if case == "missing guard" {
            std::fs::write(&fixture.paths.auth_file, "not toml").unwrap();
        }
        host.state.view.hide_tool_details = case == "hidden";
        host.handle_agent_event(finish);
        host.state.view.hide_tool_details = false;
        let header = visible_patch_headers(&mut host, 156);
        assert!(!header.contains(" line"), "{case}: {header}");
        assert!(
            !header.contains("updated") && !header.contains("deleted") && !header.contains("files"),
            "{case}: {header}"
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn default_diff_chat_requires_current_local_and_owned_settings_and_obeys_local_keys() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.transcript.push(TranscriptEntry::User {
        text: "private prompt".into(),
    });
    change(&mut host, "edit", EDIT);
    let file = f.paths.data_dir.join("tui-view.json");
    let dock = r#"{"diff_chat":true}"#;
    for (local, stored) in [
        (false, dock),
        (true, "{}"),
        (true, "{"),
        (true, r#"{"diff_chat":"true"}"#),
    ] {
        std::fs::write(&file, stored).unwrap();
        host.state.view.diff_chat = local;
        submit_draft(&mut host, "/diff").await;
        let screen = screen(&mut host);
        assert!(
            screen.contains("file.rs")
                && !screen.contains("Recent chat")
                && !screen.contains("private prompt"),
            "{screen}"
        );
        key(&mut host, 'q').await;
    }
    std::fs::write(&file, dock).unwrap();
    host.state.view.diff_chat = true;
    host.state.keymap =
        serde_json::from_str(r#"{"keybinds":{"diff.toggle_fullscreen":"z"}}"#).unwrap();
    submit_draft(&mut host, "/diff").await;
    let first = screen(&mut host);
    assert!(
        first.contains("Recent chat")
            && first.contains("private prompt")
            && first.contains("z Full screen"),
        "{first}"
    );
    key(&mut host, 'f').await;
    assert!(screen(&mut host).contains("Recent chat"));
    key(&mut host, 'z').await;
    assert!(!screen(&mut host).contains("Recent chat"));
    key(&mut host, 'q').await;
    host.state.keymap =
        serde_json::from_str(r#"{"keybinds":{"diff.toggle_fullscreen":"none"}}"#).unwrap();
    submit_draft(&mut host, "/diff turn").await;
    let page = screen(&mut host);
    assert!(
        page.contains("Recent chat") && !page.contains("f Full screen"),
        "{page}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), dock);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

const REQUESTED_PATCH: &str =
    "*** Begin Patch\n*** Add File: docs/lexer.md\n+PRIVATE_PAYLOAD\n*** End Patch";

fn request_events(session_id: Uuid, args: serde_json::Value) -> (AgentEvent, AgentEvent) {
    let (mut start, mut finish) = events(session_id, "apply_patch", "");
    if let AgentEvent::ToolCallStarted { arguments, .. } = &mut start {
        *arguments = args;
    }
    if let AgentEvent::ToolCallCompleted { output, diff, .. } = &mut finish {
        *diff = None;
        *output = "Applied patch to 1 file".into();
    }
    (start, finish)
}

#[tokio::test]
async fn patch_request_keeps_a_whole_guarded_target_and_never_claims_the_edit_succeeded() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for (args, expected, failure) in [
        (
            json!({"patch":REQUESTED_PATCH}),
            "requested addition: docs/lexer.md",
            false,
        ),
        (
            json!({"patchText":"*** Begin Patch\n*** Delete File: src/old.rs\n*** End Patch"}),
            "requested deletion: src/old.rs",
            true,
        ),
        (json!({"patch":EDIT}), "requested update: file.rs", false),
    ] {
        let mut host = test_host(&fixture).await;
        let (start, mut finish) = request_events(host.session_id, args);
        if let AgentEvent::ToolCallCompleted {
            is_error, output, ..
        } = &mut finish
        {
            *is_error = failure;
            if failure {
                *output = "context mismatch in private-file.rs".into();
            }
        }
        host.handle_agent_event(start);
        let running = visible_patch_headers(&mut host, 144);
        assert!(
            running.contains(expected) && !running.contains("PRIVATE"),
            "{running}"
        );
        host.handle_agent_event(finish);
        let done = visible_patch_headers(&mut host, 144);
        assert!(
            done.contains(expected) && !done.contains("private-file") && !done.contains("PRIVATE"),
            "{done}"
        );
        assert!(!done.contains("created") && !done.contains("+1 -0"));
        for width in [28, 36, 44, 53, 62, 66, 72, 85, 120] {
            let header = visible_patch_headers(&mut host, width);
            if header.contains("requested") {
                assert!(header.contains(expected), "{width}: {header}");
            }
        }
        host.state.view.hide_tool_details = true;
        assert!(!visible_patch_headers(&mut host, 144).contains(expected));
        host.state.view.hide_tool_details = false;
        let old = host.state.workspace_root.clone();
        host.state.workspace_root = fixture.state_root.clone();
        assert!(!visible_patch_headers(&mut host, 144).contains(expected));
        host.state.workspace_root = old;
        host.state.paired_outputs.clear();
        assert!(!visible_patch_headers(&mut host, 144).contains(expected));
    }
    assert!(!fixture.workspace.join("docs/lexer.md").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn patch_request_rejects_protected_ambiguous_incomplete_and_mismatched_resources() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let build = |name: &str| REQUESTED_PATCH.replace("docs/lexer.md", name);
    for args in [
        json!({"patch":build("docs/.env")}),
        json!({"patch":build("docs/auth.json")}),
        json!({"patch":build("../other")}),
        json!({"patch":build("/root")}),
        json!({"patch":build("docs/tui-test-key.txt")}),
        json!({"patch":build("a\u{202e}txt")}),
        json!({"patch":build("foo · bar")}),
        json!({"patch":build("docs/client.pem")}),
        json!({"patch":REQUESTED_PATCH, "path":"other"}),
        json!({"patch":REQUESTED_PATCH,"patchText":REQUESTED_PATCH}),
        json!({"patch":REQUESTED_PATCH.trim_end_matches("*** End Patch")}),
        json!({"patch":PATCH}),
    ] {
        let mut host = test_host(&fixture).await;
        let (start, finish) = request_events(host.session_id, args);
        host.handle_agent_event(start);
        assert!(!visible_patch_headers(&mut host, 160).contains("requested"));
        host.handle_agent_event(finish);
        let label = visible_patch_headers(&mut host, 160);
        assert!(
            label.contains("apply_patch")
                && !label.contains("requested")
                && !label.contains("PRIVATE"),
            "{label}"
        );
    }
    for case in [
        "cancelled",
        "truncated",
        "mismatch",
        "duplicate",
        "diff",
        "code",
    ] {
        let mut host = test_host(&fixture).await;
        let (start, mut finish) = request_events(host.session_id, json!({"patch":REQUESTED_PATCH}));
        if let AgentEvent::ToolCallCompleted {
            message_id,
            cancelled,
            truncated,
            diff,
            exit_code,
            ..
        } = &mut finish
        {
            match case {
                "cancelled" => *cancelled = true,
                "truncated" => *truncated = true,
                "mismatch" => *message_id = Uuid::new_v4(),
                "duplicate" => host.handle_agent_event(start.clone()),
                "diff" => *diff = Some("--- a/incomplete".into()),
                _ => *exit_code = Some(1),
            }
        }
        host.handle_agent_event(start);
        host.handle_agent_event(finish);
        let clipped = visible_patch_headers(&mut host, 160);
        assert!(
            !clipped.contains("requested") && !clipped.contains("lexer.md"),
            "{case}: {clipped}"
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn patch_request_treats_a_saved_resource_as_a_request_and_keeps_the_checked_diff_separate() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse(
            "patch-call",
            "apply_patch",
            &json!({"patch":REQUESTED_PATCH}),
        ),
        text_sse("Done"),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(
        "[permissions]\nread = \"allow\"\nedit = \"allow\"\nglob = \"allow\"\n",
    );
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    submit_draft(&mut host, "Add documentation").await;
    next_turn(&mut host).await;
    let live = visible_patch_headers(&mut host, 160);
    assert!(
        live.contains("docs/lexer.md") && !live.contains("requested") && !live.contains("PRIVATE"),
        "{live}"
    );
    assert!(fixture.workspace.join("docs/lexer.md").is_file());
    drop(host);
    let options = fixture.options();
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    let owner = runtime.repository.get_session(id).unwrap().unwrap();
    let mut reopened = Host::open(runtime, options, Some(owner), None).unwrap();
    let replay = visible_patch_headers(&mut reopened, 160);
    assert!(
        replay.contains("requested addition: docs/lexer.md")
            && replay.contains("check /diff session"),
        "{replay}"
    );
    assert!(!replay.contains("PRIVATE") && !replay.contains("created"));
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn patch_batch_withdraws_unverified_targets_live_and_when_reopened() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let message = Uuid::new_v4();
    let mut calls = Vec::new();
    let mut results = Vec::new();
    for (index, patch) in [REQUESTED_PATCH, EDIT].into_iter().enumerate() {
        let args = json!({"patchText":patch});
        let (mut start, mut finish) = request_events(id, args.clone());
        let key = format!("batch-{index}");
        if let AgentEvent::ToolCallStarted {
            message_id,
            call_id,
            ..
        } = &mut start
        {
            *message_id = message;
            *call_id = key.clone();
        }
        if let AgentEvent::ToolCallCompleted {
            message_id,
            call_id,
            is_error,
            output,
            ..
        } = &mut finish
        {
            *message_id = message;
            *call_id = key.clone();
            *is_error = true;
            *output = "private error".into();
        }
        host.handle_agent_event(start);
        host.handle_agent_event(finish);
        if index == 0 {
            assert!(
                visible_patch_headers(&mut host, 160).contains("requested addition: docs/lexer.md")
            );
        }
        calls.push(MessagePart::tool_call(&key, "apply_patch", args));
        results.push(MessagePart::tool_result(
            &key,
            "apply_patch",
            "private error",
            true,
            false,
        ));
    }
    let check = |headers: String| {
        assert_eq!(headers.matches("apply_patch").count(), 2, "{headers}");
        assert_eq!(headers.matches("failed").count(), 2, "{headers}");
        for hidden in ["requested", "docs/lexer.md", "file.rs", "private error"] {
            assert!(!headers.contains(hidden), "{headers}");
        }
    };
    check(visible_patch_headers(&mut host, 160));
    for entry in [
        Message::new(id, Role::Assistant, calls, 1),
        Message::new(id, Role::Tool, results, 2),
    ] {
        host.runtime.repository.append_message(&entry).unwrap();
    }
    drop(host);
    let options = fixture.options();
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    let owner = runtime.repository.get_session(id).unwrap().unwrap();
    let mut reopened = Host::open(runtime, options, Some(owner), None).unwrap();
    check(visible_patch_headers(&mut reopened, 160));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
