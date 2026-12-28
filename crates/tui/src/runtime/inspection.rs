//! Read-only references must never turn into store writes.
use super::{agent_labels_safe, reference_text_check, ConfigPaths};
use opencode_integrations::env_secrets::{EnvSecretScope, EnvSecretStore};
use std::fs;

fn fixture() -> (tempfile::TempDir, ConfigPaths) {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let paths = ConfigPaths::from_roots(
        root.join("settings"),
        root.join("history"),
        root.join("work"),
    );
    fs::create_dir_all(&paths.workspace_root).unwrap();
    (folder, paths)
}

#[test]
fn reference_checks_are_fresh_per_operation_and_preserve_both_store_permissions() {
    let (_folder, paths) = fixture();
    let secrets = EnvSecretStore::from_paths(&paths);
    let auth = paths.auth_store();
    let check = reference_text_check(&paths).unwrap();
    assert!(check("clean message"));
    assert!(!paths.auth_file.exists() && !secrets.path().exists());
    assert!(!paths.data_dir.exists());
    auth.save_api_key("anthropic", "active-566ABC").unwrap();
    auth.save_profile("anthropic", "review", "inactive-123XYZ")
        .unwrap();
    for (value, scope) in [
        ("global-533356", EnvSecretScope::Global),
        ("local-643456", EnvSecretScope::Project),
    ] {
        secrets
            .set(&paths.workspace_root, "TEST_AGREEMENT", value, scope)
            .unwrap();
    }
    let files = [paths.auth_file.as_path(), secrets.path()];
    #[cfg(unix)]
    for file in files {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(file, fs::Permissions::from_mode(0o640)).unwrap();
    }
    let snapshot = || {
        files.map(|file| {
            (
                file.metadata().unwrap().permissions(),
                fs::read(file).unwrap(),
            )
        })
    };
    let before = snapshot();
    let safe = reference_text_check(&paths).unwrap();
    assert!(safe("clean message"));
    for value in [
        "active-566ABC",
        "inactive-123XYZ",
        "global-533356",
        "local-643456",
    ] {
        assert!(!safe(&format!("review {value} here")));
    }
    assert_eq!(before, snapshot());
    auth.save_api_key("anthropic", "rotated-912XYZ").unwrap();
    assert!(!reference_text_check(&paths).unwrap()("rotated-912XYZ"));
}

#[test]
fn reference_checks_reject_even_unrelated_malformed_input_outside_diagnostic_names() {
    let (_folder, paths) = fixture();
    fs::create_dir_all(&paths.data_dir).unwrap();
    fs::write(&paths.auth_file, "unfinished [").unwrap();
    assert!(agent_labels_safe(&paths, &["review"], true));
    assert!(!agent_labels_safe(&paths, &["review"], false));
    assert!(reference_text_check(&paths).is_none());
    fs::remove_file(&paths.auth_file).unwrap();
    let secrets = EnvSecretStore::from_paths(&paths);
    fs::write(secrets.path(), "invalid JSON").unwrap();
    assert!(reference_text_check(&paths).is_none());
    fs::remove_file(secrets.path()).unwrap();
    fs::create_dir_all(secrets.path()).unwrap();
    assert!(reference_text_check(&paths).is_none());
}

#[cfg(unix)]
#[test]
fn reference_checks_refuse_symlinks_instead_of_repairing_other_files() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let (folder, paths) = fixture();
    fs::create_dir_all(&paths.data_dir).unwrap();
    let secrets = EnvSecretStore::from_paths(&paths);
    let outside = folder.path().join("other");
    for (file, contents) in [
        (paths.auth_file.as_path(), "[providers]"),
        (secrets.path(), r#"{"version":1,"global":{},"projects":{}}"#),
    ] {
        fs::write(&outside, contents).unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o640)).unwrap();
        symlink(&outside, file).unwrap();
        assert!(reference_text_check(&paths).is_none());
        assert_eq!(
            outside.metadata().unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(fs::read_to_string(&outside).unwrap(), contents);
        fs::remove_file(file).unwrap();
    }
}
