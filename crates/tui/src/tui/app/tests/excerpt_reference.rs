use super::*;
use crate::local_context::LocalContext;
use std::fs;

const FILE: &str = "/reference manual/pages/Guide one.md";
pub(super) const BODY: &str = "ONLY_REFERENCE_BODY\r\n世界\r\n~~~~\r\n# inert\n";

fn config(read: &str) -> String {
    format!("[permissions]\nread='{read}'\n[references]\nmanual='../../private manual'\nvault={{path='../../private manual',hidden=true}}\n")
}

pub(super) fn fixture(endpoint: &MockAnthropic, read: &str) -> TuiFixture {
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config(&config(read));
    let folder = f._root.path().join("private manual/pages");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("Guide one.md"), BODY).unwrap();
    f.write_workspace_file("internal/Page.md", "PROJECT_BODY");
    let cfg = fs::read_to_string(&f.paths.project_config).unwrap();
    fs::write(
        &f.paths.project_config,
        format!("{cfg}\n[references]\nlocal='./internal'\nmanual='./internal'\n"),
    )
    .unwrap();
    f
}

async fn resolve(host: &mut Host, command: &str) {
    host.state.close_overlay();
    host.state.composer.clear();
    submit_draft(host, command).await;
    assert!(host.active_excerpt.is_some(), "{command}");
    finish(host).await;
    assert_eq!(host.state.composer.text(), command);
}

async fn read(host: &mut Host, command: &str) {
    resolve(host, command).await;
    let label = display(host, 110, 28);
    assert!(matches!(review(host).phase, Phase::Confirm), "{label}");
    assert!(!label.contains("PRIVATE_BODY") && !label.contains("private manual"));
    host_key_plain(host, KeyCode::Enter).await;
}

async fn preview(host: &mut Host, command: &str) {
    read(host, command).await;
    finish(host).await;
    let label = display(host, 110, 28);
    assert!(label.contains("Preview reference"), "{label}");
}

