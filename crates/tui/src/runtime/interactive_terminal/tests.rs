use super::*;
use crate::runtime::{ConfigPaths, NewSession, RuntimeOptions};
use opencode_core::{Message, Role, SnapshotManager};
use std::fs;
use tempfile::TempDir;

struct Fixture {
    root: TempDir,
    runtime: Runtime,
    owner: SessionRecord,
    runner: AgentRunner,
}

async fn fixture(mode: PermissionMode, global: &str, project: &str) -> Fixture {
    let root = TempDir::new().unwrap();
    let workspace = root.path().join("workspace");
    let profiles = workspace.join(".opencode/agents");
    fs::create_dir_all(&profiles).unwrap();
    for (name, options) in [
        ("allowed", "mode: primary\ntools: bash"),
        (
            "limited",
            "mode: primary\ntools: bash\npermission:\n  bash:\n    \"git push *\": deny",
        ),
        ("reader", "mode: primary\ntools: read"),
        ("worker", "mode: subagent\ntools: bash"),
    ] {
        fs::write(
            profiles.join(format!("{name}.md")),
            format!("---\n{options}\n---\nLocal test."),
        )
        .unwrap();
    }
    let catalog = root.path().join("models.toml");
    fs::write(
        &catalog,
        r#"[[providers]]
id = "anthropic"
kind = "anthropic"
base_url = "http://127.0.0.1:9"
api_key_env = "TRUONGCODE_TERMINAL_TEST_ONLY"

[[models]]
id = "local-test"
provider = "anthropic"
context_window = 100000
max_output = 8192
input_cost_per_mtok = 1.0
output_cost_per_mtok = 2.0
"#,
    )
    .unwrap();
    let paths = ConfigPaths::from_roots(
        root.path().join("config"),
        root.path().join("data"),
        &workspace,
    )
    .with_model_catalog(catalog);
    paths
        .auth_store()
        .save_api_key("anthropic", "test-terminal-credential")
        .unwrap();
    fs::create_dir_all(&paths.global_config_dir).unwrap();
    fs::write(&paths.global_config, global).unwrap();
    fs::write(
        workspace.join("opencode.toml"),
        format!("default_model = \"local-test\"\n{project}"),
    )
    .unwrap();
    let runtime = Runtime::build(
        RuntimeOptions::new(workspace)
            .with_paths(paths)
            .with_state_root(root.path().join("state"))
            .with_permission_mode(mode),
    )
    .await
    .unwrap();
    let owner = runtime.create_session().unwrap();
    let runner = runtime.runner_for(&owner);
    Fixture {
        root,
        runtime,
        owner,
        runner,
    }
}

impl Fixture {
    fn prepare(&self) -> Result<TerminalAccess, &'static str> {
        self.runtime
            .prepare_terminal_session(&self.runner, &self.owner, None)
    }
}

#[tokio::test]
async fn terminal_requires_interactive_build_and_all_shell_scopes_even_for_specific_denials() {
    const ALLOW: &str = "[permissions]\nbash='allow'";
    const BLOCK: &str = "[permissions]\nbash={ 'git push *' = 'deny' }";
    for (mode, global, project) in [
        (PermissionMode::NonInteractive, ALLOW, ""),
        (PermissionMode::AutoApprove, ALLOW, ""),
        (PermissionMode::Interactive, BLOCK, ""),
        (PermissionMode::Interactive, ALLOW, BLOCK),
    ] {
        let f = fixture(mode, global, project).await;
        assert!(f.prepare().is_err());
    }
    let f = fixture(PermissionMode::Interactive, ALLOW, "").await;
    let rt = &f.runtime;
    let owner = &f.owner;
    let mut events = rt.events.subscribe();
    let access = f.prepare().unwrap();
    assert!(access.current());
    assert_eq!(access.cwd(), rt.workspace_root);
    assert!(events.try_recv().is_err());
    let explicit = rt.runner_for_agent(owner, Some("build"));
    assert!(rt.prepare_terminal_session(&explicit, owner, None).is_ok());
    let unknown = rt.runner_for_agent(owner, Some("unknown-profile"));
    assert!(rt.prepare_terminal_session(&unknown, owner, None).is_err());
    assert!(rt
        .repository
        .list_approvals(&rt.workspace_key)
        .unwrap()
        .is_empty());
    assert!(rt.repository.load_messages(owner.id).unwrap().is_empty());
    let child = rt
        .repository
        .create_session(
            &NewSession::new(rt.workspace_key.clone(), rt.model.id.clone())
                .with_parent_id(owner.id),
        )
        .unwrap();
    assert!(rt
        .prepare_terminal_session(&rt.runner_for(&child), &child, None)
        .is_err());
    assert!(rt
        .prepare_terminal_session(&rt.runner_for(&child), owner, None)
        .is_err());
    let other = rt.for_terminal_tab(AgentMode::Build).unwrap();
    assert!(rt
        .prepare_terminal_session(&other.runner_for(owner), owner, None)
        .is_err());
    let mut config = f.runner.config().clone();
    config.tools.retain(|tool| tool.name() != "bash");
    assert!(rt
        .prepare_terminal_session(&AgentRunner::new(config), owner, None)
        .is_err());
    for (name, allowed) in [
        ("reader", false),
        ("worker", false),
        ("limited", false),
        ("allowed", true),
    ] {
        rt.repository
            .set_session_agent(owner.id, Some(name))
            .unwrap();
        let runner = rt.runner_for_agent(owner, Some(name));
        assert_eq!(
            rt.prepare_terminal_session(&runner, owner, Some(name))
                .is_ok(),
            allowed,
            "{name}"
        );
        assert!(f.prepare().is_err());
    }
    rt.repository.set_session_agent(owner.id, None).unwrap();
    f.runner.set_mode(AgentMode::Plan);
    assert!(f.prepare().is_err());
    assert!(!access.current());
    f.runner.set_mode(AgentMode::Build);
    assert!(!access.current());
}

