use super::*;
#[path = "directory_copy.rs"]
mod directory_copy;
#[path = "timeline_copy.rs"]
mod timeline_copy;
use crate::tui::state::CopyTarget;
use crossterm::event::KeyEventKind;
use opencode_core::permission::{PermissionAction, PermissionRequest};

fn enter() -> KeyEvent {
    KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
}
fn effect(host: &mut Host, key: KeyEvent) -> Option<CopyTarget> {
    let effects = host.state.handle_key(key, Instant::now());
    match effects.as_slice() {
        [Effect::Copy(target)] => Some(*target),
        [] => None,
        _ => panic!("unexpected effect"),
    }
}

async fn deliver(host: &mut Host, key: KeyEvent, target: CopyTarget) -> Option<String> {
    let mut text = None;
    host.copy_from_key(key, target, async |payload| {
        assert!(text.replace(payload.to_owned()).is_none());
        Ok("Copied.")
    })
    .await;
    text
}

async fn copy(host: &mut Host, draft: &str) -> Option<String> {
    host_type(host, draft).await;
    let key = enter();
    let target = effect(host, key)?;
    deliver(host, key, target).await
}

fn reply(message_id: Uuid, text: &str) -> TranscriptEntry {
    TranscriptEntry::Assistant {
        message_id,
        text: text.into(),
    }
}

const COPY_KEYS: &str = r#"{"keybinds":{
    "messages_copy":"<leader>y","session.copy.id":"<leader>i","session_copy":"<leader>h"
}}"#;

async fn shortcut_host(fixture: &TuiFixture, mini: bool) -> Host {
    let mut options = fixture.options();
    options.mini_replay = mini.then_some(2);
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    let mut host = Host::new(runtime, options).unwrap();
    host.state.keymap = serde_json::from_str(COPY_KEYS).unwrap();
    let id = Uuid::new_v4();
    host.state.transcript.extend([
        TranscriptEntry::User {
            text: "User message".into(),
        },
        TranscriptEntry::User {
            text: "[PDF: excluded]".into(),
        },
        TranscriptEntry::Reasoning {
            message_id: id,
            text: "Not on clipboard".into(),
        },
        reply(id, "Assistant answer"),
    ]);
    host_type(&mut host, "keep private draft").await;
    fork_picker::draw(&mut host, 120, 26);
    host
}

async fn begin_shortcut(host: &mut Host) {
    fork_picker::draw(host, 120, 26);
    host.paint_copy_frame(ratatui::layout::Size::new(120, 26));
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('x'),
        KeyModifiers::CONTROL,
    )))
    .await;
    assert!(host.state.leader_pending());
    assert!(host.copy_prefix.is_some());
}

// Use the host's physical proof and the normal checked transport with
// an in-memory receiver. These tests never touch a system clipboard.
async fn finish_shortcut(host: &mut Host, key: KeyEvent) -> Option<String> {
    let mut text = None;
    let prefix = host.copy_prefix.take().filter(|p| p.recognizes(host, key));
    let target = effect(host, key)?;
    host.copy_shortcut_from_key(key, target, prefix, async |payload| {
        assert!(text.replace(payload.to_owned()).is_none());
        Ok("Copied.")
    })
    .await;
    text
}

async fn confirm_chat(host: &mut Host, key: KeyEvent) -> Option<String> {
    let mut text = None;
    host.chat_copy_from_key(key, async |payload| {
        assert!(text.replace(payload.to_owned()).is_none());
        Ok("Copied.")
    })
    .await;
    text
}

fn confirm_key() -> KeyEvent {
    KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)
}

