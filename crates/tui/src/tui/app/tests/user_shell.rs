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
