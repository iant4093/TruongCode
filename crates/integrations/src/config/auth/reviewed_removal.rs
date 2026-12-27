use super::{AuthRevision, AuthStore};
use tempfile::tempdir;

fn snapshot(store: &AuthStore) -> AuthRevision {
    store.load().unwrap().providers["local"].revision()
}

#[test]
fn profile_presence_uses_exact_names_and_rejects_blank_active_or_inactive_keys() {
    let mut account = super::AuthProvider::new("  ");
    account
        .inactive_profiles
        .insert("Blank".into(), " \t".into());
    account
        .inactive_profiles
        .insert("Team".into(), "synthetic-local".into());
    let before = account.revision();
    assert!(account.has_profile_key("Team"));
    for name in ["team", "Blank", "default", "other"] {
        assert!(!account.has_profile_key(name));
    }
    assert_eq!(account.revision(), before);
    account.api_key = "synthetic-active".into();
    assert!(account.has_profile_key("default"));
    assert!(!format!("{account:?}").contains("synthetic-"));
}

#[test]
fn reviewed_named_login_respects_additions_rotation_and_unrelated_writers() {
    let root = tempdir().unwrap();
    let store = AuthStore::new(root.path().join("auth.toml"));
    let peer = AuthStore::new(store.path());
    peer.save_profile("local", "one", "sample-one").unwrap();
    let review = snapshot(&store);
    for expected in [None, Some(&review)] {
        if expected.is_some() {
            peer.save_profile("local", "one", "sample-rotated").unwrap();
        }
        let disk = std::fs::read(store.path()).unwrap();
        let error = store
            .save_profile_if_current(" local ", "one", "sample-late", expected)
            .unwrap_err();
        assert!(error.to_string().contains("changed. Review it again."));
        assert!(!error.to_string().contains("sample-"));
        assert!(std::fs::read(store.path()).unwrap() == disk);
    }
    let review = snapshot(&store);
    peer.save_profile_if_current("other", "team", "sample-other", None)
        .unwrap();
    store
        .save_profile_if_current("local", "two", "sample-new", Some(&review))
        .unwrap();
    let saved = store.load().unwrap();
    assert_eq!(saved.providers["local"].profile_names(), ["two", "one"]);
    assert_eq!(saved.providers["other"].active_profile(), "team");
    store.switch_profile("local", "one").unwrap();
    assert!(store.stored_api_key("local").unwrap().as_deref() == Some("sample-rotated"));
}

#[test]
fn reviewed_named_login_rechecks_public_labels_after_independent_profile_changes() {
    let root = tempdir().unwrap();
    let store = AuthStore::new(root.path().join("auth.toml"));
    let peer = AuthStore::new(store.path());
    store
        .save_profile("local", "work", "sample-original")
        .unwrap();
    let review = snapshot(&store);
    // Neither addition invalidates the revision of the reviewed provider.
    peer.save_profile("other", "old", "sample-hidden").unwrap();
    peer.save_profile("other", "new", "sample-active").unwrap();
    let disk = std::fs::read(store.path()).unwrap();
    for label in [
        "left-sample-hidden-right",
        "sample-active",
        "sample-original",
        "left-sample-entered-right",
    ] {
        for (provider, expected) in [("local", Some(&review)), ("absent", None)] {
            let error = store
                .save_profile_if_current(provider, label, " sample-entered ", expected)
                .unwrap_err();
            assert!(error.to_string().contains("public profile name"));
            assert!(!error.to_string().contains("sample-"));
            assert!(std::fs::read(store.path()).unwrap() == disk);
        }
    }
    peer.save_profile("other", "old", "sample-rotated").unwrap();
    store
        .save_profile_if_current(
            "local",
            "left-sample-hidden-right",
            "sample-entered",
            Some(&review),
        )
        .unwrap();
    let saved = store.load().unwrap();
    assert_eq!(
        saved.providers["local"].active_profile(),
        "left-sample-hidden-right"
    );
    assert_eq!(saved.providers["other"].active_profile(), "old");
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