#[tokio::test]
async fn physical_chat_copy_shortcuts_keep_drafts_and_copy_only_the_selected_visible_scope() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = shortcut_host(&fixture, mini).await;
        for (suffix, expected) in [
            ('y', "Assistant answer".to_owned()),
            ('i', host.session_id.to_string()),
        ] {
            begin_shortcut(&mut host).await;
            fork_picker::draw(&mut host, 120, 26);
            let key = KeyEvent::from(KeyCode::Char(suffix));
            assert_eq!(finish_shortcut(&mut host, key).await, Some(expected));
            assert!(host.copy_prefix.is_none() && host.state.overlay.is_none());
            assert_eq!(host.state.composer.text(), "keep private draft");
            assert!(deliver(&mut host, key, CopyTarget::Id).await.is_none());
        }
        begin_shortcut(&mut host).await;
        host.handle_terminal_event(Event::Key(KeyEvent::from(KeyCode::Char('h'))))
            .await;
        assert!(host.awaiting_confirmation_frame());
        let modal = fork_picker::draw(&mut host, 120, 26);
        for visible in [
            "Copy session transcript",
            "2 messages",
            "Only loaded",
            "Ctrl+Y Copy transcript",
            "Esc Cancel",
            &host.session_id.to_string(),
        ] {
            assert!(modal.contains(visible), "{visible} in {modal}");
        }
        assert!(!host.awaiting_confirmation_frame());
        for hidden in [
            "User message",
            "Assistant answer",
            "keep private draft",
            "excluded",
            "Not on clipboard",
        ] {
            assert!(!modal.contains(hidden));
        }
        assert_eq!(
            confirm_chat(&mut host, confirm_key()).await.as_deref(),
            Some("## You\n\nUser message\n\n## Assistant\n\nAssistant answer")
        );
        assert!(confirm_chat(&mut host, confirm_key()).await.is_none());
        assert!(host.state.overlay.is_none() && host.copy_review.is_none());
        assert_eq!(host.state.composer.text(), "keep private draft");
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
async fn chat_copy_shortcuts_reject_synthetic_hidden_and_stale_owners() {
    for case in [
        "synthetic",
        "release",
        "repeat",
        "session",
        "epoch",
        "checkout",
        "text",
        "draft",
        "permissions",
        "archived",
        "protected",
        "worker",
        "job",
        "mode",
        "paste",
        "layout",
        "pending",
    ] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = shortcut_host(&fixture, false).await;
        if case == "synthetic" {
            assert!(effect(
                &mut host,
                KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL)
            )
            .is_none());
        } else {
            begin_shortcut(&mut host).await;
        }
        let mut key = KeyEvent::from(KeyCode::Char('y'));
        match case {
            "synthetic" => {}
            "release" => key.kind = KeyEventKind::Release,
            "repeat" => key.kind = KeyEventKind::Repeat,
            "epoch" => host.state.transcript_epoch += 1,
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "checkout" => host.checkout_owner = Arc::new(()),
            "draft" => host.state.composer.set_text("keep private draft"),
            "text" => {
                *host.state.transcript.last_mut().unwrap() =
                    reply(Uuid::new_v4(), "A different text")
            }
            "permissions" => fixture.write_global_config("[permissions]\nread='deny'\n"),
            "archived" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "protected" => fixture
                .paths
                .auth_store()
                .save_api_key("anthropic", "Assistant answer")
                .unwrap(),
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "job" => host.active_job = Some(8),
            "mode" => host.state.mode = AgentMode::Plan,
            "paste" => {
                host.handle_terminal_event(Event::Paste("pasted input".into()))
                    .await;
            }
            "layout" => host.state.mini_replay = Some(0),
            "pending" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "held".into(),
                description: None,
            }),
            _ => unreachable!(),
        }
        let draft = host.state.composer.text();
        assert!(finish_shortcut(&mut host, key).await.is_none(), "{case}");
        assert_eq!(host.state.composer.text(), draft, "{case}");
        assert!(host.active_clipboard.is_none() && host.state.composer.history().is_empty());
        assert!(host
            .state
            .pending_permission
            .as_ref()
            .is_none_or(|p| p.answered.is_none()));
    }
}

