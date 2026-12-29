use super::*;
use crate::tui::thumbnail::animation::video::tests::{CLIP, SILENT};

fn shortcut(n: u8) -> Event {
    Event::Key(KeyEvent::new(KeyCode::F(n), KeyModifiers::SHIFT))
}

async fn staged(fixture: &TuiFixture, mini: Option<usize>, clip: &str) -> Host {
    let mut host = test_host(fixture).await;
    host.state.mini_replay = mini;
    let path = fixture.workspace.join("reviewed.mp4");
    std::fs::write(&path, opencode_core::decode_base64(clip).unwrap()).unwrap();
    submit_draft(&mut host, "/attach reviewed.mp4").await;
    assert_eq!(host.state.pending_files.iter().count(), 1);
    std::fs::remove_file(&path).unwrap();
    host.state.composer.set_text("draft");
    workspace_shortcut(&mut host, 'i').await;
    display(&mut host, 110, 26);
    host.handle_terminal_event(play_key(' ')).await;
    let result = next_animation(&mut host).await;
    host.handle_background(result).await;
    host
}

const PROFILE: &str = r#"{"keybinds":{
    "media.pip.toggle":["<leader>p","f5","<leader>t"],
    "media.pip.expand":"<leader>o",
    "media.pip.close":"<leader>c"
}}"#;

async fn prefix(host: &mut Host) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('x'),
        KeyModifiers::CONTROL,
    )))
    .await;
}

async fn dock_profile(host: &mut Host) {
    host.state.keymap = serde_json::from_str(PROFILE).unwrap();
    assert!(display(host, 110, 26).contains("P PiP"));
    host.handle_terminal_event(play_key('p')).await;
    let screen = display(host, 110, 26);
    for label in [
        "Ctrl+X P",
        "Ctrl+X O Full",
        "Ctrl+X C Close",
        "Shift+F4 Move",
    ] {
        assert!(screen.contains(label), "missing {label} in {screen}");
    }
    assert!(!screen.contains("Shift+F5 Pause") && !screen.contains("Shift+F7 Close"));
}

