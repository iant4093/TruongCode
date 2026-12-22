use super::reference::{fixture, BODY};
use super::*;
use crate::{cli::attachments::PendingFiles, local_context::LocalContext};

async fn start(host: &mut Host) {
    host_key(host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
    host_key_plain(host, KeyCode::Char('@')).await;
    assert!(host.active_excerpt.is_some());
}

async fn opened(host: &mut Host) {
    start(host).await;
    finish(host).await;
    let screen = display(host, 110, 25);
    assert!(
        screen.contains("Choose reference")
            && screen.contains("Global · manual")
            && screen.contains("Project · local"),
        "{screen}"
    );
    for hidden in [
        "vault",
        "internal",
        "private manual",
        "Guide one",
        "PROJECT_BODY",
        "ONLY_REFERENCE_BODY",
    ] {
        assert!(!screen.contains(hidden), "{hidden}");
    }
    assert!(host.state.pending_permission.is_none());
}

async fn choose(host: &mut Host, spec: &str) {
    opened(host).await;
    host_type(host, spec).await;
    let screen = display(host, 110, 25);
    assert!(screen.contains(spec), "{screen}");
    host_key_plain(host, KeyCode::Enter).await;
    finish(host).await;
    assert!(matches!(review(host).phase, Phase::Confirm));
    assert_eq!(review(host).ticket.path, spec);
    assert!(host.state.pending_permission.is_none());
}

fn attachment() -> PendingFiles {
    PendingFiles::from_stored_media(vec![MessagePart::document(
        "application/pdf",
        "JVBERi0xLjc=",
        Some("first.pdf".into()),
    )])
    .unwrap()
}

async fn selected_draft(host: &mut Host) {
    host.state.view.file_context = true;
    host.state.view.paste_summary = true;
    host.state.pending_files = attachment();
    let composer = &mut host.state.composer;
    composer.set_text("main.rs ");
    composer.note_file(0, "main.rs", false);
    composer.insert_paste("a\nb\nc\n");
    composer.insert_str("Keep this note 🦀");
    host_key(host, KeyCode::Left, KeyModifiers::SHIFT).await;
    assert!(host.state.composer.selection().is_some());
    let hints = host.state.context_hint().unwrap();
    assert!(
        hints.contains("main.rs") && hints.contains("paste"),
        "{hints}"
    );
}

#[tokio::test]
async fn preserves_selection_caret_marks_attachment_and_edit_history_on_cancel_and_append() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "allow");
    let mut host = test_host(&f).await;
    selected_draft(&mut host).await;
    let draft = host.state.composer.text();
    let hint = host.state.context_hint();
    let selection = host.state.composer.selection();
    let cursor = host.state.composer.cursor();
    let batch = host.state.pending_files.batch_id();
    let verify = |host: &Host| {
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.composer.selection(), selection);
        assert_eq!(host.state.context_hint(), hint);
        assert_eq!(host.state.pending_files.batch_id(), batch);
        assert!(host.state.has_files() && host.state.composer.history().is_empty());
        assert!(host.state.composer.typed_context.is_none() && host.state.overlay.is_none());
    };
    opened(&mut host).await;
    host.state.handle_paste("vault/pages/Guide one.md\n\n");
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), draft);
    verify(&host);
    host.state.composer.undo_edit(false);
    assert_ne!(host.state.composer.text(), draft);
    host.state.composer.undo_edit(true);
    verify(&host);
    choose(&mut host, "manual/pages/Guide one.md").await;
    assert!(display(&mut host, 110, 25).contains("outside the project"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    finish(&mut host).await;
    assert!(display(&mut host, 110, 25).contains("ONLY_REFERENCE_BODY"));
    assert_eq!(host.state.composer.text(), draft);
    insert(&mut host).await;
    finish(&mut host).await;
    let text = LocalContext::file("Guide one.md", BODY.into())
        .unwrap()
        .formatted();
    let combined = format!("{draft}\n\n{text}\n\n");
    assert_eq!(host.state.composer.text(), combined);
    verify(&host);
    host.state.composer.undo_edit(false);
    assert_eq!(host.state.composer.text(), draft);
    verify(&host);
    host.state.composer.undo_edit(true);
    assert_eq!(host.state.composer.text(), combined);
    verify(&host);
    assert!(host.state.transcript.is_empty() && endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn shifted_two_literal_and_altgr_work_without_retargeting_tabs_or_ordinary_at() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "ask");
    let mut host = test_host(&f).await;
    host.state.view.f11_leader = true;
    let ctrl = KeyModifiers::CONTROL;
    let shift = KeyModifiers::SHIFT;
    let altgr = ctrl | KeyModifiers::ALT;
    host_key_plain(&mut host, KeyCode::Char('@')).await;
    assert!(matches!(host.state.overlay, Overlay::Files { .. }));
    assert!(host.active_excerpt.is_none());
    for (code, mods) in [
        ('2', shift),
        ('@', shift),
        ('@', altgr),
        ('@', KeyModifiers::NONE),
    ] {
        host_key_plain(&mut host, KeyCode::F(11)).await;
        host_key(&mut host, KeyCode::Char(code), mods).await;
        finish(&mut host).await;
        assert!(display(&mut host, 96, 24).contains("Choose reference"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "@");
        assert!(matches!(host.state.overlay, Overlay::Files { .. }));
    }
    host.state.close_overlay();
    host.state.composer.clear();
    for (code, mods) in [('2', KeyModifiers::NONE), ('2', KeyModifiers::ALT)] {
        host_key(&mut host, KeyCode::Char('x'), ctrl).await;
        let effects = host
            .state
            .handle_key(KeyEvent::new(KeyCode::Char(code), mods), Instant::now());
        assert!(matches!(
            effects.as_slice(),
            [Effect::Tab { .. }] | [Effect::OpenPin { .. }]
        ));
        assert!(host.state.overlay.is_none());
    }
    for text in [" /reference vault", "!echo ignored", "/context file readme"] {
        host.state.composer.set_text(text);
        host_key(&mut host, KeyCode::Char('x'), ctrl).await;
        host_key_plain(&mut host, KeyCode::Char('@')).await;
        assert!(host.state.overlay.is_none() && host.active_excerpt.is_none());
        assert_eq!(host.state.composer.text(), text);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn buffered_input_and_explicit_hidden_alias_need_repaint_and_fresh_confirmation() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "ask");
    let mut host = test_host(&f).await;
    start(&mut host).await;
    let pending = next_message(&mut host).await;
    host.state.handle_paste("local/Page.md");
    host_type(&mut host, "vault/pages/Guide one.md").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    host.handle_background(pending).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.active_excerpt.is_none());
    let screen = display(&mut host, 120, 25);
    assert!(
        screen.contains("> vault/pages/Guide one.md") && !screen.contains("Global · vault"),
        "{screen}"
    );
    host.handle_terminal_event(Event::Resize(33, 6)).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.active_excerpt.is_none());
    assert!(display(&mut host, 34, 7).contains("Enlarge"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.active_excerpt.is_none());
    display(&mut host, 120, 25);
    let repeat = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat);
    assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
    host_key_plain(&mut host, KeyCode::Enter).await;
    finish(&mut host).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.active_excerpt.is_none());
    let screen = display(&mut host, 120, 25);
    assert!(screen.contains("Global file · vault/pages/Guide one.md"));
    assert!(!screen.contains("private manual") && !screen.contains("ONLY_REFERENCE_BODY"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.composer.is_empty() && host.state.pending_permission.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn tab_completes_metadata_only_and_requires_revalidation_before_folder_access() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "ask");
    let mut host = test_host(&f).await;
    host.state.composer.set_text("Preserve the draft");
    opened(&mut host).await;
    host_key_plain(&mut host, KeyCode::Down).await;
    host_key_plain(&mut host, KeyCode::Tab).await;
    let screen = display(&mut host, 100, 23);
    assert!(
        screen.contains("› Global · manual") && !screen.contains("manual/"),
        "{screen}"
    );
    host_key_plain(&mut host, KeyCode::Tab).await;
    let screen = display(&mut host, 100, 23);
    assert!(
        screen.contains("> manual/") && !screen.contains("Guide one"),
        "{screen}"
    );
    assert!(host.active_excerpt.is_none() && host.state.pending_permission.is_none());
    host_type(&mut host, "pages/").await;
    assert!(display(&mut host, 100, 23).contains("> manual/pages/"));
    f.write_global_config("[permissions]\nread='ask'\n[references]\nmanual='../../different'\n");
    host_key_plain(&mut host, KeyCode::Enter).await;
    finish(&mut host).await;
    assert!(matches!(
        review(&host).phase,
        Phase::Failed("Reference, draft or chat changed. Use Ctrl+X @ again.")
    ));
    assert_eq!(host.state.composer.text(), "Preserve the draft");
    host_key_plain(&mut host, KeyCode::Esc).await;
    opened(&mut host).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    finish(&mut host).await;
    let screen = display(&mut host, 100, 23);
    assert!(screen.contains("List this folder?") && screen.contains("Project folder · local"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.pending_permission.is_none() && endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn changed_owner_draft_selection_and_staging_block_inline_insert() {
    let endpoint = MockAnthropic::start().await;
    for change in ["batch", "session", "epoch", "draft", "selection"] {
        let f = fixture(&endpoint, "allow");
        let mut host = test_host(&f).await;
        selected_draft(&mut host).await;
        let draft = host.state.composer.text();
        choose(&mut host, "local/Page.md").await;
        display(&mut host, 110, 25);
        host_key_plain(&mut host, KeyCode::Enter).await;
        finish(&mut host).await;
        assert!(display(&mut host, 110, 25).contains("PROJECT_BODY"));
        insert(&mut host).await;
        let pending = next_message(&mut host).await;
        match change {
            "batch" => host.state.pending_files = attachment(),
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "epoch" => host.state.transcript_epoch += 1,
            "draft" => host.state.composer.set_text(&draft),
            "selection" => host.state.composer.deselect(),
            _ => unreachable!(),
        }
        host.handle_background(pending).await;
        assert!(matches!(review(&host).phase, Phase::Failed(_)), "{change}");
        assert!(!display(&mut host, 110, 25).contains("PROJECT_BODY"));
        assert_eq!(host.state.composer.text(), draft);
        assert!(host.state.has_files() && host.state.composer.history().is_empty());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn exact_long_paths_require_space_and_oversized_combined_draft_is_unchanged() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "allow");
    let mut host = test_host(&f).await;
    let draft = "測".repeat(21840);
    host.state.composer.set_text(&draft);
    opened(&mut host).await;
    let query = format!("local/{}/Page.md", "界".repeat(105));
    host_type(&mut host, &query).await;
    assert!(display(&mut host, 42, 11).contains("Enlarge"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.active_excerpt.is_none());
    let frame = display(&mut host, 110, 22);
    assert!(frame.contains("local/") && frame.contains("Page.md"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), draft);
    choose(&mut host, "local/Page.md").await;
    display(&mut host, 110, 22);
    host_key_plain(&mut host, KeyCode::Enter).await;
    finish(&mut host).await;
    assert!(display(&mut host, 110, 22).contains("PROJECT_BODY"));
    insert(&mut host).await;
    finish(&mut host).await;
    let frame = display(&mut host, 110, 22);
    assert!(frame.contains("combined draft exceeds"), "{frame}");
    assert!(!frame.contains("PROJECT_BODY"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), draft);
    assert_eq!(host.state.composer.cursor(), draft.chars().count());
    assert!(!host.state.composer.has_draft_edits() && endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn cancelled_response_is_discarded_and_traversal_never_reaches_a_worker() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "ask");
    let mut host = test_host(&f).await;
    start(&mut host).await;
    let cancelled = next_message(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.composer.set_text("New draft");
    opened(&mut host).await;
    host_type(&mut host, "local/../Page.md").await;
    host.handle_background(cancelled).await;
    assert!(display(&mut host, 110, 25).contains("local/../Page.md"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    insert(&mut host).await;
    assert!(matches!(review(&host).phase, Phase::Choosing(_)));
    assert!(host.active_excerpt.is_none() && host.state.pending_permission.is_none());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "New draft");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
