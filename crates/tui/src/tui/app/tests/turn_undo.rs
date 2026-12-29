//! Drive real terminal keys and SQLite + Git snapshots for reversible history.
use super::*;
// draw() concatenates every physical cell, including the one blank
// continuation cell after each double-width glyph.
const CELLS: &str = "edit two files 東 京 ";

async fn typed(host: &mut Host, line: &str) {
    for ch in line.chars() {
        plain(host, KeyCode::Char(ch)).await;
    }
}

async fn direct(host: &mut Host, command: &str) {
    typed(host, command).await;
    assert_eq!(host.state.composer.text(), command);
    plain(host, KeyCode::Enter).await;
}

async fn control(host: &mut Host, ch: char) {
    key(host, KeyCode::Char(ch), KeyModifiers::CONTROL).await;
}

async fn palette(host: &mut Host, query: &str) {
    control(host, 'p').await;
    typed(host, query).await;
    let frame = draw(host, 98, 21);
    assert!(frame.to_lowercase().contains(query), "{frame}");
    plain(host, KeyCode::Enter).await;
}

async fn preview(host: &mut Host, via_palette: bool) {
    if via_palette {
        palette(host, "undo turn").await;
    } else {
        direct(host, "/undo turn").await;
    }
    assert!(
        host.state.timeline_menu().is_some(),
        "{:?}",
        host.state.transcript.last()
    );
    typed(host, "edit two").await;
    let timeline = draw(host, 98, 21);
    assert!(timeline.contains("Tab Preview"), "{timeline}");
    plain(host, KeyCode::Tab).await;
    let compact = draw(host, 44, 8);
    for label in [
        "⇥ Tab",
        "↵ Line break",
        "U Undo",
        "R Rewind",
        "J Jump",
        "F Fork",
        "Ctrl+Y Copy",
    ] {
        assert!(compact.contains(label), "{label} absent from {compact}");
    }
    let page = draw(host, 98, 21);
    assert!(
        page.contains("U Undo") && page.contains("R Rewind") && page.contains(CELLS),
        "{page}"
    );
    assert_eq!(
        host.state
            .visible_timeline_review()
            .unwrap()
            .source
            .text
            .as_str(),
        PROMPT
    );
    plain(host, KeyCode::Char('u')).await;
    assert!(
        matches!(
            host.state
                .visible_timeline_review()
                .and_then(|review| review.reuse),
            Some(false)
        ),
        "{:?}",
        host.state.transcript.last()
    );
    let result = reply(host).await;
    host.handle_background(result).await;
}

async fn undo(host: &mut Host, reuse: bool) {
    preview(host, false).await;
    let page = draw(host, 98, 21);
    assert!(
        page.contains("Ctrl+U Undo") && page.contains("draft [off]"),
        "{page}"
    );
    if reuse {
        plain(host, KeyCode::Char('d')).await;
        assert!(host.awaiting_confirmation_frame());
        control(host, 'u').await;
        assert!(host.turn_redo.is_none());
        let page = draw(host, 98, 21);
        assert!(page.contains("draft [on]"), "{page}");
    }
    control(host, 'u').await;
    assert!(
        host.turn_redo.is_some(),
        "{:?}",
        host.state.transcript.last()
    );
    assert_eq!(host.state.composer.text(), if reuse { PROMPT } else { "" });
}

async fn keep_files_preview(host: &mut Host, search: bool) {
    host.state.open_navigation(true, "edit two");
    host.bind_timeline();
    assert!(draw(host, 98, 21).contains("Tab Preview"));
    plain(host, KeyCode::Tab).await;
    let prompt = draw(host, 98, 21);
    assert!(prompt.contains("K Keep files"), "{prompt}");
    if search {
        plain(host, KeyCode::Char('/')).await;
        assert!(draw(host, 98, 21).contains("Undo messages (keep files)"));
        plain(host, KeyCode::Esc).await;
        assert!(draw(host, 44, 8).contains("/ Actions"));
        plain(host, KeyCode::Char('/')).await;
        assert!(draw(host, 44, 8).contains("Search actions"));
        typed(host, "keep files").await;
        plain(host, KeyCode::Enter).await;
        assert!(host
            .state
            .visible_timeline_review()
            .unwrap()
            .actions
            .is_some());
        let filtered = draw(host, 44, 8);
        assert!(
            filtered.contains("› Undo messages (keep files)"),
            "{filtered}"
        );
        plain(host, KeyCode::Enter).await;
    } else {
        plain(host, KeyCode::Char('k')).await;
    }
    let response = reply(host).await;
    host.handle_background(response).await;
}

