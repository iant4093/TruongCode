use super::*;
use crate::tui::completions::{BuiltinCommand, SlashCommandKind};
use crossterm::event::KeyEventKind;
use opencode_core::permission::{PermissionAction, PermissionRequest};

async fn palette(host: &mut Host) {
    host_key(host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("init");
    let Overlay::Palette(menu) = &host.state.overlay else {
        panic!("palette")
    };
    assert_eq!(menu.rows[0].command, "init");
}

#[tokio::test]
async fn init_prepares_one_editable_prompt_without_reading_sending_or_changing_modes() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file("AGENTS.md", "Preserve PRIVATE_EXISTING_RULES");
    let mut host = test_host(&fixture).await;
    for mini in [false, true] {
        host.state.mini_replay = mini.then_some(1);
        for mode in [AgentMode::Build, AgentMode::Plan, AgentMode::Explore] {
            host.state.mode = mode;
            let command = "/INIT 東京 @src/build";
            type_into(&mut host.state, command);
            assert!(host.state.overlay.is_none());
            let repeat =
                KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat);
            assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
            assert_eq!(host.state.composer.text(), command);
            assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
            let prompt = host.state.composer.text();
            assert!(prompt.contains("AGENTS.md") && prompt.contains("build and test commands"));
            assert!(prompt.ends_with("\n\n東京 @src/build"));
            assert!(!prompt.contains("PRIVATE_EXISTING_RULES"));
            assert_eq!(
                prompt.contains("Leave all files unchanged."),
                mode.is_read_only()
            );
            assert_eq!(prompt.contains("create or update"), !mode.is_read_only());
            assert_eq!(host.state.composer.cursor(), prompt.chars().count());
            assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
            assert_eq!(host.state.composer.text(), prompt);
            assert_eq!(host.state.mode, mode);
            assert!(host.state.overlay.is_none() && host.state.composer.history().is_empty());
            assert!(!host.state.busy && host.active_job.is_none() && host.active_excerpt.is_none());
            host.state.composer.undo_edit(false);
            assert_eq!(host.state.composer.text(), command);
            host.state.composer.undo_edit(true);
            assert_eq!(host.state.composer.text(), prompt);
            type_into(&mut host.state, " More detail.");
            assert_eq!(host.state.composer.text(), format!("{prompt} More detail."));
            host.state.composer.clear();
        }
    }
    assert_eq!(
        std::fs::read_to_string(fixture.workspace.join("AGENTS.md")).unwrap(),
        "Preserve PRIVATE_EXISTING_RULES"
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn init_completion_and_palette_match_and_refuse_an_occupied_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    type_into(&mut host.state, "/ini");
    assert!(host.state.init_selected());
    assert!(press_key(&mut host.state, KeyCode::Tab).is_empty());
    let prompt = host.state.composer.text();
    assert!(prompt.starts_with("Inspect this repository"));
    host.state.composer.clear();
    for action in ["completion", "palette"] {
        if action == "completion" {
            type_into(&mut host.state, "/init");
            assert!(host.state.init_selected());
        } else {
            palette(&mut host).await;
            assert!(rendered_screen(&host.state).contains("Draft AGENTS.md instructions"));
        }
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert_eq!(host.state.composer.text(), prompt);
        host.state.composer.clear();
    }
    host.state.composer.set_text("untouched");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    palette(&mut host).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "untouched");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(matches!(host.state.overlay, Overlay::Palette(_)));
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.composer.clear();
    palette(&mut host).await;
    host.state.transcript_epoch += 1;
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert!(host.state.composer.is_empty());
    assert!(!fixture.workspace.join("AGENTS.md").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn init_cannot_expand_from_paste_recall_template_stale_owner_or_media() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_command("bootstrap", "/init hidden template");
    fixture.write_workspace_file("keep.pdf", "%PDF-1.7\nunchanged\n%%EOF");
    let mut host = test_host(&fixture).await;
    let command = "/init check CI";
    host.submit_initial(command).await;
    assert!(host.state.composer.is_empty());
    host.execute_effect(Effect::SendPrompt(command.into()))
        .await;
    assert!(!host.state.busy && host.active_job.is_none());
    for source in [
        "paste",
        "prefix",
        "suffix",
        "recalled",
        "set",
        "busy",
        "epoch",
        "cursor",
        "multiline",
        "worker",
        "media",
        "owner",
    ] {
        host.state.close_overlay();
        host.state.composer.clear();
        match source {
            "paste" => host.state.handle_paste(command),
            "prefix" => {
                host.state.handle_paste("/in");
                type_into(&mut host.state, "it check CI");
            }
            "suffix" => {
                type_into(&mut host.state, "/init ");
                host.state.handle_paste("check CI");
            }
            "recalled" => {
                host.state.composer.record_prompt(command);
                host.state.composer.set_text("draft");
                assert!(host.state.composer.history_prev());
            }
            "set" => host.state.composer.set_text(command),
            _ => type_into(&mut host.state, command),
        }
        match source {
            "busy" => host.state.busy = true,
            "epoch" => host.state.transcript_epoch += 1,
            "cursor" => host.state.composer.move_left(),
            "multiline" => {
                host_key(&mut host, KeyCode::Enter, KeyModifiers::SHIFT).await;
                type_into(&mut host.state, "hidden");
            }
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "media" => {
                host.state
                    .pending_files
                    .append(&fixture.workspace.join("keep.pdf"))
                    .unwrap();
            }
            _ => {}
        }
        let before = host.state.composer.text();
        let cursor = host.state.composer.cursor();
        let batch = host.state.pending_files.batch_id();
        assert!(
            press_key(&mut host.state, KeyCode::Enter).is_empty(),
            "{source}"
        );
        assert_eq!(host.state.composer.text(), before, "{source}");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.pending_files.batch_id(), batch);
        assert!(host.state.take_direct_prompt().is_none());
        if source == "media" {
            assert!(host.state.pending_files.remove(0));
        }
        host.state.busy = false;
        host.state.worker_parent = None;
        host.state.session_id = Some(host.session_id);
    }
    host.state.composer.set_text("/bootstrap args");
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert_eq!(host.state.composer.text(), "/bootstrap args");
    host.state.composer.clear();
    palette(&mut host).await;
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "private".into(),
        description: None,
    });
    assert!(host.state.accept_palette().is_empty());
    assert!(host.state.composer.is_empty() && host.state.pending_permission.is_some());
    assert!(!fixture.workspace.join("AGENTS.md").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn init_keeps_handwritten_commands_and_aliases_in_charge() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_command(
        "init",
        "---\ndescription: Project setup\n---\nHandwritten $ARGUMENTS",
    );
    fixture.write_command("models", "Project models $ARGUMENTS");
    let mut host = test_host(&fixture).await;
    let rows = host
        .state
        .commands
        .iter()
        .filter(|c| c.name == "init")
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, SlashCommandKind::Custom);
    assert!(!host
        .state
        .commands
        .iter()
        .any(|c| c.kind == SlashCommandKind::Builtin(BuiltinCommand::Init)));
    assert!(host.state.local_alias("models").is_none());
    palette(&mut host).await;
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert_eq!(host.state.composer.text(), "/init ");
    type_into(&mut host.state, "focus");
    assert!(
        matches!(press_key(&mut host.state,KeyCode::Enter).as_slice(),
        [Effect::SendCommand(invocation)] if invocation.prompt.trim()=="Handwritten focus")
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
