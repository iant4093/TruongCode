#[cfg(unix)]
use super::write_global_config;
use super::{commit_preference_change, read_global_config};
use std::fs;
use tempfile::tempdir;

#[test]
fn preference_saves_check_creation_replacement_removal_and_the_terminal_lock() {
    let home = tempdir().unwrap();
    let target = home.path().join("nested/config.toml");
    for name in ["config.toml", "models.toml"] {
        let path = target.with_file_name(name);
        let save = |before: Option<&str>, after: Option<&str>| {
            commit_preference_change(&path, before, after)
        };
        let before = Some("# original");
        let approved = Some("# saved");
        let newer = Some("# external");
        save(None, before).unwrap();
        assert!(save(None, approved).is_err());
        let lease = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path.with_file_name(".tui-default-model.lock"))
            .unwrap();
        lease.try_lock().unwrap();
        assert!(save(before, approved).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "# original");
        lease.unlock().unwrap();
        save(before, approved).unwrap();
        save(approved, newer).unwrap();
        assert!(save(approved, None).is_err());
        assert!(save(approved, before).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "# external");
        save(newer, None).unwrap();
        assert!(!path.exists());
    }
}

#[test]
fn malformed_global_settings_do_not_echo_source_in_errors() {
    let home = tempdir().unwrap();
    let path = home.path().join("config.toml");
    let value = "key = private-source\n";
    fs::write(&path, value).unwrap();
    let error = read_global_config(&path).unwrap_err();
    assert!(error.contains("could not be read") && !error.contains("private-source"));
    assert_eq!(fs::read_to_string(path).unwrap(), value);
}

#[cfg(unix)]
#[test]
fn private_modes_survive_global_settings_and_catalog_replacement() {
    use std::os::unix::fs::MetadataExt;
    let home = tempdir().unwrap();
    let path = home.path().join("fresh/config.toml");
    commit_preference_change(&path, None, Some("# a")).unwrap();
    assert_eq!(path.parent().unwrap().metadata().unwrap().mode() & 0o077, 0);
    for label in ["# b", "# c"] {
        let old = fs::read_to_string(&path).unwrap();
        commit_preference_change(&path, Some(&old), Some(label)).unwrap();
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        let backup = home.path().join("other.toml");
        write_global_config(&backup, label).unwrap();
        assert_eq!(backup.metadata().unwrap().mode() & 0o777, 0o600);
    }
}

#[cfg(unix)]
#[test]
fn linked_files_parents_and_aliases_never_receive_settings_or_locks() {
    let home = tempdir().unwrap();
    let other = tempdir().unwrap();
    let source = other.path().join("config.toml");
    let path = home.path().join("config.toml");
    fs::write(&source, "# old").unwrap();
    std::os::unix::fs::symlink(&source, &path).unwrap();
    assert!(commit_preference_change(&path, Some("# old"), Some("# new")).is_err());
    assert!(write_global_config(&path, "# changed").is_err());
    assert!(path.is_symlink());
    std::os::unix::fs::symlink(other.path(), home.path().join("link")).unwrap();
    assert!(commit_preference_change(
        &home.path().join("link/config.toml"),
        Some("# old"),
        Some("# new")
    )
    .is_err());
    fs::remove_file(&path).unwrap();
    fs::hard_link(&source, &path).unwrap();
    assert!(commit_preference_change(&path, Some("# old"), None).is_err());
    assert_eq!(fs::read_to_string(source).unwrap(), "# old");
    assert!(!other.path().join(".tui-default-model.lock").exists());
}
