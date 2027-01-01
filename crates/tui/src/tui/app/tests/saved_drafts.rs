use super::*;
use crate::tui::state::stash::saved::Mode;
use crossterm::event::KeyEventKind;

fn store_path(host: &Host) -> PathBuf {
    let hash = opencode_storage::snapshots::workspace_hash(&host.runtime.workspace_root);
    host.runtime
        .loaded
        .paths
        .data_dir
        .join(format!("tui-drafts-{hash}.json"))
}

fn draw(host: &mut Host) -> String {
    fork_picker::draw(host, 112, 27)
}

async fn memory(host: &mut Host, prompt: &str) {
    host.state.composer.set_text(prompt);
    host_key_plain(host, KeyCode::F(9)).await;
    assert!(host.state.composer.is_empty());
    host_key_plain(host, KeyCode::F(10)).await;
    assert!(matches!(host.state.overlay, Overlay::Stash { .. }));
}

async fn save(host: &mut Host, prompt: &str) {
    memory(host, prompt).await;
    host_key_plain(host, KeyCode::Char('s')).await;
    let screen = draw(host);
    assert!(
        screen.contains("Y Save copy") && screen.contains("plain text"),
        "{screen}"
    );
    host_key_plain(host, KeyCode::Char('y')).await;
    let screen = draw(host);
    assert!(
        screen.contains("Saved drafts") && screen.contains(prompt),
        "{screen}"
    );
    host_key_plain(host, KeyCode::Esc).await;
}

async fn browse(host: &mut Host) -> String {
    host_key_plain(host, KeyCode::F(10)).await;
    let screen = draw(host);
    assert!(screen.contains("Tab Saved drafts"), "{screen}");
    host_key_plain(host, KeyCode::Tab).await;
    let screen = draw(host);
    assert!(screen.contains("Saved drafts"), "{screen}");
    screen
}

async fn terminal_key(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

async fn type_filter(host: &mut Host, text: &str) {
    for c in text.chars() {
        terminal_key(host, KeyCode::Char(c)).await;
    }
}

#[tokio::test]
async fn clear_prompt_rejects_protected_drafts_and_recovers_prior_text_and_files_in_order() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.keymap = serde_json::from_str(r#"{"input_clear":"f6"}"#).unwrap();
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "DRAFT_VALUE",
            "project-marker",
            EnvSecretScope::Project,
        )
        .unwrap();
    host.state.composer.set_text("previous unsent draft");
    host_key_plain(&mut host, KeyCode::F(9)).await;
    for draft in [
        "Authorization code",
        "tui-test-key",
        "project-marker",
        "cHJvamVjdC1tYXJrZXI=",
        "draft\n  !echo",
        "text\n  /move",
        "line\u{202e}two",
    ] {
        host.state.composer.set_text(draft);
        terminal_key(&mut host, KeyCode::F(6)).await;
        assert_eq!(host.state.composer.text(), draft);
        assert_eq!(host.state.stash_len(), 1);
    }
    host.state.composer.set_text("protected excerpt");
    host.state.composer.note_file(0, "protected", true);
    terminal_key(&mut host, KeyCode::F(6)).await;
    assert_eq!(host.state.stash_len(), 1);
    assert_eq!(host.state.composer.text(), "protected excerpt");
    host.state.composer.clear();
    f.write_workspace_file("report.pdf", "%PDF-1.7\n");
    submit_draft(&mut host, "/attach report.pdf").await;
    let batch = host.state.pending_files.batch_id();
    std::fs::remove_file(f.workspace.join("report.pdf")).unwrap();
    type_into(&mut host.state, "look at this");
    terminal_key(&mut host, KeyCode::F(6)).await;
    assert_eq!(host.state.stash_len(), 2);
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    draw(&mut host);
    host_key(&mut host, KeyCode::F(9), KeyModifiers::SHIFT).await;
    assert_eq!(host.state.composer.text(), "look at this");
    assert_eq!(host.state.pending_files.batch_id(), batch);
    assert_eq!(host.state.stash_len(), 1);
    assert!(host.state.pending_files.remove(0));
    host.state.composer.clear();
    host_key(&mut host, KeyCode::F(9), KeyModifiers::SHIFT).await;
    assert_eq!(host.state.composer.text(), "previous unsent draft");
    assert!(host.state.composer.history().is_empty());
    assert!(!store_path(&host).exists());
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn custom_stash_keys_keep_live_attachment_bytes_and_respect_the_focused_editor() {
    let provider = MockAnthropic::start().await;
    for mini in [None, Some(10)] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini;
        host.state.keymap =
            serde_json::from_str(r#"{"prompt.stash":"f4","prompt.stash.pop":"f6"}"#).unwrap();
        f.write_workspace_file("prior.pdf", "%PDF-1.7\noriginal\n");
        submit_draft(&mut host, "/attach prior.pdf").await;
        std::fs::remove_file(f.workspace.join("prior.pdf")).unwrap();
        let batch = host.state.pending_files.batch_id();
        let text = "keep café";
        type_into(&mut host.state, text);
        host.state.composer.select_drag(2..6, true);
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::F(4),
                KeyModifiers::NONE,
                kind,
            )))
            .await;
        }
        assert_eq!(host.state.stash_len(), 0);
        assert_eq!(host.state.composer.selection(), Some(2..6));
        host_key_plain(&mut host, KeyCode::F(4)).await;
        assert!(host.state.composer.is_empty() && !host.state.has_files());
        assert_eq!(host.state.stash_len(), 1);
        type_into(&mut host.state, "new");
        host_key_plain(&mut host, KeyCode::F(6)).await;
        assert_eq!(host.state.composer.text(), "new");
        assert_eq!(host.state.stash_len(), 1);
        host.state.composer.clear();
        submit_draft(&mut host, "/secret").await;
        assert!(matches!(host.state.overlay, Overlay::Credentials(_)));
        host.state.handle_paste("TEST_NAME");
        host_key_plain(&mut host, KeyCode::F(6)).await;
        host_key_plain(&mut host, KeyCode::F(4)).await;
        assert!(matches!(host.state.overlay, Overlay::Credentials(_)));
        assert_eq!(host.state.stash_len(), 1);
        host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
        draw(&mut host);
        host_key_plain(&mut host, KeyCode::F(6)).await;
        assert_eq!(host.state.stash_len(), 0);
        assert_eq!(host.state.composer.text(), text);
        assert_eq!(host.state.composer.selection(), Some(2..6));
        assert_eq!(host.state.pending_files.batch_id(), batch);
        assert!(host.state.composer.history().is_empty());
        assert!(!store_path(&host).exists());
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
async fn restore_needs_a_painted_frame_after_unfiltered_memory_and_saved_rows() {
    let provider = MockAnthropic::start().await;
    for mini in [None, Some(8)] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini;
        let draft = "Restore café";
        save(&mut host, draft).await;
        let bytes = std::fs::read(store_path(&host)).unwrap();
        for saved in [false, true] {
            if saved {
                assert!(browse(&mut host).await.contains(draft));
            } else {
                terminal_key(&mut host, KeyCode::F(10)).await;
                assert!(draw(&mut host).contains(draft));
            }
            terminal_key(&mut host, KeyCode::Enter).await;
            assert!(host.state.overlay.is_none());
            assert_eq!(host.state.composer.text(), draft);
            assert!(host.state.picker_barrier && host.awaiting_confirmation_frame());
            fork_picker::draw(&mut host, 21, 6);
            assert!(host.state.picker_barrier);
            host.handle_terminal_event(Event::Resize(72, 20)).await;
            terminal_key(&mut host, KeyCode::Enter).await;
            assert!(host.state.composer.history().is_empty());
            assert!(host.active_job.is_none() && !host.state.busy);
            assert_eq!(host.state.composer.text(), draft);
            let painted = fork_picker::draw(&mut host, 72, 20);
            assert!(painted.contains(draft), "{painted}");
            assert!(!host.state.picker_barrier);
            assert_eq!(std::fs::read(store_path(&host)).unwrap(), bytes);
            host.state.composer.clear();
        }
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
        host.runtime.shutdown().await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stash_filter_projects_only_the_visible_preview_and_rechecks_the_selected_memory_row() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    for mini in [true, false] {
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(5);
        for i in (0..=24).rev() {
            let name = if i % 2 == 1 { "Résumé" } else { "Meeting" };
            host.state
                .composer
                .set_text(&format!("{name} {i:02}\nHIDDEN_BODY"));
            host.state.stash_draft();
        }
        terminal_key(&mut host, KeyCode::F(10)).await;
        assert!(draw(&mut host).contains("Meeting 00"));
        type_filter(&mut host, "/rés").await;
        terminal_key(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.is_empty());
        let view = draw(&mut host);
        assert!(
            view.contains("Résumé 01") && !view.contains("Meeting 00"),
            "{view}"
        );
        assert!(!view.contains("HIDDEN_BODY"));
        terminal_key(&mut host, KeyCode::PageDown).await;
        assert!(matches!(
            host.state.overlay,
            Overlay::Stash {
                selected: 21,
                deleting: false
            }
        ));
        terminal_key(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.is_empty());
        assert!(draw(&mut host).contains("Résumé 21"));
        terminal_key(&mut host, KeyCode::End).await;
        assert!(draw(&mut host).contains("Résumé 23"));
        host.handle_terminal_event(Event::Paste("y\r".into())).await;
        terminal_key(&mut host, KeyCode::Delete).await;
        assert!(matches!(
            host.state.overlay,
            Overlay::Stash {
                selected: 23,
                deleting: false
            }
        ));
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        type_filter(&mut host, "hidden_body").await;
        assert!(draw(&mut host).contains("No matching drafts"));
        assert!(!format!("{:?}", host.state).contains("hidden_body"));
        for code in [KeyCode::Delete, KeyCode::Enter, KeyCode::End, KeyCode::Down] {
            terminal_key(&mut host, code).await;
        }
        assert_eq!(host.state.stash_len(), 25);
        assert!(host.state.composer.is_empty());
        terminal_key(&mut host, KeyCode::Esc).await;
        assert!(draw(&mut host).contains("Tab Saved drafts"));
        host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
        type_filter(&mut host, "résumé 21").await;
        assert!(draw(&mut host).contains("Résumé 21"));
        host.handle_terminal_event(Event::FocusLost).await;
        host.handle_terminal_event(Event::FocusGained).await;
        terminal_key(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.is_empty());
        draw(&mut host);
        host.state
            .check_draft_screen(ratatui::layout::Size::new(21, 6));
        fork_picker::draw(&mut host, 21, 6);
        terminal_key(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.is_empty());
        draw(&mut host);
        terminal_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "Résumé 21\nHIDDEN_BODY");
        assert_eq!(host.state.stash_len(), 24);
        assert!(host.state.composer.history().is_empty());
        assert!(!store_path(&host).exists());
        host.runtime.shutdown().await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn saved_stash_filter_tracks_real_ordinals_and_disarms_stale_tickets_and_deletes() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    for text in [
        "Source alpha",
        "Second note",
        "Source omega",
        "Latest draft",
    ] {
        save(&mut host, text).await;
    }
    let path = store_path(&host);
    let before = std::fs::read(&path).unwrap();
    browse(&mut host).await;
    let stale = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    type_filter(&mut host, "source").await;
    host.execute_effect(stale).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(host.state.composer.is_empty());
    let screen = draw(&mut host);
    assert!(
        screen.contains("Source alpha") && screen.contains("Source omega"),
        "{screen}"
    );
    assert!(!screen.contains("Second note") && !screen.contains("Latest draft"));
    terminal_key(&mut host, KeyCode::Down).await;
    terminal_key(&mut host, KeyCode::Delete).await;
    assert!(matches!(&host.state.overlay, Overlay::SavedDrafts(panel)
        if panel.mode == Mode::List && panel.selected == 3));
    draw(&mut host);
    terminal_key(&mut host, KeyCode::Delete).await;
    terminal_key(&mut host, KeyCode::Char('y')).await;
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let review = draw(&mut host);
    assert!(review.contains("Delete saved draft?") && review.contains("Source alpha"));
    terminal_key(&mut host, KeyCode::Char('y')).await;
    let screen = draw(&mut host);
    assert!(screen.contains("Source omega") && !screen.contains("Source alpha"));
    assert!(!screen.contains("Latest draft"));
    type_filter(&mut host, "ZZZ").await;
    assert!(draw(&mut host).contains("No matching drafts"));
    terminal_key(&mut host, KeyCode::Enter).await;
    terminal_key(&mut host, KeyCode::Delete).await;
    assert!(host.state.composer.is_empty());
    terminal_key(&mut host, KeyCode::Esc).await;
    assert!(draw(&mut host).contains("Latest draft"));
    type_filter(&mut host, "/second").await;
    assert!(draw(&mut host).contains("Second note"));
    terminal_key(&mut host, KeyCode::F(5)).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(host.state.composer.is_empty());
    assert!(!draw(&mut host).contains("Latest draft"));
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "Second note");
    assert!(host.state.composer.history().is_empty());
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[test]
fn stash_filter_clips_rows_at_whole_graphemes_and_searches_only_the_original_text() {
    use crate::tui::state::stash::filter::preview;
    assert_eq!(preview("ab👩‍💻xy", 5), "ab👩‍💻…");
    assert_eq!(preview("ab🇻🇳xy", 4), "ab…");
    assert_eq!(preview("abe\u{301}xy", 4), "abe\u{301}…");
    assert_eq!(preview("👩‍💻", 2), "👩‍💻");
    assert_eq!(preview("a", 0), "");
    let almost = format!("a{}", "\u{301}".repeat(118));
    assert_eq!(
        preview(&format!("{almost}🇻🇳secret"), 88),
        format!("{almost}…")
    );
    assert_eq!(preview("\n  \n  one\u{200b}two\nsecret", 36), "onetwo");
}