#[tokio::test]
async fn local_access_cannot_substitute_another_profile_for_shell_draft_or_directory() {
    let f = fixture(
        PermissionMode::Interactive,
        "[permissions]\nbash='allow'",
        "",
    )
    .await;
    let rt = &f.runtime;
    let owner = &f.owner;
    let id = owner.id;
    let command = "git push example";
    let reader = rt.runner_for_agent(owner, Some("reader"));
    let limited = rt.runner_for_agent(owner, Some("limited"));
    let mut events = rt.events.subscribe();
    rt.repository
        .set_session_agent(id, Some("limited"))
        .unwrap();
    assert!(limited
        .config()
        .permission_requester
        .is_explicitly_denied(PermissionAction::Shell, command));
    let current = Some("limited");
    // Preparing these operations must fail before constructing an approval,
    // retaining the typed line or returning an executable future.
    let shell = rt
        .prepare_user_shell(&f.runner, owner, current, command.into())
        .is_ok();
    let keep = rt.can_keep_unavailable_shell(&reader, owner, current, command);
    let cd = rt
        .prepare_directory_change(&f.runner, owner, current, None)
        .is_ok();
    assert_eq!((shell, keep, cd), (false, false, false));
    rt.repository.set_session_agent(id, Some("reader")).unwrap();
    assert!(rt.can_keep_unavailable_shell(&reader, owner, Some("reader"), command));
    assert!(rt
        .prepare_user_shell(&f.runner, owner, Some("reader"), command.into())
        .is_err());
    rt.repository.set_session_agent(id, None).unwrap();
    assert!(rt
        .prepare_user_shell(&limited, owner, None, command.into())
        .is_err());
    assert!(!rt.can_keep_unavailable_shell(&reader, owner, None, command));
    assert!(events.try_recv().is_err());
    assert!(rt
        .repository
        .session_directory(id, &rt.workspace_key)
        .unwrap()
        .is_none());
    assert!(rt
        .repository
        .list_approvals(&rt.workspace_key)
        .unwrap()
        .is_empty());
    assert!(rt.repository.load_messages(id).unwrap().is_empty());
}

#[tokio::test]
async fn local_access_preserves_default_build_clones_and_noninteractive_preparation() {
    for mode in [
        PermissionMode::Interactive,
        PermissionMode::NonInteractive,
        PermissionMode::AutoApprove,
    ] {
        let f = fixture(mode, "", "").await;
        let rt = &f.runtime;
        let owner = &f.owner;
        for runner in [f.runner.clone(), rt.runner_for_agent(owner, Some("build"))] {
            assert!(rt
                .prepare_user_shell(&runner, owner, None, "echo test".into())
                .is_ok());
            assert!(rt
                .prepare_directory_change(&runner, owner, None, None)
                .is_ok());
        }
        assert!(rt
            .repository
            .session_directory(owner.id, &rt.workspace_key)
            .unwrap()
            .is_none());
        assert!(rt
            .repository
            .list_approvals(&rt.workspace_key)
            .unwrap()
            .is_empty());
    }
}