#[tokio::test]
async fn pip_profile_uses_live_keys_only_for_the_visible_movie() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    for mini in [None, Some(0)] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = staged(&fixture, mini, CLIP).await;
        dock_profile(&mut host).await;
        prefix(&mut host).await;
        let guide = host.state.leader_controls();
        assert!(!guide.contains(&("T".into(), "tabs")));
        assert!(guide.contains(&("M".into(), "models")));
        assert!(host.state.leader_pending());
        assert!(host.state.pip.is_some());
        host.handle_terminal_event(play_key('p')).await;
        assert!(!host.state.leader_pending());
        assert!(display(&mut host, 110, 26).contains("Ctrl+X P Play"));
        host.handle_terminal_event(shortcut(5)).await;
        assert!(display(&mut host, 110, 26).contains("Ctrl+X P Play"));
        host.handle_terminal_event(Event::Key(KeyEvent::from(KeyCode::F(5))))
            .await;
        assert!(display(&mut host, 110, 26).contains("Ctrl+X P Pause"));
        prefix(&mut host).await;
        host.handle_terminal_event(play_key('o')).await;
        assert!(matches!(host.state.overlay, Overlay::Media(_)));
        dock_profile(&mut host).await;
        prefix(&mut host).await;
        host.handle_terminal_event(play_key('c')).await;
        assert!(host.state.overlay.is_none() && host.state.pip.is_none());
        assert!(host.state.leader_controls().contains(&("T".into(), "tabs")));
        assert_eq!(host.state.composer.text(), "draft");
        assert_eq!(host.state.pending_files.iter().count(), 1);
        assert!(host.state.composer.history().is_empty());
        assert!(host.bg_rx.try_recv().is_err());
        assert!(!fixture.workspace.join("reviewed.mp4").exists());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn pip_profile_discards_stale_direct_and_leader_keys_without_falling_through() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    for change in 0..7 {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = staged(&fixture, (change % 2 == 0).then_some(0), CLIP).await;
        dock_profile(&mut host).await;
        if change != 0 {
            prefix(&mut host).await;
        }
        let mut key = KeyEvent::from(KeyCode::Char('p'));
        match change {
            0 => {
                key = KeyEvent::from(KeyCode::F(5));
                host.state.transcript_epoch += 1;
            }
            1 => host.state.transcript_epoch += 1,
            2 => host.state.keymap = Default::default(),
            3 => key.kind = KeyEventKind::Repeat,
            4 => host.state.pip.as_mut().unwrap().painted = None,
            6 => host.checkout_owner = std::sync::Arc::new(()),
            _ => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
        }
        host.handle_terminal_event(Event::Key(key)).await;
        assert!(host.state.overlay.is_none(), "{change}");
        if matches!(change, 3 | 4) {
            assert!(
                display(&mut host, 110, 26).contains("Ctrl+X P Pause"),
                "{change}"
            );
        } else {
            assert!(host.state.pip.is_none(), "{change}");
        }
        assert_eq!(host.state.composer.text(), "draft", "{change}");
        assert!(host.state.composer.history().is_empty());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn pip_moves_the_painted_movie_and_clock_without_stealing_prompt_keys() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    for mini in [None, Some(0)] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = staged(&fixture, mini, CLIP).await;
        host.handle_terminal_event(play_key('p')).await;
        assert!(matches!(host.state.overlay, Overlay::Media(_)));
        let before = display(&mut host, 110, 26);
        assert!(before.contains("P PiP"), "{before}");
        host.handle_terminal_event(play_key('l')).await;
        host.handle_terminal_event(play_key('.')).await;
        let Overlay::Media(menu) = &host.state.overlay else {
            panic!()
        };
        let first = std::ptr::from_ref(menu.motion.frame().unwrap());
        host.handle_terminal_event(play_key('p')).await;
        assert!(host.state.overlay.is_none());
        let screen = display(&mut host, 110, 26);
        assert!(
            screen.contains("PiP") && screen.contains("0:00.2/0:01.0"),
            "{screen}"
        );
        assert!(
            screen.contains("Loop") && screen.contains("Shift+F5 Play"),
            "{screen}"
        );
        for key in ['p', ' ', 'm', 'l', '0', '.', ','] {
            host.handle_terminal_event(play_key(key)).await;
        }
        assert_eq!(host.state.composer.text(), "draftp ml0.,");
        host.handle_terminal_event(shortcut(5)).await;
        let screen = display(&mut host, 110, 26);
        assert!(screen.contains("Shift+F5 Pause"), "{screen}");
        host.handle_terminal_event(shortcut(6)).await;
        let screen = display(&mut host, 110, 26);
        assert!(
            screen.contains("Space pause · 0:00.2/0:01.0 · Silent · Loop"),
            "{screen}"
        );
        let Overlay::Media(menu) = &host.state.overlay else {
            panic!()
        };
        assert_eq!(first, std::ptr::from_ref(menu.motion.frame().unwrap()));
        host.handle_terminal_event(play_key('p')).await;
        display(&mut host, 110, 26);
        host.handle_terminal_event(shortcut(7)).await;
        assert!(host.state.animation_deadline().is_none());
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "draftp ml0.,");
        assert_eq!(host.state.pending_files.iter().count(), 1);
        assert!(host.bg_rx.try_recv().is_err());
        assert!(!fixture.workspace.join("reviewed.mp4").exists());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

async fn dock(host: &mut Host) {
    let before = display(host, 110, 26);
    assert!(before.contains("P PiP"), "{before}");
    host.handle_terminal_event(play_key('p')).await;
    assert!(host.state.pip.is_some());
    let after = display(host, 110, 26);
    assert!(after.contains("Shift+F7 Close"), "{after}");
}

