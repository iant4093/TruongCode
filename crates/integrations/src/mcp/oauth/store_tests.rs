//! Exercise the production lease across actual processes with isolated stores.
use super::{OAuthErrorKind, OAuthTokenStore, StoredServerAuth, StoredTokens, MCP_OAUTH_FILE_NAME};
use crate::config::store_guard::StoreGuard;
use std::{
    fs,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const WORKER: &str = "OPENCODE_RS_MCP_TEST_WORKER";

fn account(label: &str) -> StoredServerAuth {
    StoredServerAuth {
        server_url: "http://127.0.0.1:9/mcp".into(),
        resource: None,
        tokens: StoredTokens {
            access_token: format!("synthetic-{label}"),
            ..Default::default()
        },
        client: None,
        discovery: None,
        updated_at: 1,
    }
}

fn store(root: &Path) -> OAuthTokenStore {
    OAuthTokenStore::new(root.join("data").join(MCP_OAUTH_FILE_NAME))
}

#[test]
fn local_labels_survive_same_resource_refresh_but_not_server_changes_or_logout() {
    let root = tempfile::tempdir().unwrap();
    let accounts = store(root.path());
    let current = account("current");
    let other = account("other");
    accounts.write_server("one", &current).unwrap();
    accounts.write_server("two", &other).unwrap();
    accounts
        .write_server_label_if_current("one", &current, None, Some("Nhóm 1"))
        .unwrap();
    accounts
        .write_server_label_if_current("two", &other, None, Some("Nhóm 2"))
        .unwrap();
    let fresh = store(root.path());
    assert_eq!(
        fresh.server_label("one", &current).unwrap().as_deref(),
        Some("Nhóm 1")
    );
    assert_eq!(fresh.read_server("one").unwrap().unwrap(), current);
    assert!(!format!("{:?}", fresh.read_all_servers().unwrap()).contains("Nhóm"));
    let mut refresh = account("refresh");
    refresh.resource = Some("HTTP://127.0.0.1:9/mcp/".into());
    fresh
        .write_server_if_current("one", Some(&current), &refresh)
        .unwrap();
    assert_eq!(
        accounts.server_label("one", &refresh).unwrap().as_deref(),
        Some("Nhóm 1")
    );
    assert!(accounts.server_label("one", &current).is_err());
    assert!(accounts
        .write_server_label_if_current("one", &current, Some("Nhóm 1"), None)
        .is_err());
    assert!(accounts
        .write_server_label_if_current("one", &refresh, None, Some("Race"))
        .is_err());
    assert_eq!(
        accounts.server_label("one", &refresh).unwrap().as_deref(),
        Some("Nhóm 1")
    );

    let mut changed = refresh.clone();
    changed.resource = Some("http://127.0.0.1:9/other".into());
    accounts
        .write_server_if_current("one", Some(&refresh), &changed)
        .unwrap();
    assert_eq!(accounts.server_label("one", &changed).unwrap(), None);
    accounts
        .write_server_label_if_current("one", &changed, None, Some("Studio"))
        .unwrap();
    changed.server_url.push_str("?tenant=changed");
    accounts.write_server("one", &changed).unwrap();
    assert_eq!(accounts.server_label("one", &changed).unwrap(), None);
    accounts
        .write_server_label_if_current("one", &changed, None, Some("Studio"))
        .unwrap();
    accounts.remove_server_if_current("one", &changed).unwrap();
    assert!(!fs::read_to_string(accounts.path())
        .unwrap()
        .contains("Studio"));
    accounts.write_server("one", &changed).unwrap();
    assert_eq!(accounts.server_label("one", &changed).unwrap(), None);
    assert_eq!(
        accounts.server_label("two", &other).unwrap().as_deref(),
        Some("Nhóm 2")
    );
}

#[test]
fn local_labels_reject_stale_credential_material_and_malformed_state_without_echo() {
    let root = tempfile::tempdir().unwrap();
    let accounts = store(root.path());
    let mut current = account("current");
    let mut other = account("elsewhere");
    other.tokens.refresh_token = Some("PrivateRenewal".into());
    other.client = Some(super::StoredOAuthClient {
        client_id: "fixture".into(),
        client_secret: Some("PrivateClient".into()),
        redirect_uris: vec![],
        token_endpoint_auth_method: None,
    });
    accounts.write_server("one", &current).unwrap();
    accounts.write_server("two", &other).unwrap();
    let before = fs::read(accounts.path()).unwrap();
    for bad in [
        "",
        "   ",
        " padded",
        "--clear",
        "x\u{3164}y",
        "x\u{202e}y",
        "x\ny",
        "a=b",
        "../Private",
        "synthetic-current",
        "also synthetic-elsewhere",
        "PrivateRenewal",
        "My PrivateClient",
        &"n".repeat(65),
    ] {
        let error = accounts
            .write_server_label_if_current("one", &current, None, Some(bad))
            .unwrap_err();
        assert!(!error.message().contains("Private"));
        assert_eq!(fs::read(accounts.path()).unwrap(), before);
    }
    accounts
        .write_server_label_if_current("one", &current, None, Some("Studio"))
        .unwrap();
    current.tokens.expires_at = Some(1);
    accounts.write_server("one", &current).unwrap();
    assert!(accounts.server_label("one", &current).is_err());
    assert!(accounts
        .write_server_label_if_current("one", &current, Some("Studio"), None)
        .is_err());
    current.tokens.expires_at = None;
    accounts.write_server("one", &current).unwrap();
    assert_eq!(
        accounts.server_label("one", &current).unwrap().as_deref(),
        Some("Studio")
    );
    let mut saved: serde_json::Value =
        serde_json::from_slice(&fs::read(accounts.path()).unwrap()).unwrap();
    saved["labels"]["two"] = saved["labels"]["one"].clone();
    fs::write(accounts.path(), serde_json::to_vec(&saved).unwrap()).unwrap();
    assert!(accounts.server_label("two", &other).is_err());
    saved["labels"]["one"]["name"] = serde_json::json!({"PrivateValue": 1});
    let malformed = serde_json::to_vec(&saved).unwrap();
    fs::write(accounts.path(), &malformed).unwrap();
    let error = accounts.server_label("one", &current).unwrap_err();
    assert_eq!(error.kind(), OAuthErrorKind::Storage);
    assert!(!format!("{error:?}").contains("PrivateValue"));
    assert!(accounts
        .write_server_label_if_current("one", &current, Some("Studio"), None)
        .is_err());
    assert_eq!(fs::read(accounts.path()).unwrap(), malformed);
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for store worker"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn spawn(root: &Path, action: &str) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "mcp::oauth::store_tests::worker"])
        .current_dir(root)
        .env(WORKER, action)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn finish(mut child: Child) {
    wait_until(|| child.try_wait().unwrap().is_some());
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn worker() {
    let Ok(action) = std::env::var(WORKER) else {
        return;
    };
    let root = std::env::current_dir().unwrap();
    assert!(root.join("test-marker").is_file());
    let accounts = store(&root);
    let reviewed = accounts.read_server("selected").unwrap().unwrap();
    assert_eq!(reviewed, account("old"));
    assert_eq!(accounts.servers().unwrap(), ["selected"]);
    fs::write(root.join(&action), []).unwrap();
    if action == "busy" {
        // No shared mutex should delay read-only access or a different directory.
        store(&root.join("independent"))
            .write_server("independent", &account("ok"))
            .unwrap();
        let began = Instant::now();
        let error = accounts.remove_server("selected").unwrap_err();
        assert_eq!(error.kind(), OAuthErrorKind::Storage);
        assert!(error.message().contains("Another process"));
        assert!(!error.message().contains("synthetic"));
        assert!(began.elapsed() >= Duration::from_secs(1));
        return;
    }

    // Consent happened on the old snapshot. The parent will publish a new
    // account before releasing the workers to contend for the writer lease.
    wait_until(|| root.join("commit").exists());
    let replacement = account(&action);
    let error = match action.as_str() {
        "stale-write" => accounts
            .write_server_if_current("selected", Some(&reviewed), &replacement)
            .unwrap_err(),
        "stale-remove" => accounts
            .remove_matching("selected", Some(&reviewed))
            .unwrap_err(),
        "stale-create" => accounts
            .write_server_if_current("arrived", None, &replacement)
            .unwrap_err(),
        _ => {
            accounts
                .write_server_if_current(&action, None, &replacement)
                .unwrap();
            return;
        }
    };
    assert_eq!(error.kind(), OAuthErrorKind::Authorization);
    assert!(error.message().contains("sign-in changed"));
}

#[test]
fn competing_writer_times_out_without_blocking_reads_or_other_directories() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("test-marker"), []).unwrap();
    let accounts = store(root.path());
    accounts.write_server("selected", &account("old")).unwrap();
    let original = fs::read(accounts.path()).unwrap();
    let (guard, _) = StoreGuard::begin(accounts.path()).unwrap();
    finish(spawn(root.path(), "busy"));
    assert!(root.path().join("busy").is_file());
    assert_eq!(fs::read(accounts.path()).unwrap(), original);
    assert_eq!(
        store(&root.path().join("independent")).servers().unwrap(),
        ["independent"]
    );
    drop(guard);
    assert!(accounts.remove_server("selected").unwrap());
    assert_eq!(
        fs::read_dir(accounts.path().parent().unwrap())
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn concurrent_clients_preserve_unrelated_writes_and_reject_stale_updates() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("test-marker"), []).unwrap();
    let accounts = store(root.path());
    accounts.write_server("selected", &account("old")).unwrap();
    let actions = [
        "stale-write",
        "stale-remove",
        "stale-create",
        "one",
        "two",
        "three",
        "four",
    ];
    let children: Vec<_> = actions
        .iter()
        .map(|action| spawn(root.path(), action))
        .collect();
    wait_until(|| {
        actions
            .iter()
            .all(|action| root.path().join(action).exists())
    });
    accounts
        .write_server("selected", &account("rotated"))
        .unwrap();
    accounts.write_server("arrived", &account("newer")).unwrap();
    fs::write(root.path().join("commit"), []).unwrap();
    for child in children {
        finish(child);
    }
    assert_eq!(
        accounts.read_server("selected").unwrap(),
        Some(account("rotated"))
    );
    assert_eq!(
        accounts.read_server("arrived").unwrap(),
        Some(account("newer"))
    );
    for action in &actions[3..] {
        assert_eq!(accounts.read_server(action).unwrap(), Some(account(action)));
    }
    assert_eq!(
        fs::read_dir(accounts.path().parent().unwrap())
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn absent_stale_and_malformed_stores_never_create_or_replace_data() {
    let root = tempfile::tempdir().unwrap();
    let accounts = store(root.path());
    let old = account("old");
    assert!(accounts.servers().unwrap().is_empty());
    assert!(accounts.read_server("missing").unwrap().is_none());
    assert!(!accounts.remove_server("missing").unwrap());
    assert!(accounts.remove_matching("missing", Some(&old)).is_err());
    assert!(accounts
        .write_server_if_current("missing", Some(&old), &old)
        .is_err());
    assert!(!accounts.path().parent().unwrap().exists());

    fs::create_dir_all(accounts.path().parent().unwrap()).unwrap();
    let invalid = br#"{"version":"private-credential-marker"}"#;
    fs::write(accounts.path(), invalid).unwrap();
    for error in [
        accounts.read_server("missing").unwrap_err(),
        accounts.write_server("missing", &old).unwrap_err(),
        accounts.remove_server("missing").unwrap_err(),
    ] {
        assert_eq!(error.kind(), OAuthErrorKind::Storage);
        assert!(!error.message().contains("private-credential-marker"));
    }
    assert_eq!(fs::read(accounts.path()).unwrap(), invalid);
}

#[cfg(unix)]
#[test]
fn linked_files_and_directories_are_rejected_and_read_only_access_needs_no_writer() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let root = tempfile::tempdir().unwrap();
    let accounts = store(root.path());
    accounts
        .write_server("selected", &account("private"))
        .unwrap();
    let original = fs::read(accounts.path()).unwrap();
    let dir = accounts.path().parent().unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o500)).unwrap();
    assert_eq!(accounts.servers().unwrap(), ["selected"]);
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();

    let linked_file = root.path().join("linked-file");
    let linked_dir = root.path().join("linked-dir");
    symlink(accounts.path(), &linked_file).unwrap();
    symlink(dir, &linked_dir).unwrap();
    for path in [linked_file, linked_dir.join(MCP_OAUTH_FILE_NAME)] {
        let other = OAuthTokenStore::new(path);
        assert!(other.servers().is_err());
        assert!(other.write_server("selected", &account("new")).is_err());
        assert!(other.remove_server("selected").is_err());
        assert_eq!(fs::read(accounts.path()).unwrap(), original);
    }
}