#[tokio::test]
async fn terminal_cannot_relabel_a_runner_as_a_different_primary_on_the_same_model() {
    let f = fixture(PermissionMode::Interactive, "", "").await;
    let rt = &f.runtime;
    let id = f.owner.id;
    rt.repository
        .set_session_agent(id, Some("limited"))
        .unwrap();
    let limited = rt.runner_for_agent(&f.owner, Some("limited"));
    rt.repository
        .set_session_agent(id, Some("allowed"))
        .unwrap();
    let allowed = rt.runner_for_agent(&f.owner, Some("allowed"));
    assert_eq!(allowed.config().model, limited.config().model);
    assert!(Arc::ptr_eq(
        &allowed.config().provider,
        &limited.config().provider
    ));
    assert!(rt
        .prepare_terminal_session(&allowed.clone(), &f.owner, Some("allowed"))
        .is_ok());
    assert!(rt
        .prepare_terminal_session(&limited, &f.owner, Some("allowed"))
        .is_err());
    assert!(rt
        .prepare_terminal_session(&f.runner, &f.owner, Some("allowed"))
        .is_err());
    let mut mismatched = allowed.config().clone();
    mismatched.permission_requester = limited.config().permission_requester.clone();
    assert!(rt
        .prepare_terminal_session(&AgentRunner::new(mismatched), &f.owner, Some("allowed"))
        .is_err());
    rt.repository.set_session_agent(id, None).unwrap();
    assert!(rt
        .prepare_terminal_session(&allowed, &f.owner, None)
        .is_err());
}

#[tokio::test]
async fn terminal_scope_is_bounded_discards_dead_routes_and_expires_with_the_runtime() {
    let f = fixture(PermissionMode::Interactive, "", "").await;
    let routes = &f.runtime.terminal_routes;
    let mut cfg = f.runner.config().clone();
    let mut live = Vec::new();
    for _ in 0..MAX_ROUTES {
        cfg.file_tracker = Arc::new(opencode_tools::file_tracker::InMemoryFileTracker::new());
        routes.register(&f.owner, None, &cfg);
        live.push(cfg.file_tracker.clone());
    }
    assert_eq!(routes.0.lock().unwrap().len(), MAX_ROUTES);
    assert!(!routes.owns(&f.owner, None, &cfg));
    drop(live);
    let second = f.runtime.runner_for(&f.owner);
    assert_eq!(routes.0.lock().unwrap().len(), 2);
    assert!(routes.owns(&f.owner, None, second.config()));
    assert!(f
        .runtime
        .prepare_terminal_session(
            &f.runtime.runner_for_agent_with_model(&f.owner, None, true),
            &f.owner,
            None
        )
        .is_err());
    let access = f.prepare().unwrap();
    assert!(access.current());
    drop(f.runtime);
    assert!(!access.current());
}

#[tokio::test]
async fn terminal_rechecks_ownership_rules_settings_and_cancellation_before_input() {
    for change in [
        "archive", "model", "move", "agent", "custom", "profile", "settings", "cancel", "approval",
        "deny", "memory", "folder", "root",
    ] {
        let f = fixture(PermissionMode::Interactive, "", "").await;
        let rt = &f.runtime;
        let id = f.owner.id;
        let repo = &rt.repository;
        let access = f.prepare().unwrap();
        assert!(access.current());
        match change {
            "archive" => repo.set_session_archived(id, true).unwrap(),
            "model" => {
                repo.update_session_model(id, "another").unwrap();
            }
            "move" => {
                let folder = f.root.path().join("moved");
                fs::create_dir(&folder).unwrap();
                repo.move_session_to_workspace(id, opencode_core::normalize_path(&folder))
                    .unwrap();
            }
            "agent" => {
                repo.set_session_agent(id, Some("reader")).unwrap();
            }
            "custom" => fs::write(
                rt.workspace_root.join(".opencode/agents/allowed.md"),
                "---\nmode: primary\ntools: read\n---\nChanged",
            )
            .unwrap(),
            "profile" => rt
                .loaded
                .auth_store()
                .save_api_key("anthropic", "rotated-credential")
                .unwrap(),
            "settings" => fs::write(
                rt.workspace_root.join("opencode.toml"),
                "[permissions]\nbash = 'deny'\n",
            )
            .unwrap(),
            "cancel" => f.runner.cancel(),
            "approval" | "deny" => {
                let effect = if change == "approval" {
                    PermissionEffect::Allow
                } else {
                    PermissionEffect::Deny
                };
                repo.upsert_approval(
                    &rt.workspace_key,
                    PermissionAction::Shell,
                    "git push *",
                    effect,
                )
                .unwrap();
            }
            "memory" => rt
                .permission_engine
                .add_rule(PermissionRule {
                    action: PermissionAction::Shell,
                    pattern: "never *".into(),
                    effect: PermissionEffect::Deny,
                    scope: PermissionScope::Project,
                })
                .unwrap(),
            "folder" => {
                fs::create_dir(rt.workspace_root.join("other")).unwrap();
                assert!(repo
                    .set_manual_directory(id, &rt.workspace_key, "other")
                    .unwrap());
            }
            "root" => {
                let original = f.root.path().join("original");
                fs::rename(&rt.workspace_root, &original).unwrap();
                fs::create_dir(&rt.workspace_root).unwrap();
                fs::copy(
                    original.join("opencode.toml"),
                    rt.workspace_root.join("opencode.toml"),
                )
                .unwrap();
                fs::rename(
                    original.join(".opencode"),
                    rt.workspace_root.join(".opencode"),
                )
                .unwrap();
                assert!(f.prepare().is_err());
            }
            _ => unreachable!(),
        }
        assert!(!access.current(), "{change}");
    }
}

