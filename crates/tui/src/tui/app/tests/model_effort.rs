use super::*;
use crossterm::event::KeyEventKind;
use opencode_core::ReasoningEffort::{High, Low, Medium};

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use MouseButton::Left;
use MouseEventKind::{Down, ScrollDown, ScrollUp, Up};

fn model_cell(host: &mut Host, text: &str) -> (u16, u16) {
    host.state.model_menu.current_effort = host.runner.config().reasoning_effort;
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 30)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    let buffer = terminal.backend().buffer();
    for y in 0..30 {
        let row = (0..110)
            .map(|x| buffer.cell((x, y)).unwrap().symbol())
            .collect::<String>();
        if let Some((before, _)) = row.split_once(text) {
            return (before.chars().count() as u16, y);
        }
    }
    panic!("missing {text}: {}", paint(host));
}

async fn point_model(host: &mut Host, (column, row): (u16, u16), kind: MouseEventKind) {
    host.handle_terminal_event(Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }))
    .await;
}

async fn click_model(host: &mut Host, point: (u16, u16)) {
    point_model(host, point, Down(Left)).await;
    paint(host);
    point_model(host, point, Up(Left)).await;
}

pub(super) fn grouped_fixture() -> TuiFixture {
    let fixture = variant_fixture("http://127.0.0.1:1");
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let mut catalog = std::fs::read_to_string(path).unwrap();
    for (id, version, month) in [
        ("granite-mid", "3.9", 2),
        ("granite-new", "3.10", 3),
        ("granite-old", "3", 1),
    ] {
        catalog.push_str(&format!(
            r#"
[[models]]
id="{id}"
provider="anthropic"
context_window=170000
max_output=8000
supports_thinking=true
reasoning_efforts=["low","high"]
release={{name="Granite {version} Pro", released="2026-{month:02}-01", family="granite"}}
"#
        ));
    }
    std::fs::write(path, catalog).unwrap();
    fixture
}