#[tokio::test]
async fn pip_rejects_unpainted_buffered_controls_and_conflicting_keymaps() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    for mini in [None, Some(0)] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = staged(&fixture, mini, SILENT).await;
        let available = crate::tui::media::audio::available();
        host.handle_terminal_event(Event::Key(KeyEvent::from(KeyCode::Up)))
            .await;
        let tiny = display(&mut host, 56, 20);
        assert!(!tiny.contains("P PiP"));
        host.handle_terminal_event(play_key('p')).await;
        assert!(matches!(host.state.overlay, Overlay::Media(_)));
        display(&mut host, 110, 26);
        let mut repeat = KeyEvent::from(KeyCode::Char('p'));
        repeat.kind = KeyEventKind::Repeat;
        host.handle_terminal_event(Event::Key(repeat)).await;
        host_key_plain(&mut host, KeyCode::Char('p')).await;
        assert!(host.state.pip.is_none());
        host.state.keymap = serde_json::from_str(r#"{"session.list":"shift+f5"}"#).unwrap();
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Char('P'),
            KeyModifiers::SHIFT,
        )))
        .await;
        assert!(host.state.picker_barrier);
        host.handle_terminal_event(shortcut(7)).await;
        host.handle_terminal_event(Event::Key(KeyEvent::from(KeyCode::Enter)))
            .await;
        assert!(host.state.pip.is_some());
        assert_eq!(host.state.composer.text(), "draft");
        let screen = display(&mut host, 110, 26);
        assert!(screen.contains("Ctrl+⇧+F5 Pause"), "{screen}");
        assert!(!screen.contains("M unmute"));
        if available {
            assert!(screen.contains("Muted · 65%"), "{screen}");
        }
        host.handle_terminal_event(shortcut(6)).await;
        let screen = display(&mut host, 110, 26);
        if available {
            assert!(screen.contains("M unmute · 65%"), "{screen}");
        }
        dock(&mut host).await;
        host.handle_terminal_event(shortcut(5)).await;
        assert!(matches!(host.state.overlay, Overlay::Sessions { .. }));
        assert!(host.state.pip.is_none());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn pip_retires_immediately_on_owner_preview_or_prompt_loss() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    for mini in [None, Some(0)] {
        for case in [
            "blur",
            "resize",
            "missed",
            "tab",
            "files",
            "modal",
            "permission",
            "secret",
            "epoch",
            "turn",
            "model",
            "agent",
        ] {
            let fixture = TuiFixture::new(&endpoint.base_url);
            let mut host = staged(&fixture, mini, CLIP).await;
            dock(&mut host).await;
            let id = host.session_id;
            match case {
                "blur" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                }
                "resize" => {
                    host.handle_terminal_event(Event::Resize(109, 26)).await;
                }
                "missed" => {
                    display(&mut host, 111, 26);
                }
                "tab" => host.state.session_id = Some(Uuid::new_v4()),
                "files" => assert!(host.state.pending_files.remove(0)),
                "modal" => {
                    host.handle_terminal_event(Event::Key(KeyEvent::from(KeyCode::F(1))))
                        .await;
                }
                "permission" => host.state.present_permission(PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: id,
                    action: PermissionAction::Read,
                    target: "file".into(),
                    description: None,
                }),
                "secret" => host.state.present_secret_request(PendingSecretRequest {
                    id: Uuid::new_v4(),
                    session_id: id,
                    call_id: "env".into(),
                    created_at: 1,
                    name: "TEST_KEY".into(),
                    reason: None,
                    scope: EnvSecretScope::Project,
                }),
                "epoch" => host.state.transcript_epoch += 1,
                "turn" => host.state.busy = true,
                "model" => host.state.model_id.push_str("-changed"),
                _ => host.state.active_agent = Some("other".into()),
            }
            if matches!(
                case,
                "blur" | "resize" | "missed" | "permission" | "secret" | "modal"
            ) {
                assert!(host.state.pip.is_none(), "{case}");
            } else {
                assert!(host.advance_media(Instant::now()), "{case}");
            }
            assert!(host.state.animation_deadline().is_none(), "{case}");
            assert!(
                !display(&mut host, 110, 26).contains("Shift+F7 Close"),
                "{case}"
            );
            assert_eq!(host.state.composer.text(), "draft", "{case}");
        }
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn pip_paused_recording_is_private_and_rechecked_after_archive_deletion_or_revision() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    for mini in [None, Some(1)] {
        for case in ["archive", "delete", "changed", "edited"] {
            let fixture = TuiFixture::new(&endpoint.base_url);
            let mut host = test_host(&fixture).await;
            let id = host.session_id;
            let row = host.runtime.repository.get_session(id).unwrap().unwrap();
            let sent = Message::new(
                id,
                Role::User,
                vec![MessagePart::recording(
                    "video/mp4",
                    CLIP,
                    Some("private.mp4".into()),
                )],
                1,
            );
            host.runtime.repository.append_message(&sent).unwrap();
            host.state.mini_replay = mini;
            host.state.begin_session(&row, &[sent]);
            submit_draft(&mut host, "/media").await;
            display(&mut host, 110, 26);
            host.handle_terminal_event(play_key(' ')).await;
            let result = next_animation(&mut host).await;
            host.handle_background(result).await;
            host.handle_terminal_event(play_key(' ')).await;
            dock(&mut host).await;
            assert!(host.state.composer.is_empty());
            assert!(!host.state.has_files());
            let mut public =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 26)).unwrap();
            public
                .draw(|frame| render::draw(frame, &host.state))
                .unwrap();
            let screen: String = public
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(!screen.contains("PiP") && !screen.contains("Shift+F7 Close"));
            let next = host.state.animation_deadline().unwrap();
            match case {
                "archive" => host
                    .runtime
                    .repository
                    .set_session_archived(id, true)
                    .unwrap(),
                "delete" => assert!(host.runtime.repository.delete_session(id).unwrap()),
                "changed" => {
                    host.runtime
                        .repository
                        .append_message(&Message::text(id, Role::Assistant, "new", 2))
                        .unwrap();
                }
                _ => {
                    *host.state.transcript.last_mut().unwrap() = TranscriptEntry::User {
                        text: "edited".into(),
                    }
                }
            }
            if case == "archive" || case == "edited" {
                host.handle_terminal_event(shortcut(6)).await;
                assert!(host.state.overlay.is_none());
            } else {
                assert!(host.advance_media(next));
            }
            assert!(host.state.pip.is_none(), "{case}");
            assert!(host.state.animation_deadline().is_none());
            assert!(!fixture.workspace.join("private.mp4").exists());
        }
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