#[tokio::test]
async fn stash_filter_uses_complete_keystrokes_in_both_draft_lists_and_both_layouts() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(4);
        save(&mut host, "chosen alpha").await;
        save(&mut host, "other beta").await;
        let before = std::fs::read(store_path(&host)).unwrap();
        for saved in [false, true] {
            if saved {
                browse(&mut host).await;
            } else {
                terminal_key(&mut host, KeyCode::F(10)).await;
            }
            type_filter(&mut host, "/alpha👩‍💻e\u{301}🇻🇳").await;
            assert!(draw(&mut host).contains("No matching drafts"));
            for expected in ["alpha👩‍💻e\u{301}", "alpha👩‍💻", "alpha"] {
                terminal_key(&mut host, KeyCode::Backspace).await;
                let filter = match &host.state.overlay {
                    Overlay::Stash { .. } => host.state.memory_filter(),
                    Overlay::SavedDrafts(menu) => &menu.filter,
                    _ => panic!("draft list closed"),
                };
                assert_eq!(filter.label(), format!("/ {expected}"));
                terminal_key(&mut host, KeyCode::Enter).await;
                assert!(host.state.composer.is_empty());
            }
            let view = fork_picker::draw(&mut host, 44, 12);
            assert!(
                view.contains("Find · 1 of 2")
                    && view.contains("chosen alpha")
                    && !view.contains("other beta"),
                "{view}"
            );
            for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
                let mut key = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
                key.kind = kind;
                host.handle_terminal_event(Event::Key(key)).await;
                assert!(draw(&mut host).contains("/ alpha"));
            }
            host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
            assert!(draw(&mut host).contains("Find · 2 of 2"));
            type_filter(&mut host, &format!("e{}", "\u{301}".repeat(64))).await;
            assert!(draw(&mut host).contains("Search too long"));
            terminal_key(&mut host, KeyCode::Backspace).await;
            let filter = match &host.state.overlay {
                Overlay::Stash { .. } => host.state.memory_filter(),
                Overlay::SavedDrafts(menu) => &menu.filter,
                _ => panic!("draft list closed"),
            };
            assert_eq!(filter.label(), format!("/ e{}", "\u{301}".repeat(63)));
            terminal_key(&mut host, KeyCode::Backspace).await;
            assert!(draw(&mut host).contains("Find · 2 of 2"));
            terminal_key(&mut host, KeyCode::Esc).await;
            terminal_key(&mut host, KeyCode::Esc).await;
            assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
            assert_eq!(std::fs::read(store_path(&host)).unwrap(), before);
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stash_filter_does_not_match_an_ellipsis_added_only_by_layout() {
    let f = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&f).await;
    save(&mut host, &"x".repeat(55)).await;
    save(&mut host, "real…text").await;
    for saved in [false, true] {
        if saved {
            browse(&mut host).await;
        } else {
            terminal_key(&mut host, KeyCode::F(10)).await;
        }
        type_filter(&mut host, "/…").await;
        let page = fork_picker::draw(&mut host, 44, 13);
        assert!(
            page.contains("Find · 1 of 2") && page.contains("real…text") && !page.contains("xxxxx"),
            "{page}"
        );
        terminal_key(&mut host, KeyCode::Esc).await;
        terminal_key(&mut host, KeyCode::Esc).await;
    }
}

#[tokio::test]
async fn stash_filter_never_matches_a_clipped_suffix_or_acts_on_an_overlong_prefix() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let text = format!("{}VisibleTail", "a".repeat(55));
    save(&mut host, &text).await;
    let db = std::fs::read(store_path(&host)).unwrap();
    for saved in [false, true] {
        if saved {
            browse(&mut host).await;
        } else {
            terminal_key(&mut host, KeyCode::F(10)).await;
        }
        type_filter(&mut host, "/visibletail").await;
        assert!(draw(&mut host).contains("VisibleTail"));
        let narrow = fork_picker::draw(&mut host, 48, 14);
        assert!(
            narrow.contains("No matching drafts") && !narrow.contains("VisibleTail"),
            "{narrow}"
        );
        terminal_key(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.is_empty());
        assert!(draw(&mut host).contains("VisibleTail"));
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        type_filter(&mut host, &"a".repeat(33)).await;
        assert!(draw(&mut host).contains("Search too long"));
        terminal_key(&mut host, KeyCode::Enter).await;
        terminal_key(&mut host, KeyCode::Delete).await;
        assert!(host.state.composer.is_empty());
        terminal_key(&mut host, KeyCode::Backspace).await;
        assert!(draw(&mut host).contains("VisibleTail"));
        host.handle_terminal_event(Event::FocusLost).await;
        assert!(!draw(&mut host).contains("VisibleTail"));
        host.handle_terminal_event(Event::FocusGained).await;
        terminal_key(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.is_empty());
        terminal_key(&mut host, KeyCode::Esc).await;
        terminal_key(&mut host, KeyCode::Esc).await;
        assert!(host.state.overlay.is_none());
    }
    host.state.restore_stash(0);
    host.state.composer.clear();
    terminal_key(&mut host, KeyCode::F(10)).await;
    type_filter(&mut host, "/empty").await;
    assert!(draw(&mut host).contains("No matching drafts"));
    terminal_key(&mut host, KeyCode::Esc).await;
    terminal_key(&mut host, KeyCode::Tab).await;
    assert!(draw(&mut host).contains("Saved drafts"));
    type_filter(&mut host, "/tail").await;
    draw(&mut host);
    let ticket = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
    host.state.transcript_epoch += 1;
    host.execute_effect(ticket).await;
    assert!(host.state.composer.is_empty());
    assert_eq!(std::fs::read(store_path(&host)).unwrap(), db);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn unicode_paste_folds_stay_private_in_memory_and_save_the_exact_reviewed_text() {
    let text = format!("QN_EDGE12{}", "🌊".repeat(71));
    assert_eq!(text.encode_utf16().count(), 151);
    assert_eq!(text.chars().count(), 80);
    for mini in [false, true] {
        let f = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(12);
        host.handle_terminal_event(Event::Paste(text.clone())).await;
        let screen = draw(&mut host);
        assert!(screen.contains("[Pasted 80 chars]") && !screen.contains("QN_EDGE"));
        assert!(!host.state.can_edit_externally(false));
        terminal_key(&mut host, KeyCode::F(9)).await;
        terminal_key(&mut host, KeyCode::F(10)).await;
        let screen = draw(&mut host);
        assert!(screen.contains("[Pasted 80 chars]") && !screen.contains("QN_EDGE"));
        type_filter(&mut host, "/qn_edge").await;
        assert!(draw(&mut host).contains("No matching drafts"));
        terminal_key(&mut host, KeyCode::Esc).await;
        draw(&mut host);
        terminal_key(&mut host, KeyCode::Char('s')).await;
        let review = draw(&mut host);
        assert!(
            review.contains("QN_EDGE12")
                && review.contains("80 characters")
                && review.contains("Y Save copy"),
            "{review}"
        );
        assert!(!store_path(&host).exists());
        terminal_key(&mut host, KeyCode::Char('y')).await;
        let saved = draw(&mut host);
        assert!(
            saved.contains("Saved drafts") && saved.contains("QN_EDGE12"),
            "{saved}"
        );
        terminal_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), text);
        assert_eq!(host.state.composer.cursor(), 80);
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert!(host.active_job.is_none() && host.state.composer.history().is_empty());
    }
}

#[tokio::test]
async fn memory_stash_hides_folded_pastes_from_lists_search_and_delete_until_expanded() {
    let f = TuiFixture::new("http://127.0.0.1:1");
    let block = "QI_HIDDEN_START\nQI_MIDDLE\nlast";
    let long = format!("QI_SINGLE{}", " λ".repeat(74));
    let exact = format!("α fox {block} trail {long}");
    for mini in [false, true] {
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(20);
        host.state.composer.set_text("α fox ");
        host.state.composer.insert_paste(block);
        host.state.composer.insert_str(" trail ");
        host.state.composer.insert_paste(&long);
        let prior = host.state.composer.projection_revision();
        terminal_key(&mut host, KeyCode::F(9)).await;
        terminal_key(&mut host, KeyCode::F(10)).await;
        let list = draw(&mut host);
        let label = "α fox [Pasted 3 lines] trail [Pasted 157 chars]";
        assert!(list.contains(label) && !list.contains("QI_"), "{list}");
        assert!(list.contains("S Review saving a copy"));
        assert_eq!(host.state.memory_candidate(0).unwrap().text, exact);
        terminal_key(&mut host, KeyCode::Delete).await;
        let removal = draw(&mut host);
        assert!(
            removal.contains("again to remove")
                && removal.contains(label)
                && !removal.contains("QI_"),
            "{removal}"
        );
        terminal_key(&mut host, KeyCode::Esc).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.stash_len(), 1);
        terminal_key(&mut host, KeyCode::F(10)).await;
        assert!(draw(&mut host).contains(label));
        type_filter(&mut host, "/qi_hidden").await;
        let hidden = draw(&mut host);
        assert!(
            hidden.contains("No matching drafts") && !hidden.contains("QI_"),
            "{hidden}"
        );
        assert!(host.state.memory_filter().rows().is_empty());
        // A display preference change at the same width invalidates old matches.
        host.state.view.paste_summary = false;
        assert!(draw(&mut host).contains("QI_HIDDEN_START"));
        assert_eq!(host.state.memory_filter().rows(), &[0]);
        host.state.view.paste_summary = true;
        assert!(draw(&mut host).contains("No matching drafts"));
        assert!(host.state.memory_filter().rows().is_empty());
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        type_filter(&mut host, "trail").await;
        let filtered = draw(&mut host);
        assert!(
            filtered.contains(label)
                && filtered.contains("Ctrl+S Save")
                && !filtered.contains("QI_"),
            "{filtered}"
        );
        let narrow = fork_picker::draw(&mut host, 54, 16);
        assert!(
            narrow.contains("[Pasted 3 lines]") && !narrow.contains("QI_"),
            "{narrow}"
        );
        draw(&mut host);
        host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
        let clipped = fork_picker::draw(&mut host, 54, 13);
        assert!(!clipped.contains("Y Save copy"), "{clipped}");
        terminal_key(&mut host, KeyCode::Char('y')).await;
        assert!(!store_path(&host).exists());
        assert_eq!(host.state.stash_len(), 1);
        let review = draw(&mut host);
        assert!(
            review.contains("Y Save copy")
                && review.contains("QI_HIDDEN_START")
                && review.contains("200 characters · 3 lines")
                && review.contains("plain text copy")
                && review.contains("QI_MIDDLE")
                && review.contains("QI_SINGLE"),
            "{review}"
        );
        terminal_key(&mut host, KeyCode::Esc).await;
        let back = draw(&mut host);
        assert!(back.contains(label) && !back.contains("QI_"));
        terminal_key(&mut host, KeyCode::Enter).await;
        assert!(host.state.picker_barrier);
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert_eq!(host.state.composer.text(), exact);
        assert_eq!(
            host.state
                .projected_draft()
                .chars
                .iter()
                .collect::<String>(),
            label
        );
        assert!(!host.state.composer.projection_revision().ptr_eq(&prior));
        draw(&mut host);
        host.state.toggle_pastes();
        terminal_key(&mut host, KeyCode::F(9)).await;
        terminal_key(&mut host, KeyCode::F(10)).await;
        type_filter(&mut host, "/qi_hidden").await;
        let expanded = draw(&mut host);
        assert!(expanded.contains("QI_HIDDEN_START") && !expanded.contains("QI_MIDDLE"));
        assert_eq!(host.state.memory_filter().rows(), &[0]);
        terminal_key(&mut host, KeyCode::Enter).await;
        assert_eq!(
            host.state
                .projected_draft()
                .chars
                .iter()
                .collect::<String>(),
            exact
        );
        assert!(!store_path(&host).exists());
    }
}

#[tokio::test]
async fn launched_draft_edits_and_undo_stay_memory_only_through_stash_and_folded_paste() {
    let original = "launched λ";
    for mini in [false, true] {
        for case in ["partial", "undo", "redo", "same", "same-paste", "folded"] {
            let f = TuiFixture::new("http://127.0.0.1:1");
            let mut host = test_host(&f).await;
            host.state.mini_replay = mini.then_some(12);
            host.state.composer.set_external_prompt(original);
            let draft = &mut host.state.composer;
            match case {
                "same" | "same-paste" => {
                    draft.select_drag(0..original.chars().count(), false);
                    if case == "same" {
                        draft.insert_str(original);
                    } else {
                        draft.insert_paste(original);
                    }
                    assert_eq!(draft.text(), original);
                }
                "folded" => {
                    draft.insert_paste("HIDDEN_1\nHIDDEN_2\nHIDDEN_3");
                    draft.undo_edit(false);
                    draft.undo_edit(true);
                }
                _ => {
                    draft.insert_char('x');
                    if case != "partial" {
                        draft.undo_edit(false);
                        assert_eq!(draft.text(), original);
                        if case == "redo" {
                            draft.undo_edit(true);
                        }
                    }
                }
            }
            let expected = draft.text();
            assert!(
                !draft.can_clear_prompt() && !draft.plain_queue_input(),
                "{case}"
            );
            terminal_key(&mut host, KeyCode::F(9)).await;
            assert!(host.state.memory_candidate(0).is_none(), "{case}");
            terminal_key(&mut host, KeyCode::F(10)).await;
            let screen = draw(&mut host);
            assert!(
                screen.contains("Memory only") && !screen.contains("Review saving"),
                "{case} {screen}"
            );
            if case == "folded" {
                assert!(screen.contains("[Pasted 3 lines]") && !screen.contains("HIDDEN_"));
            }
            terminal_key(&mut host, KeyCode::Esc).await;
            draw(&mut host);
            host_key(&mut host, KeyCode::F(9), KeyModifiers::SHIFT).await;
            assert_eq!(host.state.composer.text(), expected);
            assert!(!host.state.composer.can_clear_prompt());
            assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
            assert!(host.active_job.is_none() && !store_path(&host).exists());
        }
    }
}

