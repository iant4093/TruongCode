use super::*;
use opencode_storage::repository::SqliteRepository;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_navigation_reserves_the_chat_and_cannot_retarget_a_replaced_folder() {
    let provider = MockProvider::start(Vec::new()).await;
    for case in [
        "archive",
        "agent",
        "policy",
        "saved",
        "credential",
        "mode",
        "newer",
        "replacement",
        "shutdown",
        "plan",
        "reset",
    ] {
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let global = &fixture.paths.global_config;
        std::fs::create_dir_all(global.parent().unwrap()).unwrap();
        std::fs::write(global, "[permissions]\nread=\"ask\"\n").unwrap();
        let (host, _) = start_runtime(&fixture).await;
        let row = host.new_session().await.unwrap().session;
        let id = row.id;
        if matches!(case, "plan" | "reset") {
            host.switch_mode(AgentMode::Plan).await.unwrap();
        }
        let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
        let key = workspace_key(&fixture.workspace);
        let folder = fixture.workspace.join("target");
        std::fs::create_dir(&folder).unwrap();
        if case == "reset" {
            assert!(repo.set_manual_directory(id, &key, "missing").unwrap());
        }
        let caller = host.clone();
        let root = key.clone();
        let worker = tokio::spawn(async move {
            caller
                .change_session_directory(
                    &id.to_string(),
                    &root,
                    (case != "reset").then(|| "target".to_owned()),
                )
                .await
        });
        let approval = wait_for_pending_permission(&host).await;
        assert_eq!(approval.session_id, id);
        assert_eq!(approval.action, PermissionAction::Read);
        let owner = crate::chat_window::Owner {
            id,
            workspace: key.clone(),
            created_at: row.created_at,
        };
        let (snapshot, review) = host.chat_window_snapshot(&owner, None).await.unwrap();
        assert_eq!(serde_json::to_value(snapshot).unwrap()["busy"], true);
        assert!(review.is_none());
        assert!(!host.cancel_session_shell(Uuid::new_v4()).await);
        assert!(host.send_prompt("not while pending").await.is_err());
        match case {
            "archive" => repo.set_session_archived(id, true).unwrap(),
            "mode" => {
                repo.update_session_mode(id, AgentMode::Plan).unwrap();
            }
            "agent" => {
                repo.set_session_agent(id, Some("different")).unwrap();
            }
            "policy" => std::fs::write(global, "[permissions]\nread=\"deny\"\n").unwrap(),
            "saved" => {
                repo.upsert_approval(
                    &key,
                    PermissionAction::Read,
                    &format!("{key}/target"),
                    opencode_core::PermissionEffect::Deny,
                )
                .unwrap();
            }
            "credential" => {
                opencode_integrations::env_secrets::EnvSecretStore::from_paths(fixture.paths())
                    .set(
                        &fixture.workspace,
                        "FOLDER_TOKEN",
                        "target",
                        opencode_integrations::env_secrets::EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "newer" => assert!(repo.set_manual_directory(id, &key, "other").unwrap()),
            "replacement" => {
                std::fs::rename(&folder, fixture.workspace.join("old")).unwrap();
                std::fs::create_dir(&folder).unwrap();
            }
            "shutdown" => host.shutdown().await,
            _ => {}
        }
        let ok = matches!(case, "plan" | "reset");
        if case != "shutdown" {
            let reply = host
                .reply_permission(
                    &approval.id.to_string(),
                    if ok {
                        PermissionDecision::Allow
                    } else {
                        PermissionDecision::AllowAlways
                    },
                )
                .await;
            if ok {
                assert!(reply.unwrap());
            } else {
                assert!(reply.unwrap_err().contains("chat changed"), "{case}");
            }
            assert!(
                !host
                    .check_permission_pending(&approval.id.to_string())
                    .await
                    .unwrap(),
                "{case}"
            );
        }
        assert!(host.pending_permissions().await.is_empty(), "{case}");
        let result = tokio::time::timeout(EVENT_TIMEOUT, worker)
            .await
            .unwrap()
            .unwrap();
        if ok {
            assert_eq!(
                result.unwrap(),
                if case == "reset" {
                    key.clone()
                } else {
                    format!("{key}/target")
                }
            );
            let (snapshot, review) = host.chat_window_snapshot(&owner, None).await.unwrap();
            assert_eq!(serde_json::to_value(snapshot).unwrap()["busy"], false);
            assert!(review.is_some());
        } else if case == "shutdown" {
            assert!(result.is_err());
        } else {
            assert!(result.unwrap_err().contains("denied"), "{case}");
        }
        let expected = match case {
            "plan" => Some("target"),
            "reset" => Some("."),
            "newer" => Some("other"),
            _ => None,
        };
        assert_eq!(
            repo.session_directory(id, &key).unwrap().as_deref(),
            expected,
            "{case}"
        );
        assert!(repo.load_messages(id).unwrap().is_empty());
        let rules = repo.list_approvals(&key).unwrap();
        if case == "saved" {
            assert_eq!(rules.len(), 1);
            assert_eq!(rules[0].effect, opencode_core::PermissionEffect::Deny);
            assert_eq!(rules[0].pattern, format!("{key}/target"));
        } else {
            assert!(rules.is_empty());
        }
        assert!(host.pending_permissions().await.is_empty());
        host.shutdown().await;
    }
    assert_eq!(provider.request_count(), 0);
    provider.shutdown().await;
}

#[tokio::test]
async fn replacing_the_installed_root_prevents_both_local_commands_before_approval() {
    let provider = MockProvider::start(Vec::new()).await;
    let f = WorkspaceFixture::new(&provider.base_url);
    let global = &f.paths.global_config;
    std::fs::create_dir_all(global.parent().unwrap()).unwrap();
    std::fs::write(global, "[permissions]\nread=\"allow\"\nshell=\"allow\"\n").unwrap();
    let (host, _) = start_runtime(&f).await;
    let row = host.new_session().await.unwrap().session;
    let key = workspace_key(&f.workspace);
    let repo = SqliteRepository::open(import_file_path(&f)).unwrap();
    let config = std::fs::read(f.workspace.join("opencode.toml")).unwrap();
    std::fs::rename(&f.workspace, f.workspace.with_extension("previous")).unwrap();
    std::fs::create_dir_all(f.workspace.join("sub")).unwrap();
    std::fs::write(f.workspace.join("opencode.toml"), config).unwrap();
    let id = row.id.to_string();
    let directory = host
        .change_session_directory(&id, &key, Some("sub".into()))
        .await;
    assert!(directory.unwrap_err().contains("chat changed"));
    let shell = host
        .run_session_shell(
            &id,
            &key,
            "echo blocked > private-marker.txt".into(),
            Uuid::new_v4(),
        )
        .await;
    assert!(shell.unwrap_err().contains("chat changed"));
    assert!(!f.workspace.join("private-marker.txt").exists());
    assert!(host.pending_permissions().await.is_empty());
    assert_eq!(repo.session_directory(row.id, &key).unwrap(), None);
    assert!(repo.load_messages(row.id).unwrap().is_empty());
    assert_eq!(provider.request_count(), 0);
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn unavailable_shell_directory_keeps_the_recognized_recovery_message() {
    let provider = MockProvider::start(Vec::new()).await;
    let f = WorkspaceFixture::new(&provider.base_url);
    let (host, _) = start_runtime(&f).await;
    let row = host.new_session().await.unwrap().session;
    let key = workspace_key(&f.workspace);
    let repo = SqliteRepository::open(import_file_path(&f)).unwrap();
    assert!(repo.set_manual_directory(row.id, &key, "vanished").unwrap());
    let result = host
        .run_session_shell(
            &row.id.to_string(),
            &key,
            "echo blocked".into(),
            Uuid::new_v4(),
        )
        .await;
    assert_eq!(
        result.unwrap_err(),
        "The session directory is unavailable. Reset it before running a command."
    );
    assert!(host.pending_permissions().await.is_empty());
    assert_eq!(provider.request_count(), 0);
    host.shutdown().await;
    provider.shutdown().await;
}