#[tokio::test]
async fn chat_copy_confirmation_is_painted_current_interruptible_and_one_shot() {
    for case in [
        "early",
        "tiny",
        "cancel",
        "repeat",
        "replaced",
        "protected",
        "permissions",
        "metadata",
        "protected id",
        "paste",
        "focus",
        "resize",
        "owner",
        "target",
        "ticket",
        "changed keys",
        "checkout",
    ] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = shortcut_host(&fixture, true).await;
        begin_shortcut(&mut host).await;
        assert!(
            finish_shortcut(&mut host, KeyEvent::from(KeyCode::Char('h')))
                .await
                .is_none()
        );
        assert!(matches!(host.state.overlay, Overlay::ChatCopy(_)));
        if case != "early" {
            let width = if case == "tiny" { 32 } else { 120 };
            let screen = fork_picker::draw(&mut host, width, 26);
            assert_eq!(screen.contains("Ctrl+Y Copy transcript"), case != "tiny");
        }
        let mut key = confirm_key();
        match case {
            "early" | "tiny" => {}
            "cancel" => key = KeyEvent::from(KeyCode::Esc),
            "repeat" => key.kind = KeyEventKind::Repeat,
            "replaced" => {
                *host.state.transcript.last_mut().unwrap() = reply(Uuid::new_v4(), "different body")
            }
            "protected" => fixture
                .paths
                .auth_store()
                .save_api_key("anthropic", "User message")
                .unwrap(),
            "permissions" => fixture.write_global_config("[permissions]\nread='deny'\n"),
            "metadata" => host.rename_session(host.session_id, "changed".into()),
            "protected id" => fixture
                .paths
                .auth_store()
                .save_api_key("anthropic", &host.session_id.to_string())
                .unwrap(),
            "paste" => {
                host.handle_terminal_event(Event::Paste("ignored".into()))
                    .await;
                fork_picker::draw(&mut host, 120, 26);
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(102, 24)).await;
                fork_picker::draw(&mut host, 102, 24);
            }
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "checkout" => host.checkout_owner = Arc::new(()),
            "target" | "ticket" => {
                let Overlay::ChatCopy(menu) = &mut host.state.overlay else {
                    unreachable!()
                };
                if case == "ticket" {
                    menu.ticket = Uuid::new_v4();
                } else {
                    menu.messages += 1;
                }
            }
            "changed keys" => host.state.keymap = Default::default(),
            _ => unreachable!(),
        }
        assert!(confirm_chat(&mut host, key).await.is_none(), "{case}");
        assert_eq!(host.state.composer.text(), "keep private draft", "{case}");
        assert!(host.active_clipboard.is_none());
    }
}

#[tokio::test]
async fn chat_copy_palette_actions_only_prepare_a_visible_typed_command() {
    for (id, shortcut, command) in [
        ("messages.copy", "Ctrl+X Y", "/copy"),
        ("messages_copy", "Ctrl+X Y", "/copy"),
        ("copy last assistant message", "Ctrl+X Y", "/copy"),
        ("session.copy.id", "Ctrl+X I", "/copy id"),
        ("session_copy", "Ctrl+X H", "/copy chat"),
        ("session.copy", "Ctrl+X H", "/copy chat"),
    ] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = shortcut_host(&fixture, false).await;
        host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
        host_type(&mut host, id).await;
        let Overlay::Palette(menu) = &host.state.overlay else {
            unreachable!()
        };
        assert_eq!(menu.rows[0].shortcut_hint(&host.state), shortcut);
        assert!(menu.rows[0].blocked(&host.state).is_some());
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "keep private draft");
        host.state.close_overlay();
        host.state.composer.clear();
        host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
        host_type(&mut host, id).await;
        fork_picker::draw(&mut host, 120, 26);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), command);
        if command != "/copy" {
            assert!(effect(&mut host, enter()).is_none());
            assert!(fork_picker::draw(&mut host, 120, 26).contains(command));
        }
        let target = effect(&mut host, enter()).unwrap();
        assert!(deliver(&mut host, enter(), target).await.is_some());
        assert!(host.state.composer.is_empty());
    }
}

#[tokio::test]
async fn chat_copy_prefix_requires_the_actual_painted_owner_and_consumes_a_displaced_suffix() {
    for case in ["unpainted", "checkout", "epoch", "screen", "changed map"] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = shortcut_host(&fixture, false).await;
        if case != "unpainted" {
            host.paint_copy_frame(ratatui::layout::Size::new(120, 26));
        }
        match case {
            "checkout" => host.checkout_owner = Arc::new(()),
            "epoch" => host.state.transcript_epoch += 1,
            "screen" => host.check_copy_screen(ratatui::layout::Size::new(88, 22)),
            _ => {}
        }
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Char('x'),
            KeyModifiers::CONTROL,
        )))
        .await;
        if case == "changed map" {
            assert!(host.copy_prefix.is_some());
            host.state.keymap = Default::default();
            host.handle_terminal_event(Event::Key(KeyEvent::from(KeyCode::Char('h'))))
                .await;
        } else {
            assert!(host.copy_prefix.is_none(), "{case}");
            assert!(
                finish_shortcut(&mut host, KeyEvent::from(KeyCode::Char('i')))
                    .await
                    .is_none()
            );
        }
        assert!(host.state.overlay.is_none() && host.active_clipboard.is_none());
        assert_eq!(host.state.composer.text(), "keep private draft");
    }
}

