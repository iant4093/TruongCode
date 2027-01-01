use super::reference::{fixture, BODY};
use super::*;
use std::fs;

const COMMAND: &str = "/reference manual/pages/";

async fn folder(host: &mut Host) {
    submit_draft(host, COMMAND).await;
    finish(host).await;
    assert!(display(host, 110, 25).contains("List this folder?"));
    host_key_plain(host, KeyCode::Enter).await;
    finish(host).await;
    assert!(matches!(review(host).phase, Phase::Reference(_)));
}

async fn browse(host: &mut Host) {
    let listing = display(host, 110, 25);
    assert!(listing.contains("Tab choose entry"), "{listing}");
    host_key_plain(host, KeyCode::Tab).await;
    finish(host).await;
    let frame = display(host, 110, 25);
    assert!(
        frame.contains("Choose an entry") && frame.contains("Tab for listing"),
        "{frame}"
    );
    assert!(host.state.pending_permission.is_none());
}

async fn choose_entry(host: &mut Host) {
    host_key_plain(host, KeyCode::Enter).await;
    finish(host).await;
    assert!(host.state.pending_permission.is_none());
    assert!(matches!(review(host).phase, Phase::Confirm));
}

async fn grant(host: &mut Host, spec: &str) {
    let frame = display(host, 110, 25);
    assert!(
        frame.contains(spec) && !frame.contains("ONLY_REFERENCE_BODY"),
        "{frame}"
    );
    host_key_plain(host, KeyCode::Enter).await;
    approval(host).await;
    let request = &host.state.pending_permission.as_ref().unwrap().request;
    assert_eq!(request.action, PermissionAction::Read);
    let tail = spec.strip_prefix("manual").unwrap().trim_end_matches('/');
    assert!(request.target.ends_with(&format!("/private manual{tail}")));
    assert!(display(host, 140, 28).contains("permission required"));
    host_key_plain(host, KeyCode::Char('y')).await;
    finish(host).await;
    assert!(matches!(review(host).phase, Phase::Reference(_)));
}

