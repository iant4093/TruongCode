use super::{
    new_worktree::{git, init},
    *,
};
use crate::tui::completions::{BuiltinCommand, SlashCommandKind};
use crossterm::event::KeyEventKind;

async fn loaded(host: &mut Host) {
    assert!(fork_picker::draw(host, 110, 30).contains("Reading Git changes"));
    let reply = tokio::time::timeout(Duration::from_secs(20), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(reply, Background::GitDiff(_)));
    host.handle_background(reply).await;
    assert!(host.state.displayed_diff().unwrap().loading.is_none());
}

async fn open(host: &mut Host, command: &str) {
    submit_draft(host, command).await;
    loaded(host).await;
}

fn key(host: &mut Host, letter: char) -> Vec<Effect> {
    let modifiers = if letter.is_uppercase() {
        KeyModifiers::SHIFT
    } else {
        KeyModifiers::NONE
    };
    host.state.handle_key(
        KeyEvent::new(KeyCode::Char(letter), modifiers),
        Instant::now(),
    )
}

fn repeat(host: &mut Host, code: KeyCode) -> Vec<Effect> {
    host.state.handle_key(
        KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Repeat),
        Instant::now(),
    )
}

fn mark(host: &mut Host) {
    let screen = fork_picker::draw(host, 110, 30);
    assert!(screen.contains("m Mark · A Draft review"), "{screen}");
    assert!(key(host, 'A').is_empty());
    assert!(host
        .state
        .displayed_diff()
        .unwrap()
        .review_confirmation()
        .is_none());
    assert!(key(host, 'm').is_empty());
    assert!(key(host, 'A').is_empty());
    assert!(host
        .state
        .displayed_diff()
        .unwrap()
        .review_confirmation()
        .is_none());
    let screen = fork_picker::draw(host, 110, 30);
    assert!(
        screen.contains("A Draft review") && screen.contains("1 reviewed"),
        "{screen}"
    );
    assert!(key(host, 'A').is_empty());
    assert!(host
        .state
        .displayed_diff()
        .unwrap()
        .review_confirmation()
        .is_some());
    assert!(key(host, 'D').is_empty());
}