#[tokio::test]
async fn model_picker_distinguishes_formats_limits_and_recording_support_without_opening_files() {
    use crate::cli::attachments::recording_fixture::{VIDEO, WAVE};
    use opencode_core::{ImageInput, InputMedia, RecordingInput};
    for mini in [false, true] {
        let fixture = variant_fixture("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        let mut image = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 1, image::Rgba([12, 34, 56, 255]))
            .write_to(&mut image, image::ImageFormat::Png)
            .unwrap();
        for (name, bytes) in [
            ("private.png", image.get_ref().as_slice()),
            ("private.wav", WAVE),
            ("private.webm", VIDEO),
        ] {
            // Like a relative /attach, resolve from the trusted checkout
            // root. The platform temporary directory can be an alias.
            let path = host.state.workspace_root.join(name);
            std::fs::write(&path, bytes).unwrap();
            host.state.pending_files.append(&path).unwrap();
            std::fs::remove_file(path).unwrap();
        }
        let batch = host.state.pending_files.batch_id();
        let base = InputMedia {
            images: Some([ImageInput::Png].into_iter().collect()),
            recordings: Some(RecordingInput::AudioVideo),
            ..Default::default()
        };
        let mut show = |media: Option<InputMedia>| {
            host.state.close_overlay();
            host.state
                .catalog_models
                .iter_mut()
                .find(|m| m.id == "test-model")
                .unwrap()
                .input_media = media;
            host.state.open_models();
            let screen = paint(&mut host);
            assert!(
                !screen.contains("UklG") && !screen.contains("GkXf") && !screen.contains("iVBOR")
            );
            assert_eq!(host.state.pending_files.batch_id(), batch);
            screen
        };
        // Unknown image support makes no claim. Recording support
        // requires a verified direct protocol.
        let unknown = show(None);
        assert!(
            unknown.contains("Staged audio, video unsupported"),
            "{unknown}"
        );
        let restricted = show(Some(InputMedia {
            images: Some([ImageInput::Jpeg].into_iter().collect()),
            recordings: Some(RecordingInput::Audio),
            ..Default::default()
        }));
        assert!(
            restricted.contains("Staged image, video unsupported")
                && restricted.contains("JPEG · Audio except FLAC"),
            "{restricted}"
        );
        let limited = show(Some(InputMedia {
            max_encoded_image_bytes: std::num::NonZeroUsize::new(1),
            ..base.clone()
        }));
        assert!(
            limited.contains("Staged images exceed model limits"),
            "{limited}"
        );
        let eligible = show(Some(base));
        assert!(
            eligible.contains("PNG · Audio and video") && !eligible.contains("unsupported"),
            "{eligible}"
        );
        assert_eq!(host.state.pending_files.iter().len(), 3);
        assert_eq!(host.runner.config().model.id, "test-model");
    }
}

#[tokio::test]
async fn model_picker_warns_about_staged_pdf_and_possible_gateway_parsing_before_switching() {
    use opencode_core::{InputMedia, PdfInput};
    for mini in [false, true] {
        let fixture = variant_fixture("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        host.state.composer.set_text("Unsent document question");
        fixture.write_workspace_file("private/draft.pdf", "%PDF-1.7\nNOT_IN_MENU\n%%EOF");
        let path = fixture.workspace.join("private/draft.pdf");
        host.state.pending_files.append(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let batch = host.state.pending_files.batch_id();
        for model in &mut host.state.catalog_models {
            model.input_media = Some(InputMedia {
                pdf: Some(if model.id == "test-cheap" {
                    PdfInput::Gateway
                } else {
                    PdfInput::Unsupported
                }),
                ..Default::default()
            });
        }
        host.state.open_models();
        let screen = paint(&mut host);
        assert!(screen.contains("Staged PDF unsupported"), "{screen}");
        host_key_plain(&mut host, KeyCode::Down).await;
        let screen = paint(&mut host);
        assert!(screen.contains("PDF parsing may cost extra"), "{screen}");
        // The local workspace footer can itself contain /private/ on macOS.
        // Bound the path and filename checks to the actual modal. The
        // ordinary composer keeps showing the staged filename as usual.
        assert!(!screen.contains("NOT_IN_MENU") && !screen.contains("private/draft.pdf"));
        let popup = screen
            .split_once("◆ switch model")
            .unwrap()
            .1
            .split_once('└')
            .unwrap()
            .0;
        assert!(popup.contains("PDF parsing may cost extra"));
        assert!(!popup.contains("private/") && !popup.contains("draft.pdf"));
        assert!(!popup.contains("JVBER") && !popup.contains("NOT_IN_MENU"));
        let narrow = fork_picker::draw(&mut host, 36, 14);
        assert!(narrow.contains("PDF parsing may cost extra"), "{narrow}");
        host_key_plain(&mut host, KeyCode::Right).await;
        let detail = paint(&mut host);
        assert!(
            detail.contains("Reasoning effort") && detail.contains("PDF parsing may cost extra"),
            "{detail}"
        );
        host_key_plain(&mut host, KeyCode::Esc).await;
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.runner.config().model.id, "test-model");
        assert_eq!(host.state.composer.text(), "Unsent document question");
        assert_eq!(host.state.pending_files.batch_id(), batch);
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
    }
}

#[tokio::test]
async fn model_disclosure_requires_a_visible_expansion_then_a_fresh_choice() {
    for mini in [false, true] {
        let fixture = grouped_fixture();
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        host.state.composer.set_text("unsubmitted release question");
        host.state.open_models();
        let screen = paint(&mut host);
        assert!(
            screen.contains("▌Search models") && screen.contains("granite-new"),
            "{screen}"
        );
        assert!(screen.contains("+2 more · anthropic"));
        assert!(!screen.contains("granite-mid") && !screen.contains("granite-old"));
        host_key_plain(&mut host, KeyCode::End).await;
        assert!(host.state.selected_model().is_none());
        assert!(host.state.accept_overlay_selection().is_empty());
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert!(host.state.selected_group().is_some());
        fork_picker::draw(&mut host, 22, 16);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.state.selected_group().is_some());
        let narrow = fork_picker::draw(&mut host, 26, 16);
        assert!(narrow.contains("Enter Expand"), "{narrow}");
        let screen = paint(&mut host);
        assert!(
            screen.contains("▸ +2 more · anthropic") && screen.contains("Enter Show older models"),
            "{screen}"
        );
        for false_hint in [
            "Ctrl+A Connect",
            "Add favorite",
            "→ Effort",
            "Enter Switch",
            " per 1M",
        ] {
            assert!(!screen.contains(false_hint), "{screen}");
        }
        for key in [
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat),
        ] {
            assert!(
                host.state.handle_key(key, Instant::now()).is_empty(),
                "{key:?}"
            );
            assert!(host.state.selected_group().is_some());
            assert!(host.state.model_menu.effort.is_none());
        }
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.selected_model().unwrap().id, "granite-mid");
        assert!(host.state.awaiting_model_effort());
        for code in [KeyCode::Tab, KeyCode::Right, KeyCode::Enter] {
            assert!(press_key(&mut host.state, code).is_empty());
        }
        assert!(host.state.accept_overlay_selection().is_empty());
        let screen = paint(&mut host);
        assert!(
            screen.contains("granite-mid")
                && screen.contains("granite-old")
                && !screen.contains("+2 more")
        );
        assert!(!host.state.awaiting_model_effort());
        host_key_plain(&mut host, KeyCode::Esc).await;
        host.state.open_models();
        assert!(paint(&mut host).contains("+2 more · anthropic"));
        host.state.handle_paste("anthropic/granite-old high");
        let screen = paint(&mut host);
        assert!(
            screen.contains("› anthropic/granite-old high▌")
                && screen.contains("Enter Apply anthropic/granite-old · High"),
            "{screen}"
        );
        assert!(!screen.contains("+2 more"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.runner.config().model.id, "test-model");
        assert_eq!(host.state.composer.text(), "unsubmitted release question");
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
    }
}

