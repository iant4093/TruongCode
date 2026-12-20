//! Offline profile reviews are scoped to one provider and include inactive keys.
use std::{
    fs,
    sync::{Arc, Barrier},
};

use opencode_integrations::config::{save_api_key, AuthStore, ConfigError};

#[test]
fn reviewed_rotation_does_not_overwrite_a_new_or_replaced_account() {
    let root = tempfile::tempdir().unwrap();
    let store = AuthStore::new(root.path().join("auth.toml"));
    store
        .save_api_key_if_current("first", "initial-key", None)
        .unwrap();
    let review = store.load().unwrap().providers["first"].revision();
    assert_eq!(format!("{review:?}"), "AuthRevision(<redacted>)");
    assert!(store
        .save_api_key_if_current("first", "second-key", None)
        .is_err());
    store.save_api_key("other", "other-key").unwrap();
    store
        .save_api_key_if_current("first", "rotated-key", Some(&review))
        .unwrap();
    let before = fs::read(store.path()).unwrap();
    let error = store
        .save_api_key_if_current("first", "rejected-key", Some(&review))
        .unwrap_err();
    assert!(matches!(error, ConfigError::Invalid { .. }));
    assert!(!format!("{error:?}").contains("rejected-key"));
    assert_eq!(fs::read(store.path()).unwrap(), before);
    assert_eq!(
        store.stored_api_key("other").unwrap().as_deref(),
        Some("other-key")
    );
}

#[test]
fn profile_name_alone_does_not_authorize_a_changed_inactive_key() {
    let root = tempfile::tempdir().unwrap();
    let store = AuthStore::new(root.path().join("auth.toml"));
    store.save_api_key("first", "original-key").unwrap();
    store.save_profile("first", "work", "work-key").unwrap();
    let first = store.load().unwrap().providers["first"].revision();
    store
        .save_profile("first", "default", "changed-key")
        .unwrap();
    store.switch_profile("first", "work").unwrap();
    let current = store.load().unwrap();
    assert_eq!(
        current.providers["first"].profile_names(),
        ["work", "default"]
    );
    assert_ne!(first, current.providers["first"].revision());
    assert!(store
        .switch_profile_if_current("first", "default", &first)
        .is_err());
    assert_eq!(
        store.stored_api_key("first").unwrap().as_deref(),
        Some("work-key")
    );
    let review = current.providers["first"].revision();
    store
        .save_profile("other", "personal", "other-key")
        .unwrap();
    store
        .switch_profile_if_current("first", "default", &review)
        .unwrap();
    assert_eq!(
        store.stored_api_key("first").unwrap().as_deref(),
        Some("changed-key")
    );
    assert_eq!(
        store.stored_api_key("other").unwrap().as_deref(),
        Some("other-key")
    );
}

#[test]
fn concurrent_writers_preserve_every_provider_and_require_a_fresh_review() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("auth.toml");
    let store = AuthStore::new(&path);
    store.save_api_key("first", "original").unwrap();
    store.save_profile("first", "active", "selected").unwrap();
    let review = store.load().unwrap().providers["first"].revision();
    let barrier = Arc::new(Barrier::new(10));
    let jobs: Vec<_> = (0..10)
        .map(|i| {
            let path = path.clone();
            let barrier = barrier.clone();
            let expected = review.clone();
            std::thread::spawn(move || {
                let writer = AuthStore::new(&path);
                barrier.wait();
                let provider = format!("provider_{i}");
                match i {
                    0 => writer.switch_profile_if_current("first", "default", &expected),
                    1 => writer.save_api_key_if_current("first", "rotated", Some(&expected)),
                    _ if i % 2 == 0 => writer.save_profile(&provider, "work", "local-key"),
                    _ => save_api_key(&path, &provider, "local-key"),
                }
            })
        })
        .collect();
    let results: Vec<_> = jobs.into_iter().map(|job| job.join().unwrap()).collect();
    assert_eq!(results[0].is_ok(), results[1].is_err());
    for result in &results[2..] {
        assert!(result.is_ok(), "{result:?}");
    }
    let target = store.load().unwrap();
    assert_eq!(target.providers.len(), 9);
    assert_eq!(
        target.providers["first"].api_key,
        if results[0].is_ok() {
            "original"
        } else {
            "rotated"
        }
    );
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn credential_mutations_refuse_linked_files_and_parent_directories() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let other = root.path().join("other");
    fs::create_dir(&other).unwrap();
    let target = other.join("auth.toml");
    save_api_key(&target, "first", "untouched").unwrap();
    let before = fs::read(&target).unwrap();
    let link = root.path().join("auth.toml");
    symlink(&target, &link).unwrap();
    let parent = root.path().join("linked");
    symlink(&other, &parent).unwrap();
    for location in [link, parent.join("auth.toml")] {
        let store = AuthStore::new(location);
        assert!(store.save_api_key("first", "another").is_err());
        assert!(store.remove_api_key("first").is_err());
        assert!(store.save_profile("first", "work", "key").is_err());
    }
    assert_eq!(fs::read(target).unwrap(), before);
}