#[tokio::test]
async fn memory_stash_restores_external_and_delivery_restrictions_only_after_fresh_paint() {
    let f = TuiFixture::new("http://127.0.0.1:1");
    let text = "guarded local value λ";
    for mini in [false, true] {
        for source in ["external", "unknown", "undelivered", "rewind"] {
            let mut host = test_host(&f).await;
            host.state.mini_replay = mini.then_some(20);
            if source == "external" {
                host.state.composer.set_external_prompt(text);
            } else {
                let draft = &mut host.state.composer;
                draft.set_text(text);
                let original = draft.take_accepted_steer(draft.text());
                draft.restore_steer(original, source == "unknown");
                draft.restored_steer.as_mut().unwrap().rewind = source == "rewind";
            }
            let policy = |host: &Host| {
                let draft = &host.state.composer;
                (
                    draft.can_clear_prompt(),
                    draft.can_insert_mention(),
                    host.state.can_edit_externally(true),
                    host.state.can_edit_externally(false),
                    draft.attachment_draft(host.session_id, host.state.pending_files.batch_id()),
                )
            };
            let before = policy(&host);
            assert!(!before.0 && !before.1 && !before.2);
            draw(&mut host);
            if source != "external" {
                assert!(host.state.restored_review().unwrap().painted);
            }
            terminal_key(&mut host, KeyCode::F(9)).await;
            assert_eq!(host.state.stash_len(), 1);
            assert!(host.state.composer.is_empty());
            assert!(host.state.memory_candidate(0).is_none());
            assert!(!host.state.pointer_restorable(0));
            terminal_key(&mut host, KeyCode::F(10)).await;
            let rows = draw(&mut host);
            assert!(
                rows.contains("Memory only · Tab Saved drafts")
                    && rows.contains("Memory only ·  Tab ")
                    && !rows.contains("Review saving")
                    && !rows.contains("review save"),
                "{rows}"
            );
            terminal_key(&mut host, KeyCode::Char('s')).await;
            assert!(host.state.overlay.is_none());
            assert_eq!(host.state.stash_len(), 1);
            assert!(!store_path(&host).exists());
            terminal_key(&mut host, KeyCode::F(10)).await;
            draw(&mut host);
            type_filter(&mut host, "/guarded").await;
            let filtered = fork_picker::draw(&mut host, 54, 16);
            assert!(
                filtered.contains("Memory only") && !filtered.contains("Ctrl+S Save"),
                "{filtered}"
            );
            draw(&mut host);
            host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
            assert!(host.state.overlay.is_none());
            assert_eq!(host.state.stash_len(), 1);
            assert!(!store_path(&host).exists());
            host_key(&mut host, KeyCode::F(9), KeyModifiers::SHIFT).await;
            assert_eq!(host.state.composer.text(), text);
            assert_eq!(policy(&host), before);
            assert!(!host.state.composer.plain_queue_input());
            assert!(host.state.picker_barrier);
            assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
            if source == "external" {
                assert!(host.state.restored_review().is_none());
            } else {
                let review = host.state.restored_review().unwrap();
                assert!(!review.painted);
                assert_eq!(review.uncertain, source == "unknown");
                assert_eq!(review.rewind, source == "rewind");
                fork_picker::draw(&mut host, 14, 10);
                assert!(!host.state.restored_review().unwrap().painted);
                assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
                let hint = match source {
                    "unknown" => "Delivery unknown",
                    "rewind" => "Restored prompt",
                    _ => "Restored steer",
                };
                let restored = draw(&mut host);
                assert!(restored.contains(hint), "{restored}");
                assert!(host.state.restored_review().unwrap().painted);
                let held = KeyEvent::new_with_kind(
                    KeyCode::Enter,
                    KeyModifiers::NONE,
                    KeyEventKind::Repeat,
                );
                assert!(host.state.handle_key(held, Instant::now()).is_empty());
            }
            assert_eq!(host.state.composer.text(), text);
            assert!(host.active_job.is_none());
            assert!(!store_path(&host).exists());
        }
    }
}

#[tokio::test]
async fn memory_stash_keeps_editable_text_when_local_saved_storage_is_unavailable() {
    for mini in [false, true] {
        let f = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(20);
        let path = store_path(&host);
        std::fs::create_dir_all(&path).unwrap();
        let prompt = "before λ after";
        host.state.composer.set_text(prompt);
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        terminal_key(&mut host, KeyCode::F(9)).await;
        terminal_key(&mut host, KeyCode::F(10)).await;
        assert!(draw(&mut host).contains("S Review saving a copy"));
        terminal_key(&mut host, KeyCode::Char('s')).await;
        assert!(host.state.overlay.is_none());
        assert!(host.state.composer.is_empty());
        assert_eq!(host.state.stash_len(), 1);
        host_key(&mut host, KeyCode::F(9), KeyModifiers::SHIFT).await;
        assert_eq!(host.state.composer.text(), prompt);
        assert_eq!(host.state.composer.cursor(), cursor);
        draw(&mut host);
        terminal_key(&mut host, KeyCode::Char('!')).await;
        assert_eq!(host.state.composer.text(), "before λ afte!r");
        assert!(host.active_job.is_none());
        assert!(path.is_dir() && std::fs::read_dir(path).unwrap().next().is_none());
    }
}

#[tokio::test]
async fn memory_stash_filter_keeps_search_separate_from_metadata_and_delete_review() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    for draft in ["Older row", "Selected row\nOther line", "Newer row"] {
        host.state.composer.set_text(draft);
        host.state.stash_draft();
    }
    terminal_key(&mut host, KeyCode::F(10)).await;
    type_filter(&mut host, "/2 lines").await;
    assert!(draw(&mut host).contains("No matching drafts"));
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    type_filter(&mut host, "selected").await;
    assert!(draw(&mut host).contains("Selected row"));
    terminal_key(&mut host, KeyCode::Delete).await;
    let review = draw(&mut host);
    assert!(review.contains("again to remove") && review.contains("Selected row"));
    assert!(!review.contains("Older row") && !review.contains("Newer row"));
    terminal_key(&mut host, KeyCode::Esc).await;
    assert!(draw(&mut host).contains("Memory · Find · 1 of 3"));
    terminal_key(&mut host, KeyCode::Delete).await;
    terminal_key(&mut host, KeyCode::Delete).await;
    assert_eq!(host.state.stash_len(), 3);
    draw(&mut host);
    terminal_key(&mut host, KeyCode::Delete).await;
    assert_eq!(host.state.stash_len(), 2);
    assert!(draw(&mut host).contains("No matching drafts"));
    terminal_key(&mut host, KeyCode::Esc).await;
    let rows = draw(&mut host);
    assert!(rows.contains("Older row") && rows.contains("Newer row"));
    assert!(!rows.contains("Selected row"));
    assert!(!store_path(&host).exists());
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn stash_filter_review_cannot_follow_a_different_memory_id_or_permission_prompt() {
    use opencode_core::{PermissionAction, PermissionRequest};
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    memory(&mut host, "Expected draft").await;
    type_filter(&mut host, "/expected").await;
    draw(&mut host);
    let ticket = host.state.open_saved_drafts(true).pop().unwrap();
    let review = std::mem::replace(&mut host.state.overlay, Overlay::None);
    host.state.composer.set_text("Replacement draft");
    host.state.stash_draft();
    host.state.overlay = review;
    host.execute_effect(ticket).await;
    assert!(host.state.overlay.is_none());
    assert!(!store_path(&host).exists());
    terminal_key(&mut host, KeyCode::F(10)).await;
    type_filter(&mut host, "/expected").await;
    draw(&mut host);
    terminal_key(&mut host, KeyCode::Delete).await;
    assert!(draw(&mut host).contains("again to remove"));
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "pending".into(),
        description: None,
    });
    assert!(host.state.overlay.is_none() && !host.state.memory_filter().active());
    assert_eq!(host.state.stash_len(), 2);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn stash_pages_revoke_the_old_delete_and_wait_for_the_same_visible_draft() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    for mini in [true, false] {
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(5);
        for i in (0..=12).rev() {
            host.state
                .composer
                .set_text(&format!("Plan {i:02}\nPRIVATE_LATER_LINE\n"));
            host.state.stash_draft();
        }
        terminal_key(&mut host, KeyCode::F(10)).await;
        draw(&mut host);
        terminal_key(&mut host, KeyCode::Delete).await;
        draw(&mut host);
        assert!(host.state.delete_frame_current());
        host.state
            .check_draft_screen(ratatui::layout::Size::new(24, 8));
        terminal_key(&mut host, KeyCode::Delete).await;
        assert_eq!(host.state.stash_len(), 13);
        draw(&mut host);
        assert!(host.state.delete_frame_current());
        for (key, target) in [
            (KeyCode::PageDown, 10),
            (KeyCode::PageDown, 0),
            (KeyCode::PageUp, 12),
            (KeyCode::PageUp, 2),
            (KeyCode::Home, 0),
            (KeyCode::End, 12),
        ] {
            terminal_key(&mut host, key).await;
            assert!(
                matches!(host.state.overlay, Overlay::Stash { selected, deleting: false } if selected == target)
            );
            assert!(host.awaiting_confirmation_frame());
            assert!(!host.state.delete_frame_current());
            for buffered in [KeyCode::Enter, KeyCode::Delete, KeyCode::Char('s')] {
                terminal_key(&mut host, buffered).await;
                assert!(host.state.composer.is_empty());
                assert!(
                    matches!(host.state.overlay, Overlay::Stash { selected, deleting: false } if selected == target)
                );
            }
            let screen = draw(&mut host);
            assert!(
                screen.contains("3 lines") && screen.contains(&format!("Plan {target:02}")),
                "{screen}"
            );
            assert!(!screen.contains("PRIVATE_LATER_LINE"));
            assert!(!host.awaiting_confirmation_frame());
        }
        host_key(&mut host, KeyCode::Home, KeyModifiers::SHIFT).await;
        host_key(&mut host, KeyCode::PageUp, KeyModifiers::ALT).await;
        assert!(matches!(
            host.state.overlay,
            Overlay::Stash {
                selected: 12,
                deleting: false
            }
        ));
        host.handle_terminal_event(Event::Resize(15, 4)).await;
        fork_picker::draw(&mut host, 15, 4);
        terminal_key(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.is_empty());
        host.handle_terminal_event(Event::FocusLost).await;
        draw(&mut host);
        terminal_key(&mut host, KeyCode::Home).await;
        terminal_key(&mut host, KeyCode::Enter).await;
        host.handle_terminal_event(Event::FocusGained).await;
        terminal_key(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.is_empty());
        draw(&mut host);
        host.state.transcript_epoch += 1;
        terminal_key(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.is_empty());
        assert_eq!(host.state.stash_len(), 13);
        draw(&mut host);
        terminal_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "Plan 12\nPRIVATE_LATER_LINE\n");
        assert_eq!(host.state.stash_len(), 12);
        assert!(host.state.composer.history().is_empty());
        assert!(!store_path(&host).exists());
        host.runtime.shutdown().await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

fn numbered_draft() -> String {
    (0..43)
        .map(|id| format!("QJ_LINE_{id:02} λ"))
        .collect::<Vec<_>>()
        .join("\n")
}

async fn read_save_review(host: &mut Host, width: u16, height: u16) -> String {
    let mut all = String::new();
    for _ in 0..48 {
        let screen = fork_picker::draw(host, width, height);
        assert!(screen.contains("Save memory draft"), "{screen}");
        assert!(
            screen.contains("local app data") && screen.contains("PgUp/PgDn"),
            "{screen}"
        );
        all.push_str(&screen);
        if screen.contains("Y Save copy") {
            assert!(
                matches!(&host.state.overlay, Overlay::SavedDrafts(p) if p.armed(host.state.transcript_epoch))
            );
            return all;
        }
        assert!(
            screen.contains("PgDn to review more") && !screen.contains("save local copy"),
            "{screen}"
        );
        assert!(press_key(&mut host.state, KeyCode::Char('y')).is_empty());
        terminal_key(host, KeyCode::PageDown).await;
        assert!(host.awaiting_confirmation_frame());
        // A run of buffered pages cannot jump over unread content or
        // confirm as soon as the last page becomes available.
        terminal_key(host, KeyCode::PageDown).await;
        assert!(press_key(&mut host.state, KeyCode::Char('y')).is_empty());
    }
    panic!("could not reach the end of the save review");
}

async fn save_numbered(host: &mut Host) {
    memory(host, &numbered_draft()).await;
    terminal_key(host, KeyCode::Char('s')).await;
    read_save_review(host, 112, 27).await;
    terminal_key(host, KeyCode::Char('y')).await;
    assert!(draw(host).contains("Right Read"));
    terminal_key(host, KeyCode::Esc).await;
    draw(host);
}

#[tokio::test]
async fn saved_read_pages_leave_search_selection_and_occupied_prompt_untouched() {
    for mini in [false, true] {
        let f = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(12);
        save_numbered(&mut host).await;
        save(&mut host, "QJ_LINE_00 λ").await;
        save(&mut host, "Other note").await;
        let bytes = std::fs::read(store_path(&host)).unwrap();
        f.write_workspace_file("hold.pdf", "%PDF-1.7\noriginal\n");
        draw(&mut host);
        submit_draft(&mut host, "/attach hold.pdf").await;
        assert!(host.state.has_files());
        std::fs::remove_file(f.workspace.join("hold.pdf")).unwrap();
        let batch = host.state.pending_files.batch_id();
        let editor = "unsent café";
        type_into(&mut host.state, editor);
        host.state.composer.select_drag(1..5, true);
        let cursor = host.state.composer.cursor();
        browse(&mut host).await;
        type_filter(&mut host, "/QJ_LINE").await;
        let screen = fork_picker::draw(&mut host, 72, 18);
        assert!(
            screen.contains("Find · 2 of 3") && screen.contains("Right Read"),
            "{screen}"
        );
        terminal_key(&mut host, KeyCode::Down).await;
        assert!(press_key(&mut host.state, KeyCode::Right).is_empty());
        let screen = fork_picker::draw(&mut host, 72, 18);
        assert!(!screen.contains("QJ_LINE_01"));
        for (kind, modifiers) in [
            (KeyEventKind::Repeat, KeyModifiers::NONE),
            (KeyEventKind::Release, KeyModifiers::NONE),
            (KeyEventKind::Press, KeyModifiers::SHIFT),
        ] {
            let key = KeyEvent::new_with_kind(KeyCode::Right, modifiers, kind);
            assert!(host.state.handle_key(key, Instant::now()).is_empty());
        }
        terminal_key(&mut host, KeyCode::Right).await;
        let mut pages = String::new();
        for _ in 0..48 {
            let frame = fork_picker::draw(&mut host, 72, 18);
            assert!(
                frame.contains("Saved draft 3 · Read only") && frame.contains("Esc Back"),
                "{frame}"
            );
            assert!(
                !frame.contains("Y Copy")
                    && !frame.contains("Y Delete")
                    && !frame.contains("Y Save")
            );
            pages.push_str(&frame);
            if frame.contains("QJ_LINE_42") {
                break;
            }
            terminal_key(&mut host, KeyCode::PageDown).await;
            assert!(host.awaiting_confirmation_frame());
            assert!(press_key(&mut host.state, KeyCode::PageDown).is_empty());
        }
        for line in numbered_draft().lines() {
            assert!(pages.contains(line), "missing {line}");
        }
        for code in [
            KeyCode::Enter,
            KeyCode::Delete,
            KeyCode::Char('y'),
            KeyCode::Tab,
            KeyCode::F(5),
            KeyCode::Char('s'),
            KeyCode::Right,
        ] {
            terminal_key(&mut host, code).await;
        }
        host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
        assert!(fork_picker::draw(&mut host, 72, 18).contains("QJ_LINE_42"));
        terminal_key(&mut host, KeyCode::PageUp).await;
        let previous = fork_picker::draw(&mut host, 72, 18);
        assert!(previous.contains("Read only") && !previous.contains("QJ_LINE_42"));
        // A terminal paste interrupts a draft review like focus loss. It
        // revokes the visible frame and cannot edit either field.
        host.handle_terminal_event(Event::Paste("replace with this".into()))
            .await;
        let interrupted = fork_picker::draw(&mut host, 72, 18);
        assert!(
            interrupted.contains("Reopen to read")
                && !interrupted.contains("QJ_LINE_")
                && !interrupted.contains("replace with this")
        );
        assert!(press_key(&mut host.state, KeyCode::PageDown).is_empty());
        terminal_key(&mut host, KeyCode::Esc).await;
        for key in [
            KeyCode::Enter,
            KeyCode::Delete,
            KeyCode::Char('z'),
            KeyCode::Esc,
        ] {
            terminal_key(&mut host, key).await;
        }
        let list = fork_picker::draw(&mut host, 72, 18);
        assert!(
            list.contains("Find · 2 of 3")
                && list.contains("/ QJ_LINE")
                && !list.contains("QJ_LINE_01"),
            "{list}"
        );
        assert!(matches!(&host.state.overlay, Overlay::SavedDrafts(p)
            if p.mode==Mode::List && p.selected==2 && p.filter.rows()==[1,2]));
        assert_eq!(std::fs::read(store_path(&host)).unwrap(), bytes);
        assert_eq!(host.state.stash_len(), 3);
        assert_eq!(host.state.composer.text(), editor);
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.composer.selection(), Some(1..5));
        assert_eq!(host.state.pending_files.batch_id(), batch);
        assert!(host.state.has_files() && host.active_job.is_none());
    }
}