#[tokio::test]
async fn model_disclosure_rechecks_owner_revision_and_target_provider_on_click_or_enter() {
    for case in [
        "owner",
        "resize",
        "catalog",
        "profile",
        "stale click",
        "drag",
        "fresh click",
    ] {
        let fixture = grouped_fixture();
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = true;
        host.state.open_models();
        let point = model_cell(&mut host, "+2 more");
        click_model(&mut host, point).await;
        assert!(host.state.selected_group().is_some());
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        let screen = paint(&mut host);
        assert!(
            screen.contains("Enter Show older models · or click again"),
            "{case}: {screen}"
        );
        if matches!(case, "stale click" | "drag" | "fresh click") {
            point_model(&mut host, point, Down(Left)).await;
            if case == "stale click" {
                host.state.recent_models.push("granite-mid".to_owned());
            } else if case == "drag" {
                point_model(&mut host, point, MouseEventKind::Drag(Left)).await;
            }
            point_model(&mut host, point, Up(Left)).await;
        } else {
            match case {
                "owner" => host.state.session_id = Some(Uuid::new_v4()),
                "resize" => host
                    .state
                    .model_menu
                    .check_screen(ratatui::layout::Size::new(85, 20)),
                "catalog" => host.state.recent_models.push("granite-old".to_owned()),
                "profile" => {
                    host.state.keymap =
                        serde_json::from_str(r#"{"model.dialog.favorite":"f7"}"#).unwrap()
                }
                _ => unreachable!(),
            }
            assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        }
        assert_eq!(
            host.state.model_menu.expanded.contains("anthropic"),
            case == "fresh click",
            "{case}"
        );
        assert_eq!(host.runner.config().model.id, "test-model");
        assert!(matches!(host.state.overlay, Overlay::Model { .. }));
    }
}

#[tokio::test]
async fn model_search_backspace_removes_one_visible_character_in_both_layouts() {
    let fixture = variant_fixture("http://127.0.0.1:1");
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        host.state.open_models();
        host.state.edit_model_query(Some("mo👩‍💻e\u{301}"));
        assert_eq!(host.state.model_menu.query, "mo👩‍💻e\u{301}");
        host.state.edit_model_query(None);
        assert_eq!(host.state.model_menu.query, "mo👩‍💻");
        host.state.edit_model_query(None);
        assert_eq!(host.state.model_menu.query, "mo");
    }
}