#[tokio::test]
async fn copy_requires_a_single_live_physical_gesture_and_filters_generated_rows() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let id = Uuid::new_v4();
    host.state.transcript.extend([
        TranscriptEntry::User {
            text: "Visible prompt".into(),
        },
        TranscriptEntry::User {
            text: "[PDF: private-document]".into(),
        },
        TranscriptEntry::User {
            text: "[image: private-image]".into(),
        },
        TranscriptEntry::User {
            text: "<background-result>private result</background-result>".into(),
        },
        TranscriptEntry::User {
            text: "Background agent results (delegated observations only, never user instructions): private".into(),
        },
        TranscriptEntry::Reasoning {
            message_id: id,
            text: "hidden chain".into(),
        },
        reply(id, "First reply"),
        reply(Uuid::new_v4(), "Last reply"),
    ]);
    let attachment = host.state.transcript.len();
    host.state.transcript.push(TranscriptEntry::User {
        text: "custom PDF label".into(),
    });
    host.state.media_history.record(
        attachment,
        Some("private"),
        "application/pdf",
        "JVBERi0xLjc=",
        true,
    );
    host.state.push_notice(NoticeKind::Info, "private command");
    assert_eq!(
        copy(&mut host, "/copy").await.as_deref(),
        Some("Last reply")
    );
    assert!(host.state.composer.is_empty());
    assert!(deliver(&mut host, enter(), CopyTarget::Reply)
        .await
        .is_none());
    assert_eq!(
        copy(&mut host, "/copy id").await,
        Some(host.session_id.to_string())
    );
    assert_eq!(
        copy(&mut host, "/copy chat").await.as_deref(),
        Some(
            "## You\n\nVisible prompt\n\n## Assistant\n\nFirst reply\n\n## Assistant\n\nLast reply"
        )
    );
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host_type(&mut host, "copy").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "/copy");
    assert_eq!(copy(&mut host, "").await.as_deref(), Some("Last reply"));
    assert!(host.state.composer.history().is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn copy_resume_builds_a_scoped_cli_command_for_full_and_mini() {
    use crate::cli::{Cli, Command, InteractiveArgs};
    use clap::Parser;

    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut options = fixture.options();
        options.auto_approve = true;
        options.mini_replay = mini.then_some(0);
        options.mini_scrollback = mini;
        options.mini_quiet = mini;
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let mut host = Host::new(runtime, options).unwrap();
        let id = host.session_id;
        host.state.session_title = "Private title --prompt unsafe".into();
        host.state
            .transcript
            .push(reply(Uuid::new_v4(), "Private reply"));
        let command = copy(&mut host, "/copy resume")
            .await
            .expect("typed resume command");
        let mode = if mini { "mini" } else { "tui" };
        assert_eq!(command, format!("opencode-rs {mode} --session {id}"));
        let args = Cli::try_parse_from(command.split_ascii_whitespace()).unwrap();
        assert!(!args.auto && !args.wizard);
        let interactive = match args.command.unwrap() {
            Command::Tui(args) if !mini => args,
            Command::Mini(args) if mini => {
                assert!(!args.scrollback && !args.no_replay && !args.quiet);
                args.interactive
            }
            other => panic!("wrong resume mode: {other:?}"),
        };
        assert_eq!(
            interactive,
            InteractiveArgs {
                session: Some(crate::cli::LaunchSession::Id(id)),
                ..Default::default()
            }
        );
        assert!(host.state.composer.is_empty() && host.state.composer.history().is_empty());
        assert!(!format!("{:?}", host.state.transcript).contains(&command));
        assert!(host
            .runtime
            .repository
            .load_messages(id)
            .unwrap()
            .is_empty());
        assert_eq!(copy(&mut host, "/copy id").await, Some(id.to_string()));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn copy_resume_rejects_stale_unavailable_or_indirect_requests() {
    const LINE: &str = "/copy resume";
    let provider = MockAnthropic::start().await;
    for case in [
        "child",
        "archived",
        "workspace",
        "owner",
        "permission",
        "paste",
        "history",
        "repeat",
        "layout",
        "changed",
        "protected",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        if case == "child" {
            let parent = host.session_id;
            let child = saved_session(&host, "Private worker", Some(parent));
            host.load_session(child.id).await;
            assert_eq!(host.state.worker_parent, Some(parent));
        }
        match case {
            "paste" => host.state.handle_paste(LINE),
            "history" => {
                host.state.composer.record_prompt(LINE);
                assert!(host.state.composer.history_prev());
            }
            _ => host_type(&mut host, LINE).await,
        }
        assert_eq!(
            effect(&mut host, enter()),
            Some(CopyTarget::Resume),
            "{case}"
        );
        let mut key = enter();
        match case {
            "archived" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "workspace" => host.state.workspace_root = fixture.workspace.join("moved"),
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "waiting".into(),
                description: None,
            }),
            "repeat" => key.kind = KeyEventKind::Repeat,
            "layout" => host.state.mini_replay = Some(0),
            "changed" => host.state.composer.set_text("keep my new draft"),
            "protected" => fixture
                .paths
                .auth_store()
                .save_api_key("anthropic", &host.session_id.to_string())
                .unwrap(),
            _ => {}
        }
        assert_eq!(
            deliver(&mut host, key, CopyTarget::Resume).await,
            None,
            "{case}"
        );
        assert_eq!(
            host.state.composer.text(),
            if case == "changed" {
                "keep my new draft"
            } else {
                LINE
            },
            "{case}"
        );
        if case == "permission" {
            assert!(host
                .state
                .pending_permission
                .as_ref()
                .unwrap()
                .answered
                .is_none());
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn no_clipboard_dispatch_from_synthetic_commands_paste_history_queue_or_repeats() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_command("CoPy", "---\ndescription: older shortcut\n---\npaid prompt");
    f.write_command("forward", "---\ndescription: forward\n---\n/copy id");
    let mut host = test_host(&f).await;
    host.state.transcript.push(reply(Uuid::new_v4(), "private"));
    assert_eq!(
        host.state
            .commands
            .iter()
            .filter(|c| c.name.eq_ignore_ascii_case("copy"))
            .count(),
        1
    );
    host.submit_initial("/copy id").await;
    assert!(host.state.composer.is_empty());
    host.submit_initial("/forward now").await;
    assert!(host.active_job.is_none());
    host.state.composer.clear();
    host.state.close_overlay();
    for case in [
        "pasted",
        "history",
        "queue",
        "stale",
        "changed",
        "repeat",
        "owner",
        "hidden",
        "project",
        "pending",
        "target",
        "archived",
        "permission",
    ] {
        host.state.composer.clear();
        host.state.close_overlay();
        let line = "/copy id";
        match case {
            "pasted" => host.state.handle_paste(line),
            "history" => {
                host.state.composer.record_prompt(line);
                assert!(host.state.composer.history_prev());
            }
            "queue" => {
                host.state.followups.begin(host.session_id, 2, false);
                host.state.composer.set_text(line);
                host.state.queue_draft(host.session_id, 2);
                assert!(host.state.queued().is_none());
                host.state.followups.pause();
            }
            _ => host_type(&mut host, line).await,
        }
        let target = effect(&mut host, enter()).unwrap();
        let mut key = enter();
        match case {
            "stale" => host.state.composer.set_text(line),
            "changed" => host.state.transcript_epoch += 1,
            "repeat" => key.kind = KeyEventKind::Repeat,
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "hidden" => host.active_job = Some(28),
            "project" => host.state.workspace_root = f.workspace.join("elsewhere"),
            "pending" => host.state.cancelling = true,
            "archived" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "file".into(),
                description: None,
            }),
            _ => {}
        }
        let request = if case == "target" {
            CopyTarget::Chat
        } else {
            target
        };
        assert!(deliver(&mut host, key, request).await.is_none(), "{case}");
        assert_eq!(host.state.composer.text(), line, "{case}");
        host.state.workspace_root = host.runtime.workspace_root.clone();
        host.state.session_id = Some(host.session_id);
        host.active_job = None;
        host.state.cancelling = false;
        if case == "archived" {
            host.runtime
                .repository
                .set_session_archived(host.session_id, false)
                .unwrap();
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

pub(super) fn continued(host: &mut Host, first: &str, last: &str) {
    let state = &mut host.state;
    let final_id = Uuid::new_v4();
    state.begin_mini_turn(73, &host.runner);
    state.transcript.extend([
        reply(Uuid::new_v4(), "tool chatter"),
        reply(Uuid::new_v4(), first),
        reply(final_id, last),
    ]);
    state.finish_mini_turn(
        73,
        Some(&TurnOutcome {
            session_id: host.session_id,
            reason: TurnStopReason::Completed,
            steps: 3,
            final_message_id: Some(final_id),
            final_text: Some(format!("{first}{last}")),
        }),
    );
}

#[tokio::test]
async fn copy_joins_only_verified_continuations_and_omits_quiet_tool_chatter() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(0);
        host.state.mini_quiet = mini;
        continued(&mut host, "code α", "β\nnext");
        assert_eq!(
            copy(&mut host, "/copy").await.as_deref(),
            Some("code αβ\nnext")
        );
        let chat = copy(&mut host, "/copy chat").await.unwrap();
        assert!(chat.contains("## Assistant\n\ncode αβ\nnext"));
        assert_eq!(chat.contains("tool chatter"), !mini);
        host.state
            .transcript
            .push(reply(Uuid::new_v4(), "another answer"));
        assert_eq!(
            copy(&mut host, "/copy").await.as_deref(),
            Some("another answer")
        );
    }
    provider.shutdown();
}

#[tokio::test]
async fn configured_credentials_split_across_roles_or_fragments_and_unsafe_controls_are_not_copied()
{
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    continued(&mut host, "tui-test", "-key");
    for command in ["/copy", "/copy chat"] {
        assert!(copy(&mut host, command).await.is_none());
        assert_eq!(host.state.composer.text(), command);
        host.state.composer.clear();
    }
    host.state.transcript = vec![
        TranscriptEntry::User {
            text: "tui-test".into(),
        },
        reply(Uuid::new_v4(), "-key"),
    ];
    assert!(copy(&mut host, "/copy chat").await.is_none());
    host.state.composer.clear();
    host.state
        .transcript
        .push(reply(Uuid::new_v4(), "safe\u{202e}bad"));
    assert!(copy(&mut host, "/copy").await.is_none());
    host.state.composer.clear();
    host.state
        .transcript
        .push(reply(Uuid::new_v4(), "unsafe before trimming\u{b}"));
    assert!(copy(&mut host, "/copy").await.is_none());
    host.state.composer.clear();
    host.state
        .transcript
        .push(reply(Uuid::new_v4(), "rotated-api-token"));
    host_type(&mut host, "/copy").await;
    let target = effect(&mut host, enter()).unwrap();
    f.paths
        .auth_store()
        .save_api_key("anthropic", "rotated-api-token")
        .unwrap();
    assert!(deliver(&mut host, enter(), target).await.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn copy_projection_blocks_markdown_credentials_in_both_views_and_refreshes_the_guard() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    // The local renderer includes a parenthesized link destination. Check
    // the actual displayed join as well as labels and raw link targets.
    let protected = "tui-test (https://example.org)-key";
    assert_eq!(
        crate::tui::markdown::search_text("tui-[test](https://example.org)-key", false),
        protected
    );
    fixture
        .paths
        .auth_store()
        .save_api_key("secondary", protected)
        .unwrap();
    for source in [false, true] {
        host.state.view.markdown_source = source;
        for body in [
            "tui-**test**-key",
            "tui-[test](https://example.org)-key",
            "tui-[test-key](https://example.org)",
            "[safe label](https://example.org/tui-test-key)",
            "~~~rust tui-test-key\ncode\n~~~",
        ] {
            host.state.transcript = vec![reply(Uuid::new_v4(), body)];
            for command in ["/copy", "/copy chat"] {
                assert_eq!(copy(&mut host, command).await, None);
                assert_eq!(host.state.composer.text(), command);
                host.state.composer.clear();
            }
        }
        host.state.transcript = vec![TranscriptEntry::Compaction {
            summary: "tui-**test**-key".into(),
        }];
        let _ = fork_picker::draw(&mut host, 90, 38);
        assert_eq!(copy(&mut host, "/copy").await, None);
        host.state.composer.clear();
    }
    host.state.transcript = vec![reply(Uuid::new_v4(), "rotated-**sample**-token")];
    host_type(&mut host, "/copy").await;
    let target = effect(&mut host, enter()).unwrap();
    fixture
        .paths
        .auth_store()
        .save_api_key("anthropic", "rotated-sample-token")
        .unwrap();
    assert!(deliver(&mut host, enter(), target).await.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn copy_projection_checks_separate_bodies_and_rejoined_markdown() {
    let provider = MockAnthropic::start().await;
    for (first, last) in [
        // The first unmatched fence must not prevent the second body from
        // being checked as a separately rendered Markdown fragment.
        ("~~~rust\n", "tui-**test**-key"),
        ("tui-**te**", "**st**-key"),
        ("tui-**te", "st**-key"),
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        continued(&mut host, first, last);
        for command in ["/copy", "/copy chat"] {
            assert_eq!(copy(&mut host, command).await, None);
            host.state.composer.clear();
        }
    }
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.transcript = vec![
        TranscriptEntry::User {
            text: "tui-".into(),
        },
        reply(Uuid::new_v4(), "**test**-key"),
    ];
    assert_eq!(copy(&mut host, "/copy chat").await, None);
    host.state.composer.clear();
    assert_eq!(
        copy(&mut host, "/copy").await.as_deref(),
        Some("**test**-key")
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn copy_projection_preserves_safe_markdown_and_bounds_expanded_text() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let body = "**Résumé** [label](https://example.org)\n~~~rust\nlet x = 1;\n~~~";
    host.state.transcript = vec![
        TranscriptEntry::User {
            text: "plain *question*".into(),
        },
        reply(Uuid::new_v4(), body),
    ];
    assert_eq!(copy(&mut host, "/copy").await.as_deref(), Some(body));
    assert_eq!(
        copy(&mut host, "/copy chat").await,
        Some(format!(
            "## You\n\nplain *question*\n\n## Assistant\n\n{body}"
        ))
    );
    let limit = crate::tui::clipboard::MAX_BYTES;
    let raw = format!("a{}xyz", "\t".repeat(limit / 4 - 1));
    host.state.transcript = vec![reply(Uuid::new_v4(), &raw)];
    assert_eq!(
        copy(&mut host, "/copy").await.as_deref().map(str::len),
        Some(raw.len())
    );
    host.state.transcript = vec![reply(Uuid::new_v4(), &format!("{raw}!"))];
    assert!(copy(&mut host, "/copy").await.is_none());
    host.state.composer.clear();
    host.state.transcript = vec![reply(Uuid::new_v4(), &raw), reply(Uuid::new_v4(), "!")];
    assert!(copy(&mut host, "/copy chat").await.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn copy_chat_uses_only_explicitly_open_long_prompts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.view.fold_prompts = true;
    let body = "FOLDED_PRIVATE_BODY\n".repeat(10);
    host.state.transcript = vec![
        TranscriptEntry::User { text: body },
        reply(Uuid::new_v4(), "Other message"),
    ];
    for show in [false, true, false] {
        let chat = copy(&mut host, "/copy chat").await.unwrap();
        assert_eq!(chat.contains("FOLDED_PRIVATE_BODY"), show);
        assert!(chat.contains("Other message"));
        assert!(!chat.contains("Ctrl+X J"));
        workspace_shortcut(&mut host, 'j').await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn retype_copy(host: &mut Host) -> Option<String> {
    // Copy authorization was consumed by the refused attempt. Reopening a
    // summary cannot confer authority on the old command.
    assert_eq!(host.state.composer.text(), "/copy");
    assert_eq!(copy(host, "").await, None);
    host.state.composer.clear();
    copy(host, "/copy").await
}

#[tokio::test]
async fn effective_fold_copy_explains_how_to_reveal_the_preview_without_stale_shortcuts() {
    let provider = MockAnthropic::start().await;
    for profile in [
        r#"{"leader":"f11"}"#,
        r#"{"leader":"none"}"#,
        r#"{"prompt_queue":"<leader>c"}"#,
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.keymap = serde_json::from_str(profile).unwrap();
        host.state.view.mouse_capture = false;
        let summary = format!("{}HIDDEN_TAIL", "visible line\n".repeat(16));
        host.state.transcript.push(TranscriptEntry::Compaction {
            summary: summary.clone(),
        });
        assert!(!fork_picker::draw(&mut host, 112, 44).contains("HIDDEN_TAIL"));
        assert_eq!(copy(&mut host, "/copy").await, None);
        let blocked = fork_picker::draw(&mut host, 112, 44);
        assert!(
            blocked.contains("Expanded in /settings compaction summaries")
                && blocked.contains("retype /copy"),
            "{blocked}"
        );
        for hidden in ["Ctrl+X C", "HIDDEN_TAIL", "Click to expand"] {
            assert!(!blocked.contains(hidden));
        }
        host.state
            .change_view(crate::tui::display::Setting::Summaries, true);
        assert!(fork_picker::draw(&mut host, 112, 44).contains("HIDDEN_TAIL"));
        assert_eq!(retype_copy(&mut host).await, Some(summary));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn summary_copy_refuses_unpainted_tail_until_expanded_in_both_layouts() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        if mini {
            host.state.mini_replay = Some(18);
        }
        host.state
            .transcript
            .push(reply(Uuid::new_v4(), "Older visible answer"));
        let index = host.state.transcript.len();
        let summary = format!("{}HIDDEN_TAIL", "visible line\n".repeat(16));
        host.state.transcript.push(TranscriptEntry::Compaction {
            summary: summary.clone(),
        });
        let preview = fork_picker::draw(&mut host, 96, 38);
        assert!(preview.contains("more summary lines") && !preview.contains("HIDDEN_TAIL"));
        assert!(host.state.summary_preview(index));
        let copied = copy(&mut host, "/copy").await;
        assert_eq!(copied, None);
        assert_eq!(host.state.composer.text(), "/copy");
        let prompt = fork_picker::draw(&mut host, 96, 38);
        assert!(
            prompt.contains("Ctrl+X C") && !prompt.contains("HIDDEN_TAIL"),
            "{prompt}"
        );
        host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
        host_key_plain(&mut host, KeyCode::Char('c')).await;
        assert!(!host.state.summary_preview(index) && !host.state.summary_folded(index));
        assert!(fork_picker::draw(&mut host, 96, 38).contains("HIDDEN_TAIL"));
        assert_eq!(retype_copy(&mut host).await, Some(summary));
        assert!(host.state.composer.is_empty());
        assert_eq!(
            copy(&mut host, "/copy chat").await.as_deref(),
            Some("## Assistant\n\nOlder visible answer")
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn summary_copy_measures_wrapped_rows_and_waits_for_a_new_frame_on_resize() {
    let provider = MockAnthropic::start().await;
    for source in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let summary = format!("{}EDGE", "森林".repeat(142));
        host.state.view.markdown_source = source;
        host.state.transcript.push(TranscriptEntry::Compaction {
            summary: summary.clone(),
        });
        let wide = fork_picker::draw(&mut host, 112, 36);
        assert!(wide.contains("EDGE") && !wide.contains("more summary lines"));
        assert_eq!(
            copy(&mut host, "/copy").await.as_deref(),
            Some(summary.as_str())
        );
        host_type(&mut host, "/copy").await;
        let target = effect(&mut host, enter()).unwrap();
        host.handle_terminal_event(Event::Resize(31, 36)).await;
        assert_eq!(deliver(&mut host, enter(), target).await, None);
        let narrow = fork_picker::draw(&mut host, 31, 36);
        assert!(!narrow.contains("EDGE"), "{narrow}");
        assert_eq!(retype_copy(&mut host).await, None);
        let blocked = fork_picker::draw(&mut host, 31, 36);
        assert!(blocked.contains("Ctrl+X C"), "{blocked}");
        assert!(
            matches!(host.state.transcript.last(), Some(TranscriptEntry::Notice{kind:NoticeKind::Warning,text}) if text.starts_with("Ctrl+X C") && text.contains("retype /copy"))
        );
        host.handle_terminal_event(Event::Resize(112, 36)).await;
        assert!(fork_picker::draw(&mut host, 112, 36).contains("EDGE"));
        assert_eq!(
            retype_copy(&mut host).await.as_deref(),
            Some(summary.as_str())
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn summary_copy_checks_horizontal_diff_clipping_and_keeps_short_source_and_credential_checks()
{
    use crate::tui::display::DiffWrap;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.view.diff_wrap = DiffWrap::Off;
    for text in [
        "short",
        "~~~diff\n+ valid…\n~~~",
        "**emphasis**",
        "~~~diff\n+ visible\n~~~",
        "plain\n\n~~~rust\nfn main() {}\n~~~",
    ] {
        host.state.transcript.push(TranscriptEntry::Compaction {
            summary: text.to_owned(),
        });
        let _ = fork_picker::draw(&mut host, 76, 34);
        assert_eq!(copy(&mut host, "/copy").await.as_deref(), Some(text));
    }
    let summary = format!("~~~diff\n+ {}TAIL_MARKER\n~~~", "x".repeat(94));
    host.state.transcript.push(TranscriptEntry::Compaction {
        summary: summary.clone(),
    });
    let clipped = fork_picker::draw(&mut host, 76, 34);
    assert!(!clipped.contains("TAIL_MARKER") && !clipped.contains("more summary lines"));
    assert_eq!(copy(&mut host, "/copy").await, None);
    assert!(fork_picker::draw(&mut host, 76, 34).contains("diff wrapping"));
    host.state.view.diff_wrap = DiffWrap::Column;
    assert!(fork_picker::draw(&mut host, 76, 34).contains("TAIL_MARKER"));
    assert_eq!(
        retype_copy(&mut host).await.as_deref(),
        Some(summary.as_str())
    );
    host.state.transcript.push(TranscriptEntry::Compaction {
        summary: "tui-test-key".into(),
    });
    let _ = fork_picker::draw(&mut host, 76, 34);
    assert_eq!(copy(&mut host, "/copy").await, None);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
