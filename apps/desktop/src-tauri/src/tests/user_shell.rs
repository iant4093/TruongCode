//! Local commands use the same held owner and physical directory through
//! native approval, including when another client edits the session.
use super::*;
use opencode_storage::repository::SqliteRepository;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_shell_approval_expires_with_the_agent_policy_archive_or_directory() {
    let provider = MockProvider::start(Vec::new()).await;
    for case in [
        "archive",
        "agent",
        "policy",
        "saved",
        "credential",
        "directory",
        "replacement",
        "unchanged",
    ] {
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let global = &fixture.paths.global_config;
        std::fs::create_dir_all(global.parent().unwrap()).unwrap();
        std::fs::write(global, "[permissions]\nshell=\"ask\"\n").unwrap();
        let (host, _) = start_runtime(&fixture).await;
        let row = host.new_session().await.unwrap().session;
        let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
        let key = workspace_key(&fixture.workspace);
        let folder = fixture.workspace.join("selected");
        std::fs::create_dir(&folder).unwrap();
        if case == "replacement" {
            assert!(repo.set_manual_directory(row.id, &key, "selected").unwrap());
        }
        let caller = host.clone();
        let root = key.clone();
        let worker = tokio::spawn(async move {
            caller
                .run_session_shell(
                    &row.id.to_string(),
                    &root,
                    "echo local > local-marker.txt".into(),
                    Uuid::new_v4(),
                )
                .await
        });
        let approval = wait_for_pending_permission(&host).await;
        assert_eq!(approval.session_id, row.id);
        assert_eq!(approval.action, PermissionAction::Shell);
        let owner = crate::chat_window::Owner {
            id: row.id,
            workspace: key.clone(),
            created_at: row.created_at,
        };
        let (snapshot, review) = host.chat_window_snapshot(&owner, None).await.unwrap();
        assert_eq!(serde_json::to_value(snapshot).unwrap()["busy"], true);
        assert!(review.is_none());
        match case {
            "archive" => repo.set_session_archived(row.id, true).unwrap(),
            "agent" => {
                repo.set_session_agent(row.id, Some("reader")).unwrap();
            }
            "policy" => std::fs::write(global, "[permissions]\nshell=\"deny\"\n").unwrap(),
            "saved" => {
                repo.upsert_approval(
                    &key,
                    PermissionAction::Shell,
                    "echo local*",
                    opencode_core::PermissionEffect::Deny,
                )
                .unwrap();
            }
            "credential" => {
                fixture
                    .paths()
                    .auth_store()
                    .save_api_key("anthropic", "local-marker.txt")
                    .unwrap();
            }
            "directory" => assert!(repo.set_manual_directory(row.id, &key, "selected").unwrap()),
            "replacement" => {
                std::fs::rename(&folder, fixture.workspace.join("old")).unwrap();
                std::fs::create_dir(&folder).unwrap();
            }
            "unchanged" => (),
            _ => unreachable!(),
        }
        let reply = host
            .reply_permission(&approval.id.to_string(), PermissionDecision::Allow)
            .await;
        let result = tokio::time::timeout(EVENT_TIMEOUT, worker)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            fixture.workspace.join("local-marker.txt").exists(),
            case == "unchanged",
            "{case}"
        );
        assert!(
            !folder.join("local-marker.txt").exists()
                && !fixture.workspace.join("old/local-marker.txt").exists()
        );
        if case == "unchanged" {
            assert!(reply.unwrap());
            assert!(result.unwrap().success);
            let (snapshot, review) = host.chat_window_snapshot(&owner, None).await.unwrap();
            assert_eq!(serde_json::to_value(snapshot).unwrap()["busy"], false);
            assert!(review.is_some());
        } else {
            assert!(reply.unwrap_err().contains("chat changed"), "{case}");
            assert!(result.unwrap_err().contains("denied"), "{case}");
        }
        assert!(host.pending_permissions().await.is_empty());
        assert!(repo.load_messages(row.id).unwrap().is_empty());
        let rules = repo.list_approvals(&key).unwrap();
        if case == "saved" {
            assert_eq!(rules.len(), 1);
            assert_eq!(rules[0].effect, opencode_core::PermissionEffect::Deny);
            assert_eq!(rules[0].pattern, "echo local*");
        } else {
            assert!(rules.is_empty());
        }
        host.shutdown().await;
    }
    assert_eq!(provider.request_count(), 0);
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_shell_protects_new_short_values_set_during_approval() {
    use opencode_integrations::env_secrets::{EnvSecretScope, EnvSecretStore};
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let global = &fixture.paths.global_config;
    std::fs::create_dir_all(global.parent().unwrap()).unwrap();
    std::fs::write(global, "[permissions]\nshell=\"ask\"\n").unwrap();
    let (host, _) = start_runtime(&fixture).await;
    let row = host.new_session().await.unwrap().session;
    let key = workspace_key(&fixture.workspace);
    let caller = host.clone();
    let worker = tokio::spawn(async move {
        #[cfg(windows)]
        let command = "echo marker=%TC_LATE_VALUE%";
        #[cfg(unix)]
        let command = "echo marker=$TC_LATE_VALUE";
        caller
            .run_session_shell(&row.id.to_string(), &key, command.into(), Uuid::new_v4())
            .await
    });
    let approval = wait_for_pending_permission(&host).await;
    assert_eq!(approval.session_id, row.id);
    EnvSecretStore::from_paths(&fixture.paths)
        .set(
            &fixture.workspace,
            "TC_LATE_VALUE",
            "z8V2",
            EnvSecretScope::Project,
        )
        .unwrap();
    assert!(host
        .reply_permission(&approval.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    let result = tokio::time::timeout(EVENT_TIMEOUT, worker)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(result.success);
    assert!(!result.output.contains("z8V2"));
    assert!(result.output.contains("marker=***"));
    assert!(host.pending_permissions().await.is_empty());
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    assert!(repo.load_messages(row.id).unwrap().is_empty());
    assert_eq!(provider.request_count(), 0);
    host.shutdown().await;
    provider.shutdown().await;
}