#[tokio::test]
async fn child_folders_and_files_require_their_own_confirmation_permissions_and_separate_insert() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "ask");
    let mut host = test_host(&f).await;
    host.state.composer.set_text("My draft");
    host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
    host_key_plain(&mut host, KeyCode::Char('@')).await;
    finish(&mut host).await;
    host_type(&mut host, "manual").await;
    assert!(display(&mut host, 110, 25).contains("Global · manual"));
    choose_entry(&mut host).await;
    grant(&mut host, "manual").await;
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert!(host.active_excerpt.is_none());
    browse(&mut host).await;
    let first = display(&mut host, 110, 25);
    assert!(
        first.contains("› pages/") && !first.contains("Guide one.md"),
        "{first}"
    );
    choose_entry(&mut host).await;
    grant(&mut host, "manual/pages/").await;
    browse(&mut host).await;
    host_type(&mut host, "one").await;
    let second = display(&mut host, 110, 25);
    assert!(
        second.contains("› Guide one.md") && !second.contains("ONLY_REFERENCE_BODY"),
        "{second}"
    );
    insert(&mut host).await;
    assert!(host.active_excerpt.is_none());
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert!(matches!(review(&host).phase, Phase::Reference(_)));
    browse(&mut host).await;
    assert!(display(&mut host, 110, 25).contains("> one"));
    choose_entry(&mut host).await;
    assert_eq!(host.state.composer.text(), "My draft");
    grant(&mut host, "manual/pages/Guide one.md").await;
    assert!(display(&mut host, 110, 25).contains("ONLY_REFERENCE_BODY"));
    assert_eq!(host.state.composer.text(), "My draft");
    insert(&mut host).await;
    finish(&mut host).await;
    let text = crate::local_context::LocalContext::file("Guide one.md", BODY.into())
        .unwrap()
        .formatted();
    assert_eq!(
        host.state.composer.text(),
        format!("My draft\n\n{text}\n\n")
    );
    assert!(host.state.composer.history().is_empty() && host.state.transcript.is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn structured_choices_cannot_retarget_confirmations_after_a_change_or_delayed_update() {
    let endpoint = MockAnthropic::start().await;
    for when in [
        "before-picker",
        "before-selection",
        "before-read",
        "denied",
        "alias",
        "replacement-draft",
        "owner",
        "cancel",
    ] {
        let f = fixture(&endpoint, "allow");
        let mut host = test_host(&f).await;
        folder(&mut host).await;
        let path = f._root.path().join("private manual/pages/Guide one.md");
        let replace = || {
            fs::rename(&path, path.with_extension("old")).unwrap();
            fs::write(&path, "DO_NOT_SHOW").unwrap();
        };
        if when == "before-picker" {
            display(&mut host, 110, 23);
            replace();
            host_key_plain(&mut host, KeyCode::Tab).await;
        } else {
            browse(&mut host).await;
            match when {
                "before-selection" => replace(),
                "alias" => f.write_global_config(
                    "[permissions]\nread='allow'\n[references]\nmanual='../../other'",
                ),
                "before-read" | "denied" => {
                    choose_entry(&mut host).await;
                    assert!(display(&mut host, 110, 23).contains("Read this file?"));
                    if when == "denied" {
                        f.write_global_config("[permissions]\nread='deny'\n[references]\nmanual='../../private manual'\n");
                    } else {
                        replace()
                    }
                }
                _ => {}
            }
            host_key_plain(&mut host, KeyCode::Enter).await;
            if matches!(when, "replacement-draft" | "owner" | "cancel") {
                let waiting = next_message(&mut host).await;
                match when {
                    "owner" => host.state.session_id = Some(Uuid::new_v4()),
                    "replacement-draft" => host.state.composer.set_text("replacement"),
                    _ => host_key_plain(&mut host, KeyCode::Esc).await,
                }
                host.handle_background(waiting).await;
            }
        }
        finish(&mut host).await;
        if when == "cancel" {
            assert!(!matches!(host.state.overlay, Overlay::Excerpt(_)));
        } else {
            assert!(matches!(review(&host).phase, Phase::Failed(_)), "{when}");
            let frame = display(&mut host, 110, 25);
            assert!(!frame.contains("DO_NOT_SHOW") && !frame.contains("ONLY_REFERENCE_BODY"));
        }
        assert_eq!(
            host.state.composer.text(),
            if when == "replacement-draft" {
                "replacement"
            } else {
                COMMAND
            }
        );
        assert!(host.state.pending_permission.is_none() && host.state.transcript.is_empty());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn hidden_files_and_synthetic_empty_listing_never_become_paths() {
    let endpoint = MockAnthropic::start().await;
    for literal in [false, true] {
        let f = fixture(&endpoint, "allow");
        let dir = f._root.path().join("private manual/pages");
        fs::remove_file(dir.join("Guide one.md")).unwrap();
        if literal {
            for name in ["(no visible entries)", "server.key", "a#1", ".hidden"] {
                fs::write(dir.join(name), "EXPLICIT_LITERAL").unwrap();
            }
            #[cfg(unix)]
            std::os::unix::fs::symlink(dir.join("(no visible entries)"), dir.join("alias.txt"))
                .unwrap();
        }
        let mut host = test_host(&f).await;
        folder(&mut host).await;
        let frame = display(&mut host, 110, 24);
        assert!(frame.contains("(no visible entries)"), "{frame}");
        for hidden in [
            "server.key",
            ".hidden",
            "a#1",
            "alias.txt",
            "EXPLICIT_LITERAL",
        ] {
            assert!(!frame.contains(hidden), "{hidden}");
        }
        if literal {
            browse(&mut host).await;
            let frame = display(&mut host, 110, 24);
            assert!(
                frame.contains("› (no visible entries)") && !frame.contains("EXPLICIT_LITERAL")
            );
            choose_entry(&mut host).await;
            assert!(display(&mut host, 110, 24).contains("manual/pages/(no visible entries)"));
            host_key_plain(&mut host, KeyCode::Enter).await;
            finish(&mut host).await;
            assert!(display(&mut host, 110, 24).contains("EXPLICIT_LITERAL"));
        } else {
            assert!(!frame.contains("Tab choose entry"));
            host_key_plain(&mut host, KeyCode::Tab).await;
            assert!(
                host.active_excerpt.is_none() && matches!(review(&host).phase, Phase::Reference(_))
            );
            insert(&mut host).await;
            finish(&mut host).await;
            assert!(host.state.composer.text().contains("(no visible entries)"));
        }
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn paged_directory_filter_requires_an_unobscured_selection_and_never_executes_a_query() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "allow");
    let dir = f._root.path().join("private manual/pages");
    for n in 0..90 {
        fs::write(dir.join(format!("page-{n:03}.md")), "NEVER_READ").unwrap();
    }
    let long = format!("Ω-{}-end.md", "w".repeat(99));
    fs::write(dir.join(&long), "NEVER_READ").unwrap();
    let mut host = test_host(&f).await;
    folder(&mut host).await;
    browse(&mut host).await;
    host_key_plain(&mut host, KeyCode::PageDown).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.active_excerpt.is_none());
    assert!(display(&mut host, 90, 18).contains("› page-0"));
    host_key_plain(&mut host, KeyCode::End).await;
    let split = display(&mut host, 110, 25);
    let expected = format!("› Ω-{}-en│  │d.md", "w".repeat(99));
    assert!(split.contains(&expected), "{split}");
    let frame = display(&mut host, 96, 25);
    let narrower = format!("› Ω-{}│  │{}-end.md", "w".repeat(88), "w".repeat(11));
    assert!(
        frame.contains("› Ω-") && frame.contains("-end.md") && frame.contains(&narrower),
        "{frame}"
    );
    host.handle_terminal_event(Event::Resize(42, 9)).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.active_excerpt.is_none());
    assert!(display(&mut host, 42, 9).contains("Enlarge"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.active_excerpt.is_none());
    host_type(&mut host, "ω-").await;
    let frame = display(&mut host, 110, 25);
    assert!(frame.contains("› Ω-") && !frame.contains("page-001"));
    host.state.handle_paste("\n!echo should-not-run\n");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.active_excerpt.is_none());
    assert_eq!(review(&host).ticket.path, "manual/pages/");
    assert_eq!(display(&mut host, 110, 25), frame);
    choose_entry(&mut host).await;
    assert_eq!(review(&host).ticket.path, format!("manual/pages/{long}"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), COMMAND);
    host.state.composer.clear();
    host.state.close_overlay();
    folder(&mut host).await;
    browse(&mut host).await;
    host_type(&mut host, "../manual/").await;
    assert!(display(&mut host, 90, 20).contains("No matching entries"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.active_excerpt.is_none() && matches!(review(&host).phase, Phase::Choosing(_)));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), COMMAND);
    assert!(host.state.composer.history().is_empty() && endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn reference_parent_rechecks_each_level_after_preview_or_filter_and_stops_at_the_alias() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "ask");
    let mut host = test_host(&f).await;
    let draft = "/reference manual/pages/Guide one.md#1-2";
    submit_draft(&mut host, draft).await;
    finish(&mut host).await;
    grant(&mut host, "manual/pages/Guide one.md").await;
    let first = review(&host).ticket.id;
    let tiny = display(&mut host, 26, 7);
    assert!(!tiny.contains("ONLY_REFERENCE_BODY"));
    host_key_plain(&mut host, KeyCode::Left).await;
    assert_eq!(review(&host).ticket.id, first);
    let normal = display(&mut host, 110, 25);
    assert!(
        normal.contains("Left parent folder") && normal.contains("ONLY_REFERENCE_BODY"),
        "{normal}"
    );
    host_key(&mut host, KeyCode::Left, KeyModifiers::ALT).await;
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Left,
        KeyModifiers::NONE,
        crossterm::event::KeyEventKind::Repeat,
    )))
    .await;
    assert_eq!(review(&host).ticket.id, first);

    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    assert!(display(&mut host, 110, 25).contains("Find in preview"));
    host_key_plain(&mut host, KeyCode::Left).await;
    assert_eq!(review(&host).ticket.id, first);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(display(&mut host, 110, 25).contains("Left parent folder"));
    host_key_plain(&mut host, KeyCode::Left).await;
    finish(&mut host).await;
    let second = review(&host).ticket.id;
    assert_ne!(second, first);
    assert!(matches!(review(&host).phase, Phase::Confirm));
    assert_eq!(review(&host).ticket.path, "manual/pages/");
    assert!(host.state.pending_permission.is_none());
    host_key_plain(&mut host, KeyCode::Left).await;
    assert_eq!(review(&host).ticket.id, second);
    grant(&mut host, "manual/pages/").await;
    browse(&mut host).await;
    host_type(&mut host, "one").await;
    assert!(display(&mut host, 110, 25).contains("Left parent folder"));
    host_key_plain(&mut host, KeyCode::Left).await;
    finish(&mut host).await;
    assert!(matches!(review(&host).phase, Phase::Confirm));
    assert!(review(&host).buffered.is_empty());
    let third = review(&host).ticket.id;
    assert_ne!(third, second);
    assert_eq!(review(&host).ticket.path, "manual");
    assert!(!display(&mut host, 110, 25).contains("Left parent folder"));
    host_key_plain(&mut host, KeyCode::Left).await;
    assert_eq!(review(&host).ticket.id, third);
    grant(&mut host, "manual").await;
    assert!(display(&mut host, 110, 25).contains("pages/"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), draft);
    assert!(host.state.composer.history().is_empty() && host.state.transcript.is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn reference_parent_cannot_follow_an_alias_replacement_from_a_confirmation() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "allow");
    let mut host = test_host(&f).await;
    submit_draft(&mut host, COMMAND).await;
    finish(&mut host).await;
    assert!(display(&mut host, 110, 25).contains("Left parent folder"));
    // The same spelling now refers to the checkout's own folder.
    f.write_global_config("[permissions]\nread='allow'\n");
    host_key_plain(&mut host, KeyCode::Left).await;
    finish(&mut host).await;
    assert!(matches!(review(&host).phase, Phase::Failed(_)));
    let view = display(&mut host, 110, 25);
    assert!(!view.contains("PROJECT_BODY") && !view.contains("Page.md"));
    assert!(host.state.pending_permission.is_none());
    assert_eq!(host.state.composer.text(), COMMAND);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