#[tokio::test]
async fn saved_read_invalidates_disclosure_after_focus_resize_epoch_or_substitution() {
    for mini in [false, true] {
        let f = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(12);
        save_numbered(&mut host).await;
        browse(&mut host).await;
        for cause in ["focus", "resize", "epoch", "row"] {
            terminal_key(&mut host, KeyCode::Right).await;
            assert!(draw(&mut host).contains("QJ_LINE_01"));
            let ticket = press_key(&mut host.state, KeyCode::PageDown).pop().unwrap();
            match cause {
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                    assert!(!draw(&mut host).contains("QJ_LINE_"));
                    host.handle_terminal_event(Event::FocusGained).await;
                }
                "resize" => assert!(!fork_picker::draw(&mut host, 96, 22).contains("QJ_LINE_")),
                "epoch" => host.state.transcript_epoch += 1,
                "row" => {
                    let Overlay::SavedDrafts(p) = &mut host.state.overlay else {
                        panic!()
                    };
                    std::sync::Arc::make_mut(&mut p.rows)[0].text = "private replacement".into();
                }
                _ => unreachable!(),
            }
            let screen = draw(&mut host);
            assert!(
                !screen.contains("QJ_LINE_") && !screen.contains("private replacement"),
                "{cause} {screen}"
            );
            host.execute_effect(ticket).await;
            assert!(host.state.composer.is_empty() && !draw(&mut host).contains("QJ_LINE_"));
            terminal_key(&mut host, KeyCode::Esc).await;
            assert!(draw(&mut host).contains("Saved drafts"));
        }
    }
}

#[tokio::test]
async fn saved_read_rechecks_store_and_protected_values_before_reveal_and_each_new_page() {
    for mini in [false, true] {
        for reading in [false, true] {
            let f = TuiFixture::new("http://127.0.0.1:1");
            let mut host = test_host(&f).await;
            host.state.mini_replay = mini.then_some(12);
            save_numbered(&mut host).await;
            host.state.composer.set_text("busy writing");
            browse(&mut host).await;
            let key = if reading {
                terminal_key(&mut host, KeyCode::Right).await;
                assert!(draw(&mut host).contains("QJ_LINE_01"));
                KeyCode::PageDown
            } else {
                KeyCode::Right
            };
            let ticket = press_key(&mut host.state, key).pop().unwrap();
            if reading != mini {
                let mut other = test_host(&f).await;
                browse(&mut other).await;
                terminal_key(&mut other, KeyCode::Delete).await;
                assert!(draw(&mut other).contains("Delete saved draft?"));
                terminal_key(&mut other, KeyCode::Char('y')).await;
                assert!(draw(&mut other).contains("No saved drafts"));
                other.runtime.shutdown().await;
            } else {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "DRAFT_VALUE",
                        "QJ_LINE_24",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            let bytes = std::fs::read(store_path(&host)).unwrap();
            host.execute_effect(ticket).await;
            assert!(host.state.overlay.is_none() && host.state.picker_barrier);
            assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
            assert!(!draw(&mut host).contains("QJ_LINE_"));
            assert_eq!(host.state.composer.text(), "busy writing");
            assert_eq!(std::fs::read(store_path(&host)).unwrap(), bytes);
            assert!(host.active_job.is_none());
        }
    }
}

#[tokio::test]
async fn saved_read_shows_approved_labels_but_still_needs_separate_enter_and_copy_review() {
    for mini in [false, true] {
        let f = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(12);
        save_picked(&mut host).await;
        browse(&mut host).await;
        terminal_key(&mut host, KeyCode::Right).await;
        let screen = draw(&mut host);
        assert!(
            screen.contains("Read only")
                && screen.contains("Worker @general · character 4")
                && screen.contains("File 文 /@pair-alpha · character 18")
                && screen.contains(PICKED_CELLS),
            "{screen}"
        );
        terminal_key(&mut host, KeyCode::Char('y')).await;
        host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
        terminal_key(&mut host, KeyCode::Enter).await;
        assert!(draw(&mut host).contains("Enter Review"));
        terminal_key(&mut host, KeyCode::Enter).await;
        assert!(draw(&mut host).contains("Y Copy to prompt"));
        assert!(host.state.composer.is_empty());
        terminal_key(&mut host, KeyCode::Esc).await;
        draw(&mut host);
        let ticket = press_key(&mut host.state, KeyCode::Right).pop().unwrap();
        host.runner.set_mode(AgentMode::Plan);
        host.state.mode = AgentMode::Plan;
        assert!(!host.runner.can_mention_worker("general"));
        host.execute_effect(ticket).await;
        assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
        assert!(!draw(&mut host).contains("Worker @general"));
    }
}

#[tokio::test]
async fn saved_review_pages_require_every_line_then_a_separate_key_for_exact_storage() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(12);
        let path = store_path(&host);
        let prompt = numbered_draft();
        host.state.composer.insert_paste(&prompt);
        terminal_key(&mut host, KeyCode::F(9)).await;
        terminal_key(&mut host, KeyCode::F(10)).await;
        assert!(draw(&mut host).contains("[Pasted 43 lines]"));
        terminal_key(&mut host, KeyCode::Char('s')).await;
        assert!(press_key(&mut host.state, KeyCode::Char('y')).is_empty());
        let first = fork_picker::draw(&mut host, 72, 18);
        assert!(
            first.contains("Rows 1–")
                && first.contains("of 43")
                && first.contains("QJ_LINE_00")
                && !first.contains("QJ_LINE_42"),
            "{first}"
        );
        for (kind, modifiers) in [
            (KeyEventKind::Repeat, KeyModifiers::NONE),
            (KeyEventKind::Press, KeyModifiers::ALT),
        ] {
            let key = KeyEvent::new_with_kind(KeyCode::PageDown, modifiers, kind);
            assert!(host.state.handle_key(key, Instant::now()).is_empty());
            assert!(fork_picker::draw(&mut host, 72, 18).contains("Rows 1–"));
        }
        let pages = read_save_review(&mut host, 72, 18).await;
        for line in prompt.lines() {
            assert!(pages.contains(line), "missing {line}");
        }
        assert!(!path.exists());
        let last = fork_picker::draw(&mut host, 72, 18);
        assert!(
            last.contains("QJ_LINE_42")
                && last.contains("–43 of 43")
                && !last.contains("QJ_LINE_00"),
            "{last}"
        );
        terminal_key(&mut host, KeyCode::PageUp).await;
        assert!(press_key(&mut host.state, KeyCode::Char('y')).is_empty());
        let previous = fork_picker::draw(&mut host, 72, 18);
        assert!(!previous.contains("Y Save copy") && !previous.contains("QJ_LINE_42"));
        read_save_review(&mut host, 72, 18).await;
        let held = KeyEvent::new_with_kind(
            KeyCode::Char('Y'),
            KeyModifiers::SHIFT,
            KeyEventKind::Repeat,
        );
        assert!(host.state.handle_key(held, Instant::now()).is_empty());
        assert!(!path.exists());
        terminal_key(&mut host, KeyCode::Char('y')).await;
        let saved = draw(&mut host);
        assert!(
            saved.contains("Saved drafts")
                && saved.contains("QJ_LINE_00")
                && !saved.contains("QJ_LINE_42")
        );
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["entries"][0]["text"], prompt);
        terminal_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), prompt);
        assert!(host.state.picker_barrier);
        draw(&mut host);
        host.state.composer.clear();
        browse(&mut host).await;
        terminal_key(&mut host, KeyCode::Delete).await;
        assert!(draw(&mut host).contains("Delete saved draft?"));
        terminal_key(&mut host, KeyCode::Char('y')).await;
        assert!(draw(&mut host).contains("No saved drafts"));
        assert_eq!(host.state.stash_len(), 1);
        assert!(host.active_job.is_none());
    }
}

#[tokio::test]
async fn saved_review_pages_restart_on_resize_interruption_or_changed_owner_and_revoke_tickets() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(12);
        let text = numbered_draft();
        host.state.composer.set_text(&text);
        host.state.stash_draft();
        memory(&mut host, "different row").await;
        terminal_key(&mut host, KeyCode::Down).await;
        draw(&mut host);
        terminal_key(&mut host, KeyCode::Char('s')).await;
        for change in ["size", "focus", "owner", "small", "replace", "pending"] {
            read_save_review(&mut host, 112, 27).await;
            let last = draw(&mut host);
            assert!(last.contains("Save memory draft 2?") && last.contains("–43 of 43"));
            let ticket = press_key(&mut host.state, KeyCode::Char('y'))
                .pop()
                .unwrap();
            match change {
                "size" => {
                    host.state
                        .check_draft_screen(ratatui::layout::Size::new(108, 27));
                    let resized = fork_picker::draw(&mut host, 108, 27);
                    assert!(resized.contains("Rows 1–") && !resized.contains("Y Save copy"));
                }
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                    assert!(!draw(&mut host).contains("QJ_LINE_"));
                    host.handle_terminal_event(Event::FocusGained).await;
                }
                "owner" => host.state.transcript_epoch += 1,
                "small" => {
                    let small = fork_picker::draw(&mut host, 28, 10);
                    assert!(small.contains("Enlarge to review") && !small.contains("Y Save copy"));
                }
                "replace" => {
                    let Overlay::SavedDrafts(panel) = &mut host.state.overlay else {
                        panic!()
                    };
                    std::sync::Arc::make_mut(&mut panel.rows)[0].text =
                        text.replace("QJ_LINE_21", "QJ_EDIT_21");
                    assert!(!panel.armed(host.state.transcript_epoch));
                }
                "pending" => terminal_key(&mut host, KeyCode::PageUp).await,
                _ => unreachable!(),
            }
            let first = draw(&mut host);
            if change != "pending" {
                assert!(
                    first.contains("Rows 1–") && first.contains("QJ_LINE_00"),
                    "{change}: {first}"
                );
            }
            assert!(first.contains("Save memory draft 2?") && !first.contains("Y Save copy"));
            host.execute_effect(ticket).await;
            assert!(!store_path(&host).exists() && host.state.composer.is_empty());
            assert_eq!(host.state.memory_candidate(1).unwrap().text, text);
            if change == "replace" {
                let Overlay::SavedDrafts(panel) = &mut host.state.overlay else {
                    panic!()
                };
                std::sync::Arc::make_mut(&mut panel.rows)[0].text = text.clone();
            }
        }
        terminal_key(&mut host, KeyCode::Esc).await;
        assert!(matches!(
            host.state.overlay,
            Overlay::Stash { selected: 1, .. }
        ));
        assert_eq!(host.state.stash_len(), 2);
    }
}

#[tokio::test]
async fn saved_review_pages_preserve_explicit_references_and_wrapped_unicode_at_both_edges() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(12);
        let draft = &mut host.state.composer;
        draft.set_text("東京 ");
        draft.insert_worker_name(draft.cursor(), "general").unwrap();
        draft.insert_str("with ");
        let start = draft.cursor();
        draft.insert_str("文/@pair-alpha ");
        draft.note_file(start, "文/@pair-alpha", false);
        draft.insert_str("literal @general");
        draft.insert_str(&format!("\n{}\nQJ_END λ\n", "aλ ".repeat(480)));
        let original = draft.text();
        terminal_key(&mut host, KeyCode::F(9)).await;
        terminal_key(&mut host, KeyCode::F(10)).await;
        terminal_key(&mut host, KeyCode::Char('s')).await;
        let first = fork_picker::draw(&mut host, 86, 19);
        assert!(
            first.contains(PICKED_CELLS) && !first.contains("QJ_END") && first.contains("4 lines"),
            "{first}"
        );
        let pages = read_save_review(&mut host, 86, 19).await;
        let last = fork_picker::draw(&mut host, 86, 19);
        assert!(last.contains("QJ_END λ↵") && last.contains("Y Save copy"));
        for label in [
            "Worker @general · character 4",
            "File 文 /@pair-alpha · character 18",
            "No file contents",
        ] {
            assert!(
                first.contains(label) && last.contains(label),
                "{label}: {last}"
            );
        }
        assert!(pages.matches("aλ ").count() >= 450);
        terminal_key(&mut host, KeyCode::Esc).await;
        assert!(!store_path(&host).exists());
        draw(&mut host);
        terminal_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), original);
    }
}

