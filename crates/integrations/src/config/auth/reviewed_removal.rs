use super::{AuthRevision, AuthStore};
use tempfile::tempdir;

fn snapshot(store: &AuthStore) -> AuthRevision {
    store.load().unwrap().providers["local"].revision()
}

#[test]
fn stale_removals_and_switches_preserve_added_profiles_and_rotated_keys() {
    let root = tempdir().unwrap();
    let store = AuthStore::new(root.path().join("auth.toml"));
    let peer = AuthStore::new(store.path());
    store.save_profile("local", "one", "sample-one").unwrap();
    let single = snapshot(&store);
    peer.save_profile("local", "two", "sample-two").unwrap();
    let both = snapshot(&store);
    peer.save_profile("local", "two", "changed-two").unwrap();
    let rotated = snapshot(&store);
    peer.switch_profile("local", "one").unwrap();
    let disk = std::fs::read(store.path()).unwrap();
    for review in [&single, &both, &rotated] {
        for error in [
            store
                .remove_profile_if_current("local", "two", review)
                .unwrap_err(),
            store
                .remove_api_key_if_current("local", review)
                .unwrap_err(),
            store
                .switch_profile_if_current("local", "two", review)
                .unwrap_err(),
        ] {
            let message = error.to_string();
            assert!(message.contains("changed. Review it again."));
            assert!(!message.contains("sample-") && !message.contains("changed-two"));
            assert!(std::fs::read(store.path()).unwrap() == disk);
        }
    }
}

#[test]
fn reviewed_removals_are_scoped_to_one_provider_and_fail_after_disappearance() {
    let root = tempdir().unwrap();
    let store = AuthStore::new(root.path().join("auth.toml"));
    store.save_profile("local", "one", "sample-one").unwrap();
    store.save_profile("local", "two", "sample-two").unwrap();
    let both = snapshot(&store);
    store.save_api_key("other", "other-sample").unwrap();
    store
        .remove_profile_if_current("local", "one", &both)
        .unwrap();
    let single = snapshot(&store);
    assert!(store.remove_api_key_if_current("local", &single).unwrap());
    assert!(store
        .remove_profile_if_current("local", "two", &single)
        .is_err());
    assert!(store.remove_api_key_if_current("local", &single).is_err());
    let saved = store.load().unwrap();
    assert_eq!(saved.providers.len(), 1);
    assert!(saved.providers.contains_key("other"));
    std::fs::remove_file(store.path()).unwrap();
    assert!(store.remove_api_key_if_current("local", &single).is_err());
    assert!(!store.path().exists());
}