#[tokio::test]
async fn timeline_keep_files_undo_and_redo_never_change_or_display_the_project_edits() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (f, mut host, rows) = fixture(&provider, mini, true).await;
        keep_files_preview(&mut host, mini).await;
        assert!(host.awaiting_confirmation_frame());
        control(&mut host, 'k').await;
        assert_eq!(stored(&host), rows);
        let page = draw(&mut host, 98, 21);
        for hint in [
            "Undo messages and keep files?",
            "Undo 2 messages",
            "0 file paths",
            "No workspace files will change.",
            "draft [on]",
            "Ctrl+K Undo messages",
        ] {
            assert!(page.contains(hint), "{hint} missing in {page}");
        }
        for hidden in [PATH, "new.txt", "Ctrl+U Undo", "Ctrl+R Rewind", CELLS] {
            assert!(!page.contains(hidden), "{hidden} in {page}");
        }
        control(&mut host, 'u').await;
        control(&mut host, 'r').await;
        assert!(host.state.composer.is_empty() && host.turn_redo.is_none());
        assert_eq!(stored(&host), rows);
        if mini {
            plain(&mut host, KeyCode::Char('d')).await;
            control(&mut host, 'k').await;
            assert_eq!(stored(&host), rows);
            assert!(draw(&mut host, 98, 21).contains("draft [off]"));
        }
        f.write_workspace_file(PATH, "edits since review");
        control(&mut host, 'k').await;
        assert_eq!(stored(&host), rows[..2]);
        assert_eq!(host.state.composer.text(), if mini { "" } else { PROMPT });
        assert!(host.turn_redo.is_some());
        assert_eq!(f.read_workspace_file(PATH), "edits since review");
        assert_eq!(f.read_workspace_file("new.txt"), "created");
        let page = draw(&mut host, 98, 21);
        assert!(page.contains("Turn undone"), "{page}");
        f.write_workspace_file("new.txt", "changed after undo");
        palette(&mut host, "redo turn").await;
        let redo = draw(&mut host, 98, 21);
        assert!(
            redo.contains("Ctrl+Y Redo") && redo.contains("No workspace files will change."),
            "{redo}"
        );
        assert!(!redo.contains(PATH));
        control(&mut host, 'y').await;
        assert_eq!(stored(&host), rows);
        assert!(host.state.composer.is_empty());
        assert_eq!(f.read_workspace_file(PATH), "edits since review");
        assert_eq!(f.read_workspace_file("new.txt"), "changed after undo");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn timeline_keep_files_rechecks_the_review_and_preserves_a_new_draft_or_changed_history() {
    let provider = MockAnthropic::start().await;
    for changed in ["draft", "history", "paste", "resize", "repeat", "escape"] {
        let (f, mut host, rows) = fixture(&provider, false, true).await;
        keep_files_preview(&mut host, false).await;
        assert!(draw(&mut host, 98, 21).contains("Ctrl+K Undo messages"));
        match changed {
            "draft" => host.state.composer.set_text("new draft"),
            "history" => {
                host.runtime
                    .repository
                    .append_message(&Message::text(
                        host.session_id,
                        Role::Assistant,
                        "later",
                        20,
                    ))
                    .unwrap();
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("k".into())).await;
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(72, 15)).await;
            }
            "escape" => plain(&mut host, KeyCode::Esc).await,
            _ => {}
        }
        if changed == "repeat" {
            let mut repeat = KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL);
            repeat.kind = KeyEventKind::Repeat;
            host.handle_terminal_event(Event::Key(repeat)).await;
        } else {
            control(&mut host, 'k').await;
        }
        assert!(host.turn_redo.is_none(), "{changed}");
        let saved = stored(&host);
        assert_eq!(&saved[..rows.len()], rows, "{changed}");
        assert_eq!(saved.len(), rows.len() + usize::from(changed == "history"));
        assert_eq!(
            host.state.composer.text(),
            if changed == "draft" { "new draft" } else { "" }
        );
        assert_eq!(f.read_workspace_file(PATH), "edited");
        assert_eq!(f.read_workspace_file("new.txt"), "created");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn turn_boundary_shows_counts_only_and_the_owned_palette_path_keeps_review() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (f, mut host, rows) = fixture(&provider, mini, true).await;
        undo(&mut host, false).await;
        for width in [102, 54, 94] {
            let frame = draw(&mut host, width, 23);
            for label in [
                "Turn undone",
                "2 messages reverted",
                "2 file paths",
                "Redo turn",
                "/redo turn",
            ] {
                assert!(frame.contains(label), "{label} missing from {frame}");
            }
            for hidden in [PATH, "new.txt", CELLS, "discarded reply"] {
                assert!(!frame.contains(hidden), "{hidden} in {frame}");
            }
        }

        // Matching generated text is not a receipt. Even another success
        // notice cannot gain display or control of the real action.
        let index = host.state.transcript.len() - 1;
        let TranscriptEntry::Notice { text, .. } = &host.state.transcript[index] else {
            panic!("missing receipt");
        };
        assert!(!text.contains("Redo turn"));
        host.state.push_notice(NoticeKind::Success, text.clone());
        let frame = draw(&mut host, 103, 24);
        assert_eq!(frame.matches("2 messages reverted").count(), 2, "{frame}");
        assert_eq!(frame.matches("/redo turn").count(), 1, "{frame}");

        palette(&mut host, "session.redo").await;
        assert!(host.awaiting_confirmation_frame());
        control(&mut host, 'y').await;
        assert_eq!(stored(&host), rows[..2]);
        assert_eq!(f.read_workspace_file(PATH), "original");
        let frame = draw(&mut host, 98, 21);
        assert!(
            frame.contains("Ctrl+Y Redo") && frame.contains(PATH),
            "{frame}"
        );
        control(&mut host, 'y').await;
        assert_eq!(stored(&host), rows);
        assert_eq!(f.read_workspace_file(PATH), "edited");
        let restored = draw(&mut host, 98, 21);
        assert!(
            !restored.contains("/redo turn") && !restored.contains("messages reverted"),
            "{restored}"
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn turn_boundary_expires_on_workspace_loss_and_does_not_follow_replaced_notice_rows() {
    let provider = MockAnthropic::start().await;
    let (f, mut host, rows) = fixture(&provider, false, false).await;
    undo(&mut host, false).await;
    let frame = draw(&mut host, 100, 20);
    assert!(
        frame.contains("0 file paths") && frame.contains("/redo turn"),
        "{frame}"
    );
    let index = host.state.transcript.len() - 1;
    host.state
        .push_notice(NoticeKind::Success, "an unrelated notice");
    host.state.transcript.swap(index, index + 1);
    assert!(!draw(&mut host, 100, 20).contains("/redo turn"));
    host.state.transcript.swap(index, index + 1);
    assert!(draw(&mut host, 100, 20).contains("/redo turn"));
    let root = host.state.workspace_root.clone();
    host.state.workspace_root = f.workspace.join("other");
    assert!(!draw(&mut host, 100, 20).contains("/redo turn"));
    host.expire_turn_redo();
    host.state.workspace_root = root;
    let frame = draw(&mut host, 100, 20);
    assert!(
        frame.contains("2 messages reverted") && !frame.contains("/redo turn"),
        "{frame}"
    );
    assert!(host.turn_redo.is_none() && host.state.turn_redo.is_none());
    assert_eq!(stored(&host), rows[..2]);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn undo_and_redo_review_exact_inverse_paths_and_only_the_original_window() {
    let provider = MockAnthropic::start().await;
    for mini in [true, false] {
        let (f, mut host, rows) = fixture(&provider, mini, true).await;
        let window = host.state.rewind_window.clone();
        let snapshots = host
            .runtime
            .repository
            .list_snapshots(host.session_id)
            .unwrap();
        preview(&mut host, mini).await;
        assert!(host.awaiting_confirmation_frame());
        control(&mut host, 'u').await;
        assert_eq!(stored(&host), rows);
        let page = draw(&mut host, 94, 18);
        for label in [
            "Undo from this prompt?",
            "Undo 2 messages",
            "2 file paths",
            "Replace · docs/private-rewind.txt",
            "Delete · new.txt",
            "draft [off]",
            "Ctrl+U Undo",
            "Redo until new work",
        ] {
            assert!(page.contains(label), "{label} missing in {page}");
        }
        for hidden in [
            "Permanent",
            "Ctrl+R",
            "Ctrl+Y",
            PROMPT,
            CELLS,
            "discarded reply",
            "HIDDEN_OLD_PROMPT",
        ] {
            assert!(!page.contains(hidden), "{hidden} in {page}");
        }
        confirm(&mut host).await;
        control(&mut host, 'y').await;
        plain(&mut host, KeyCode::Enter).await;
        assert_eq!(stored(&host), rows);
        control(&mut host, 'u').await;
        assert_eq!(
            stored(&host),
            rows[..2],
            "{:?}",
            host.state.transcript.last()
        );
        assert_eq!(f.read_workspace_file(PATH), "original");
        assert!(!f.workspace.join("new.txt").exists());
        assert!(host.state.composer.is_empty());
        let id = host.state.turn_redo.unwrap();
        assert!(!host.state.busy);
        let restored = draw(&mut host, 94, 18);
        assert!(
            !restored.contains(PROMPT)
                && !restored.contains(CELLS)
                && !restored.contains("discarded reply")
        );
        assert_eq!(restored.contains("HIDDEN_OLD_PROMPT"), !mini, "{restored}");
        host.execute_effect(Effect::ReviewTurnRedo(id)).await;
        assert!(host.state.overlay.is_none());
        direct(&mut host, "/redo turn").await;
        assert!(
            host.awaiting_confirmation_frame(),
            "{:?}",
            host.state.transcript.last()
        );
        control(&mut host, 'y').await;
        assert_eq!(stored(&host), rows[..2]);
        let page = draw(&mut host, 94, 18);
        for label in [
            "Redo the undone turn?",
            "Restore 2 messages",
            "2 file paths",
            "Replace · docs/private-rewind.txt",
            "Recreate · new.txt",
            "Ctrl+Y Redo",
        ] {
            assert!(page.contains(label), "{label} missing in {page}");
        }
        for hidden in [
            "Ctrl+R",
            "Ctrl+U",
            PROMPT,
            CELLS,
            "discarded reply",
            "HIDDEN_OLD_PROMPT",
        ] {
            assert!(!page.contains(hidden), "{hidden} in {page}");
        }
        assert!(!format!("{:?}", host.state.overlay).contains(PATH));
        control(&mut host, 'u').await;
        confirm(&mut host).await;
        plain(&mut host, KeyCode::Enter).await;
        assert_eq!(stored(&host), rows[..2]);
        control(&mut host, 'y').await;
        assert_eq!(stored(&host), rows, "{:?}", host.state.transcript.last());
        assert_eq!(f.read_workspace_file(PATH), "edited");
        assert_eq!(f.read_workspace_file("new.txt"), "created");
        assert_eq!(
            host.runtime
                .repository
                .list_snapshots(host.session_id)
                .unwrap(),
            snapshots
        );
        assert!(host.turn_redo.is_none() && host.state.turn_redo.is_none());
        assert_eq!(host.state.rewind_window, window);
        let page = draw(&mut host, 97, 24);
        assert!(
            page.contains(CELLS) && page.contains("discarded reply"),
            "{page}"
        );
        assert_eq!(page.contains("HIDDEN_OLD_PROMPT"), !mini, "{page}");
        assert!(host.state.composer.is_empty());
        assert!(!host.state.busy);
        direct(&mut host, "/redo turn").await;
        assert_eq!(stored(&host), rows);
        assert!(host.state.overlay.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_turn_shortcuts_only_review_the_latest_prompt_and_owned_redo() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (f, mut host, rows) = fixture(&provider, mini, true).await;
        host.state.keymap = serde_json::from_str(
            r#"{"keybinds":{"session.undo":["<leader>u","f5"],"session.redo":["<leader>r","f6"]}}"#,
        )
        .unwrap();
        if mini {
            plain(&mut host, KeyCode::F(5)).await;
        } else {
            control(&mut host, 'x').await;
            plain(&mut host, KeyCode::Char('u')).await;
        }
        assert!(
            host.state.timeline_menu().is_some(),
            "{mini} {:?}",
            host.state.transcript.last()
        );
        assert!(draw(&mut host, 104, 22).contains("Tab Preview"));
        plain(&mut host, KeyCode::Tab).await;
        let preview = draw(&mut host, 104, 22);
        assert!(
            preview.contains(CELLS) && preview.contains("U Undo"),
            "{preview}"
        );
        assert_eq!(
            host.state
                .visible_timeline_review()
                .unwrap()
                .source
                .text
                .as_str(),
            PROMPT
        );
        plain(&mut host, KeyCode::Char('u')).await;
        let result = reply(&mut host).await;
        host.handle_background(result).await;
        control(&mut host, 'u').await;
        assert_eq!(stored(&host), rows);
        assert_eq!(f.read_workspace_file(PATH), "edited");
        assert!(draw(&mut host, 104, 22).contains("Ctrl+U Undo"));
        control(&mut host, 'u').await;
        let receipt = host.state.turn_redo.unwrap();
        plain(&mut host, KeyCode::F(6)).await;
        assert!(host.state.overlay.is_none());
        draw(&mut host, 104, 22);
        host.execute_effect(Effect::ReviewTurnRedo(receipt)).await;
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::F(6),
                KeyModifiers::NONE,
                kind,
            )))
            .await;
        }
        assert!(host.state.overlay.is_none());
        plain(&mut host, KeyCode::F(5)).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.turn_redo, Some(receipt));
        typed(&mut host, "keep this draft").await;
        if mini {
            control(&mut host, 'x').await;
            plain(&mut host, KeyCode::Char('r')).await;
        } else {
            plain(&mut host, KeyCode::F(6)).await;
        }
        assert!(host.awaiting_confirmation_frame());
        control(&mut host, 'y').await;
        assert_eq!(stored(&host), rows[..2]);
        assert_eq!(f.read_workspace_file(PATH), "original");
        let page = draw(&mut host, 104, 22);
        assert!(
            page.contains("Keep the current draft.") && page.contains("Ctrl+Y Redo"),
            "{page}"
        );
        control(&mut host, 'y').await;
        assert_eq!(stored(&host), rows);
        assert_eq!(f.read_workspace_file(PATH), "edited");
        assert_eq!(host.state.composer.text(), "keep this draft");
        assert!(host.state.turn_redo.is_none() && host.turn_redo.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn prompt_reuse_is_opt_in_and_redo_only_clears_an_untouched_restored_draft() {
    let provider = MockAnthropic::start().await;
    for edit in [false, true] {
        let (_f, mut host, rows) = fixture(&provider, edit, false).await;
        undo(&mut host, true).await;
        assert!(host.awaiting_confirmation_frame());
        plain(&mut host, KeyCode::Enter).await;
        assert!(!host.state.busy);
        assert_eq!(host.state.composer.text(), PROMPT);
        let page = draw(&mut host, 100, 20);
        assert!(page.contains("Restored prompt"), "{page}");
        if edit {
            typed(&mut host, " 🦀").await;
        }
        let draft = host.state.composer.text();
        palette(&mut host, "redo turn").await;
        let page = draw(&mut host, 100, 20);
        let expected = if edit {
            "Keep the current draft."
        } else {
            "Clear the unchanged draft from Undo."
        };
        assert!(
            page.contains(expected) && page.contains("Ctrl+Y Redo"),
            "{page}"
        );
        control(&mut host, 'y').await;
        plain(&mut host, KeyCode::Enter).await;
        assert!(!host.state.busy);
        assert_eq!(
            host.state.composer.text(),
            if edit { draft.as_str() } else { "" }
        );
        assert_eq!(stored(&host), rows);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stale_redo_checks_owner_history_scope_write_permissions_files_and_queue_again() {
    let provider = MockAnthropic::start().await;
    for change in [
        "session",
        "epoch",
        "agent",
        "model",
        "job",
        "queue",
        "edited",
        "reverted",
        "policy",
        "file",
        "review",
        "workspace",
        "draft",
    ] {
        let (f, mut host, rows) = fixture(&provider, true, true).await;
        undo(&mut host, false).await;
        let id = host.session_id;
        direct(&mut host, "/redo turn").await;
        let page = draw(&mut host, 98, 19);
        assert!(page.contains("Ctrl+Y Redo"), "{change} {page}");
        match change {
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "epoch" => host.state.transcript_epoch += 1,
            "agent" => host.state.active_agent = Some("other".into()),
            "model" => host.state.model_id.push_str("-other"),
            "job" => host.active_job = Some(17),
            "queue" => {
                let parked = std::mem::replace(&mut host.state.overlay, Overlay::None);
                host.state.followups.begin(id, 7, false);
                host.state.composer.set_text("keep me");
                host.state.queue_draft(id, 7);
                host.state.followups.pause();
                assert_eq!(host.state.queued().unwrap().front().unwrap(), "keep me");
                host.state.overlay = parked;
            }
            "edited" | "reverted" => {
                let mut replacement = rows[1].clone();
                replacement.parts = vec![MessagePart::Text {
                    text: "changed elsewhere".into(),
                }];
                host.runtime.repository.save_message(&replacement).unwrap();
                if change == "reverted" {
                    host.runtime.repository.save_message(&rows[1]).unwrap();
                }
            }
            "policy" => f.write_global_config("[permissions]\nedit='deny'\n"),
            "file" => f.write_workspace_file(PATH, "separate edits"),
            "review" => {
                let Overlay::TurnRedo(menu) = &mut host.state.overlay else {
                    panic!("review")
                };
                menu.files.clear();
            }
            "workspace" => host.state.workspace_root = f.workspace.join("docs"),
            "draft" => host.state.composer.set_text("remains unsent"),
            _ => unreachable!(),
        }
        let before = stored(&host);
        control(&mut host, 'y').await;
        assert_eq!(stored(&host), before, "{change}");
        assert_eq!(
            f.read_workspace_file(PATH),
            if change == "file" {
                "separate edits"
            } else {
                "original"
            },
            "{change}"
        );
        assert!(!f.workspace.join("new.txt").exists(), "{change}");
        if change == "draft" {
            assert_eq!(host.state.composer.text(), "remains unsent");
        }
        if change == "queue" {
            assert_eq!(host.state.queued().unwrap().front().unwrap(), "keep me");
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn repeated(host: &mut Host, ch: char) {
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Char(ch),
        KeyModifiers::CONTROL,
        KeyEventKind::Repeat,
    )))
    .await;
}

#[tokio::test]
async fn cannot_skip_inverse_action_pages_or_reuse_paste_resize_or_cancel_as_approval() {
    let provider = MockAnthropic::start().await;
    let (f, mut host, rows) = fixture(&provider, false, false).await;
    let names: Vec<_> = (0..11)
        .map(|index| format!("change-{index:02}.txt"))
        .collect();
    for name in &names {
        f.write_workspace_file(name, "before");
    }
    let paths = names
        .iter()
        .map(|name| f.workspace.join(name))
        .collect::<Vec<_>>();
    host.runtime
        .snapshot_manager
        .snapshot(host.session_id, rows[3].id, &paths)
        .await
        .unwrap();
    for name in &names {
        f.write_workspace_file(name, "after");
    }

    preview(&mut host, false).await;
    assert!(draw(&mut host, 52, 10).contains("PgDn to review files"));
    plain(&mut host, KeyCode::End).await;
    assert!(draw(&mut host, 52, 10).contains("Home to review skipped pages"));
    control(&mut host, 'u').await;
    assert_eq!(stored(&host), rows);
    assert!(draw(&mut host, 96, 25).contains("Ctrl+U Undo"));
    repeated(&mut host, 'u').await;
    host.handle_terminal_event(Event::Paste("\u{15}".into()))
        .await;
    control(&mut host, 'u').await;
    assert!(draw(&mut host, 96, 25).contains("Paste ignored"));
    control(&mut host, 'u').await;
    assert_eq!(stored(&host), rows);
    plain(&mut host, KeyCode::Home).await;
    assert!(draw(&mut host, 96, 25).contains("Ctrl+U Undo"));
    control(&mut host, 'u').await;
    assert_eq!(stored(&host), rows[..2]);

    direct(&mut host, "/redo turn").await;
    assert!(draw(&mut host, 52, 10).contains("11 file paths"));
    plain(&mut host, KeyCode::End).await;
    let last = draw(&mut host, 52, 10);
    assert!(
        last.contains("Home to review skipped pages") && !last.contains("Ctrl+Y"),
        "{last}"
    );
    control(&mut host, 'y').await;
    assert_eq!(stored(&host), rows[..2]);
    host.handle_terminal_event(Event::Resize(38, 6)).await;
    control(&mut host, 'y').await;
    let tiny = draw(&mut host, 38, 6);
    assert!(
        !tiny.contains("Ctrl+Y") && !tiny.contains("change-"),
        "{tiny}"
    );
    host.handle_terminal_event(Event::Resize(96, 25)).await;
    control(&mut host, 'y').await;
    assert!(draw(&mut host, 96, 25).contains("Ctrl+Y Redo"));
    repeated(&mut host, 'y').await;
    host.handle_terminal_event(Event::Paste("\u{19}".into()))
        .await;
    assert!(draw(&mut host, 96, 25).contains("Paste ignored"));
    control(&mut host, 'y').await;
    plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none() && host.turn_redo.is_some());
    assert_eq!(stored(&host), rows[..2]);
    for name in &names {
        assert_eq!(f.read_workspace_file(name), "before");
    }

    direct(&mut host, "/redo turn").await;
    assert!(draw(&mut host, 52, 10).contains("PgDn to review files"));
    for _ in 0..3 {
        plain(&mut host, KeyCode::PageDown).await;
        control(&mut host, 'y').await;
        assert_eq!(stored(&host), rows[..2]);
        draw(&mut host, 52, 10);
    }
    let complete = draw(&mut host, 52, 10);
    assert!(complete.contains("Ctrl+Y Redo"), "{complete}");
    control(&mut host, 'y').await;
    assert_eq!(stored(&host), rows);
    for name in &names {
        assert_eq!(f.read_workspace_file(name), "after");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn snapshot_shortcut_requires_a_fresh_ctrl_u_and_keeps_the_reviewed_redo_until_then() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (f, mut host, rows) = fixture(&provider, mini, true).await;
        f.write_workspace_file("earlier.txt", "old");
        host.runtime
            .snapshot_manager
            .snapshot(
                host.session_id,
                rows[1].id,
                &[f.workspace.join("earlier.txt")],
            )
            .await
            .unwrap();
        f.write_workspace_file("earlier.txt", "current");
        undo(&mut host, false).await;
        let receipt = host.state.turn_redo.unwrap();
        draw(&mut host, 98, 21);
        typed(&mut host, "remain unsent").await;

        for (extra, kind) in [
            (KeyModifiers::SHIFT, KeyEventKind::Press),
            (KeyModifiers::SUPER, KeyEventKind::Press),
            (KeyModifiers::NONE, KeyEventKind::Repeat),
            (KeyModifiers::NONE, KeyEventKind::Release),
        ] {
            draw(&mut host, 98, 21);
            let event =
                KeyEvent::new_with_kind(KeyCode::Char('u'), KeyModifiers::CONTROL | extra, kind);
            host.handle_terminal_event(Event::Key(event)).await;
            assert_eq!(f.read_workspace_file("earlier.txt"), "current", "{event:?}");
            assert_eq!(host.state.turn_redo, Some(receipt));
            assert!(host.turn_redo.is_some());
            assert_eq!(stored(&host), rows[..2]);
            assert_eq!(host.state.composer.text(), "remain unsent");
        }

        draw(&mut host, 98, 21);
        control(&mut host, 'u').await;
        assert_eq!(f.read_workspace_file("earlier.txt"), "old");
        assert!(host.state.turn_redo.is_none() && host.turn_redo.is_none());
        assert_eq!(f.read_workspace_file(PATH), "original");
        assert_eq!(stored(&host), rows[..2]);
        assert_eq!(host.state.composer.text(), "remain unsent");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn undo_is_direct_only_does_not_replace_receipts_and_never_doubles_as_file_undo() {
    let provider = MockAnthropic::start().await;
    let (f, mut host, rows) = fixture(&provider, false, true).await;

    for draft in ["/undo turn", "/redo turn"] {
        host.handle_terminal_event(Event::Paste(draft.to_owned()))
            .await;
        plain(&mut host, KeyCode::Enter).await;
        assert!(host.state.overlay.is_none() && !host.state.busy);
        assert_eq!(host.state.composer.text(), draft);
        host.state.composer.clear();
        host.execute_effect(Effect::SendPrompt(draft.into())).await;
        assert!(host.state.overlay.is_none() && !host.state.busy);
        assert_eq!(stored(&host), rows);
    }

    // Give the retained turn a real snapshot. A buffered Ctrl+U after
    // confirming Undo must not also restore this unrelated file.
    let unrelated = f.workspace.join("earlier.txt");
    f.write_workspace_file("earlier.txt", "old");
    host.runtime
        .snapshot_manager
        .snapshot(host.session_id, rows[1].id, &[unrelated])
        .await
        .unwrap();
    f.write_workspace_file("earlier.txt", "current");
    undo(&mut host, false).await;
    let receipt = host.state.turn_redo.unwrap();
    assert!(host.awaiting_confirmation_frame());
    control(&mut host, 'u').await;
    assert_eq!(f.read_workspace_file("earlier.txt"), "current");
    assert_eq!(stored(&host), rows[..2]);
    draw(&mut host, 102, 25);
    assert!(!host.awaiting_confirmation_frame());

    // The unrelated /redo command has no file-only receipt. It must
    // neither restore a transcript nor quietly consume the turn redo.
    host.execute_effect(Effect::Redo).await;
    assert_eq!(host.state.turn_redo, Some(receipt));
    assert_eq!(stored(&host), rows[..2]);
    host.state.open_navigation(true, "HIDDEN_OLD_PROMPT");
    host.bind_timeline();
    assert!(draw(&mut host, 98, 21).contains("Tab Preview"));
    plain(&mut host, KeyCode::Tab).await;
    assert!(draw(&mut host, 98, 21).contains("U Undo"));
    plain(&mut host, KeyCode::Char('u')).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.turn_redo, Some(receipt));
    assert_eq!(stored(&host), rows[..2]);

    // A fresh, deliberate file-only shortcut still works as usual.
    draw(&mut host, 98, 21);
    control(&mut host, 'u').await;
    assert_eq!(f.read_workspace_file("earlier.txt"), "old");
    assert!(host.state.turn_redo.is_none() && host.turn_redo.is_none());
    assert_eq!(stored(&host), rows[..2]);
    assert_eq!(f.read_workspace_file(PATH), "original");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn redo_expires_on_new_work_or_reopening_and_refuses_hidden_or_changed_policy_paths() {
    let provider = MockAnthropic::start_scripted(vec![text_sse("new answer")]).await;
    for change in ["agent", "policy", "reopen", "send"] {
        let (f, mut host, rows) = fixture(&provider, false, true).await;
        undo(&mut host, false).await;
        draw(&mut host, 100, 24);
        let receipt = host.state.turn_redo.unwrap();
        match change {
            "agent" => host.active_agent = Some("changed".into()),
            "policy" => f.write_global_config("[permissions]\nedit='deny'\n"),
            "reopen" => {
                let row = host
                    .runtime
                    .repository
                    .get_session(host.session_id)
                    .unwrap()
                    .unwrap();
                host.state.begin_session(&row, &stored(&host));
            }
            "send" => {
                submit_draft(&mut host, "new work").await;
                assert!(host.turn_redo.is_none() && host.state.turn_redo.is_none());
                assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
            }
            _ => unreachable!(),
        }
        let before = stored(&host);
        direct(&mut host, "/redo turn").await;
        let view = draw(&mut host, 94, 21);
        assert!(!view.contains("Redo turn or /redo turn"), "{change} {view}");
        assert!(
            !view.contains(PATH) && !view.contains("Ctrl+Y Redo"),
            "{change} {view}"
        );
        assert!(
            host.turn_redo.is_none() && host.state.turn_redo.is_none(),
            "{change}"
        );
        host.execute_effect(Effect::ReviewTurnRedo(receipt)).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(stored(&host), before);
        assert!(!before
            .iter()
            .any(|r| r.id == rows[2].id || r.id == rows[3].id));
        assert_eq!(f.read_workspace_file(PATH), "original");
        assert!(!f.workspace.join("new.txt").exists());
    }
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test]
async fn undoing_a_forwarded_or_attached_request_never_restores_it_as_plain_typing() {
    let provider = MockAnthropic::start().await;
    let handoff = format!("[Forwarded from chat {}. Respond here. Do not send a reply back unless asked.]\n\nedit two files",Uuid::new_v4());
    let mut file = String::from("edit two files");
    opencode_core::agent::append_local_context(
        &mut file,
        "example.rs",
        "private attachment",
        false,
    );
    let mut folder = String::from("edit two files");
    opencode_core::agent::append_local_context(&mut folder, "src", "example.rs", true);
    for text in [handoff, file, folder] {
        let (_f, mut host, mut rows) = fixture(&provider, true, false).await;
        rows[2].parts = vec![MessagePart::text(&text)];
        host.runtime.repository.save_message(&rows[2]).unwrap();
        let row = host
            .runtime
            .repository
            .get_session(host.session_id)
            .unwrap()
            .unwrap();
        host.state.begin_session(&row, &rows);
        host.state.open_navigation(true, "edit two files");
        host.bind_timeline();
        assert!(draw(&mut host, 98, 21).contains("Tab Preview"));
        plain(&mut host, KeyCode::Tab).await;
        let page = draw(&mut host, 98, 21);
        assert!(page.contains("U Undo"), "{page}");
        plain(&mut host, KeyCode::Char('u')).await;
        let response = reply(&mut host).await;
        host.handle_background(response).await;
        let page = draw(&mut host, 98, 21);
        assert!(
            page.contains("stays out of drafts") && !page.contains("D Reuse"),
            "{page}"
        );
        plain(&mut host, KeyCode::Char('d')).await;
        assert_eq!(
            host.state.visible_timeline_review().unwrap().reuse,
            Some(false)
        );
        control(&mut host, 'u').await;
        assert!(host.state.composer.is_empty());
        assert_eq!(stored(&host), rows[..2]);
        assert!(host.turn_redo.is_some());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn turn_undo_explains_an_oversize_review_without_revealing_a_path_or_committing() {
    use crate::tui::state::TranscriptEntry;
    let provider = MockAnthropic::start().await;
    for mini in [true, false] {
        let (f, mut host, rows) = fixture(&provider, mini, true).await;
        let path = f.workspace.join(PATH);
        let size = 64 * 1024 * 1024 + 1;
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(size)
            .unwrap();
        preview(&mut host, mini).await;
        assert!(host.state.visible_timeline_review().is_none());
        assert!(
            matches!(host.state.transcript.last(),Some(TranscriptEntry::Notice{text,..})
            if text=="This selection is too large for Undo. Choose fewer turns and try again."),
            "{:?}",
            host.state.transcript.last()
        );
        assert_eq!(std::fs::metadata(&path).unwrap().len(), size);
        assert_eq!(stored(&host), rows);
        assert!(host.turn_redo.is_none());
        assert!(host.state.composer.is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

/// Exercise the same event order as a real compact → failure → new turn.
/// A replay or a second model call must not stand in for the saved inverse.
async fn history_after_retained_turn(prefix: &str, mini: bool) {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.mini_replay = mini.then_some(3);
    host.rename_session(host.session_id, "Undo history".into());
    let queued = prefix == "queue";
    if queued {
        direct(&mut host, "start").await;
        queue_text(&mut host, "next request").await;
        next_turn(&mut host).await;
        assert!(host.state.busy);
    } else {
        fixture.write_workspace_file("brief.pdf", "%PDF-1.7\nbody\n%%EOF");
        submit_draft(&mut host, "/attach brief.pdf").await;
        if prefix == "mixed" {
            std::fs::write(fixture.workspace.join("pic.png"), b"\x89PNG\r\n\x1a\n").unwrap();
            submit_draft(&mut host, "/attach pic.png").await;
        }
        assert!(host.state.has_files());
        submit_draft(
            &mut host,
            if prefix == "mixed" {
                "describe these"
            } else {
                ""
            },
        )
        .await;
    }
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    let before = stored(&host);
    let request = &before[before.len() - 2];
    assert_eq!(request.role, Role::User);
    assert!(!host.state.prompt_rows.values().any(|id| *id == request.id));
    assert!(!host.state.prompt_times.contains_key(&request.id));
    assert!(!host.state.has_files());
    direct(&mut host, PROMPT).await;
    next_turn(&mut host).await;
    let complete = stored(&host);
    assert!(complete.starts_with(&before));
    assert_eq!(complete.len(), before.len() + 2);
    undo(&mut host, false).await;
    assert_eq!(stored(&host), before);
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    assert!(!host.state.prompt_rows.values().any(|id| *id == request.id));
    assert!(!host.state.prompt_times.contains_key(&request.id));
    let visible = draw(&mut host, 112, 40);
    assert!(
        visible.contains(if queued { "next request" } else { "brief.pdf" }),
        "{visible}"
    );
    assert!(!visible.contains("JVBER") && !visible.contains("iVBOR"));
    direct(&mut host, "/redo turn").await;
    assert!(draw(&mut host, 112, 40).contains("Ctrl+Y Redo"));
    control(&mut host, 'y').await;
    assert_eq!(stored(&host), complete);
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    assert!(!host.state.prompt_rows.values().any(|id| *id == request.id));
    assert!(!host.state.prompt_times.contains_key(&request.id));
    assert_eq!(provider.turn_requests().len(), if queued { 3 } else { 2 });
    provider.shutdown();
}

#[tokio::test]
async fn queued_turn_keeps_the_next_direct_prompt_undoable_without_a_new_live_anchor() {
    for mini in [false, true] {
        history_after_retained_turn("queue", mini).await;
    }
}

#[tokio::test]
async fn attached_turn_keeps_the_next_direct_prompt_undoable_without_restaging_files() {
    for prefix in ["mixed", "pdf"] {
        for mini in [false, true] {
            history_after_retained_turn(prefix, mini).await;
        }
    }
}

#[tokio::test]
async fn retained_turn_rejects_changed_visible_rows_lost_ownership_and_missing_history() {
    let provider = MockAnthropic::start().await;
    for change in [
        "queue_text",
        "queue_lag",
        "queue_epoch",
        "queue_owner",
        "caption",
        "typed_marker",
        "partial",
        "prefix",
        "failed",
        "cancelled",
        "answer_id",
        "unknown_row",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let session = host.session_id;
        host.rename_session(session, "Retained history".into());
        let queued = change.starts_with("queue_");
        if queued {
            direct(&mut host, "start").await;
            queue_text(&mut host, "pending instruction").await;
            next_turn(&mut host).await;
        } else {
            if change == "unknown_row" {
                host.state.transcript.push(TranscriptEntry::User {
                    text: "unknown".into(),
                });
            }
            fixture.write_workspace_file("brief.pdf", "%PDF-1.7\nPRIVATE\n%%EOF");
            submit_draft(&mut host, "/attach brief.pdf").await;
            submit_draft(&mut host, "describe").await;
        }
        let submitted = host.state.transcript.len() - 1;
        assert!(host.state.busy && host.live_prompt.is_some(), "{change}");
        let mut response = tokio::time::timeout(Duration::from_secs(15), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        let Background::Turn { result, .. } = &mut response else {
            panic!("missing turn");
        };
        match change {
            "queue_text" | "caption" => {
                host.state.transcript[submitted] = TranscriptEntry::User {
                    text: "different".into(),
                }
            }
            "queue_lag" => host.missed_events(1),
            "queue_epoch" => host.state.transcript_epoch += 1,
            "queue_owner" => host.state.worker_parent = Some(Uuid::new_v4()),
            "typed_marker" => host.state.media_history = Default::default(),
            "partial" => {
                assert!(host.state.partial_prompts.remove(&(submitted - 1)));
            }
            "prefix" => {
                host.state
                    .rewind_window
                    .include(&[Message::text(session, Role::User, "new", 10)])
            }
            "failed" => *result = Err(AgentError::Storage("synthetic error".into())),
            "cancelled" => result.as_mut().unwrap().reason = TurnStopReason::Cancelled,
            "answer_id" => result.as_mut().unwrap().final_message_id = Some(Uuid::new_v4()),
            "unknown_row" => {}
            _ => unreachable!(),
        }
        let before = host.state.rewind_window.clone();
        let anchors = host.state.prompt_rows.clone();
        let times = host.state.prompt_times.clone();
        host.handle_background(response).await;
        assert_eq!(host.state.rewind_window, before, "{change}");
        assert_eq!(host.state.prompt_rows, anchors, "{change}");
        assert_eq!(host.state.prompt_times, times, "{change}");
        assert!(
            host.live_prompt.is_none() && host.turn_redo.is_none(),
            "{change}"
        );
    }
    provider.shutdown();
}

#[tokio::test]
async fn manual_compaction_and_a_failed_step_survive_reviewed_undo_and_redo_of_the_next_turn() {
    const OBJECTIVE: &str = "## Objective\n- Fix the **parser**.";
    let provider=MockAnthropic::start_scripted(vec![
        text_sse("Reading the parser."),
        text_sse(OBJECTIVE),
        sse("error",json!({"type":"error","error":{"type":"invalid_request_error","message":"Request too large"}})),
        text_sse("Rewrote the lexer."),
    ]).await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.rename_session(host.session_id, "Fix the parser".into());
    direct(&mut host, "Why does the parser fail?").await;
    next_turn(&mut host).await;
    assert!(draw(&mut host, 112, 40).contains("Reading the parser."));

    direct(&mut host, "/compact").await;
    let compacted = tokio::time::timeout(Duration::from_secs(20), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(&compacted,Background::Compact {result: Ok(Some(result)), ..} if result.summary.contains(OBJECTIVE))
    );
    host.handle_background(compacted).await;
    let assert_summary = |host: &Host| {
        let summaries: Vec<_> = host
            .state
            .transcript
            .iter()
            .filter_map(|entry| match entry {
                TranscriptEntry::Compaction { summary } => Some(summary),
                _ => None,
            })
            .collect();
        assert_eq!(summaries.len(), 1);
        assert!(summaries[0].contains(OBJECTIVE));
        let rows = stored(host);
        let mut expected = opencode_storage::history::RewindWindow::default();
        expected.include(&rows);
        assert_eq!(
            host.state.rewind_window,
            expected,
            "complete replay expected for {} rows",
            rows.len()
        );
        assert_eq!(rows.iter().flat_map(|message|&message.parts).filter(|part|matches!(part,MessagePart::Compaction{summary,..} if summary.contains(OBJECTIVE))).count(),1);
    };
    assert_summary(&host);
    direct(&mut host, "Try again").await;
    let failed = tokio::time::timeout(Duration::from_secs(20), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        &failed,
        Background::Turn { result: Err(_), .. }
            | Background::Turn {
                result: Ok(TurnOutcome {
                    reason: TurnStopReason::Error,
                    ..
                }),
                ..
            }
    ));
    host.handle_background(failed).await;
    assert_summary(&host);
    let frame = draw(&mut host, 112, 40);
    assert!(
        frame.contains("Try again") && frame.contains("Session failed"),
        "{frame}"
    );
    let before = stored(&host);
    assert!(before
        .iter()
        .any(|row| row.role == Role::User && row.parts.contains(&MessagePart::text("Try again"))));
    direct(&mut host, PROMPT).await;
    next_turn(&mut host).await;
    let complete = stored(&host);
    assert!(complete.starts_with(&before));
    assert_eq!(complete.len(), before.len() + 2);
    assert!(complete
        .last()
        .unwrap()
        .parts
        .contains(&MessagePart::text("Rewrote the lexer.")));
    assert_summary(&host);

    undo(&mut host, false).await;
    assert_eq!(stored(&host), before);
    assert_summary(&host);
    let banner = draw(&mut host, 112, 40);
    for label in [
        "Try again",
        "2 messages reverted",
        "0 file paths",
        "/redo turn",
    ] {
        assert!(banner.contains(label), "{label} missing from {banner}");
    }
    assert!(!banner.contains("Rewrote the lexer.") && !banner.contains(CELLS));
    direct(&mut host, "/redo turn").await;
    control(&mut host, 'y').await;
    assert_eq!(stored(&host), before);
    let review = draw(&mut host, 112, 40);
    assert!(review.contains("Ctrl+Y Redo"), "{review}");
    control(&mut host, 'y').await;
    assert_eq!(stored(&host), complete);
    assert_summary(&host);
    let restored = draw(&mut host, 112, 40);
    assert!(
        restored.contains("Rewrote the lexer.") && !restored.contains("/redo turn"),
        "{restored}"
    );
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 4);
    for body in &requests[2..] {
        assert!(body.contains("Fix the **parser**."));
    }
    provider.shutdown();
}

#[tokio::test]
async fn failed_step_can_only_extend_the_exact_observed_prefix_and_is_never_an_editable_anchor() {
    for situation in [
        "direct",
        "edited",
        "partial",
        "lagged",
        "later",
        "skipped",
        "old",
        "late_assistant",
    ] {
        let provider = MockAnthropic::start_scripted(vec![sse(
            "error",
            json!({"type":"error","error":{"type":"invalid_request_error","message":"declined"}}),
        )])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.rename_session(host.session_id, "Already named".into());
        if situation == "skipped" {
            host.state.transcript.push(TranscriptEntry::User {
                text: "another input".into(),
            });
        }
        let index = host.state.transcript.len();
        let previous = host.state.rewind_window.clone();
        direct(&mut host, "try this prompt").await;
        let result = tokio::time::timeout(Duration::from_secs(20), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            &result,
            Background::Turn {
                result: Err(AgentError::Provider(_)),
                ..
            }
        ));
        let rows = stored(&host);
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        match situation {
            "edited" => {
                host.state.transcript[index] = TranscriptEntry::User {
                    text: "changed".into(),
                }
            }
            "partial" => {
                host.state.partial_prompts.insert(index);
            }
            "lagged" => host.missed_events(1),
            "later" => {
                host.runtime
                    .repository
                    .append_message(&Message::text(
                        host.session_id,
                        Role::Assistant,
                        "other chat state",
                        row.created_at + 1,
                    ))
                    .unwrap();
            }
            "old" => host.state.transcript_epoch += 1,
            "late_assistant" => host.state.transcript.push(TranscriptEntry::Assistant {
                message_id: Uuid::new_v4(),
                text: "not a saved answer".into(),
            }),
            _ => {}
        }
        host.handle_background(result).await;
        assert!(!host.state.prompt_rows.contains_key(&index), "{situation}");
        assert!(
            !host.state.prompt_times.contains_key(&row.id),
            "{situation}"
        );
        if situation == "direct" {
            let mut expected = previous;
            expected.include(&rows);
            assert_eq!(host.state.rewind_window, expected);
            direct(&mut host, PROMPT).await;
            next_turn(&mut host).await;
            undo(&mut host, false).await;
            assert_eq!(stored(&host), rows);
        } else {
            assert_eq!(host.state.rewind_window, previous, "{situation}");
        }
        provider.shutdown();
    }
}

#[tokio::test]
async fn explicit_summary_alone_extends_the_review_once_and_never_over_a_gap() {
    let provider = MockAnthropic::start().await;
    for case in ["seen", "background", "hidden", "replaced", "lagged"] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.rename_session(host.session_id, "Already named".into());
        direct(&mut host, "first prompt").await;
        next_turn(&mut host).await;
        let previous = host.state.rewind_window.clone();
        assert_eq!(previous.message_count(), 2);
        if case == "hidden" {
            host.state.transcript.push(TranscriptEntry::User {
                text: "unverified".into(),
            });
        }
        provider.queue(text_sse("Saved objective"));
        direct(&mut host, "/compact").await;
        let result = tokio::time::timeout(Duration::from_secs(20), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            &result,
            Background::Compact {
                result: Ok(Some(_)),
                ..
            }
        ));
        if case != "background" {
            host.drain_events();
        }
        if case == "lagged" {
            host.missed_events(1);
        }
        if case == "replaced" {
            let entry = host
                .state
                .transcript
                .iter_mut()
                .find(|e| matches!(e, TranscriptEntry::Compaction { .. }))
                .unwrap();
            *entry = TranscriptEntry::Compaction {
                summary: "another objective".into(),
            };
        }
        host.handle_background(result).await;
        assert_eq!(
            host.state
                .transcript
                .iter()
                .filter(|e| matches!(e, TranscriptEntry::Compaction { .. }))
                .count(),
            1
        );
        if matches!(case, "seen" | "background") {
            let original = stored(&host);
            assert_eq!(host.state.rewind_window.message_count(), 3, "{case}");
            direct(&mut host, PROMPT).await;
            next_turn(&mut host).await;
            undo(&mut host, false).await;
            assert_eq!(stored(&host), original);
        } else {
            assert_eq!(host.state.rewind_window, previous, "{case}");
        }
    }
    provider.shutdown();
}