#[tokio::test]
async fn terminal_preserves_redo_and_session_reads_until_confirmed_spawn() {
    let f = fixture(PermissionMode::Interactive, "", "").await;
    let rt = &f.runtime;
    let id = f.owner.id;
    let file = rt.workspace_root.join("test.txt");
    fs::write(&file, "before").unwrap();
    let msg = Message::text(id, Role::Assistant, "local", 2);
    rt.repository.append_message(&msg).unwrap();
    rt.snapshot_manager
        .snapshot(id, msg.id, std::slice::from_ref(&file))
        .await
        .unwrap();
    fs::write(&file, "edit").unwrap();
    rt.snapshot_history
        .undo(&rt.repository, &rt.snapshot_manager, id)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "before");
    let tracker = &f.runner.config().file_tracker;
    tracker.record(&file, "before");
    drop(f.prepare().unwrap());
    let access = f.prepare().unwrap();
    assert!(access.current());
    assert!(tracker.get(&file).is_some());
    assert_eq!(rt.snapshot_history.redo_len(id), 1);
    access.launched();
    assert!(tracker.get(&file).is_none());
    assert_eq!(rt.snapshot_history.redo_len(id), 0);
    tracker.record(&file, "after");
    assert!(access.current());
    access.launched();
    assert!(tracker.get(&file).is_some());
    assert_eq!(rt.repository.load_messages(id).unwrap(), vec![msg]);
    assert!(rt
        .repository
        .list_approvals(&rt.workspace_key)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn terminal_never_offers_a_protected_path_or_follows_a_redirected_directory() {
    let f = fixture(PermissionMode::Interactive, "", "").await;
    let rt = &f.runtime;
    let secret = "test-terminal-credential";
    fs::create_dir(rt.workspace_root.join(secret)).unwrap();
    assert!(rt
        .repository
        .set_manual_directory(f.owner.id, &rt.workspace_key, secret)
        .unwrap());
    let Err(reason) = f.prepare() else {
        panic!("folder contains a credential");
    };
    assert!(!reason.contains(secret));
    #[cfg(unix)]
    {
        let outside = f.root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(outside, rt.workspace_root.join("linked")).unwrap();
        assert!(rt
            .repository
            .set_manual_directory(f.owner.id, &rt.workspace_key, "linked")
            .unwrap());
        assert!(f.prepare().is_err());
    }
}

#[tokio::test]
async fn terminal_saved_directory_and_identity_are_rechecked_after_review() {
    fn require_send_sync<T: Send + Sync>() {}
    require_send_sync::<TerminalAccess>();
    let f = fixture(PermissionMode::Interactive, "", "").await;
    let rt = &f.runtime;
    let folder = rt.workspace_root.join("sub folder");
    fs::create_dir(&folder).unwrap();
    assert!(rt
        .repository
        .set_manual_directory(f.owner.id, &rt.workspace_key, "sub folder")
        .unwrap());
    let access = f.prepare().unwrap();
    assert_eq!(access.cwd(), folder);
    assert!(access.current());
    fs::rename(&folder, f.root.path().join("old")).unwrap();
    fs::create_dir(&folder).unwrap();
    assert!(!access.current());
    drop(access);
    fs::remove_dir(&folder).unwrap();
    assert!(f.prepare().is_err());
}
