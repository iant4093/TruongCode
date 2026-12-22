use super::reference::fixture;
use super::*;
use std::fs;

const SPEC: &str = "manual/pages/Guide one.md#2-3";

// A wide grapheme occupies two cells. The covered second cell
// is not a space in the user's preview or in the selected text.
fn visible_frame(host: &mut Host, width: u16, rows: u16) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, rows)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    let mut text = String::new();
    for row in terminal
        .backend()
        .buffer()
        .content()
        .chunks(usize::from(width))
    {
        let mut x = 0;
        while let Some(cell) = row.get(x) {
            let symbol = cell.symbol();
            text.push_str(symbol);
            x += ratatui::text::Span::raw(symbol).width().max(1);
        }
        text.push('\n');
    }
    text
}

async fn resolve_range(host: &mut Host, inline: bool) {
    if inline {
        host.state.composer.set_text("Explain this");
        host_key(host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
        host_key_plain(host, KeyCode::Char('@')).await;
        finish(host).await;
        host_type(host, SPEC).await;
        assert!(display(host, 110, 23).contains(SPEC));
        host_key_plain(host, KeyCode::Enter).await;
    } else {
        submit_draft(host, &format!("/reference {SPEC}")).await;
    }
    finish(host).await;
    let screen = visible_frame(host, 110, 23);
    for marker in [
        "Read this file?",
        SPEC,
        "outside the project",
        "selected lines",
    ] {
        assert!(screen.contains(marker), "{marker} on {screen}");
    }
    assert!(!screen.contains("世界") && !screen.contains("ONLY_REFERENCE_BODY"));
    assert!(host.state.pending_permission.is_none());
}

#[tokio::test]
async fn ranges_show_the_requested_span_and_grant_the_original_file_for_both_inputs() {
    let endpoint = MockAnthropic::start().await;
    for inline in [false, true] {
        let f = fixture(&endpoint, "ask");
        let mut host = test_host(&f).await;
        resolve_range(&mut host, inline).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        approval(&mut host).await;
        let req = &host.state.pending_permission.as_ref().unwrap().request;
        assert_eq!(req.action, PermissionAction::Read);
        assert!(req.target.ends_with("/private manual/pages/Guide one.md"));
        assert!(display(&mut host, 132, 28).contains("permission required"));
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        finish(&mut host).await;
        let preview = visible_frame(&mut host, 110, 25);
        for marker in [
            "Preview reference",
            "Guide one.md#2-3",
            "2: 世界",
            "3: ~~~~",
        ] {
            assert!(preview.contains(marker), "{preview}");
        }
        assert!(!preview.contains("ONLY_REFERENCE_BODY") && !preview.contains("inert"));
        host.handle_terminal_event(Event::FocusLost).await;
        insert(&mut host).await;
        assert!(host.active_excerpt.is_none());
        display(&mut host, 110, 25);
        insert(&mut host).await;
        finish(&mut host).await;
        let prefix = if inline { "Explain this\n\n" } else { "" };
        let body = crate::local_context::LocalContext::file(
            "Guide one.md#2-3",
            "2: 世界\n3: ~~~~\n".into(),
        )
        .unwrap()
        .formatted();
        assert_eq!(host.state.composer.text(), format!("{prefix}{body}\n\n"));
        assert!(host.state.composer.history().is_empty() && host.state.transcript.is_empty());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn ranges_do_not_publish_unrelated_lines_or_accept_changes_outside_the_selection() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "allow");
    let text = format!("{}\nfirst\nsecond\nTAIL_MARKER\n", "A".repeat(70000));
    let path = f._root.path().join("private manual/pages/Guide one.md");
    fs::write(&path, &text).unwrap();
    let mut host = test_host(&f).await;
    resolve_range(&mut host, true).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    finish(&mut host).await;
    let screen = display(&mut host, 110, 24);
    assert!(screen.contains("2: first") && screen.contains("3: second"));
    assert!(!screen.contains("AAAA") && !screen.contains("TAIL_MARKER"));
    fs::write(path, text.replace("TAIL_MARKER", "NEXT_MARKER")).unwrap();
    insert(&mut host).await;
    finish(&mut host).await;
    assert!(matches!(review(&host).phase, Phase::Failed(_)));
    assert_eq!(host.state.composer.text(), "Explain this");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn invalid_ranges_do_not_trigger_permissions_or_fall_back_to_a_whole_file() {
    let endpoint = MockAnthropic::start().await;
    for suffix in ["#3-", "#0", "#1-201", "#1-3#4"] {
        let f = fixture(&endpoint, "ask");
        let mut host = test_host(&f).await;
        let draft = format!("/reference manual/pages/Guide one.md{suffix}");
        submit_draft(&mut host, &draft).await;
        finish(&mut host).await;
        let screen = display(&mut host, 100, 22);
        assert!(
            screen.contains("No text added") && !screen.contains("ONLY_REFERENCE_BODY"),
            "{screen}"
        );
        host_key_plain(&mut host, KeyCode::Enter).await;
        insert(&mut host).await;
        assert!(host.state.pending_permission.is_none() && host.active_excerpt.is_none());
        assert_eq!(host.state.composer.text(), draft);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