#[tokio::test]
async fn saved_draft_pages_revoke_old_tickets_and_cannot_move_a_confirmation() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    for i in (1..=12).rev() {
        save(&mut host, &format!("Prompt {i:02}")).await;
    }
    memory(&mut host, "Prompt 00\nPRIVATE_LATER_LINE").await;
    terminal_key(&mut host, KeyCode::Char('s')).await;
    assert!(host.awaiting_confirmation_frame());
    let review = draw(&mut host);
    assert!(review.contains("Y Save copy"));
    terminal_key(&mut host, KeyCode::End).await;
    assert!(
        matches!(&host.state.overlay, Overlay::SavedDrafts(panel) if panel.mode == Mode::Save && panel.selected == 0)
    );
    terminal_key(&mut host, KeyCode::Char('y')).await;
    let initial = draw(&mut host);
    assert!(
        initial.contains("2 lines") && !initial.contains("PRIVATE_LATER_LINE"),
        "{initial}"
    );
    let path = store_path(&host);
    let bytes = std::fs::read(&path).unwrap();
    let stale = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
    for (key, target) in [
        (KeyCode::PageDown, 10),
        (KeyCode::PageDown, 0),
        (KeyCode::PageUp, 12),
        (KeyCode::PageUp, 2),
        (KeyCode::Home, 0),
        (KeyCode::End, 12),
    ] {
        terminal_key(&mut host, key).await;
        assert!(host.awaiting_confirmation_frame());
        assert!(matches!(&host.state.overlay, Overlay::SavedDrafts(panel)
            if panel.mode == Mode::List && panel.selected == target && !panel.visible && panel.pending.is_none()));
        terminal_key(&mut host, KeyCode::Enter).await;
        terminal_key(&mut host, KeyCode::Delete).await;
        assert!(draw(&mut host).contains(&format!("Prompt {target:02}")));
        host.execute_effect(stale.clone()).await;
        assert!(host.state.composer.is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
    terminal_key(&mut host, KeyCode::Delete).await;
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Char('y')).await;
    assert!(draw(&mut host).contains("Delete saved draft?"));
    host.state
        .check_draft_screen(ratatui::layout::Size::new(26, 8));
    terminal_key(&mut host, KeyCode::Char('y')).await;
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(draw(&mut host).contains("Delete saved draft?"));
    terminal_key(&mut host, KeyCode::Home).await;
    assert!(matches!(&host.state.overlay, Overlay::SavedDrafts(panel)
        if panel.mode == Mode::Delete && panel.selected == 12));
    terminal_key(&mut host, KeyCode::Esc).await;
    draw(&mut host);
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "Prompt 12");
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(host.state.stash_len(), 13);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn saved_drafts_cross_launch_restores_unicode_selection_as_a_copy_and_deletes_only_on_confirmation(
) {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut first = test_host(&f).await;
    let path = store_path(&first);
    let text = "Explain the delta Δ\nand the final 🦀";
    first.state.composer.set_text(text);
    host_key(&mut first, KeyCode::Left, KeyModifiers::SHIFT).await;
    let cursor = first.state.composer.cursor();
    let selection = first.state.composer.selection();
    assert!(selection.is_some());
    host_key_plain(&mut first, KeyCode::F(9)).await;
    host_key_plain(&mut first, KeyCode::F(10)).await;
    assert!(!path.exists());
    host_key_plain(&mut first, KeyCode::Char('s')).await;
    host_key_plain(&mut first, KeyCode::Char('y')).await;
    assert!(!path.exists());
    let screen = draw(&mut first);
    assert!(
        screen.contains("Y Save copy") && screen.contains("plain text"),
        "{screen}"
    );
    host_key_plain(&mut first, KeyCode::Char('y')).await;
    assert!(path.is_file(), "{}", rendered_screen(&first.state));
    assert_eq!(first.state.stash_len(), 1);
    let bytes = std::fs::read(&path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(path.metadata().unwrap().mode() & 0o077, 0);
    }
    first.runtime.shutdown().await;
    drop(first);
    let mut next = test_host(&f).await;
    assert_eq!(next.state.stash_len(), 0);
    let screen = browse(&mut next).await;
    assert!(screen.contains("Explain the delta"));
    assert!(!format!("{:?}", next.state).contains("Explain the delta"));
    host_key_plain(&mut next, KeyCode::Enter).await;
    assert_eq!(next.state.composer.text(), text);
    assert_eq!(next.state.composer.cursor(), cursor);
    assert_eq!(next.state.composer.selection(), selection);
    assert!(next.state.composer.history().is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    browse(&mut next).await;
    host_key_plain(&mut next, KeyCode::Delete).await;
    host_key_plain(&mut next, KeyCode::Char('y')).await;
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(draw(&mut next).contains("Delete saved draft?"));
    host_key_plain(&mut next, KeyCode::Char('y')).await;
    assert!(draw(&mut next).contains("No saved drafts"));
    assert_eq!(next.state.composer.text(), text);
    assert!(!std::fs::read_to_string(&path)
        .unwrap()
        .contains("Explain the delta"));
    assert!(provider.turn_requests().is_empty());
    next.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn saved_drafts_confirm_only_after_paint_and_cannot_overwrite_a_prompt() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    memory(&mut host, "Unsent memory").await;
    let path = store_path(&host);
    host_key_plain(&mut host, KeyCode::Char('s')).await;
    assert!(draw(&mut host).contains("Save memory draft"));
    for (w, h) in [(1, 1), (32, 12), (100, 5)] {
        let screen = fork_picker::draw(&mut host, w, h);
        assert!(!screen.contains("Y Save copy"));
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        assert!(!path.exists());
        draw(&mut host);
    }
    host.handle_terminal_event(Event::Resize(60, 4)).await;
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert!(!path.exists());
    draw(&mut host);
    let repeat =
        KeyEvent::new_with_kind(KeyCode::Char('y'), KeyModifiers::NONE, KeyEventKind::Repeat);
    assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
    host.state.handle_paste("y\n");
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Stash {
            selected: 0,
            deleting: false
        }
    ));
    assert!(!path.exists());
    host_key_plain(&mut host, KeyCode::Esc).await;
    save(&mut host, "Other memory").await;
    host.state.composer.set_text("keep current");
    browse(&mut host).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "keep current");
    assert_eq!(host.state.stash_len(), 2);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn saved_drafts_reread_under_lock_and_reject_replaced_selected_content() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut a = test_host(&f).await;
    let mut b = test_host(&f).await;
    let path = store_path(&a);
    save(&mut a, "Alpha row").await;
    memory(&mut a, "Bravo row").await;
    host_key_plain(&mut a, KeyCode::Char('s')).await;
    draw(&mut a);
    save(&mut b, "Charlie row").await;
    host_key_plain(&mut a, KeyCode::Char('y')).await;
    let screen = draw(&mut a);
    for name in ["Alpha row", "Bravo row", "Charlie row"] {
        assert!(screen.contains(name), "{screen}");
    }
    host_key_plain(&mut a, KeyCode::Delete).await;
    draw(&mut a);
    assert!(matches!(&a.state.overlay,Overlay::SavedDrafts(panel) if panel.mode==Mode::Delete));
    save(&mut b, "Delta row").await;
    host_key_plain(&mut a, KeyCode::Char('y')).await;
    let screen = draw(&mut a);
    assert!(screen.contains("Delta row") && !screen.contains("Bravo row"));
    host_key_plain(&mut a, KeyCode::Delete).await;
    draw(&mut a);
    let replaced = std::fs::read_to_string(&path)
        .unwrap()
        .replace("Delta row", "Other row");
    std::fs::write(&path, &replaced).unwrap();
    host_key_plain(&mut a, KeyCode::Char('y')).await;
    assert_eq!(std::fs::read_to_string(&path).unwrap(), replaced);
    assert!(a.state.composer.is_empty());
    assert!(provider.turn_requests().is_empty());
    a.runtime.shutdown().await;
    b.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn saved_drafts_refuse_unsafe_lines_credentials_attachments_and_marked_context_but_keep_memory(
) {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let path = store_path(&host);
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "DRAFT_VALUE",
            "project-marker",
            EnvSecretScope::Project,
        )
        .unwrap();
    for unsafe_text in [
        "tui-test-key",
        "project-marker",
        "cHJvamVjdC1tYXJrZXI=",
        "ordinary\n   /move private",
        "    !run something",
        "/demo:review arguments",
        "Authorization: Something",
        "password=unsafe",
        "line\u{202e}two",
        "control\u{1b}",
        "line\tmore",
        "some (untrusted reference data only)",
        "https://name:pass@example.test",
    ] {
        memory(&mut host, unsafe_text).await;
        host_key_plain(&mut host, KeyCode::Char('s')).await;
        assert!(
            host.state.overlay.is_none(),
            "unexpectedly accepted {unsafe_text:?}"
        );
        assert!(!path.exists());
        host_key(&mut host, KeyCode::F(9), KeyModifiers::SHIFT).await;
        assert_eq!(host.state.composer.text(), unsafe_text);
        assert!(host.state.picker_barrier);
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert_eq!(host.state.composer.text(), unsafe_text);
        draw(&mut host);
        assert!(!host.state.picker_barrier);
        host.state.composer.clear();
    }
    f.write_workspace_file("sample.pdf", "%PDF-1.7\npayload\n%%EOF");
    submit_draft(&mut host, "/attach sample.pdf").await;
    memory(&mut host, "Discuss attachment").await;
    host_key_plain(&mut host, KeyCode::Char('s')).await;
    assert!(host.state.overlay.is_none() && !path.exists());
    host_key(&mut host, KeyCode::F(9), KeyModifiers::SHIFT).await;
    assert!(host.state.has_files());
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert!(host.state.has_files() && host.state.picker_barrier);
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::F(9)).await;
    host.state.composer.set_text("Selected source excerpt  ");
    host.state.composer.note_file(0, "main.rs", true);
    host.state.composer.line_edge(false, false);
    host.state.composer.move_right();
    host.state.composer.insert_char('x');
    host_key_plain(&mut host, KeyCode::F(9)).await;
    assert!(host.state.memory_candidate(0).is_none());
    host_type(&mut host, "/demo:review draft").await;
    assert!(host.state.composer.mcp_pin().is_some());
    host.state.composer.line_edge(false, false);
    host.state.composer.insert_char('x');
    host.state.composer.set_mcp_pin(None);
    host.state.stash_draft();
    assert!(host.state.memory_candidate(0).is_none());
    assert_eq!(host.state.stash_len(), 3);
    assert!(!path.exists());
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn saved_drafts_are_scoped_to_the_workspace_and_recheck_credentials_at_confirmation() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let target = second_workspace(&f);
    let mut host = test_host(&f).await;
    let path = store_path(&host);
    save(&mut host, "Original project prompt").await;
    let data = std::fs::read(&path).unwrap();
    submit_draft(&mut host, "/open ../second project").await;
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.runtime.workspace_root, target);
    let other_path = store_path(&host);
    assert_ne!(path, other_path);
    let screen = browse(&mut host).await;
    assert!(screen.contains("No saved drafts") && !screen.contains("Original project"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    memory(&mut host, "New private marker").await;
    host_key_plain(&mut host, KeyCode::Char('s')).await;
    draw(&mut host);
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "SAVE_MARKER",
            "private marker",
            EnvSecretScope::Project,
        )
        .unwrap();
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert!(!other_path.exists());
    assert!(host.state.overlay.is_none());
    memory(&mut host, "Ordinary prose").await;
    host_key_plain(&mut host, KeyCode::Char('s')).await;
    assert!(draw(&mut host).contains("Y Save copy"));
    std::fs::write(host.secret_store.path(), "invalid header").unwrap();
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert!(!other_path.exists());
    assert_eq!(std::fs::read(&path).unwrap(), data);
    assert_eq!(host.state.stash_len(), 2);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn saved_drafts_ignore_revoked_tickets_and_changed_session_or_busy_owner() {
    use opencode_core::{PermissionAction, PermissionRequest};
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let path = store_path(&host);
    let source = host.session_id;
    for i in 0..5 {
        memory(&mut host, "ordinary memory").await;
        host_key_plain(&mut host, KeyCode::Char('s')).await;
        draw(&mut host);
        let request = press_key(&mut host.state, KeyCode::Char('y'))
            .pop()
            .unwrap();
        match i {
            0 => host.active_job = Some(77),
            1 => host.state.session_id = Some(Uuid::new_v4()),
            2 => host.state.worker_parent = Some(Uuid::new_v4()),
            3 => host_key_plain(&mut host, KeyCode::Esc).await,
            _ => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: source,
                action: PermissionAction::Read,
                target: "pending".into(),
                description: None,
            }),
        }
        host.execute_effect(request.clone()).await;
        host.state.worker_parent = None;
        host.state.session_id = Some(source);
        host.active_job = None;
        host.execute_effect(request).await;
        assert!(!path.exists());
        host.state.close_overlay();
    }
    assert!(host.state.pending_permission.is_some());
    assert_eq!(host.state.stash_len(), 5);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn saved_drafts_refuse_busy_locks_corrupt_or_aliased_storage_without_overwriting() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let path = store_path(&host);
    save(&mut host, "First copy").await;
    let bytes = std::fs::read(&path).unwrap();
    let lock = path.with_file_name(format!(
        ".{}.lock",
        path.file_name().unwrap().to_string_lossy()
    ));
    memory(&mut host, "Second copy").await;
    host_key_plain(&mut host, KeyCode::Char('s')).await;
    draw(&mut host);
    let held = crate::tui::preference_store::StoreLock::acquire(&lock).unwrap();
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    drop(held);
    let mut data: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    data["entries"][0]["cursor"] = json!(123456);
    let corrupt = serde_json::to_vec(&data).unwrap();
    for bad in [
        corrupt,
        b"invalid json".to_vec(),
        vec![b'a'; 1024 * 1024 + 1],
    ] {
        std::fs::write(&path, &bad).unwrap();
        host_key_plain(&mut host, KeyCode::F(10)).await;
        host_key_plain(&mut host, KeyCode::Char('s')).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(std::fs::read(&path).unwrap(), bad);
    }
    #[cfg(unix)]
    {
        std::fs::write(&path, &bytes).unwrap();
        let outside = f.workspace.join("alias");
        std::fs::hard_link(&path, &outside).unwrap();
        host_key_plain(&mut host, KeyCode::F(10)).await;
        host_key_plain(&mut host, KeyCode::Tab).await;
        assert!(host.state.overlay.is_none());
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        host_key_plain(&mut host, KeyCode::F(10)).await;
        host_key_plain(&mut host, KeyCode::Char('s')).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(std::fs::read(&outside).unwrap(), bytes);
    }
    assert_eq!(host.state.stash_len(), 2);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn saved_drafts_refresh_and_restore_only_the_visible_unchanged_entry() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut first = test_host(&f).await;
    let mut second = test_host(&f).await;
    assert!(browse(&mut first).await.contains("No saved drafts"));
    save(&mut second, "Later copy").await;
    host_key_plain(&mut first, KeyCode::F(5)).await;
    host_key_plain(&mut first, KeyCode::Enter).await;
    assert!(first.state.composer.is_empty());
    assert!(draw(&mut first).contains("Later copy"));
    browse(&mut second).await;
    host_key(&mut second, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    draw(&mut second);
    host_key(&mut second, KeyCode::Char('Y'), KeyModifiers::SHIFT).await;
    assert!(draw(&mut second).contains("No saved drafts"));
    host_key_plain(&mut first, KeyCode::Enter).await;
    assert!(first.state.composer.is_empty());
    assert!(first.state.overlay.is_none());
    assert!(provider.turn_requests().is_empty());
    first.runtime.shutdown().await;
    second.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn saved_drafts_never_write_in_the_project_or_after_directory_replacement() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let path = store_path(&host);
    let trusted = host.runtime.loaded.paths.data_dir.clone();
    let project_data = f.workspace.join("data");
    std::fs::create_dir(&project_data).unwrap();
    host.runtime.loaded.paths.data_dir = project_data.clone();
    assert!(stash_host::store::Store::new(&host.runtime).is_none());
    host.runtime.loaded.paths.data_dir = trusted;
    memory(&mut host, "Preserve the draft").await;
    host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
    assert!(matches!(host.state.overlay, Overlay::Stash { .. }));
    host_key(&mut host, KeyCode::Char('S'), KeyModifiers::SHIFT).await;
    draw(&mut host);
    let previous = f.workspace.with_extension("previous");
    std::fs::rename(&f.workspace, &previous).unwrap();
    std::fs::create_dir(&f.workspace).unwrap();
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert!(!path.exists());
    assert_eq!(host.state.stash_len(), 1);
    assert!(std::fs::read_dir(previous.join("data"))
        .unwrap()
        .next()
        .is_none());
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[test]
fn saved_drafts_abort_an_atomic_write_if_the_guard_changes_during_sync() {
    let root = TempDir::new().unwrap();
    let target = root.path().join("guarded");
    std::fs::write(&target, "original").unwrap();
    let calls = std::cell::Cell::new(0);
    let result = crate::tui::preference_store::replace_checked(
        root.path(),
        "guarded",
        b"replacement",
        512,
        || {
            calls.set(calls.get() + 1);
            calls.get() < 3
        },
    );
    assert!(result.is_err());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "original");
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn a_named_stash_does_not_display_or_replace_another_historys_saved_drafts() {
    let provider = MockAnthropic::start().await;
    let mut fixture = TuiFixture::new(&provider.base_url);
    let base = fixture.paths.clone();
    let mut ordinary = test_host(&fixture).await;
    save(&mut ordinary, "ordinary only").await;
    let legacy = store_path(&ordinary);
    let before = std::fs::read(&legacy).unwrap();
    fixture.paths = base
        .clone()
        .with_history_database("history/research.db".as_ref())
        .unwrap();
    let mut selected = test_host(&fixture).await;
    assert!(!browse(&mut selected).await.contains("ordinary only"));
    host_key_plain(&mut selected, KeyCode::Esc).await;
    save(&mut selected, "research only").await;
    assert_eq!(std::fs::read(&legacy).unwrap(), before);
    let mut reopened = test_host(&fixture).await;
    assert!(browse(&mut reopened).await.contains("research only"));
    fixture.paths = base
        .with_history_database("history/other.db".as_ref())
        .unwrap();
    let mut other = test_host(&fixture).await;
    let display = browse(&mut other).await;
    assert!(!display.contains("ordinary only") && !display.contains("research only"));
}

#[tokio::test]
async fn mapped_stash_removal_requires_the_exact_painted_draft_and_preserves_delete() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.keymap =
        serde_json::from_str(r#"{"keybinds":{"stash.delete":"f6","model.dialog.provider":"f6"}}"#)
            .unwrap();
    for draft in ["Older row", "Selected row", "Newer row"] {
        host.state.composer.set_text(draft);
        host.state.stash_draft();
    }
    terminal_key(&mut host, KeyCode::F(10)).await;
    type_filter(&mut host, "/selected").await;
    assert!(draw(&mut host).contains("Selected row"));
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert!(!host.state.reviewing_delete());
    terminal_key(&mut host, KeyCode::F(6)).await;
    assert!(host.state.reviewing_delete());
    terminal_key(&mut host, KeyCode::F(6)).await;
    assert_eq!(host.state.stash_len(), 3);
    let review = draw(&mut host);
    assert!(review.contains("Selected row") && !review.contains("Older row"));
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::F(6),
        KeyModifiers::NONE,
        crossterm::event::KeyEventKind::Repeat,
    )))
    .await;
    assert_eq!(host.state.stash_len(), 3);
    fork_picker::draw(&mut host, 21, 5);
    terminal_key(&mut host, KeyCode::F(6)).await;
    assert_eq!(host.state.stash_len(), 3);
    draw(&mut host);
    terminal_key(&mut host, KeyCode::F(6)).await;
    assert_eq!(host.state.stash_len(), 2);
    terminal_key(&mut host, KeyCode::Esc).await;
    let after = draw(&mut host);
    assert!(
        after.contains("Older row")
            && after.contains("Newer row")
            && !after.contains("Selected row")
    );
    host.state.keymap = serde_json::from_str(r#"{"keybinds":{"stash.delete":false}}"#).unwrap();
    draw(&mut host);
    terminal_key(&mut host, KeyCode::F(6)).await;
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert!(!host.state.reviewing_delete());
    terminal_key(&mut host, KeyCode::Delete).await;
    assert!(draw(&mut host).contains("Press Del again to remove"));
    terminal_key(&mut host, KeyCode::Delete).await;
    assert_eq!(host.state.stash_len(), 1);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

const PICKED: &str = "東京 @general with 文/@pair-alpha literal @general";
// TestBackend includes the continuation cell of each wide glyph.
const PICKED_CELLS: &str = "東 京  @general with 文 /@pair-alpha literal @general";

async fn review_picked(host: &mut Host) {
    let draft = &mut host.state.composer;
    draft.set_text("東京 ");
    draft.insert_worker_name(draft.cursor(), "general").unwrap();
    draft.insert_str("with ");
    let start = draft.cursor();
    draft.insert_str("文/@pair-alpha ");
    draft.note_file(start, "文/@pair-alpha", false);
    draft.insert_str("literal @general");
    assert_eq!(draft.text(), PICKED);
    host_key_plain(host, KeyCode::F(9)).await;
    host_key_plain(host, KeyCode::F(10)).await;
    host_key_plain(host, KeyCode::Char('s')).await;
    let screen = draw(host);
    assert!(
        screen.contains("Y Save copy")
            && screen.contains("Worker @general · character 4")
            && screen.contains("File 文 /@pair-alpha · character 18")
            && screen.contains(PICKED_CELLS),
        "{screen}"
    );
}

async fn save_picked(host: &mut Host) {
    review_picked(host).await;
    host_key_plain(host, KeyCode::Char('y')).await;
    let screen = draw(host);
    assert!(
        screen.contains("Saved drafts") && screen.contains("Enter Review"),
        "{screen}"
    );
    host_key_plain(host, KeyCode::Esc).await;
}

#[tokio::test]
async fn saved_references_keep_exact_offsets_without_reclassifying_typed_twins_or_legacy_text() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut first = test_host(&f).await;
    let path = store_path(&first);
    memory(&mut first, PICKED).await;
    host_key_plain(&mut first, KeyCode::Char('s')).await;
    let screen = draw(&mut first);
    assert!(
        screen.contains(PICKED_CELLS)
            && screen.contains("Y Save copy")
            && screen.contains("plain text")
    );
    host_key_plain(&mut first, KeyCode::Char('y')).await;
    let screen = draw(&mut first);
    assert!(screen.contains("Saved drafts") && screen.contains(PICKED_CELLS));
    host_key_plain(&mut first, KeyCode::Esc).await;
    let original: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(original["version"], 1);
    assert_eq!(original["entries"][0]["text"], PICKED);
    assert!(original.get("reference_check").is_none());
    assert!(original["entries"][0].get("references").is_none());
    save_picked(&mut first).await;
    let after = std::fs::read(&path).unwrap();
    let data: serde_json::Value = serde_json::from_slice(&after).unwrap();
    assert_eq!(data["version"], 2);
    assert_eq!(data["entries"][0]["text"], PICKED);
    assert_eq!(data["entries"][1], original["entries"][0]);
    let references = &data["entries"][0]["references"];
    assert_eq!(references.as_array().unwrap().len(), 2);
    let file = PICKED.find("文/").unwrap();
    assert_eq!(references[0], json!({"start":7,"end":15,"worker":true}));
    assert_eq!(
        references[1],
        json!({"start":file,"end":file+"文/@pair-alpha".len(),"worker":false})
    );
    first.runtime.shutdown().await;
    let mut host = test_host(&f).await;
    assert!(browse(&mut host).await.contains("Enter Review"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Copy saved references?"));
    assert!(host.state.composer.is_empty());
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert!(host.state.picker_barrier);
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert_eq!(host.state.composer.text(), PICKED);
    assert_eq!(std::fs::read(&path).unwrap(), after);
    draw(&mut host);
    let prompt = host.state.composer.take_submission().unwrap();
    assert_eq!(prompt.text, PICKED);
    assert_eq!(prompt.workers.len(), 1);
    assert_eq!(prompt.workers[0], 7..15);
    assert_eq!(
        prompt.occupied,
        vec![7..15, file..file + "文/@pair-alpha".len()]
    );
    browse(&mut host).await;
    host_key_plain(&mut host, KeyCode::Down).await;
    assert!(draw(&mut host).contains("Enter Copy"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), PICKED);
    let plain = host.state.composer.take_submission().unwrap();
    assert!(plain.workers.is_empty() && plain.occupied.is_empty());
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn saved_references_require_complete_current_review_and_fresh_keys() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    save_picked(&mut host).await;
    let path = store_path(&host);
    let before = std::fs::read(&path).unwrap();
    browse(&mut host).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert!(host.state.composer.is_empty());
    assert!(draw(&mut host).contains("Y Copy to prompt"));
    for (w, h) in [(10, 20), (90, 8)] {
        let screen = fork_picker::draw(&mut host, w, h);
        assert!(!screen.contains("Y Copy to prompt"), "{screen}");
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        assert!(host.state.composer.is_empty());
        assert!(draw(&mut host).contains("Y Copy to prompt"));
    }
    let repeat =
        KeyEvent::new_with_kind(KeyCode::Char('y'), KeyModifiers::NONE, KeyEventKind::Repeat);
    assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
    host.state.handle_paste("y\n");
    assert!(host.state.composer.is_empty());
    draw(&mut host);
    host.handle_terminal_event(Event::Resize(60, 4)).await;
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert!(host.state.composer.is_empty());
    draw(&mut host);
    let pending = press_key(&mut host.state, KeyCode::Char('y'))
        .pop()
        .unwrap();
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.execute_effect(pending).await;
    assert!(host.state.composer.is_empty());
    assert!(draw(&mut host).contains("Enter Review"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    draw(&mut host);
    let pending = press_key(&mut host.state, KeyCode::Char('y'))
        .pop()
        .unwrap();
    let Overlay::SavedDrafts(panel) = &mut host.state.overlay else {
        panic!()
    };
    std::sync::Arc::make_mut(&mut panel.rows)[0].text = PICKED.replace("@general", "@explore");
    assert!(!panel.armed(host.state.transcript_epoch));
    host.execute_effect(pending).await;
    assert!(host.state.composer.is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn saved_references_recheck_live_worker_policy_and_leave_unavailable_choices_deletable() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let path = store_path(&host);
    save(&mut host, "A plain saved row").await;
    let old = std::fs::read(&path).unwrap();
    save_picked(&mut host).await;
    let before = std::fs::read(&path).unwrap();
    browse(&mut host).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Y Copy to prompt"));
    let pending = press_key(&mut host.state, KeyCode::Char('y'))
        .pop()
        .unwrap();
    // Modal key routing refuses unrelated effects. Withdraw the runner's
    // live write capability between the painted choice and its delivery.
    host.runner.set_mode(AgentMode::Plan);
    host.state.mode = AgentMode::Plan;
    assert!(!host.runner.can_mention_worker("general"));
    host.execute_effect(pending).await;
    assert!(host.state.composer.is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    host.state.close_overlay();
    browse(&mut host).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
    assert!(draw(&mut host).contains("worker is unavailable"));
    browse(&mut host).await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(draw(&mut host).contains("Delete saved draft?"));
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert_eq!(std::fs::read(&path).unwrap(), old);
    assert!(draw(&mut host).contains("A plain saved row"));
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn saved_references_deny_malformed_offsets_missing_metadata_and_stale_content() {
    use crate::tui::state::stash::saved::Entry;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    save_picked(&mut host).await;
    let path = store_path(&host);
    let data: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for index in 0..10 {
        let mut entry = data["entries"][0].clone();
        let refs = &mut entry["references"];
        match index {
            0 => refs[0]["start"] = json!(1),
            1 => refs[0]["end"] = json!(usize::MAX),
            2 => refs[1] = refs[0].clone(),
            3 => refs.as_array_mut().unwrap().swap(0, 1),
            4 => refs[0]["end"] = json!(14),
            5 => refs[1]["worker"] = json!(true),
            6 => refs[0]["file_contents"] = json!("bogus"),
            7 => *refs = json!(vec![refs[0].clone(); 65]),
            8 => refs[0]["start"] = json!(17),
            _ => entry["text"] = json!(PICKED.replace("文/", "../ ")),
        }
        assert!(
            !serde_json::from_value::<Entry>(entry).is_ok_and(|row| row.valid()),
            "{index}"
        );
    }
    for index in 0..6 {
        let mut altered = data.clone();
        match index {
            0 => altered["entries"][0]["references"][0]["worker"] = json!(false),
            1 => altered["entries"][0]["references"] = json!([]),
            2 => altered["entries"][0]["text"] = json!(PICKED.replace("@general", "@explore")),
            3 => altered["version"] = json!(1),
            4 => altered["reference_check"] = json!(null),
            _ => altered["entries"][0]["references"] = json!([{"start":0,"end":1}]),
        }
        let bytes = serde_json::to_vec(&altered).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        host_key_plain(&mut host, KeyCode::F(10)).await;
        host_key_plain(&mut host, KeyCode::Tab).await;
        assert!(host.state.overlay.is_none(), "{index}");
        assert!(host.state.composer.is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn saved_references_recheck_workspace_protected_values_and_occupied_input_at_commit() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let other = second_workspace(&f);
    let mut host = test_host(&f).await;
    let path = store_path(&host);
    save_picked(&mut host).await;
    let before = std::fs::read(&path).unwrap();
    let owner = host.session_id;
    for case in 0..5 {
        browse(&mut host).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(draw(&mut host).contains("Y Copy to prompt"));
        let pending = press_key(&mut host.state, KeyCode::Char('y'))
            .pop()
            .unwrap();
        match case {
            0 => host.state.session_id = Some(Uuid::new_v4()),
            1 => host.active_job = Some(22),
            2 => host.state.composer.set_text("my current draft"),
            3 => host
                .runtime
                .repository
                .set_session_archived(owner, true)
                .unwrap(),
            _ => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "TEST_REFERENCE",
                        "pair-alpha",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
        }
        host.execute_effect(pending.clone()).await;
        host.state.session_id = Some(owner);
        host.active_job = None;
        if case == 3 {
            host.runtime
                .repository
                .set_session_archived(owner, false)
                .unwrap();
        }
        host.execute_effect(pending).await;
        assert_eq!(
            host.state.composer.text(),
            if case == 2 { "my current draft" } else { "" }
        );
        host.state.composer.clear();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(host.state.overlay.is_none());
    }
    submit_draft(&mut host, "/open ../second project").await;
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.runtime.workspace_root, other);
    let screen = browse(&mut host).await;
    assert!(screen.contains("No saved drafts") && !screen.contains("@pair-alpha"));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn saved_references_reject_lost_or_ineligible_labels_and_keep_the_original_stash() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let path = store_path(&host);
    host.state
        .composer
        .insert_worker_name(0, "unavailable-worker")
        .unwrap();
    host_key_plain(&mut host, KeyCode::F(9)).await;
    host_key_plain(&mut host, KeyCode::F(10)).await;
    host_key_plain(&mut host, KeyCode::Char('s')).await;
    assert!(host.state.overlay.is_none() && !path.exists());
    assert_eq!(host.state.stash_len(), 1);
    for text in [
        "prefix@pair-alpha ",
        "ask @pair-alpha.more ",
        "ask @pair-alpha ",
    ] {
        let draft = &mut host.state.composer;
        draft.set_text(text);
        let label = if text == "ask @pair-alpha " {
            "@other-text"
        } else {
            "@pair-alpha"
        };
        draft.note_file(text.find('@').unwrap(), label, false);
        host.state.stash_draft();
        assert!(host.state.memory_candidate(0).is_none());
    }
    assert_eq!(host.state.stash_len(), 4);
    assert!(!path.exists() && provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn saved_references_reject_removal_by_another_client_during_filtered_review() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut a = test_host(&f).await;
    let mut b = test_host(&f).await;
    save_picked(&mut a).await;
    browse(&mut a).await;
    type_filter(&mut a, "/general").await;
    let screen = draw(&mut a);
    assert!(
        screen.contains("Find · 1 of 1") && screen.contains("Enter Review"),
        "{screen}"
    );
    host_key_plain(&mut a, KeyCode::Enter).await;
    assert!(draw(&mut a).contains("Copy saved references?"));
    let pending = press_key(&mut a.state, KeyCode::Char('y')).pop().unwrap();
    browse(&mut b).await;
    host_key_plain(&mut b, KeyCode::Delete).await;
    assert!(draw(&mut b).contains("Delete saved draft?"));
    host_key_plain(&mut b, KeyCode::Char('y')).await;
    assert!(draw(&mut b).contains("No saved drafts"));
    a.execute_effect(pending).await;
    assert!(a.state.composer.is_empty() && a.state.overlay.is_none());
    assert!(browse(&mut a).await.contains("No saved drafts"));
    assert!(provider.turn_requests().is_empty());
    a.runtime.shutdown().await;
    b.runtime.shutdown().await;
    provider.shutdown();
}

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

fn draft_cell(host: &mut Host, label: &str) -> (u16, u16) {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(112, 27)).unwrap();
    term.draw(|f| render::draw_interactive(f, &mut host.state))
        .unwrap();
    let b = term.backend().buffer();
    for y in 0..27 {
        let line = (0..112)
            .map(|x| b.cell((x, y)).unwrap().symbol())
            .collect::<String>();
        if let Some((prefix, _)) = line.split_once(label) {
            return (prefix.chars().count() as u16, y);
        }
    }
    panic!("unable to find {label} in {}", draw(host));
}

async fn point_draft(host: &mut Host, (column, row): (u16, u16), kind: MouseEventKind) {
    host.handle_terminal_event(Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }))
    .await;
}

async fn draft_click(host: &mut Host, point: (u16, u16)) {
    point_draft(host, point, MouseEventKind::Down(MouseButton::Left)).await;
    draw(host);
    point_draft(host, point, MouseEventKind::Up(MouseButton::Left)).await;
}

fn memory_index(host: &Host) -> usize {
    let Overlay::Stash {
        selected,
        deleting: false,
    } = host.state.overlay
    else {
        panic!("expected memory list")
    };
    selected
}

#[tokio::test]
async fn stash_pointer_moves_the_reviewed_row_only_after_a_fresh_click_or_key() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    for mini in [None, Some(4)] {
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini;
        host.state.view.mouse_capture = true;
        for value in ["Match older", "Skip me", "Match latest"] {
            host.state.composer.set_text(value);
            host.state.stash_draft();
        }
        host_key_plain(&mut host, KeyCode::F(10)).await;
        type_filter(&mut host, "/match").await;
        let older = draft_cell(&mut host, "Match older");
        point_draft(&mut host, (0, 0), MouseEventKind::ScrollDown).await;
        assert_eq!(memory_index(&host), 0);
        draw(&mut host);
        point_draft(&mut host, older, MouseEventKind::ScrollDown).await;
        assert_eq!(memory_index(&host), 2);
        draw(&mut host);
        point_draft(&mut host, older, MouseEventKind::ScrollUp).await;
        assert_eq!(memory_index(&host), 0);
        draw(&mut host);
        draft_click(&mut host, older).await;
        assert_eq!(memory_index(&host), 2);
        terminal_key(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.is_empty());
        assert!(draw(&mut host).contains("› Match older"));
        draft_click(&mut host, older).await;
        assert_eq!(host.state.composer.text(), "Match older");
        assert_eq!(host.state.stash_len(), 2);
        assert!(host.state.picker_barrier);
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert_eq!(host.state.composer.text(), "Match older");
        draw(&mut host);
        host.state.composer.clear();
        host_key_plain(&mut host, KeyCode::F(10)).await;
        let newest = draft_cell(&mut host, "Match latest");
        draft_click(&mut host, newest).await;
        assert_eq!(memory_index(&host), 0);
        assert!(host.state.composer.is_empty());
        draw(&mut host);
        terminal_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "Match latest");
        assert_eq!(host.state.stash_len(), 1);
        host.runtime.shutdown().await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stash_pointer_cannot_click_a_write_delete_or_marked_restore_confirmation() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.view.mouse_capture = true;
    let path = store_path(&host);
    review_picked(&mut host).await;
    let yes = draft_cell(&mut host, "Y Save copy");
    draft_click(&mut host, yes).await;
    draft_click(&mut host, yes).await;
    assert!(!path.exists());
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    let before = std::fs::read(&path).unwrap();
    let target = draft_cell(&mut host, "@general with");
    draft_click(&mut host, target).await;
    assert!(draw(&mut host).contains("Enter Review"));
    draft_click(&mut host, target).await;
    let yes = draft_cell(&mut host, "Y Copy to prompt");
    draft_click(&mut host, yes).await;
    draft_click(&mut host, yes).await;
    assert!(host.state.composer.is_empty());
    host_key_plain(&mut host, KeyCode::Esc).await;
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Delete).await;
    let yes = draft_cell(&mut host, "Y Delete saved copy");
    draft_click(&mut host, yes).await;
    draft_click(&mut host, yes).await;
    point_draft(&mut host, yes, MouseEventKind::ScrollDown).await;
    assert!(draw(&mut host).contains("Delete saved draft?"));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(host.state.composer.is_empty() && provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn stash_pointer_never_replaces_a_live_prompt_or_restores_clipped_commands_media_and_hidden_lines(
) {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.view.mouse_capture = true;
    f.write_workspace_file("sample.pdf", "%PDF-1.7\npayload\n%%EOF");
    submit_draft(&mut host, "/attach sample.pdf").await;
    memory(&mut host, "hidden media").await;
    for i in 0..5 {
        if i != 0 {
            host_key_plain(&mut host, KeyCode::Esc).await;
            let value = match i {
                1 => "hidden line\nanother line".to_owned(),
                2 => "/rename hidden command".to_owned(),
                3 => format!("hidden long {}", "x".repeat(190)),
                _ => "hidden target".to_owned(),
            };
            memory(&mut host, &value).await;
        }
        if i == 4 {
            host.state.composer.set_text("keep this prompt");
        }
        let target = draft_cell(&mut host, "hidden");
        draft_click(&mut host, target).await;
        assert_eq!(memory_index(&host), 0);
        draw(&mut host);
        draft_click(&mut host, target).await;
        assert!(matches!(
            host.state.overlay,
            Overlay::Stash {
                deleting: false,
                ..
            }
        ));
        assert_eq!(host.state.stash_len(), i + 1);
        assert_eq!(
            host.state.composer.text(),
            if i == 4 { "keep this prompt" } else { "" }
        );
        assert!(!host.state.has_files());
    }
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn stash_pointer_rejects_stale_held_interrupted_or_dragged_second_presses() {
    use MouseEventKind::{Down, Drag, Up};
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    for mutation in 0..12 {
        let mut host = test_host(&f).await;
        host.state.view.mouse_capture = true;
        memory(&mut host, "guarded pointer target").await;
        let point = draft_cell(&mut host, "guarded pointer target");
        draft_click(&mut host, point).await;
        assert!(host.state.composer.is_empty());
        draw(&mut host);
        point_draft(&mut host, point, Down(MouseButton::Left)).await;
        match mutation {
            0 => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            1 => {
                host.handle_terminal_event(Event::Resize(70, 21)).await;
            }
            2 => {
                host.handle_terminal_event(Event::Paste("do not restore".into()))
                    .await;
            }
            3 => {
                host.state.session_id = Some(Uuid::new_v4());
            }
            4 => host.state.transcript_epoch += 1,
            5 => host.state.view.mouse_capture = false,
            6 => point_draft(&mut host, point, Drag(MouseButton::Left)).await,
            7 => terminal_key(&mut host, KeyCode::Enter).await,
            8 => host.active_job = Some(1),
            9 => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            10 => host.state.mini_replay = Some(2),
            _ => {
                host.state.composer.set_text("edited while held");
            }
        }
        point_draft(&mut host, point, Up(MouseButton::Left)).await;
        assert_eq!(host.state.stash_len(), 1, "{mutation}");
        assert_eq!(
            host.state.composer.text(),
            if mutation == 11 {
                "edited while held"
            } else {
                ""
            },
            "{mutation}"
        );
        assert!(host.state.composer.history().is_empty());
        host.runtime.shutdown().await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stash_pointer_tracks_the_painted_page_and_drops_a_click_after_filter_edits() {
    let provider = MockAnthropic::start().await;
    for mini in [None, Some(3)] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini;
        host.state.view.mouse_capture = true;
        for index in (0..19).rev() {
            save(&mut host, &format!("Row_{index:02}")).await;
        }
        host_key_plain(&mut host, KeyCode::F(10)).await;
        terminal_key(&mut host, KeyCode::End).await;
        assert_eq!(memory_index(&host), 18);
        let row = draft_cell(&mut host, "Row_15");
        draft_click(&mut host, row).await;
        assert_eq!(memory_index(&host), 15);
        let row = draft_cell(&mut host, "Row_15");
        draft_click(&mut host, row).await;
        assert_eq!(host.state.composer.text(), "Row_15");
        assert_eq!(host.state.stash_len(), 18);
        draw(&mut host);
        host.state.composer.clear();
        browse(&mut host).await;
        terminal_key(&mut host, KeyCode::End).await;
        let row = draft_cell(&mut host, "Row_16");
        draft_click(&mut host, row).await;
        assert!(matches!(&host.state.overlay,Overlay::SavedDrafts(panel) if panel.selected==16));
        type_filter(&mut host, "/row_16").await;
        let row = draft_cell(&mut host, "Row_16");
        draft_click(&mut host, row).await;
        assert!(host.state.composer.is_empty());
        assert!(draw(&mut host).contains("Saved drafts · Find · 1 of 19"));
        draft_click(&mut host, row).await;
        assert_eq!(host.state.composer.text(), "Row_16");
        assert_eq!(host.state.stash_len(), 18);
        assert!(host.state.picker_barrier);
        host.runtime.shutdown().await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn memory_read_pages_preserve_search_and_the_occupied_editor_without_storage() {
    for mini in [false, true] {
        let f = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(12);
        host.saved_drafts = None;
        host.state.composer.insert_paste(&numbered_draft());
        terminal_key(&mut host, KeyCode::F(9)).await;
        for note in ["Pasted reference", "unrelated"] {
            host.state.composer.set_text(note);
            terminal_key(&mut host, KeyCode::F(9)).await;
        }
        f.write_workspace_file("park.pdf", "%PDF-1.7\nparked\n");
        draw(&mut host);
        submit_draft(&mut host, "/attach park.pdf").await;
        assert!(host.state.has_files());
        std::fs::remove_file(f.workspace.join("park.pdf")).unwrap();
        let files = host.state.pending_files.batch_id();
        type_into(&mut host.state, "unsent café");
        host.state.composer.select_drag(1..5, true);
        let cursor = host.state.composer.cursor();
        terminal_key(&mut host, KeyCode::F(10)).await;
        assert!(press_key(&mut host.state, KeyCode::Right).is_empty());
        let narrow = fork_picker::draw(&mut host, 36, 14);
        assert!(
            !narrow.contains("Right Read") && !narrow.contains("QJ_LINE_"),
            "{narrow}"
        );
        assert!(press_key(&mut host.state, KeyCode::Right).is_empty());
        type_filter(&mut host, "/pasted").await;
        let screen = fork_picker::draw(&mut host, 72, 18);
        assert!(
            screen.contains("Find · 2 of 3") && screen.contains("Right Read"),
            "{screen}"
        );
        terminal_key(&mut host, KeyCode::Down).await;
        assert!(press_key(&mut host.state, KeyCode::Right).is_empty());
        let screen = fork_picker::draw(&mut host, 72, 18);
        assert!(
            screen.contains("[Pasted 43 lines]") && !screen.contains("QJ_LINE_"),
            "{screen}"
        );
        for (kind, modifiers) in [
            (KeyEventKind::Repeat, KeyModifiers::NONE),
            (KeyEventKind::Release, KeyModifiers::NONE),
            (KeyEventKind::Press, KeyModifiers::SHIFT),
        ] {
            let key = KeyEvent::new_with_kind(KeyCode::Right, modifiers, kind);
            assert!(host.state.handle_key(key, Instant::now()).is_empty());
        }
        terminal_key(&mut host, KeyCode::Right).await;
        let mut pages = String::new();
        for _ in 0..48 {
            let screen = fork_picker::draw(&mut host, 72, 18);
            assert!(
                screen.contains("Memory draft 3 · Read only") && screen.contains("Esc Back"),
                "{screen}"
            );
            assert!(
                !screen.contains("Y Copy")
                    && !screen.contains("Y Save")
                    && !screen.contains("Y Delete")
            );
            pages.push_str(&screen);
            if screen.contains("QJ_LINE_42") {
                break;
            }
            terminal_key(&mut host, KeyCode::PageDown).await;
            assert!(host.awaiting_confirmation_frame());
            assert!(press_key(&mut host.state, KeyCode::PageDown).is_empty());
        }
        for line in numbered_draft().lines() {
            assert!(pages.contains(line), "{line}");
        }
        for code in [
            KeyCode::Enter,
            KeyCode::Delete,
            KeyCode::Char('y'),
            KeyCode::Char('s'),
            KeyCode::F(5),
            KeyCode::Tab,
        ] {
            terminal_key(&mut host, code).await;
        }
        host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
        assert!(fork_picker::draw(&mut host, 72, 18).contains("QJ_LINE_42"));
        terminal_key(&mut host, KeyCode::PageUp).await;
        assert!(!fork_picker::draw(&mut host, 72, 18).contains("QJ_LINE_42"));
        terminal_key(&mut host, KeyCode::Esc).await;
        for key in [
            KeyCode::Enter,
            KeyCode::Delete,
            KeyCode::Char('z'),
            KeyCode::Tab,
            KeyCode::Esc,
        ] {
            terminal_key(&mut host, key).await;
        }
        let screen = fork_picker::draw(&mut host, 72, 18);
        assert!(
            screen.contains("Find · 2 of 3")
                && screen.contains("/ pasted")
                && !screen.contains("/ pastedz")
                && !screen.contains("QJ_LINE_"),
            "{screen}"
        );
        assert!(matches!(
            host.state.overlay,
            Overlay::Stash {
                selected: 2,
                deleting: false
            }
        ));
        assert_eq!(host.state.stash_len(), 3);
        assert_eq!(host.state.composer.text(), "unsent café");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.composer.selection(), Some(1..5));
        assert_eq!(host.state.pending_files.batch_id(), files);
        assert!(host.state.has_files() && host.active_job.is_none());
        assert!(!store_path(&host).exists());
        terminal_key(&mut host, KeyCode::Esc).await;
        draw(&mut host);
        terminal_key(&mut host, KeyCode::Esc).await;
        assert!(host.state.overlay.is_none() && !host.state.memory_readable(2));
    }
}

#[tokio::test]
async fn memory_read_checks_privacy_on_entry_reveal_and_each_new_page() {
    for mini in [false, true] {
        for phase in ["open", "reveal", "next"] {
            let f = TuiFixture::new("http://127.0.0.1:1");
            let mut host = test_host(&f).await;
            host.state.mini_replay = mini.then_some(12);
            host.state.composer.insert_paste(&numbered_draft());
            terminal_key(&mut host, KeyCode::F(9)).await;
            host.state.composer.set_text("parked");
            let protect = |host: &Host| {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "DRAFT_VALUE",
                        "QJ_LINE_24",
                        EnvSecretScope::Project,
                    )
                    .unwrap()
            };
            if phase == "open" {
                protect(&host);
            }
            terminal_key(&mut host, KeyCode::F(10)).await;
            let rows = draw(&mut host);
            assert_eq!(rows.contains("Right Read"), phase != "open", "{rows}");
            if phase == "open" {
                assert!(press_key(&mut host.state, KeyCode::Right).is_empty());
            } else {
                let key = if phase == "reveal" {
                    KeyCode::Right
                } else {
                    terminal_key(&mut host, KeyCode::Right).await;
                    assert!(draw(&mut host).contains("QJ_LINE_01"));
                    KeyCode::PageDown
                };
                let ticket = press_key(&mut host.state, key).pop().unwrap();
                protect(&host);
                host.execute_effect(ticket).await;
                assert!(host.state.overlay.is_none() && host.state.picker_barrier);
                assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
                draw(&mut host);
                terminal_key(&mut host, KeyCode::F(10)).await;
            }
            let screen = draw(&mut host);
            assert!(
                !screen.contains("Right Read") && !screen.contains("QJ_LINE_"),
                "{screen}"
            );
            assert_eq!(host.state.composer.text(), "parked");
            assert_eq!(host.state.stash_len(), 1);
            assert!(host.active_job.is_none() && !store_path(&host).exists());
        }
    }
}

#[tokio::test]
async fn memory_read_revokes_interrupted_or_stale_tickets_and_scrubs_the_page() {
    for mini in [false, true] {
        let f = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(12);
        host.state.composer.insert_paste(&numbered_draft());
        terminal_key(&mut host, KeyCode::F(9)).await;
        for cause in [
            "before", "resize", "focus", "paste", "row", "epoch", "owner",
        ] {
            terminal_key(&mut host, KeyCode::F(10)).await;
            assert!(draw(&mut host).contains("Right Read"));
            let key = if cause == "before" {
                KeyCode::Right
            } else {
                terminal_key(&mut host, KeyCode::Right).await;
                assert!(draw(&mut host).contains("QJ_LINE_01"));
                KeyCode::PageDown
            };
            let ticket = press_key(&mut host.state, key).pop().unwrap();
            match cause {
                "before" => {
                    host.handle_terminal_event(Event::Resize(42, 12)).await;
                }
                "resize" => assert!(!fork_picker::draw(&mut host, 88, 22).contains("QJ_LINE_")),
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                    assert!(!draw(&mut host).contains("QJ_LINE_"));
                    host.handle_terminal_event(Event::FocusGained).await;
                }
                "paste" => {
                    host.handle_terminal_event(Event::Paste("do not insert".to_owned()))
                        .await;
                }
                "row" => {
                    let Overlay::SavedDrafts(p) = &mut host.state.overlay else {
                        panic!()
                    };
                    std::sync::Arc::make_mut(&mut p.rows)[0].text =
                        "private replacement".to_owned();
                }
                "epoch" => {
                    host.state.transcript_epoch += 1;
                }
                "owner" => {
                    host.state.session_id = Some(uuid::Uuid::new_v4());
                }
                _ => unreachable!(),
            };
            let screen = draw(&mut host);
            assert!(
                !screen.contains("QJ_LINE_") && !screen.contains("private replacement"),
                "{cause} {screen}"
            );
            host.execute_effect(ticket).await;
            assert!(!draw(&mut host).contains("QJ_LINE_"));
            assert!(host.state.composer.is_empty() && host.active_job.is_none());
            assert_eq!(host.state.stash_len(), 1);
            host.state.session_id = Some(host.session_id);
            terminal_key(&mut host, KeyCode::Esc).await;
            draw(&mut host);
            if matches!(host.state.overlay, Overlay::Stash { .. }) {
                terminal_key(&mut host, KeyCode::Esc).await;
                draw(&mut host);
            }
            assert!(host.state.overlay.is_none());
        }
    }
}

#[tokio::test]
async fn memory_read_omits_nonportable_rows_and_rechecks_worker_availability() {
    for mini in [false, true] {
        let f = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(12);
        review_picked(&mut host).await;
        terminal_key(&mut host, KeyCode::Esc).await;
        draw(&mut host);
        terminal_key(&mut host, KeyCode::Esc).await;
        draw(&mut host);
        for source in [
            "external",
            "delivery",
            "command",
            "shell",
            "control",
            "attachment",
            "mixed",
            "included",
            "protected",
        ] {
            let draft = &mut host.state.composer;
            match source {
                "external" => draft.set_external_prompt("protected launch"),
                "included" => {
                    draft.set_text("protected excerpt");
                    draft.note_file(0, "protected", true);
                }
                "protected" => draft.set_text("tui-test-key"),
                "delivery" => {
                    draft.set_text("prior prompt");
                    let receipt = draft.take_accepted_steer(draft.text());
                    draft.restore_steer(receipt, true);
                }
                "command" => draft.set_text("read this\n  /compact"),
                "shell" => draft.set_text("!run"),
                "control" => draft.set_text("bidi\u{202e}"),
                _ => {
                    f.write_workspace_file("source.pdf", "%PDF-1.7\nsynthetic\n");
                    draw(&mut host);
                    submit_draft(&mut host, "/attach source.pdf").await;
                    assert!(host.state.has_files());
                    std::fs::remove_file(f.workspace.join("source.pdf")).unwrap();
                    if source == "mixed" {
                        host.state.composer.set_text("a caption");
                    }
                }
            }
            draw(&mut host);
            terminal_key(&mut host, KeyCode::F(9)).await;
            draw(&mut host);
        }
        assert_eq!(host.state.stash_len(), 10);
        terminal_key(&mut host, KeyCode::F(10)).await;
        for i in 0..9 {
            let screen = draw(&mut host);
            assert!(
                !screen.contains("Right Read") && !host.state.memory_readable(i),
                "{i} {screen}"
            );
            assert!(press_key(&mut host.state, KeyCode::Right).is_empty());
            terminal_key(&mut host, KeyCode::Down).await;
        }
        assert!(draw(&mut host).contains("Right Read"));
        terminal_key(&mut host, KeyCode::Right).await;
        let screen = draw(&mut host);
        assert!(
            screen.contains("Memory draft 10 · Read only")
                && screen.contains("Worker @general · character 4")
                && screen.contains("File 文 /@pair-alpha · character 18")
                && screen.contains(PICKED_CELLS),
            "{screen}"
        );
        terminal_key(&mut host, KeyCode::Esc).await;
        draw(&mut host);
        let ticket = press_key(&mut host.state, KeyCode::Right).pop().unwrap();
        host.runner.set_mode(AgentMode::Plan);
        host.state.mode = AgentMode::Plan;
        assert!(!host.runner.can_mention_worker("general"));
        host.execute_effect(ticket).await;
        assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
        assert!(!draw(&mut host).contains("Worker @general"));
        assert_eq!(host.state.stash_len(), 10);
        assert!(host.active_job.is_none() && !store_path(&host).exists());
    }
}

#[tokio::test]
async fn memory_read_unknown_protection_hides_the_action_until_a_fresh_open() {
    for mini in [false, true] {
        let f = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(12);
        host.secret_store
            .set(
                &host.runtime.workspace_root,
                "DRAFT_VALUE",
                "synthetic_marker",
                EnvSecretScope::Project,
            )
            .unwrap();
        let path = host.secret_store.path().to_owned();
        let saved = std::fs::read(&path).unwrap();
        host.state.composer.insert_paste(&numbered_draft());
        terminal_key(&mut host, KeyCode::F(9)).await;
        std::fs::write(&path, "invalid header").unwrap();
        terminal_key(&mut host, KeyCode::F(10)).await;
        assert!(!draw(&mut host).contains("Right Read"));
        std::fs::write(&path, saved).unwrap();
        type_filter(&mut host, "/pasted").await;
        let filtered = draw(&mut host);
        assert!(
            filtered.contains("Find · 1 of 1") && !filtered.contains("Right Read"),
            "{filtered}"
        );
        assert!(press_key(&mut host.state, KeyCode::Right).is_empty());
        terminal_key(&mut host, KeyCode::Esc).await;
        draw(&mut host);
        terminal_key(&mut host, KeyCode::Esc).await;
        draw(&mut host);
        terminal_key(&mut host, KeyCode::F(10)).await;
        assert!(host.drain_before_redraw() && host.state.awaiting_memory_read());
        terminal_key(&mut host, KeyCode::Right).await;
        assert!(matches!(host.state.overlay, Overlay::Stash { .. }));
        let frame = draw(&mut host);
        assert!(
            frame.contains("Right Read") && !frame.contains("QJ_LINE_"),
            "{frame}"
        );
        assert!(!host.state.awaiting_memory_read());
        terminal_key(&mut host, KeyCode::Right).await;
        assert!(draw(&mut host).contains("QJ_LINE_01"));
        assert_eq!(host.state.stash_len(), 1);
        assert!(host.state.composer.is_empty() && !store_path(&host).exists());
    }
}

#[tokio::test]
async fn memory_read_paint_wait_leaves_existing_f10_combinations_usable() {
    for mini in [false, true] {
        let f = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(12);
        let original = "ordinary unsent input";
        host.state.composer.set_text(original);
        terminal_key(&mut host, KeyCode::F(9)).await;
        for key in [
            KeyCode::Tab,
            KeyCode::Char('s'),
            KeyCode::Esc,
            KeyCode::Enter,
        ] {
            terminal_key(&mut host, KeyCode::F(10)).await;
            assert!(host.drain_before_redraw() && host.state.awaiting_memory_read());
            terminal_key(&mut host, key).await;
            let frame = draw(&mut host);
            assert!(!frame.contains("Read only"), "{frame}");
            match key {
                KeyCode::Tab => assert!(frame.contains("No saved drafts"), "{frame}"),
                KeyCode::Char('s') => assert!(frame.contains("Y Save copy"), "{frame}"),
                KeyCode::Esc => {
                    assert!(host.state.overlay.is_none() && host.state.stash_len() == 1)
                }
                KeyCode::Enter => assert!(
                    host.state.overlay.is_none()
                        && host.state.composer.text() == original
                        && host.state.stash_len() == 0
                ),
                _ => unreachable!(),
            }
            for _ in 0..2 {
                if host.state.overlay.is_none() {
                    break;
                }
                terminal_key(&mut host, KeyCode::Esc).await;
                draw(&mut host);
            }
            assert!(host.state.overlay.is_none() && host.active_job.is_none());
        }
        assert!(!store_path(&host).exists());
    }
}