#[tokio::test]
async fn names_only_on_a_direct_request_and_never_inserted_from_the_catalog() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "ask");
    let mut host = test_host(&f).await;
    resolve(&mut host, "/reference").await;
    let screen = display(&mut host, 100, 24);
    assert!(
        screen.contains("Named references")
            && screen.contains("Global · manual")
            && screen.contains("Project · local"),
        "{screen}"
    );
    for hidden in [
        "private manual",
        "Project · manual",
        "vault",
        "internal",
        "Guide one",
        "ONLY_REFERENCE_BODY",
        "PROJECT_BODY",
    ] {
        assert!(!screen.contains(hidden), "{hidden}");
    }
    insert(&mut host).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(review(&host).phase, Phase::Catalog(_)));
    assert!(host.active_excerpt.is_none() && host.state.pending_permission.is_none());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "/reference");
    host_type(&mut host, " manual").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    finish(&mut host).await;
    let screen = display(&mut host, 102, 22);
    assert!(
        screen.contains("Global folder · manual") && screen.contains("outside the project"),
        "{screen}"
    );
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn exact_file_requires_visible_confirmation_an_agent_grant_and_separate_insert() {
    let endpoint = MockAnthropic::start().await;
    for mini in [true, false] {
        let f = fixture(&endpoint, "ask");
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(0);
        host.state.mini_quiet = mini;
        resolve(&mut host, FILE).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.active_excerpt.is_none());
        assert!(!display(&mut host, 30, 7).contains("Guide one.md"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.active_excerpt.is_none());
        let screen = display(&mut host, 110, 26);
        assert!(
            screen.contains("Global file · manual/pages/Guide one.md")
                && screen.contains("outside the project"),
            "{screen}"
        );
        assert!(!screen.contains("ONLY_REFERENCE_BODY") && !screen.contains("private manual"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        approval(&mut host).await;
        let request = &host.state.pending_permission.as_ref().unwrap().request;
        assert_eq!(request.action, PermissionAction::Read);
        assert!(request
            .target
            .ends_with("/private manual/pages/Guide one.md"));
        display(&mut host, 27, 7);
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        assert!(host.state.pending_permission.is_some());
        assert!(display(&mut host, 132, 26).contains("permission required"));
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        finish(&mut host).await;
        assert!(matches!(review(&host).phase, Phase::Reference(_)));
        insert(&mut host).await;
        assert!(host.active_excerpt.is_none());
        let screen = display(&mut host, 110, 24);
        assert!(
            screen.contains("ONLY_REFERENCE_BODY") && screen.contains("Preview reference"),
            "{screen}"
        );
        assert_eq!(host.state.composer.text(), FILE);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.active_excerpt.is_none());
        insert(&mut host).await;
        assert!(host.active_excerpt.is_some());
        finish(&mut host).await;
        let text = LocalContext::file("Guide one.md", BODY.into())
            .unwrap()
            .formatted();
        assert_eq!(host.state.composer.text(), format!("{text}\n\n"));
        assert!(host.state.overlay.is_none() && host.state.composer.history().is_empty());
        assert!(host.state.transcript.is_empty() && !host.state.busy && !host.state.has_files());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn folder_previews_are_names_only_and_protected_by_the_reviewed_selection() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "allow");
    f.write_workspace_file("internal/.env", "FORBIDDEN");
    f.write_workspace_file("internal/more/Other.txt", "FORBIDDEN");
    let mut host = test_host(&f).await;
    preview(&mut host, "/reference local").await;
    let view = display(&mut host, 94, 25);
    assert!(
        view.contains("Project folder · local")
            && view.contains("Page.md")
            && view.contains("more/"),
        "{view}"
    );
    for hidden in [".env", "FORBIDDEN", "PROJECT_BODY", "Other.txt"] {
        assert!(!view.contains(hidden));
    }
    let command = "/reference local";
    f.write_workspace_file("internal/added.rs", "FORBIDDEN");
    insert(&mut host).await;
    finish(&mut host).await;
    assert!(matches!(review(&host).phase, Phase::Failed(_)));
    assert_eq!(host.state.composer.text(), command);
    preview(&mut host, "/reference manual/pages/").await;
    insert(&mut host).await;
    finish(&mut host).await;
    let context = LocalContext::directory("pages", [("Guide one.md".into(), false)]).unwrap();
    assert_eq!(
        host.state.composer.text(),
        format!("{}\n\n", context.formatted())
    );
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn native_input_only_no_reentry_from_pastes_history_queue_or_templates() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "allow");
    f.write_command("try-reference", FILE);
    let mut host = test_host(&f).await;
    host.submit_initial(FILE).await;
    host.start_turn(FILE.into(), TurnSource::Queue);
    assert!(host.active_excerpt.is_none() && !host.state.busy);
    for command in [
        "/try-reference",
        "/reference ../manual",
        "/reference .",
        "/reference manual/.env",
        "/reference manual//etc",
        "/reference\tmanual",
        "/reference /manual",
        "/reference \"\"",
        "/reference A:\\manual",
    ] {
        host.state.close_overlay();
        host.state.composer.clear();
        submit_draft(&mut host, command).await;
        assert!(
            !matches!(host.state.overlay, Overlay::Excerpt(_)),
            "{command}"
        );
        assert!(host.active_excerpt.is_none() && !host.state.busy);
    }
    for source in [
        "paste",
        "partial",
        "pasted-prefix",
        "restored",
        "recalled",
        "mixed",
    ] {
        host.state.close_overlay();
        host.state.composer.clear();
        match source {
            "paste" => host.state.handle_paste(FILE),
            "partial" => {
                host.state.handle_paste("/referenc");
                host_type(&mut host, "e manual").await;
            }
            "pasted-prefix" => {
                host.state.handle_paste("/reference ");
                host_type(&mut host, "manual").await;
            }
            "restored" => host.state.composer.set_text(FILE),
            "recalled" => {
                host.state.composer.set_text(FILE);
                assert!(host.state.composer.take_prompt().is_some());
                assert!(host.state.composer.history_prev());
            }
            "mixed" => {
                host_type(&mut host, "/reference ").await;
                host.state.handle_paste("manua");
                host_type(&mut host, "l").await;
            }
            _ => unreachable!(),
        }
        let expected = host.state.composer.text();
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), expected, "{source}");
        assert!(
            !matches!(host.state.overlay, Overlay::Excerpt(_)),
            "{source}"
        );
        assert!(
            host.active_excerpt.is_none() && !host.state.busy,
            "{source}"
        );
    }
    host.state.composer.clear();
    host_type(&mut host, "/refere").await;
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.composer.text(), "/reference ");
    assert!(host.active_excerpt.is_none());
    host_type(&mut host, "local/Page.md").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    finish(&mut host).await;
    assert!(matches!(review(&host).phase, Phase::Confirm));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn configuration_text_permissions_and_chat_identity_must_still_match_at_insert() {
    let endpoint = MockAnthropic::start().await;
    for change in [
        "alias",
        "text",
        "policy",
        "session",
        "same-draft",
        "epoch",
        "secret",
        "archive",
    ] {
        let f = fixture(&endpoint, "allow");
        let mut host = test_host(&f).await;
        preview(&mut host, FILE).await;
        match change {
            "alias" => f.write_global_config(
                "[permissions]\nread='allow'\n[references]\nmanual='../../workspace/internal'\n",
            ),
            "text" => fs::write(
                f._root.path().join("private manual/pages/Guide one.md"),
                BODY.replace("ONLY", "NEXT"),
            )
            .unwrap(),
            "policy" => f.write_global_config(&config("deny")),
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "same-draft" => host.state.composer.set_text(FILE),
            "epoch" => host.state.transcript_epoch += 1,
            "archive" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "secret" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "LOCAL_TEST",
                        "ONLY_REFERENCE_BODY",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            _ => unreachable!(),
        }
        insert(&mut host).await;
        finish(&mut host).await;
        assert!(matches!(review(&host).phase, Phase::Failed(_)), "{change}");
        assert!(!display(&mut host, 87, 20).contains("ONLY_REFERENCE_BODY"));
        assert_eq!(host.state.composer.text(), FILE);
        assert!(host.state.transcript.is_empty() && host.state.composer.history().is_empty());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn resize_cancellation_and_late_tasks_cannot_retarget_a_reference() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "allow");
    let mut host = test_host(&f).await;
    submit_draft(&mut host, FILE).await;
    let delayed = next_message(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.active_excerpt.is_none());
    assert_eq!(host.state.composer.text(), FILE);
    resolve(&mut host, "/reference local").await;
    host.handle_background(delayed).await;
    let screen = display(&mut host, 112, 27);
    assert!(screen.contains("Project folder · local") && !screen.contains("Global file"));
    host.handle_terminal_event(Event::Resize(22, 5)).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.active_excerpt.is_none());
    assert_eq!(host.state.composer.text(), "/reference local");
    display(&mut host, 112, 27);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let grant = next_message(&mut host).await;
    host.state.composer.set_text("replacement draft");
    host.handle_background(grant).await;
    assert!(host.active_excerpt.is_none());
    assert!(matches!(review(&host).phase, Phase::Failed(_)));
    assert_eq!(host.state.composer.text(), "replacement draft");
    preview(&mut host, FILE).await;
    host.handle_terminal_event(Event::FocusLost).await;
    insert(&mut host).await;
    assert!(host.active_excerpt.is_none());
    display(&mut host, 112, 27);
    insert(&mut host).await;
    let checked = next_message(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.composer.set_text("next tab's draft");
    host.handle_background(checked).await;
    assert_eq!(host.state.composer.text(), "next tab's draft");
    assert!(host.active_excerpt.is_none() && host.state.pending_permission.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn denied_oversize_or_newly_private_text_never_reaches_a_review() {
    let endpoint = MockAnthropic::start().await;
    for kind in ["policy", "decline", "scope", "size", "secret", "unsafe"] {
        let read_mode = match kind {
            "policy" => "deny",
            "decline" => "ask",
            _ => "allow",
        };
        let f = fixture(&endpoint, read_mode);
        let mut host = test_host(&f).await;
        resolve(&mut host, FILE).await;
        match kind {
            "scope" => f.write_global_config(
                "[permissions]\nread='allow'\n[references]\nmanual='../../workspace/internal'",
            ),
            "size" => fs::write(
                f._root.path().join("private manual/pages/Guide one.md"),
                "MARKER".repeat(11_000),
            )
            .unwrap(),
            "secret" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "LOCAL_TEST",
                        "ONLY_REFERENCE_BODY",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "unsafe" => fs::write(
                f._root.path().join("private manual/pages/Guide one.md"),
                "MARKER\u{202e}",
            )
            .unwrap(),
            _ => {}
        }
        display(&mut host, 112, 27);
        host_key_plain(&mut host, KeyCode::Enter).await;
        if kind == "decline" {
            approval(&mut host).await;
            host_key_plain(&mut host, KeyCode::Char('n')).await;
        }
        finish(&mut host).await;
        assert!(matches!(review(&host).phase, Phase::Failed(_)), "{kind}");
        let screen = display(&mut host, 100, 22);
        assert!(
            !screen.contains("MARKER") && !screen.contains("ONLY_REFERENCE_BODY"),
            "{kind}"
        );
        assert_eq!(host.state.composer.text(), FILE);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn catalog_pages_expose_only_safe_alias_names_and_scope_and_hidden_ones_need_exact_input() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "allow");
    let mut cfg = config("allow");
    cfg.push_str(
        "tui-test-key='../../private manual'\nremoteAlias='https://invalid.example/private'\n",
    );
    for i in 0..28 {
        cfg.push_str(&format!(
            "shelf{i:02}={{path='../../private manual',description='NEVER_LIST_DESCRIPTION'}}\n"
        ));
    }
    f.write_global_config(&cfg);
    let mut host = test_host(&f).await;
    resolve(&mut host, "/reference").await;
    let first = display(&mut host, 60, 14);
    assert!(
        first.contains("shelf00") && !first.contains("shelf27"),
        "{first}"
    );
    let names = review(&host).phase.text().unwrap();
    for marker in [
        "vault",
        "tui-test-key",
        "remoteAlias",
        "private manual",
        "NEVER_LIST_DESCRIPTION",
    ] {
        assert!(!names.contains(marker), "{marker}");
    }
    host_key_plain(&mut host, KeyCode::End).await;
    let last = display(&mut host, 60, 14);
    assert!(
        last.contains("shelf27") && !last.contains("shelf00"),
        "{last}"
    );
    insert(&mut host).await;
    assert_eq!(host.state.composer.text(), "/reference");
    preview(&mut host, "/reference \"vault/pages/Guide one.md\"").await;
    assert!(display(&mut host, 112, 27).contains("ONLY_REFERENCE_BODY"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(
        host.state.composer.text(),
        "/reference \"vault/pages/Guide one.md\""
    );
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn a_long_named_path_has_to_fit_before_read_and_repeat_keys_are_inert() {
    let endpoint = MockAnthropic::start().await;
    let f = fixture(&endpoint, "allow");
    let mut host = test_host(&f).await;
    let cmd = format!(
        "/reference local/{}END_OF_REQUEST.md",
        "component component component/".repeat(60)
    );
    resolve(&mut host, &cmd).await;
    display(&mut host, 76, 16);
    assert!(!review(&host).visible);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.active_excerpt.is_none());
    let large = display(&mut host, 181, 40);
    assert!(
        review(&host).visible && large.contains("END_OF_REQUEST.md"),
        "{large}"
    );
    let repeated =
        KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat);
    host.handle_terminal_event(Event::Key(repeated)).await;
    assert!(host.active_excerpt.is_none() && matches!(review(&host).phase, Phase::Confirm));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), cmd);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