use crossterm::event::{
    MouseButton::Left,
    MouseEvent,
    MouseEventKind::{self, Down, Drag, Up},
};
use ratatui::layout::Rect;

fn mouse(kind: MouseEventKind, rect: Rect) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column: rect.x,
        row: rect.y,
        modifiers: KeyModifiers::NONE,
    })
}

async fn click(host: &mut Host, rect: Rect) {
    host.handle_terminal_event(mouse(Down(Left), rect)).await;
    host.handle_terminal_event(mouse(Up(Left), rect)).await;
}

fn painted(host: &Host) -> crate::tui::media::pip::Paint {
    host.state.pip.as_ref().unwrap().painted.unwrap()
}

#[tokio::test]
async fn pip_clicks_drag_and_seek_require_current_screen_and_matching_release() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    for mini in [None, Some(0)] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = staged(&fixture, mini, CLIP).await;
        host.state.view.mouse_capture = true;
        dock(&mut host).await;
        let frame = painted(&host);
        assert!(frame.area.x > 50 && frame.area.bottom() < 26);
        let [pause, full, _, close] = frame.buttons;
        host.handle_terminal_event(mouse(Up(Left), full)).await;
        host.handle_terminal_event(mouse(Down(Left), close)).await;
        host.handle_terminal_event(mouse(Up(Left), pause)).await;
        host.handle_terminal_event(mouse(Down(Left), close)).await;
        host.handle_terminal_event(play_key('!')).await;
        host.handle_terminal_event(mouse(Up(Left), close)).await;
        assert!(painted(&host).playing);
        click(&mut host, pause).await;
        display(&mut host, 110, 26);
        assert!(!painted(&host).playing);
        let track = frame.track;
        let seek = Rect {
            x: track.right() - 1,
            ..track
        };
        click(&mut host, seek).await;
        assert!(display(&mut host, 110, 26).contains("0:00.7/0:01.0"));
        click(&mut host, frame.repeat).await;
        assert!(display(&mut host, 110, 26).contains("Loop"));
        click(&mut host, pause).await;
        display(&mut host, 110, 26);
        assert!(painted(&host).playing);
        host.handle_terminal_event(mouse(Down(Left), frame.area))
            .await;
        let left = Rect { x: 3, ..frame.area };
        host.handle_terminal_event(mouse(Drag(Left), left)).await;
        host.handle_terminal_event(mouse(Up(Left), left)).await;
        display(&mut host, 110, 26);
        let moved = painted(&host);
        assert!(moved.area.x < 30 && moved.area.right() <= frame.area.x);
        host.handle_terminal_event(mouse(Up(Left), close)).await;
        assert!(host.state.pip.is_some());
        host.handle_terminal_event(shortcut(4)).await;
        display(&mut host, 110, 26);
        assert_eq!(painted(&host).area, frame.area);
        click(&mut host, full).await;
        assert!(matches!(host.state.overlay, Overlay::Media(_)));
        dock(&mut host).await;
        click(&mut host, close).await;
        assert!(host.state.pip.is_none());
        assert_eq!(host.state.composer.text(), "draft!");
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn pip_pointer_cannot_open_audio_or_act_after_archive() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = staged(&fixture, None, SILENT).await;
    host.state.view.mouse_capture = true;
    display(&mut host, 110, 26);
    host.handle_terminal_event(play_key(' ')).await;
    host.handle_terminal_event(play_key('m')).await;
    dock(&mut host).await;
    let frame = painted(&host);
    assert!(!frame.playing);
    click(&mut host, frame.buttons[0]).await;
    let screen = display(&mut host, 110, 26);
    if crate::tui::media::audio::available() {
        assert!(
            !painted(&host).playing && screen.contains("Volume 60%"),
            "{screen}"
        );
        host.handle_terminal_event(shortcut(5)).await;
        // The test binary substitutes a failed device for any hardware.
        let screen = display(&mut host, 110, 26);
        assert!(
            painted(&host).playing && screen.contains("Audio unavailable"),
            "{screen}"
        );
    } else {
        assert!(
            painted(&host).playing && screen.contains("Silent"),
            "{screen}"
        );
    }
    host.handle_terminal_event(mouse(Down(Left), frame.buttons[1]))
        .await;
    host.runtime
        .repository
        .set_session_archived(host.session_id, true)
        .unwrap();
    host.handle_terminal_event(mouse(Up(Left), frame.buttons[1]))
        .await;
    assert!(host.state.overlay.is_none());
    assert!(host.state.pip.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