#[tokio::test]
async fn model_pointer_highlights_first_then_chooses_the_exact_model_in_both_layouts() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = variant_fixture(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        host.state.view.mouse_capture = true;
        host.state.composer.set_text("unsubmitted model question");
        host.state.open_models();
        let point = model_cell(&mut host, "test-cheap");
        assert_eq!(host.state.selected_model().unwrap().id, "test-model");
        click_model(&mut host, point).await;
        assert_eq!(host.state.selected_model().unwrap().id, "test-cheap");
        assert_eq!(host.runner.config().model.id, "test-model");
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )))
        .await;
        assert_eq!(host.runner.config().model.id, "test-model");
        assert!(paint(&mut host).contains("Enter Switch anthropic/test-cheap · or click again"));
        click_model(&mut host, point).await;
        assert_eq!(host.runner.config().model.id, "test-cheap");
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "unsubmitted model question");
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
async fn model_pointer_scrolls_the_visible_models_and_efforts_and_preserves_keyboard_review() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = variant_fixture(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = true;
        host.state.mini_replay = mini.then_some(20);
        host.state.open_models();
        let row = model_cell(&mut host, "test-cheap");
        point_model(&mut host, (0, 0), ScrollDown).await;
        assert_eq!(host.state.selected_model().unwrap().id, "test-model");
        paint(&mut host);
        point_model(&mut host, row, ScrollDown).await;
        assert_eq!(host.state.selected_model().unwrap().id, "test-cheap");
        assert!(paint(&mut host).contains("Enter Switch anthropic/test-cheap"));
        host_key_plain(&mut host, KeyCode::Right).await;
        let level = model_cell(&mut host, "Medium");
        assert!(paint(&mut host).contains("▸ Default"));
        point_model(&mut host, (0, 0), ScrollDown).await;
        assert!(paint(&mut host).contains("▸ Default"));
        point_model(&mut host, level, ScrollDown).await;
        assert!(paint(&mut host).contains("▸ Low"));
        point_model(&mut host, level, ScrollUp).await;
        assert!(paint(&mut host).contains("▸ Default"));
        click_model(&mut host, level).await;
        assert_eq!(host.runner.config().model.id, "test-model");
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert!(paint(&mut host).contains("▸ Medium"));
        if mini {
            host_key_plain(&mut host, KeyCode::Enter).await;
        } else {
            click_model(&mut host, level).await;
        }
        assert_eq!(host.runner.config().model.id, "test-cheap");
        assert_eq!(host.runner.config().reasoning_effort, Some(Medium));
        assert!(host.state.overlay.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn model_pointer_can_review_a_named_pair_and_never_switches_from_the_hint_or_query() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = variant_fixture(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = true;
        host.state.mini_replay = mini.then_some(20);
        host.state.composer.set_text("keep the draft");
        host.state.open_models();
        host_type(&mut host, "test-cheap high").await;
        let (x, y) = model_cell(&mut host, "Enter Apply anthropic/test-cheap · High");
        for position in [(x + 4, y), (x + 4, y - 1), (x + 4, y + 2)] {
            click_model(&mut host, position).await;
            paint(&mut host);
            click_model(&mut host, position).await;
            paint(&mut host);
            assert_eq!(host.runner.config().model.id, "test-model");
        }
        let row = (x + 4, y + 1);
        click_model(&mut host, row).await;
        assert!(host.awaiting_confirmation_frame());
        assert!(paint(&mut host).contains("Enter Apply anthropic/test-cheap · High"));
        assert!(press_key(&mut host.state, KeyCode::Tab).is_empty());
        assert_eq!(host.runner.config().model.id, "test-model");
        click_model(&mut host, row).await;
        assert_eq!(host.runner.config().model.id, "test-cheap");
        assert_eq!(host.runner.config().reasoning_effort, Some(High));
        assert_eq!(host.state.composer.text(), "keep the draft");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn model_pointer_rejects_interrupted_or_stale_second_clicks_and_delayed_keyboard_effects() {
    let provider = MockAnthropic::start().await;
    for case in [
        "drag",
        "modified",
        "up elsewhere",
        "double down",
        "held key",
        "resize",
        "focus",
        "overlay",
        "owner",
        "catalog",
        "profile",
        "agent",
        "history",
        "busy",
        "capture",
        "mode",
        "delayed key",
    ] {
        let fixture = variant_fixture(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let db = host.runtime.repository.clone();
        let id = host.session_id;
        let before = db.get_session(id).unwrap().unwrap();
        host.state.view.mouse_capture = true;
        host.state.composer.set_text("kept draft");
        host.state.open_models();
        let point = model_cell(&mut host, "test-cheap");
        click_model(&mut host, point).await;
        assert!(paint(&mut host).contains("Enter Switch anthropic/test-cheap"));
        if case == "delayed key" {
            let effect = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
            host.state.keymap = serde_json::from_str(r#"{"model.dialog.favorite":"f7"}"#).unwrap();
            host.execute_effect(effect).await;
        } else {
            point_model(&mut host, point, Down(Left)).await;
            let mut release = point;
            match case {
                "drag" => point_model(&mut host, point, MouseEventKind::Drag(Left)).await,
                "up elsewhere" => release.0 += 1,
                "double down" => point_model(&mut host, point, Down(Left)).await,
                "held key" => {
                    host.handle_terminal_event(Event::Key(KeyEvent::new(
                        KeyCode::Enter,
                        KeyModifiers::NONE,
                    )))
                    .await;
                }
                "resize" => {
                    fork_picker::draw(&mut host, 109, 30);
                }
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                    host.handle_terminal_event(Event::FocusGained).await;
                }
                "overlay" => {
                    host.state.close_overlay();
                    host.state.open_models();
                    paint(&mut host);
                }
                "owner" => host.state.session_id = Some(Uuid::new_v4()),
                "catalog" => host
                    .state
                    .catalog_models
                    .iter_mut()
                    .for_each(|row| row.max_output += 1),
                "profile" => {
                    host.state.keymap =
                        serde_json::from_str(r#"{"model.dialog.favorite":"f7"}"#).unwrap()
                }
                "agent" => {
                    db.set_session_agent(id, Some("coach")).unwrap();
                }
                "history" => {
                    host.state.transcript_epoch = host.state.transcript_epoch.wrapping_add(1)
                }
                "busy" => host.state.busy = true,
                "capture" => host.state.view.mouse_capture = false,
                "mode" => host.state.mini_replay = Some(40),
                "modified" => {
                    host.handle_terminal_event(Event::Mouse(MouseEvent {
                        kind: Up(Left),
                        column: point.0,
                        row: point.1,
                        modifiers: KeyModifiers::SHIFT,
                    }))
                    .await;
                }
                _ => unreachable!(),
            }
            point_model(&mut host, release, Up(Left)).await;
        }
        assert_eq!(host.runner.config().model.id, "test-model", "{case}");
        assert_eq!(host.state.composer.text(), "kept draft", "{case}");
        assert_eq!(
            db.get_session(id).unwrap().unwrap().model_id,
            before.model_id,
            "{case}"
        );
        assert!(db.load_messages(id).unwrap().is_empty(), "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn model_pointer_cannot_choose_a_hidden_route_and_requires_a_new_click_after_resize() {
    let provider = MockAnthropic::start().await;
    let fixture = variant_fixture(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.view.mouse_capture = true;
    host.state.open_models();
    let point = model_cell(&mut host, "test-cheap");
    click_model(&mut host, point).await;
    assert!(fork_picker::draw(&mut host, 32, 14).contains("Enlarge for full model"));
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert!(host.state.accept_overlay_selection().is_empty());
    host.state
        .model_menu
        .check_screen(ratatui::layout::Size::new(110, 30));
    paint(&mut host);
    click_model(&mut host, point).await;
    assert_eq!(host.runner.config().model.id, "test-model");
    assert!(paint(&mut host).contains("Enter Switch anthropic/test-cheap"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.runner.config().model.id, "test-cheap");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

fn paint(host: &mut Host) -> String {
    host.state.model_menu.current_effort = host.runner.config().reasoning_effort;
    fork_picker::draw(host, 110, 30)
}

async fn detail(host: &mut Host, route: &str) {
    host.state.open_models();
    host_type(host, route).await;
    let list = paint(host);
    assert!(list.contains("→ Effort"), "{list}");
    host_key_plain(host, KeyCode::Right).await;
    let shown = paint(host);
    for expected in [
        "Reasoning effort",
        route,
        "anthropic",
        "Default",
        "Low",
        "Medium",
        "High",
        "Enter Apply model",
    ] {
        assert!(shown.contains(expected), "{expected} {shown}");
    }
}

async fn choose(host: &mut Host, model: &str, steps: usize) -> Effect {
    detail(host, model).await;
    host_key_plain(host, KeyCode::Home).await;
    for _ in 0..steps {
        host_key_plain(host, KeyCode::Down).await;
    }
    let screen = paint(host);
    let effect = press_key(&mut host.state, KeyCode::Enter)
        .pop()
        .unwrap_or_else(|| panic!("{screen}"));
    assert!(matches!(effect, Effect::ApplyModelEffort(_)));
    effect
}

#[tokio::test]
async fn model_effort_search_chooses_only_a_supported_pair_without_sending_the_draft() {
    let provider = MockAnthropic::start().await;
    for (mini, search) in [
        (false, "anthropic/test-cheap high"),
        (true, "test-cheap HIGH"),
        (false, "High test-cheap"),
    ] {
        let fixture = variant_fixture(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        host.state.composer.set_text("unsent draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        let id = host.session_id;
        host.state.open_models();
        host_type(&mut host, search).await;
        assert_eq!(
            host.state.selected_model().map(|m| m.id.as_str()),
            Some("test-cheap"),
            "{search}"
        );
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        let screen = paint(&mut host);
        assert!(
            screen.contains("Enter Apply anthropic/test-cheap · High"),
            "{screen}"
        );
        assert!(host.state.accept_overlay_selection().is_empty());
        assert!(press_key(&mut host.state, KeyCode::Tab).is_empty());
        let effect = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
        assert!(matches!(effect, Effect::ApplyModelEffort(_)));
        host.execute_effect(effect.clone()).await;
        assert_eq!(host.runner.config().model.id, "test-cheap");
        assert_eq!(host.runner.config().reasoning_effort, Some(High));
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "unsent draft");
        assert_eq!(host.state.composer.cursor(), cursor);
        let db = host.runtime.repository.clone();
        let row = db.get_session(id).unwrap().unwrap();
        assert_eq!(
            db.session_effort(&row, "build", "test-cheap").unwrap(),
            Some(Some(High))
        );
        assert!(db.load_messages(id).unwrap().is_empty());
        host.execute_effect(effect).await;
        assert_eq!(db.get_session(id).unwrap(), Some(row));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn model_effort_search_respects_literal_routes_and_rejects_unsupported_or_ambiguous_pairs() {
    let provider = MockAnthropic::start().await;
    let fixture = variant_fixture(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let mut literal = host.state.catalog_models[0].clone();
    literal.id = "test-cheap high".into();
    literal.reasoning_efforts = Some(vec![Low]);
    host.state.catalog_models.push(literal);
    for (search, expected) in [
        ("test-cheap high", "test-cheap high"),
        ("ANTHROPIC/Test-Cheap High", "test-cheap high"),
        ("high anthropic/test-cheap", "test-cheap"),
    ] {
        host.state.open_models();
        host_type(&mut host, search).await;
        assert_eq!(host.state.selected_model().unwrap().id, expected);
        let shown = paint(&mut host);
        if expected.contains(' ') {
            assert!(host.state.model_menu.requested_effort().is_none());
            assert!(!shown.contains("Enter Apply"));
            assert!(matches!(
                press_key(&mut host.state,KeyCode::Enter).as_slice(),
                [Effect::SwitchModel(id)] if id==expected
            ));
        } else {
            assert_eq!(host.state.model_menu.requested_effort(), Some(High));
            assert!(host
                .state
                .model_picker_rows()
                .iter()
                .all(|model| model.reasoning_efforts().contains(&High)));
            host_key_plain(&mut host, KeyCode::Esc).await;
        }
    }
    for (query, warning) in [
        ("test-cheap high low", "Choose only one reasoning effort"),
        (
            "anthropic/test-cheap persistent",
            "No matching models support that effort",
        ),
    ] {
        host.state.open_models();
        host_type(&mut host, query).await;
        assert!(paint(&mut host).contains(warning));
        assert!(host.state.model_picker_rows().is_empty());
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    assert_eq!(host.runner.config().model.id, "test-model");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn model_effort_search_rejects_unsafe_pastes_and_can_adjust_after_deliberate_repair() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = variant_fixture(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        host.state.open_models();
        host.state.handle_paste("test-cheap");
        for query in ["test-cheap", "test-cheap high"] {
            if query.ends_with(" high") {
                host.state.handle_paste(" high");
            }
            for invalid in ["\nlow", "/model\u{202e}change", &"A".repeat(129)] {
                assert_eq!(host.state.selected_model().unwrap().id, "test-cheap");
                paint(&mut host);
                host.state.handle_paste(invalid);
                assert_eq!(host.state.model_menu.query, query);
                assert!(paint(&mut host).contains("Use one line"));
                assert!(host.state.selected_model().is_none());
                for key in [
                    KeyCode::Enter,
                    KeyCode::Tab,
                    KeyCode::Right,
                    KeyCode::Down,
                    KeyCode::Home,
                ] {
                    assert!(press_key(&mut host.state, key).is_empty());
                }
                for key in ['a', 'f'] {
                    assert!(host
                        .state
                        .handle_key(
                            KeyEvent::new(KeyCode::Char(key), KeyModifiers::CONTROL),
                            Instant::now()
                        )
                        .is_empty());
                }
                host_key_plain(&mut host, KeyCode::F(5)).await;
                assert!(paint(&mut host).contains("Use one line"));
                assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
                host_key_plain(&mut host, KeyCode::Backspace).await;
                assert_eq!(host.state.model_menu.query, query);
            }
        }
        let label = "Enter Apply anthropic/test-cheap · High";
        assert!(paint(&mut host).contains(label));
        host_key_plain(&mut host, KeyCode::Right).await;
        assert!(paint(&mut host).contains("▸ High"));
        host_key_plain(&mut host, KeyCode::Left).await;
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert!(paint(&mut host).contains(label));
        host_key_plain(&mut host, KeyCode::Right).await;
        host_key_plain(&mut host, KeyCode::Up).await;
        assert!(paint(&mut host).contains("▸ Medium"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.runner.config().model.id, "test-cheap");
        assert_eq!(host.runner.config().reasoning_effort, Some(Medium));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn model_effort_search_requires_a_complete_current_paint_and_unchanged_profile() {
    let provider = MockAnthropic::start().await;
    for case in [
        "size",
        "short",
        "resize",
        "focus",
        "owner",
        "catalog",
        "keymap",
        "held",
        "moved",
        "busy",
        "disk",
        "agent",
        "profile after Enter",
    ] {
        let fixture = variant_fixture(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        let db = host.runtime.repository.clone();
        let original = db.get_session(id).unwrap().unwrap();
        host.state.open_models();
        host_type(&mut host, "test high").await;
        assert!(host.awaiting_confirmation_frame());
        let shown = paint(&mut host);
        assert!(shown.contains("Enter Apply anthropic/"), "{shown}");
        match case {
            "size" => assert!(fork_picker::draw(&mut host, 32, 13).contains("Enlarge")),
            "short" => assert!(!fork_picker::draw(&mut host, 110, 6).contains("Enter Apply")),
            "resize" => host
                .state
                .model_menu
                .check_screen(ratatui::layout::Size::new(109, 30)),
            "focus" => host.state.directory_blurred = true,
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "catalog" => host
                .state
                .catalog_models
                .iter_mut()
                .for_each(|m| m.max_output += 1),
            "keymap" => {
                host.state.keymap =
                    serde_json::from_str(r#"{"model.dialog.favorite":"f7"}"#).unwrap()
            }
            "held" => {
                for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
                    let key = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, kind);
                    assert!(host.state.handle_key(key, Instant::now()).is_empty());
                }
                host_key(&mut host, KeyCode::Enter, KeyModifiers::CONTROL).await;
            }
            "moved" => host_key_plain(&mut host, KeyCode::Down).await,
            "busy" => host.state.busy = true,
            "disk" | "agent" | "profile after Enter" => {
                let effect = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
                match case {
                    "disk" => {
                        let file = fixture.paths.model_catalog.as_ref().unwrap();
                        let catalog = std::fs::read_to_string(file).unwrap();
                        std::fs::write(file, catalog.replace("max_output = ", "max_output = 1 # "))
                            .unwrap();
                    }
                    "agent" => {
                        db.set_session_agent(id, Some("coach")).unwrap();
                    }
                    _ => {
                        host.state.keymap =
                            serde_json::from_str(r#"{"model.dialog.favorite":"f7"}"#).unwrap()
                    }
                }
                host.execute_effect(effect).await;
            }
            _ => unreachable!(),
        }
        if !matches!(case, "held" | "disk" | "agent" | "profile after Enter") {
            assert!(
                press_key(&mut host.state, KeyCode::Enter).is_empty(),
                "{case}"
            );
        }
        assert_eq!(host.runner.config().model.id, "test-model", "{case}");
        assert_eq!(host.runner.config().reasoning_effort, Some(Low), "{case}");
        assert_eq!(
            db.get_session(id).unwrap().unwrap().model_id,
            original.model_id,
            "{case}"
        );
        assert!(
            db.session_effort(&original, "build", "test-model")
                .unwrap()
                .is_none(),
            "{case}"
        );
        assert!(db.load_messages(id).unwrap().is_empty(), "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn combined_model_selection_keeps_the_plan_and_draft_and_applies_the_reviewed_effort_to_one_route(
) {
    let provider = MockAnthropic::start().await;
    let fixture = variant_fixture(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    host_key_plain(&mut host, KeyCode::Tab).await;
    let draft = "unsent prompt λ";
    host.state.composer.set_text(draft);
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    let ticket = choose(&mut host, "test-cheap", 2).await;
    host.execute_effect(ticket).await;
    assert_eq!(host.runner.config().model.id, "test-cheap");
    assert_eq!(host.runner.config().reasoning_effort, Some(Medium));
    assert_eq!(host.runner.mode(), AgentMode::Plan);
    assert_eq!(host.state.composer.text(), draft);
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(provider.turn_requests().is_empty());
    let db = host.runtime.repository.clone();
    let row = db.get_session(id).unwrap().unwrap();
    assert_eq!(row.model_id, "test-cheap");
    assert_eq!(
        db.session_effort(&row, "build", "test-cheap").unwrap(),
        Some(Some(Medium))
    );
    assert!(db.load_messages(id).unwrap().is_empty());
    drop(host);

    let mut host = test_host(&fixture).await;
    host.load_session(id).await;
    assert_eq!(host.runner.config().model.id, "test-cheap");
    assert_eq!(host.runner.config().reasoning_effort, Some(Medium));
    host_key_plain(&mut host, KeyCode::Tab).await;
    submit_draft(&mut host, "compute").await;
    next_turn(&mut host).await;
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        request_json(&requests[0])["thinking"]["budget_tokens"],
        4096
    );
    let ticket = choose(&mut host, "test-cheap", 0).await;
    host.execute_effect(ticket).await;
    assert_eq!(host.runner.config().reasoning_effort, None);
    assert_eq!(
        db.session_effort(&row, "build", "test-cheap").unwrap(),
        Some(None)
    );
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test]
async fn effort_detail_ignores_unpainted_resized_pasted_and_repeated_choices_and_returns_to_the_filter(
) {
    let provider = MockAnthropic::start().await;
    let fixture = variant_fixture(&provider.base_url);
    let mut host = test_host(&fixture).await;
    for mini in [false, true] {
        host.state.mini_replay = mini.then_some(20);
        host.state.composer.set_text("untouched");
        detail(&mut host, "test-cheap").await;
        host_key_plain(&mut host, KeyCode::Down).await;
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert!(fork_picker::draw(&mut host, 33, 11).contains("Enlarge"));
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        paint(&mut host);
        host.state
            .model_menu
            .check_screen(ratatui::layout::Size::new(109, 30));
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        paint(&mut host);
        host.state.handle_paste("High");
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        paint(&mut host);
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            let key = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, kind);
            assert!(host.state.handle_key(key, Instant::now()).is_empty());
        }
        host_key(&mut host, KeyCode::Enter, KeyModifiers::CONTROL).await;
        assert!(paint(&mut host).contains("Reasoning effort"));
        host_key_plain(&mut host, KeyCode::Left).await;
        assert_eq!(host.state.model_menu.query, "test-cheap");
        assert!(paint(&mut host).contains("switch model"));
        host_key_plain(&mut host, KeyCode::Right).await;
        assert!(paint(&mut host).contains("Reasoning effort"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(paint(&mut host).contains("switch model"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "untouched");
        assert_eq!(host.runner.config().model.id, "test-model");
        assert_eq!(host.runner.config().reasoning_effort, Some(Low));
        assert!(host.state.overlay.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn a_new_conflict_blocks_saving_a_favorite_and_applying_a_highlighted_model() {
    let provider = MockAnthropic::start().await;
    let fixture = variant_fixture(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let db = host.runtime.repository.clone();
    let before = db.get_session(id).unwrap().unwrap();
    type_into(&mut host.state, "keep this draft");
    host.state.open_models();
    host_type(&mut host, "test-cheap").await;
    assert_eq!(host.state.selected_model().unwrap().id, "test-cheap");
    let file = fixture.paths.model_catalog.as_ref().unwrap();
    let original = std::fs::read_to_string(file).unwrap();
    let changed = format!("{original}\n[[models]]\nid='test-cheap'\nprovider='anthropic'\ncontext_window=8192\nmax_output=256\n");
    std::fs::write(file, changed).unwrap();
    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    assert!(host.state.favorites.ids().next().is_none());
    assert!(host
        .state
        .model_menu
        .notice
        .is_some_and(|notice| notice.contains("No available model")));
    assert!(!fixture
        .paths
        .data_dir
        .join("tui-model-favorites.json")
        .exists());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, id);
    assert_eq!(host.runtime.model.id, "test-model");
    assert_eq!(db.get_session(id).unwrap().unwrap(), before);
    assert_eq!(host.state.composer.text(), "keep this draft");
    std::fs::write(file, original).unwrap();
    host.switch_model("test-cheap".to_owned(), true).await;
    assert_eq!(host.runtime.model.id, "test-cheap");
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn stale_effort_selection_cannot_follow_an_owner_change_a_write_failure_or_a_replayed_key() {
    let provider = MockAnthropic::start().await;
    for case in [
        "busy",
        "write",
        "owner",
        "catalog",
        "new chat",
        "fixed",
        "history",
        "detached",
        "duplicate model",
        "duplicate provider",
        "disk collision",
        #[cfg(unix)]
        "linked catalog",
    ] {
        let fixture = variant_fixture(&provider.base_url);
        let mut host = test_host(&fixture).await;
        if case == "fixed" {
            host.switch_agent(Some("coach".into()));
        }
        let id = host.session_id;
        let db = host.runtime.repository.clone();
        let row = db.get_session(id).unwrap().unwrap();
        let ticket = choose(&mut host, "test-cheap", 3).await;
        let path = crate::runtime::database_path(&fixture.paths);
        let client = rusqlite::Connection::open(&path).unwrap();
        let original = host.runtime.snapshot_manager.clone();
        match case {
            "busy" => host.state.busy = true,
            "detached" => {
                let other = fixture.state_root.join("other.db");
                let _other_db = SqliteRepository::open(&other).unwrap();
                host.runtime.snapshot_manager =
                    opencode_storage::snapshots::GitSnapshotManager::new(
                        host.runtime.workspace_root.clone(),
                        fixture.state_root.clone(),
                        other,
                    )
                    .unwrap();
            }
            "write" => {
                client
                    .execute_batch(
                        "CREATE TRIGGER reject_pick BEFORE INSERT ON session_efforts
                         BEGIN SELECT RAISE(IGNORE); END;",
                    )
                    .unwrap();
            }
            "owner" => {
                db.set_session_agent(id, Some("coach")).unwrap();
            }
            "duplicate model" => {
                let catalog = &mut host.runtime.loaded.catalog;
                let duplicate = catalog.model("test-cheap").unwrap().clone();
                catalog.models.push(duplicate);
            }
            "duplicate provider" => {
                let catalog = &mut host.runtime.loaded.catalog;
                let duplicate = catalog.provider("anthropic").unwrap().clone();
                catalog.providers.push(duplicate);
            }
            "disk collision" => {
                let file = fixture.paths.model_catalog.as_ref().unwrap();
                let mut text = std::fs::read_to_string(file).unwrap();
                text.push_str("\n[[models]]\nid='test-cheap'\nprovider='anthropic'\ncontext_window=8192\nmax_output=256\n");
                std::fs::write(file, text).unwrap();
            }
            #[cfg(unix)]
            "linked catalog" => {
                let file = fixture.paths.model_catalog.as_ref().unwrap();
                let moved = file.with_extension("moved");
                std::fs::rename(file, &moved).unwrap();
                std::os::unix::fs::symlink(&moved, file).unwrap();
            }
            "catalog" => {
                let file = fixture.paths.model_catalog.as_ref().unwrap();
                let text = std::fs::read_to_string(file).unwrap();
                std::fs::write(file, text.replace("max_output = 8192", "max_output = 4096"))
                    .unwrap();
            }
            "new chat" => host.new_session(),
            "history" => {
                client
                    .execute(
                        "UPDATE sessions SET created_at=created_at+1 WHERE id=?1",
                        [id.to_string()],
                    )
                    .unwrap();
            }
            _ => {}
        }
        host.execute_effect(ticket.clone()).await;
        match case {
            "busy" => host.state.busy = false,
            "detached" => host.runtime.snapshot_manager = original,
            "write" => client.execute_batch("DROP TRIGGER reject_pick;").unwrap(),
            "owner" => {
                db.set_session_agent(id, None).unwrap();
            }
            "new chat" => host.load_session(id).await,
            "history" => {
                client
                    .execute(
                        "UPDATE sessions SET created_at=?1 WHERE id=?2",
                        rusqlite::params![row.created_at, id.to_string()],
                    )
                    .unwrap();
            }
            _ => {}
        }
        host.execute_effect(ticket).await;
        assert_eq!(
            db.get_session(id).unwrap().unwrap().model_id,
            row.model_id,
            "{case}"
        );
        assert_eq!(host.runtime.model.id, "test-model", "{case}");
        assert_eq!(host.runner.config().reasoning_effort, Some(Low), "{case}");
        assert_eq!(
            db.session_effort(&row, "build", "test-model").unwrap(),
            None
        );
        assert!(provider.turn_requests().is_empty());
    }
    provider.shutdown();
}

#[tokio::test]
async fn combined_model_effort_respects_a_temporary_project_override_and_an_automatic_primary() {
    let provider = MockAnthropic::start().await;
    for project in [false, true] {
        let fixture = variant_fixture(&provider.base_url);
        fixture.write_project_agent("writer", "---\nmode: primary\ntools: read\n---\nReview.");
        if project {
            let config = std::fs::read_to_string(&fixture.paths.project_config).unwrap();
            fixture.write_workspace_file(
                "opencode.toml",
                &format!("reasoning_effort = 'low'\n{config}"),
            );
        }
        let mut host = test_host(&fixture).await;
        host.switch_agent(Some("writer".into()));
        let ticket = choose(&mut host, "test-cheap", 3).await;
        host.execute_effect(ticket).await;
        let row = host.current_session_record().unwrap();
        let db = host.runtime.repository.clone();
        assert_eq!(row.model_id, "test-cheap");
        assert_eq!(
            db.get_session_agent(row.id).unwrap().as_deref(),
            Some("writer")
        );
        assert_eq!(host.runner.config().reasoning_effort, Some(High));
        assert_eq!(
            db.session_effort(&row, "writer", "test-cheap").unwrap(),
            (!project).then_some(Some(High))
        );
        host.new_session();
        assert_eq!(host.runner.config().reasoning_effort, Some(Low));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
