use super::*;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Timing {
    Submit,
    Grant,
    Launch,
}

fn change(host: &Host, fixture: &TuiFixture, cause: &str) {
    let repo = &host.runtime.repository;
    let id = host.session_id;
    match cause {
        "archive" => repo.set_session_archived(id, true).unwrap(),
        "mode" => {
            repo.update_session_mode(id, AgentMode::Plan).unwrap();
        }
        "model" => {
            repo.update_session_model(id, "other-model").unwrap();
        }
        "root" => {
            let prior = fixture.workspace.parent().unwrap().join("previous");
            let config = fixture.read_workspace_file("opencode.toml");
            std::fs::rename(&fixture.workspace, prior).unwrap();
            fixture.write_workspace_file("opencode.toml", &config);
        }
        "move" => {
            let other = fixture.workspace.parent().unwrap().join("moved");
            std::fs::create_dir(&other).unwrap();
            repo.move_session_to_workspace(id, opencode_core::normalize_path(&other))
                .unwrap();
            assert_ne!(
                repo.get_session(id).unwrap().unwrap().workspace_path,
                host.runtime.workspace_key
            );
        }
        "agent" => {
            repo.set_session_agent(id, Some("reader")).unwrap();
            assert_eq!(
                repo.get_session_agent(id).unwrap().as_deref(),
                Some("reader")
            );
        }
        "policy" => {
            let original = fixture.read_workspace_file("opencode.toml");
            fixture.write_workspace_file(
                "opencode.toml",
                &format!("{original}\n[permissions]\nbash = \"deny\"\n"),
            );
        }
        "directory" => {
            std::fs::create_dir(fixture.workspace.join("other")).unwrap();
            assert!(repo
                .set_manual_directory(id, &host.runtime.workspace_key, "other")
                .unwrap());
        }
        _ => unreachable!(),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn stale_shell_cannot_start_at_submission_confirmation_or_resume() {
    let provider = MockAnthropic::start().await;
    let mut launched = Vec::new();
    for timing in [Timing::Submit, Timing::Grant, Timing::Launch] {
        for cause in [
            "archive",
            "move",
            "agent",
            "policy",
            "directory",
            "mode",
            "model",
            "root",
        ] {
            if timing == Timing::Submit && cause == "directory" {
                // A new command follows the current, authorized folder.
                continue;
            }
            let fixture = TuiFixture::new(&provider.base_url);
            fixture
                .write_project_agent("reader", "---\nmode: primary\ntools: read\n---\nRead only.");
            fixture.write_global_config(if timing == Timing::Submit {
                "[permissions]\nbash = \"allow\"\n"
            } else {
                "[permissions]\nbash = \"ask\"\n"
            });
            let mut host = test_host(&fixture).await;
            if timing == Timing::Submit {
                change(&host, &fixture, cause);
            }
            let command = "echo LOCAL_COMMAND > launch-marker.txt";
            submit_draft(&mut host, &format!("!{command}")).await;
            if timing != Timing::Submit {
                answer_read_prompt(&mut host, command, 'x').await;
                if timing == Timing::Grant {
                    change(&host, &fixture, cause);
                }
                host_key_plain(&mut host, KeyCode::Char('y')).await;
                if timing == Timing::Launch {
                    // The spawned future is parked at the permission
                    // await until we yield this current-thread runtime.
                    change(&host, &fixture, cause);
                }
            }
            if timing == Timing::Submit {
                assert!(host.active_job.is_none(), "{cause}");
            } else {
                let message = finish_local_command(&mut host).await;
                assert!(message.contains("denied"), "{timing:?} {cause}: {message}");
            }
            assert!(host.shell_access.is_none());
            assert!(host.state.pending_permission.is_none());
            if fixture.workspace.join("launch-marker.txt").exists()
                || fixture.workspace.join("other/launch-marker.txt").exists()
            {
                launched.push((timing, cause));
            }
            assert!(host.state.composer.history().is_empty());
            assert!(host
                .runtime
                .repository
                .load_messages(host.session_id)
                .unwrap()
                .is_empty());
            assert!(host
                .runtime
                .repository
                .list_approvals(&host.runtime.workspace_key)
                .unwrap()
                .is_empty());
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
    assert!(
        launched.is_empty(),
        "commands ran in stale contexts: {launched:?}"
    );
}

#[tokio::test]
async fn automatic_local_shell_approval_cannot_follow_a_replaced_chat_or_profile() {
    let provider = MockAnthropic::start().await;
    for cause in [
        "archive",
        "agent",
        "move",
        "mode",
        "model",
        "policy",
        "directory",
        "root",
        "profile",
        "unchanged",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nbash=\"allow\"\n");
        fixture.write_project_agent(
            "worker",
            "---\nmode: primary\ntools: bash\n---\nShell allowed.",
        );
        let mut host = test_host(&fixture).await;
        host.switch_agent(Some("worker".into()));
        assert_eq!(host.active_agent.as_deref(), Some("worker"));
        let repo = &host.runtime.repository;
        let owner = repo.get_session(host.session_id).unwrap().unwrap();
        let prepared = host
            .runtime
            .prepare_user_shell(
                &host.runner,
                &owner,
                host.active_agent.as_deref(),
                "echo AUTOMATIC > launch-marker.txt".into(),
            )
            .unwrap();
        assert!(prepared.access.current());
        match cause {
            "profile" => fixture
                .write_project_agent("worker", "---\nmode: primary\ntools: read\n---\nNo shell."),
            "unchanged" => (),
            _ => change(&host, &fixture, cause),
        }
        assert_eq!(prepared.access.current(), cause == "unchanged", "{cause}");
        let result = tokio::time::timeout(Duration::from_secs(10), prepared.execute)
            .await
            .unwrap();
        if cause == "unchanged" {
            assert!(result.unwrap().success);
        } else {
            assert!(result.unwrap_err().contains("denied"), "{cause}");
        }
        assert_eq!(
            fixture.workspace.join("launch-marker.txt").exists(),
            cause == "unchanged",
            "{cause}"
        );
        assert!(repo.load_messages(host.session_id).unwrap().is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn granting_a_local_shell_rechecks_the_visible_command_and_agent() {
    let provider = MockAnthropic::start().await;
    for cause in ["agent", "mode", "inactive"] {
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nbash=\"ask\"\n");
        let mut host = test_host(&fixture).await;
        let command = "echo BLOCKED > marker.txt";
        submit_draft(&mut host, &format!("!{command}")).await;
        answer_read_prompt(&mut host, command, 'x').await;
        match cause {
            "agent" => host.state.active_agent = Some("different".into()),
            "mode" => host.state.mode = AgentMode::Plan,
            "inactive" => host.state.busy = false,
            _ => unreachable!(),
        }
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        assert!(
            finish_local_command(&mut host).await.contains("denied"),
            "{cause}"
        );
        assert!(!fixture.workspace.join("marker.txt").exists());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn manual_shell_rechecks_new_rules_and_literals_before_grant_and_before_launch() {
    use opencode_core::{PermissionAction as Action, PermissionEffect as Effect};
    use opencode_integrations::env_secrets::{EnvSecretScope, EnvSecretStore};
    let provider = MockAnthropic::start().await;
    let mut launched = Vec::new();
    for when in [Timing::Submit, Timing::Grant, Timing::Launch] {
        for cause in ["deny", "component", "all", "env", "auth", "unrelated"] {
            let f = TuiFixture::new(&provider.base_url);
            f.write_global_config(if when == Timing::Submit {
                "[permissions]\nbash='allow'\n"
            } else {
                "[permissions]\nbash='ask'\n"
            });
            f.write_workspace_file("my folder/initial", "ok");
            let mut h = test_host(&f).await;
            let root = h.runtime.workspace_key.clone();
            let repo = h.runtime.repository.clone();
            assert!(repo
                .set_manual_directory(h.session_id, &root, "my folder")
                .unwrap());
            let command = "echo LITERAL_PENDING > output.txt";
            let target = format!("{command}\n[workdir: {root}/my folder]");
            let mutate = |h: &Host| match cause {
                "deny" | "component" | "all" | "unrelated" => {
                    // Approvals are glob patterns. Escape the brackets in
                    // exactly the form the permission engine persists.
                    let exact = format!("{command}\n[[]workdir: {root}/my folder[]]");
                    let pattern = match cause {
                        "deny" => exact.as_str(),
                        "component" => command,
                        "all" => "*",
                        _ => "never run this",
                    };
                    let row = repo
                        .upsert_approval(&root, Action::Shell, pattern, Effect::Deny)
                        .unwrap();
                    let rule = opencode_core::permission::engine::PermissionEngine::new(
                        h.runtime.events.clone(),
                        [row.to_rule()],
                        h.runtime.permission_engine.mode(),
                    )
                    .unwrap();
                    assert_eq!(
                        rule.evaluate(Action::Shell, &target) == Effect::Deny,
                        cause != "unrelated"
                    );
                }
                "env" => {
                    EnvSecretStore::from_paths(&h.runtime.loaded.paths)
                        .set(
                            &h.runtime.workspace_root,
                            "VALUE_FOR_PENDING",
                            "LITERAL_PENDING",
                            EnvSecretScope::Project,
                        )
                        .unwrap();
                }
                "auth" => {
                    h.runtime
                        .loaded
                        .auth_store()
                        .save_api_key("anthropic", "LITERAL_PENDING")
                        .unwrap();
                }
                _ => unreachable!(),
            };
            if when == Timing::Submit {
                mutate(&h);
            }
            submit_draft(&mut h, &format!("!{command}")).await;
            if when != Timing::Submit {
                answer_read_prompt(&mut h, &target, 'x').await;
                if when == Timing::Grant {
                    mutate(&h);
                }
                host_key_plain(&mut h, KeyCode::Char('y')).await;
                if when == Timing::Launch {
                    mutate(&h);
                }
            }
            if h.active_job.is_some() {
                let notice = finish_local_command(&mut h).await;
                assert!(!notice.contains("LITERAL_PENDING"));
            }
            if f.workspace.join("my folder/output.txt").exists() != (cause == "unrelated") {
                launched.push((when, cause));
            }
            assert!(h.shell_access.is_none() && h.state.pending_permission.is_none());
            assert!(h.state.composer.history().is_empty());
            assert!(repo.load_messages(h.session_id).unwrap().is_empty());
            assert!(!repo
                .list_approvals(&root)
                .unwrap()
                .iter()
                .any(|r| r.effect == Effect::Allow));
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
    assert!(launched.is_empty(), "unexpected launch state {launched:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn local_shell_protects_rotated_short_values_after_grant() {
    use opencode_integrations::env_secrets::{EnvSecretScope, EnvSecretStore};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions]\nbash=\"ask\"\n");
    let mut host = test_host(&fixture).await;
    let store = EnvSecretStore::from_paths(&host.runtime.loaded.paths);
    let set = |value: &str| {
        store
            .set(
                &fixture.workspace,
                "TC_LOCAL_PIN",
                value,
                EnvSecretScope::Project,
            )
            .unwrap();
    };
    set("4v9F");
    #[cfg(unix)]
    let command = r#"echo code=$TC_LOCAL_PIN"#;
    #[cfg(windows)]
    let command = "echo code=%TC_LOCAL_PIN%";
    submit_draft(&mut host, &format!("!{command}")).await;
    answer_read_prompt(&mut host, command, 'x').await;
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    // On the current-thread runtime this happens before the newly
    // unblocked shell can poll again and resolve its launch environment.
    set("1tP7");
    let notice = finish_local_command(&mut host).await;
    assert!(!notice.contains("1tP7") && !notice.contains("4v9F"));
    assert!(notice.contains("code=***"));
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
