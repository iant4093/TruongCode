use super::*;
use super::{
    file_search::{finish, paths, selected_path, type_query},
    slash_pointer::{click, event, key, paint, DOWN, UP},
};
use crate::tui::excerpt::Phase;
use crossterm::event::{KeyEventKind, MouseButton, MouseEventKind};
use ratatui::buffer::Buffer;

fn point(frame: &Buffer, name: &str) -> (u16, u16) {
    for y in 0..frame.area.height {
        let mut text = String::new();
        let mut x = 0;
        while x < frame.area.width {
            let symbol = frame[(x, y)].symbol();
            text.push_str(symbol);
            x += ratatui::text::Span::raw(symbol).width().max(1) as u16;
        }
        if let Some((prefix, _)) = text.split_once(name) {
            if prefix.ends_with("  ") || prefix.ends_with("▸ ") {
                return (prefix.chars().count() as u16, y);
            }
        }
    }
    panic!("expected {name} in visible file choices")
}
async fn open(host: &mut Host, query: &str) -> Buffer {
    type_query(host, query).await;
    host.prepare_file_search(true);
    finish(host).await;
    paint(host, 114, 30)
}
fn unsubmitted(host: &Host) {
    assert!(host.active_job.is_none() && host.active_clipboard.is_none());
    assert!(host.active_excerpt.is_none() && host.state.pending_permission.is_none());
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
}
fn fixture(endpoint: &MockAnthropic) -> TuiFixture {
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config("[permissions]\nread = \"ask\"\n");
    for name in ["path-a.txt", "path-b.txt", "path-c.txt"] {
        f.write_workspace_file(name, "private file content\nnever visible\n");
    }
    f
}
#[tokio::test]
async fn path_click_only_highlights_and_new_key_can_add_a_second_marked_path() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint);
    for mini in [false, true] {
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(8);
        let mut prior = String::new();
        for (query, name) in [("read @path", "path-b.txt"), ("@path", "path-c.txt")] {
            let shown = open(&mut host, query).await;
            let initial = format!("{prior}{query}");
            let p = point(&shown, name);
            assert_ne!(selected_path(&host), name);
            assert!(!shown
                .content
                .iter()
                .map(|c| c.symbol())
                .collect::<String>()
                .contains("private file content"));
            host.handle_terminal_event(event(DOWN, p)).await;
            assert_ne!(selected_path(&host), name);
            paint(&mut host, 114, 30);
            host.handle_terminal_event(event(UP, p)).await;
            assert_eq!(selected_path(&host), name);
            assert!(host.awaiting_confirmation_frame());
            for k in [KeyCode::Tab, KeyCode::Enter] {
                key(&mut host, k).await;
            }
            assert_eq!(host.state.composer.text(), initial);
            let shown = paint(&mut host, 114, 30);
            assert_eq!(shown[(p.0 - 2, p.1)].symbol(), "▸");
            for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
                let mut k = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
                k.kind = kind;
                host.handle_terminal_event(Event::Key(k)).await;
                assert_eq!(host.state.composer.text(), initial);
            }
            key(&mut host, if mini { KeyCode::Tab } else { KeyCode::Enter }).await;
            prior = if prior.is_empty() {
                format!("read {name} ")
            } else {
                format!("{prior}{name} ")
            };
            assert_eq!(host.state.composer.text(), prior);
            assert!(host.state.overlay.is_none() && !host.state.has_files());
            assert!(host.state.context_hint().unwrap().contains(name));
            assert!(!host.state.composer.plain_queue_input());
            unsubmitted(&host);
        }
        host.state.composer.undo_edit(false);
        assert_eq!(host.state.composer.text(), "read path-b.txt @path");
        assert!(host.state.context_hint().unwrap().contains("path-b.txt"));
        assert!(!host.state.composer.plain_queue_input());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn directory_pointer_fills_only_after_dedicated_key_and_preserves_tab_drill() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint);
    for sub in ["aaa", "my notes/Archive", "my notes/日本 #2"] {
        std::fs::create_dir_all(f.workspace.join(sub)).unwrap();
    }
    for mini in [false, true] {
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(8);
        let shown = open(&mut host, "/cd ").await;
        let p = point(&shown, "my notes/");
        click(&mut host, p).await;
        assert_eq!(selected_path(&host), "my notes/");
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "/cd ");
        paint(&mut host, 114, 30);
        key(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.composer.text(), "/cd my notes/");
        finish(&mut host).await;
        assert_eq!(paths(&host), ["my notes/Archive/", "my notes/日本 #2/"]);
        let shown = paint(&mut host, 114, 30);
        let p = point(&shown, "my notes/日本 #2/");
        click(&mut host, p).await;
        assert_eq!(selected_path(&host), "my notes/日本 #2/");
        paint(&mut host, 114, 30);
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "/cd my notes/日本 #2/");
        assert!(host.state.overlay.is_none());
        assert_eq!(
            host.runtime
                .repository
                .session_directory(host.session_id, &host.runtime.workspace_key)
                .unwrap(),
            None
        );
        unsubmitted(&host);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn wheel_over_a_path_moves_rows_but_never_scrolls_the_transcript_or_reads_a_range() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint);
    let mut host = test_host(&f).await;
    let shown = open(&mut host, "@path#2").await;
    let p = point(&shown, "path-b.txt");
    let before = host.state.scroll_back;
    assert_eq!(paths(&host), ["path-a.txt", "path-b.txt", "path-c.txt"]);
    for (delta, expected) in [
        (MouseEventKind::ScrollDown, "path-b.txt"),
        (MouseEventKind::ScrollDown, "path-c.txt"),
        (MouseEventKind::ScrollUp, "path-b.txt"),
    ] {
        host.handle_terminal_event(event(delta, p)).await;
        assert_eq!(selected_path(&host), expected);
    }
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.scroll_back, before);
    assert_eq!(host.state.composer.text(), "@path#2");
    paint(&mut host, 114, 30);
    key(&mut host, KeyCode::Enter).await;
    assert!(
        matches!(&host.state.overlay,Overlay::Excerpt(review) if matches!(review.phase,Phase::Confirm) && review.ticket.label()=="path-b.txt#2")
    );
    unsubmitted(&host);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn replaced_or_untrusted_rows_and_crossed_clicks_have_no_authority() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint);
    for case in [
        "drag",
        "resize",
        "session",
        "workspace",
        "epoch",
        "path",
        "pending",
        "capture",
        "paste",
        "hover",
        "click-outside",
    ] {
        let mut host = test_host(&f).await;
        let shown = if case == "paste" {
            host.handle_terminal_event(Event::Paste("@path".into()))
                .await;
            host.state.refresh_completion_overlay();
            host.prepare_file_search(true);
            finish(&mut host).await;
            paint(&mut host, 114, 30)
        } else {
            open(&mut host, "@path").await
        };
        assert!(paths(&host).contains(&"path-b.txt"), "{case}");
        let p = point(&shown, "path-b.txt");
        let initial = selected_path(&host).to_owned();
        host.handle_terminal_event(event(
            if case == "hover" {
                MouseEventKind::Moved
            } else {
                DOWN
            },
            p,
        ))
        .await;
        let mut release = p;
        match case {
            "drag" => {
                host.handle_terminal_event(event(MouseEventKind::Drag(MouseButton::Left), p))
                    .await;
            }
            "resize" => {
                paint(&mut host, 100, 30);
            }
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "workspace" => host.checkout_owner = Arc::new(()),
            "epoch" => host.state.transcript_epoch += 1,
            "path" => {
                if let Overlay::Files { matches, .. } = &mut host.state.overlay {
                    matches
                        .iter_mut()
                        .find(|row| row.path == "path-b.txt")
                        .unwrap()
                        .path = "replacement".into();
                }
            }
            "pending" => host.state.file_menu.needs_frame = true,
            "capture" => host.state.view.mouse_capture = false,
            "click-outside" => release = point(&shown, "path-c.txt"),
            "hover" | "paste" => (),
            _ => unreachable!(),
        }
        host.handle_terminal_event(event(UP, release)).await;
        assert_eq!(selected_path(&host), initial, "{case}");
        assert_eq!(host.state.composer.text(), "@path");
        assert!(host.active_job.is_none());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn fresh_path_acceptance_rechecks_ownership_visible_name_and_actual_availability() {
    let endpoint = MockAnthropic::start().await;
    for case in [
        "deleted",
        "replaced",
        "stale",
        "hidden",
        "policy",
        "permission",
        "typing",
        "paste",
    ] {
        let f = fixture(&endpoint);
        let mut host = test_host(&f).await;
        let shown = open(&mut host, "@path").await;
        let p = point(&shown, "path-b.txt");
        click(&mut host, p).await;
        assert_eq!(selected_path(&host), "path-b.txt");
        if matches!(case, "typing" | "paste") {
            if case == "paste" {
                host.handle_terminal_event(Event::Paste("suffix".into()))
                    .await;
            } else {
                type_query(&mut host, "suffix").await;
            }
            key(&mut host, KeyCode::Enter).await;
            assert_eq!(host.state.composer.text(), "@pathsuffix");
            unsubmitted(&host);
            continue;
        }
        paint(&mut host, 114, 30);
        match case {
            "deleted" => std::fs::remove_file(f.workspace.join("path-b.txt")).unwrap(),
            "replaced" => host.checkout_owner = Arc::new(()),
            "stale" => host.state.session_id = Some(Uuid::new_v4()),
            "hidden" => {
                paint(&mut host, 12, 4);
            }
            "policy" => f.write_workspace_file(".gitignore", "path-b.txt\n"),
            "permission" => host
                .state
                .present_permission(opencode_core::PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: host.session_id,
                    action: opencode_core::PermissionAction::Read,
                    target: "other".into(),
                    description: None,
                }),
            _ => unreachable!(),
        }
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "@path", "{case}");
        assert!(host.active_job.is_none() && host.active_excerpt.is_none());
        if case == "permission" {
            assert!(host.state.pending_permission.is_some());
        }
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn wheel_can_navigate_abbreviated_names_but_the_suffix_is_not_a_click_target() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint);
    let a = "long-parent-directory/a-guide.txt";
    let b = "long-parent-directory/b-guide.txt";
    f.write_workspace_file(a, "a");
    f.write_workspace_file(b, "b");
    let mut host = test_host(&f).await;
    open(&mut host, "@guide").await;
    assert_eq!(paths(&host), [a, b]);
    let narrow = paint(&mut host, 28, 26);
    let row = (0..narrow.area.height)
        .find(|&y| {
            let line: String = (0..narrow.area.width)
                .map(|x| narrow[(x, y)].symbol())
                .collect();
            line.contains('…') && line.contains("b-guide.txt")
        })
        .expect("abbreviated second row");
    let p = (7, row);
    click(&mut host, p).await;
    assert_eq!(selected_path(&host), a);
    paint(&mut host, 28, 26);
    host.handle_terminal_event(event(MouseEventKind::ScrollDown, p))
        .await;
    assert_eq!(selected_path(&host), b);
    paint(&mut host, 28, 26);
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "@guide");
    let wide = paint(&mut host, 108, 26);
    let p = point(&wide, b);
    assert_eq!(wide[(p.0 - 2, p.1)].symbol(), "▸");
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), format!("{b} "));
    unsubmitted(&host);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn changing_directory_highlight_disarms_forget_until_another_deliberate_review() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint);
    f.write_global_config("[permissions]\nread='allow'\n");
    let mut host = test_host(&f).await;
    for dir in ["one", "two"] {
        std::fs::create_dir(f.workspace.join(dir)).unwrap();
        for arg in [dir, "--reset"] {
            submit_draft(&mut host, &format!("/cd {arg}")).await;
            assert!(!finish_local_command(&mut host).await.contains("denied"));
        }
    }
    open(&mut host, "/cd ").await;
    assert_eq!(&paths(&host)[..2], ["two/", "one/"]);
    let forget = || Event::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    host.handle_terminal_event(forget()).await;
    let frame = paint(&mut host, 114, 30);
    assert!(host.state.confirming_forget());
    click(&mut host, point(&frame, "one/")).await;
    assert_eq!(selected_path(&host), "one/");
    host.handle_terminal_event(forget()).await;
    paint(&mut host, 114, 30);
    assert!(!host.state.confirming_forget());
    assert_eq!(&paths(&host)[..2], ["two/", "one/"]);
    host.handle_terminal_event(forget()).await;
    paint(&mut host, 114, 30);
    assert!(host.state.confirming_forget());
    assert_eq!(&paths(&host)[..2], ["two/", "one/"]);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn command_suggestions_require_the_current_typed_or_picked_instruction() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint);
    for dir in ["folder-a", "folder-b", "folder-b/α", "folder-b/β"] {
        std::fs::create_dir(f.workspace.join(dir)).unwrap();
    }
    for query in [
        "/cd ",
        "/cd @fol",
        "/context dir @fol",
        "/context file @path",
        "/reference @path",
    ] {
        let mut host = test_host(&f).await;
        host.state.composer.set_text(query);
        host.state.refresh_completion_overlay();
        host.prepare_file_search(true);
        finish(&mut host).await;
        let frame = paint(&mut host, 114, 30);
        let second = if query.ends_with("path") {
            "path-b.txt"
        } else {
            "folder-b/"
        };
        let p = point(&frame, second);
        let first = selected_path(&host).to_owned();
        assert_ne!(first, second);
        assert!(host.state.direct_command_id().is_none());
        click(&mut host, p).await;
        assert_eq!(selected_path(&host), first, "{query}");
        assert!(host.awaiting_confirmation_frame());
        key(&mut host, KeyCode::Enter).await;
        assert!(host.state.direct_command_id().is_none());
        assert!(!host.state.file_menu.navigated);
        assert_eq!(host.state.composer.text(), query);
        unsubmitted(&host);
    }
    let mut host = test_host(&f).await;
    let shown = open(&mut host, "/cd \"fol").await;
    click(&mut host, point(&shown, "folder-b/")).await;
    paint(&mut host, 114, 30);
    key(&mut host, KeyCode::Tab).await;
    finish(&mut host).await;
    assert_eq!(host.state.composer.text(), "/cd \"folder-b/\"");
    assert_eq!(
        host.state.composer.cursor() + 1,
        host.state.composer.chars().len()
    );
    let shown = paint(&mut host, 114, 30);
    click(&mut host, point(&shown, "folder-b/β/")).await;
    paint(&mut host, 114, 30);
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "/cd \"folder-b/β/\"");
    unsubmitted(&host);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