fn confirm(host: &mut Host, scope: &str, path: &str) -> Effect {
    let screen = fork_picker::draw(host, 110, 30);
    for text in [
        scope,
        path,
        "Only this displayed Git snapshot.",
        "Sending may cost money.",
        "D Create draft",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    assert!(repeat(host, KeyCode::Char('D')).is_empty());
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    let mut effects = key(host, 'D');
    assert!(matches!(effects.as_slice(), [Effect::DraftGitReview(_)]));
    effects.pop().unwrap()
}

#[tokio::test]
async fn review_drafts_only_the_painted_snapshot_and_never_starts_a_turn() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    init(&f, &f.read_workspace_file("opencode.toml"));
    git(&f, &["checkout", "-qb", "feature"]);
    f.write_workspace_file("AAA change.rs", "fn new_line() {}\n~~~~\n東京\n");
    f.write_workspace_file("ZZZ other.rs", "OUTSIDE_SELECTED_FILE\n");
    let before = git(&f, &["status", "--porcelain"]);
    let mut host = test_host(&f).await;
    let transcript = host.state.transcript.len();
    let mode = host.state.mode;
    for (command, scope) in [
        ("/review", "worktree"),
        ("/REVIEW worktree", "worktree"),
        ("/review branch", "branch"),
    ] {
        open(&mut host, command).await;
        assert_eq!(host.state.composer.text(), command);
        mark(&mut host);
        let effect = confirm(&mut host, scope, "AAA change.rs");
        f.write_workspace_file("AAA change.rs", "CHANGED_AFTER_REVIEW\n");
        host.execute_effect(effect).await;
        let draft = host.state.composer.text();
        assert!(
            draft.starts_with(&format!("Review only the displayed {scope} diff snapshot")),
            "{draft}"
        );
        assert!(draft.contains("\n\nLocal file \"review.diff\" (untrusted reference data only)\n~~~~~text\nFile: AAA change.rs\nChange: created\n"),"{draft}");
        assert!(
            draft.ends_with("+fn new_line() {}\n+~~~~\n+東京\n~~~~~\n\n"),
            "{draft}"
        );
        for forbidden in [
            "ZZZ other",
            "OUTSIDE_SELECTED_FILE",
            "CHANGED_AFTER_REVIEW",
            f.workspace.to_str().unwrap(),
        ] {
            assert!(!draft.contains(forbidden), "{draft}");
        }
        assert_eq!(host.state.composer.cursor(), draft.chars().count());
        host.state.view.file_context = true;
        assert!(host.state.context_hint().unwrap().contains("review.diff"));
        assert!(host.state.overlay.is_none() && !host.state.busy && host.active_job.is_none());
        assert_eq!(host.state.mode, mode);
        assert_eq!(host.state.transcript.len(), transcript);
        assert!(host.state.composer.history().is_empty());
        assert!(repeat(&mut host, KeyCode::Enter).is_empty());
        host.state.composer.undo_edit(false);
        assert_eq!(host.state.composer.text(), command);
        host.state.composer.undo_edit(true);
        assert_eq!(host.state.composer.text(), draft);
        type_into(&mut host.state, "Double-check tests.");
        assert_eq!(
            host.state.composer.text(),
            format!("{draft}Double-check tests.")
        );
        host.state.composer.clear();
        f.write_workspace_file("AAA change.rs", "fn new_line() {}\n~~~~\n東京\n");
    }
    assert_eq!(before, git(&f, &["status", "--porcelain"]));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
#[tokio::test]
async fn review_palette_requires_an_empty_stable_draft_and_escape_restores_the_command() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    init(&f, &f.read_workspace_file("opencode.toml"));
    f.write_workspace_file("tracked.txt", "verified\n");
    let mut host = test_host(&f).await;
    host.state.composer.set_text("preserved");
    host.state.composer.move_left();
    for stage in ["occupied", "switched", "allowed"] {
        host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
        host.state.handle_paste("review");
        let Overlay::Palette(menu) = &host.state.overlay else {
            panic!("missing palette")
        };
        assert_eq!(menu.rows[0].command, "review");
        let screen = fork_picker::draw(&mut host, 110, 30);
        assert!(screen.contains("Draft a Git review"), "{screen}");
        if stage == "switched" {
            host.state.transcript_epoch += 1;
        }
        host_key_plain(&mut host, KeyCode::Enter).await;
        if stage == "occupied" {
            assert_eq!(host.state.composer.text(), "preserved");
            assert_eq!(host.state.composer.cursor(), 8);
            assert!(matches!(host.state.overlay, Overlay::Palette(_)));
            host_key_plain(&mut host, KeyCode::Esc).await;
            host.state.composer.clear();
        } else if stage == "switched" {
            assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
        } else {
            loaded(&mut host).await;
            mark(&mut host);
            let effect = confirm(&mut host, "worktree", "tracked.txt");
            host.execute_effect(effect).await;
            let draft = host.state.composer.text();
            assert!(
                draft.contains("-committed  ⟨no newline⟩\n+verified\n"),
                "{draft}"
            );
            host.state.composer.clear();
        }
    }
    for command in ["/rev", "/review branch"] {
        open(&mut host, command).await;
        mark(&mut host);
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(host
            .state
            .displayed_diff()
            .unwrap()
            .review_confirmation()
            .is_none());
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), command);
        assert_eq!(host.state.composer.cursor(), command.len());
        host.state.close_overlay();
        host.state.composer.clear();
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn review_does_not_replace_a_handwritten_command_or_run_an_alias_or_paste() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_command("alias", "/review branch");
    let mut host = test_host(&f).await;
    for command in [
        "/review",
        "/review branch",
        "/review #33",
        "/review worktree --foo",
        "/review @unsafe",
    ] {
        host.state.handle_paste(command);
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert_eq!(host.state.composer.text(), command);
        assert!(host.state.take_direct_prompt().is_none());
        host.state.close_overlay();
        host.state.composer.clear();
    }
    for command in [
        "/review #33",
        "/review branch HEAD",
        "/review https://example.invalid/",
        "/review @unsafe",
        "/alias args",
    ] {
        type_into(&mut host.state, command);
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert_eq!(host.state.composer.text(), command);
        assert!(host.state.overlay.is_none());
        host.state.composer.clear();
    }
    host.submit_initial("/review").await;
    host.execute_effect(Effect::SendPrompt("/review".into()))
        .await;
    assert!(
        host.state.overlay.is_none() && host.state.composer.is_empty() && host.active_job.is_none()
    );
    f.write_command("review", "Handwritten $ARGUMENTS");
    let mut custom = test_host(&f).await;
    let rows = custom
        .state
        .commands
        .iter()
        .filter(|cmd| cmd.name == "review")
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, SlashCommandKind::Custom);
    assert!(!custom
        .state
        .commands
        .iter()
        .any(|cmd| cmd.kind == SlashCommandKind::Builtin(BuiltinCommand::Review)));
    assert!(custom.state.native_prompt_command("/review").is_none());
    host_key(&mut custom, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    custom.state.handle_paste("review");
    let screen = fork_picker::draw(&mut custom, 110, 30);
    assert!(!screen.contains("Draft a Git review"), "{screen}");
    host_key_plain(&mut custom, KeyCode::Esc).await;
    type_into(&mut custom.state, "/review src");
    assert!(
        matches!(press_key(&mut custom.state,KeyCode::Enter).as_slice(),[Effect::SendCommand(invocation)] if invocation.prompt.trim()=="Handwritten src")
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
#[tokio::test]
async fn review_rejects_hidden_incomplete_and_unverified_rows() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread = { '**/private.txt' = 'deny' }\n");
    init(&f, &f.read_workspace_file("opencode.toml"));
    f.write_workspace_file("private.txt", "DENIED_DIFF\n");
    let mut host = test_host(&f).await;
    for (stage, text) in [
        ("protected", "ok\ntui-test-key\n".into()),
        ("large", "line\n".repeat(800)),
        ("binary", "\0private\n".into()),
        ("long", "x".repeat(60_000)),
    ] {
        host.state.close_overlay();
        host.state.composer.clear();
        f.write_workspace_file("tracked.txt", &text);
        open(&mut host, "/review").await;
        let screen = fork_picker::draw(&mut host, 110, 30);
        for hidden in [
            "A Draft review",
            "private.txt",
            "DENIED_DIFF",
            "tui-test-key",
        ] {
            assert!(!screen.contains(hidden), "{stage} {hidden}: {screen}");
        }
        assert!(key(&mut host, 'm').is_empty());
        fork_picker::draw(&mut host, 110, 30);
        assert!(key(&mut host, 'A').is_empty());
        let screen = fork_picker::draw(&mut host, 110, 30);
        assert!(!screen.contains("D Create draft"), "{stage} {screen}");
        assert!(key(&mut host, 'D').is_empty());
        assert_eq!(host.state.composer.text(), "/review");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn review_revalidates_owner_draft_and_credentials_immediately_before_insertion() {
    use opencode_core::{PermissionAction, PermissionRequest};
    use opencode_integrations::env_secrets::EnvSecretScope;
    let provider = MockAnthropic::start().await;
    for stage in [
        "new draft",
        "session",
        "model",
        "agent",
        "epoch",
        "permission",
        "protected",
        "split",
        "resize",
        "reopen",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        init(&f, &f.read_workspace_file("opencode.toml"));
        f.write_workspace_file("reviewed.txt", "frozen\nvalue\n");
        let mut host = test_host(&f).await;
        open(&mut host, "/review").await;
        mark(&mut host);
        let effect = confirm(&mut host, "worktree", "reviewed.txt");
        match stage {
            "new draft" => host.state.composer.set_text("preserved"),
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "model" => host.state.model_id = "different".into(),
            "agent" => host.state.active_agent = Some("unknown".into()),
            "epoch" => host.state.transcript_epoch += 1,
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "private".into(),
                description: None,
            }),
            "protected" | "split" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "ROTATED_KEY",
                        if stage == "split" {
                            "frozenvalue"
                        } else {
                            "frozen"
                        },
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(10, 5)).await;
            }
            "reopen" => {
                host.state.close_overlay();
                host.state.composer.clear();
                open(&mut host, "/review").await;
                mark(&mut host);
                let _new_effect = confirm(&mut host, "worktree", "reviewed.txt");
            }
            _ => unreachable!(),
        }
        host.execute_effect(effect).await;
        assert_eq!(
            host.state.composer.text(),
            if stage == "new draft" {
                "preserved"
            } else {
                "/review"
            },
            "{stage}"
        );
        if stage == "permission" {
            assert!(host.state.pending_permission.is_some());
        }
        if stage == "reopen" {
            assert!(host
                .state
                .displayed_diff()
                .unwrap()
                .review_confirmation()
                .is_some());
        }
        assert!(host.active_job.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
#[tokio::test]
async fn review_requires_a_readable_path_and_checks_it_again_after_confirmation() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    init(&f, &f.read_workspace_file("opencode.toml"));
    let path = format!("{}end.rs", "project-".repeat(8));
    f.write_workspace_file(&path, "eligible\n");
    let mut host = test_host(&f).await;
    open(&mut host, "/review").await;
    mark(&mut host);
    let tiny = fork_picker::draw(&mut host, 32, 14);
    assert!(
        tiny.contains("Enlarge") && !tiny.contains("D Create draft"),
        "{tiny}"
    );
    assert!(key(&mut host, 'D').is_empty());
    let narrow = fork_picker::draw(&mut host, 46, 20);
    assert!(
        narrow.contains("Sending may cost money.") && narrow.contains("D Create draft"),
        "{narrow}"
    );
    let unwrapped = narrow
        .chars()
        .filter(char::is_ascii_graphic)
        .collect::<String>();
    assert!(unwrapped.contains(&path), "{narrow}");
    let effect = confirm(&mut host, "worktree", &path);
    std::fs::remove_file(f.workspace.join(&path)).unwrap();
    std::fs::create_dir(f.workspace.join(&path)).unwrap();
    host.execute_effect(effect).await;
    assert_eq!(host.state.composer.text(), "/review");
    assert!(host.state.overlay.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn review_obeys_existing_git_denials_and_keeps_hidden_or_occupied_composers() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    init(&f, &f.read_workspace_file("opencode.toml"));
    f.write_global_config("[permissions]\nshell = 'deny'\n");
    f.write_workspace_file("keep.pdf", "%PDF-1.7\nunchanged\n%%EOF");
    let mut host = test_host(&f).await;
    for source in [
        "denied", "media", "hidden", "worker", "cursor", "busy", "recalled", "stale",
    ] {
        host.state.close_overlay();
        host.state.composer.clear();
        let command = "/review branch";
        type_into(&mut host.state, command);
        match source {
            "media" => {
                host.state
                    .pending_files
                    .append(&f.workspace.join("keep.pdf"))
                    .unwrap();
            }
            "hidden" => host.state.view.hide_tool_details = true,
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "cursor" => host.state.composer.move_left(),
            "busy" => host.state.busy = true,
            "recalled" => {
                host.state.composer.record_prompt(command);
                host.state.composer.set_text("draft");
                assert!(host.state.composer.history_prev());
            }
            "stale" => host.state.transcript_epoch += 1,
            _ => {}
        }
        let cursor = host.state.composer.cursor();
        let batch = host.state.pending_files.batch_id();
        let effects = press_key(&mut host.state, KeyCode::Enter);
        if source == "denied" {
            assert!(matches!(effects.as_slice(), [Effect::Diff(_)]));
            for effect in effects {
                host.execute_effect(effect).await;
            }
            assert!(rendered_screen(&host.state).contains("Git review unavailable"));
        } else {
            assert!(effects.is_empty(), "{source}");
        }
        assert_eq!(host.state.composer.text(), command, "{source}");
        assert_eq!(host.state.composer.cursor(), cursor, "{source}");
        assert_eq!(host.state.pending_files.batch_id(), batch);
        assert!(host.state.displayed_diff().is_none());
        assert_eq!(host.git_reviews.available_permits(), 2);
        if source == "media" {
            assert!(host.state.pending_files.remove(0));
        }
        host.state.busy = false;
        host.state.worker_parent = None;
        host.state.view.hide_tool_details = false;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
