//! Offline profile reviews are scoped to one provider and include inactive keys.
use std::{
    fs,
    sync::{Arc, Barrier},
};

use opencode_integrations::config::{save_api_key, AuthStore, ConfigError};

#[test]
fn saved_key_admission_rejects_controls_before_opening_any_writer() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("missing");
    let store = AuthStore::new(dir.join("auth.toml"));
    for existing in [false, true] {
        let review = existing.then(|| {
            store
                .save_profile("first", "Home", "synthetic-home")
                .unwrap();
            store
                .save_profile("first", "Work", "synthetic-work")
                .unwrap();
            store.load().unwrap().providers["first"].revision()
        });
        let before = existing.then(|| fs::read(store.path()).unwrap());
        for bad in ['\t', '\r', '\n', '\0', '\u{1b}', '\u{7f}', '\u{85}'] {
            let key = format!(" \tsynthetic-secret{bad}synthetic-tail\r\n");
            for result in [
                save_api_key(store.path(), "first", &key),
                store.save_api_key("first", &key),
                store.save_api_key_if_current("first", &key, review.as_ref()),
                store
                    .save_setup_key("first", &key, review.as_ref())
                    .map(drop),
                store.save_profile("first", "Home", &key),
                store.save_profile_if_current("first", "Work", &key, review.as_ref()),
            ] {
                let err = result.unwrap_err();
                assert!(matches!(err, ConfigError::Invalid { .. }));
                let diagnostic = format!("{err:?} {err}");
                assert!(diagnostic.contains("control characters"));
                assert!(!diagnostic.contains("synthetic-"));
            }
            if let Some(bytes) = &before {
                assert!(fs::read(store.path()).unwrap() == *bytes);
            } else {
                assert!(!dir.exists());
            }
        }
    }
}

#[test]
fn saved_key_admission_preserves_framing_rotation_and_setup_rollback() {
    let root = tempfile::tempdir().unwrap();
    let store = AuthStore::new(root.path().join("auth.toml"));
    store
        .save_profile("first", "Home", "\tsynthetic-home \r\n")
        .unwrap();
    store
        .save_profile("first", "Work", " synthetic-work\t")
        .unwrap();
    let reviewed = store.load().unwrap().providers["first"].revision();
    store
        .save_api_key_if_current("first", " synthetic-rotated\r\n", Some(&reviewed))
        .unwrap();
    let auth = store.load().unwrap();
    let entry = &auth.providers["first"];
    assert_eq!(entry.active_profile(), "Work");
    assert!(entry.api_key == "synthetic-rotated");
    let before = fs::read(store.path()).unwrap();
    let receipt = store
        .save_setup_key("first", " \tsynthetic-setup\r\n", Some(&entry.revision()))
        .unwrap();
    assert!(receipt.is_current().unwrap());
    assert!(store.load().unwrap().providers["first"].api_key == "synthetic-setup");
    assert!(receipt.rollback().unwrap());
    assert!(fs::read(store.path()).unwrap() == before);
    store.switch_profile("first", "Home").unwrap();
    assert!(store.load().unwrap().providers["first"].api_key == "synthetic-home");
}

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
fn reviewed_switch_returns_the_saved_revision_and_can_restore_only_that_selection() {
    let root = tempfile::tempdir().unwrap();
    let store = AuthStore::new(root.path().join("auth.toml"));
    let peer = AuthStore::new(store.path());
    store.save_api_key("first", "synthetic-original").unwrap();
    store
        .save_profile("first", "Team", "synthetic-team")
        .unwrap();
    store
        .save_profile("first", "third", "synthetic-third")
        .unwrap();
    let original = store.load().unwrap().providers["first"].clone();
    let before = original.revision();
    peer.save_api_key("other", "synthetic-other").unwrap();
    peer.save_profile("other", "work", "synthetic-work")
        .unwrap();
    let other = peer.load().unwrap().providers["other"].clone();

    let saved = store
        .switch_profile_reviewed("first", "default", &before)
        .unwrap();
    let current = peer.load().unwrap();
    assert_ne!(saved, before);
    assert_eq!(saved, current.providers["first"].revision());
    assert_eq!(format!("{saved:?}"), "AuthRevision(<redacted>)");
    assert_eq!(
        current.providers["first"].profile_names(),
        ["default", "Team", "third"]
    );
    assert_eq!(current.providers["first"].api_key, "synthetic-original");
    assert_eq!(current.providers["other"], other);
    assert!(store
        .switch_profile_reviewed("first", "default", &before)
        .is_err());

    // Changes elsewhere must survive a rollback of this provider.
    peer.save_api_key("other", "synthetic-rotated").unwrap();
    let other = peer.load().unwrap().providers["other"].clone();
    let restored = store
        .switch_profile_reviewed("first", original.active_profile(), &saved)
        .unwrap();
    assert_eq!(restored, before);
    let current = store.load().unwrap();
    assert_eq!(current.providers["first"], original);
    assert_eq!(current.providers["other"], other);

    // A changed inactive key invalidates rollback even with identical names and selection.
    let saved = store
        .switch_profile_reviewed("first", "Team", &restored)
        .unwrap();
    peer.save_profile("first", "default", "synthetic-replacement")
        .unwrap();
    peer.switch_profile("first", "Team").unwrap();
    let bytes = fs::read(store.path()).unwrap();
    let error = store
        .switch_profile_reviewed("first", original.active_profile(), &saved)
        .unwrap_err();
    assert!(error.to_string().contains("changed"));
    assert!(!format!("{error} {error:?}").contains("synthetic-"));
    assert_eq!(fs::read(store.path()).unwrap(), bytes);
}

#[test]
fn reviewed_switch_validates_exact_input_and_preserves_noop_bytes() {
    let root = tempfile::tempdir().unwrap();
    let store = AuthStore::new(root.path().join("auth.toml"));
    let source = "# preserve\n[providers.first]\napi_key='synthetic-original'\ninactive_profiles={ Team='synthetic-team' }\n";
    fs::write(store.path(), source).unwrap();
    let review = store.load().unwrap().providers["first"].revision();
    assert_eq!(
        store
            .switch_profile_reviewed("first", "default", &review)
            .unwrap(),
        review
    );
    assert_eq!(fs::read_to_string(store.path()).unwrap(), source);
    for (provider, name) in [
        (" first ", "Team"),
        ("", "Team"),
        ("first", "team"),
        ("first", ""),
        ("first", "synthetic-team"),
        ("first", "synthetic-\ninvalid"),
        ("missing", "Team"),
    ] {
        let error = store
            .switch_profile_reviewed(provider, name, &review)
            .unwrap_err();
        assert!(!format!("{error} {error:?}").contains("synthetic-"));
        assert_eq!(fs::read_to_string(store.path()).unwrap(), source);
    }
    let malformed = "[providers.first]\napi_key='synthetic-broken";
    fs::write(store.path(), malformed).unwrap();
    let error = store
        .switch_profile_reviewed("first", "Team", &review)
        .unwrap_err();
    assert!(matches!(error, ConfigError::Parse { .. }));
    assert!(!format!("{error} {error:?}").contains("synthetic-"));
    assert_eq!(fs::read_to_string(store.path()).unwrap(), malformed);
    fs::remove_file(store.path()).unwrap();
    assert!(store
        .switch_profile_reviewed("first", "default", &review)
        .is_err());
    assert!(!store.path().exists());
}

#[test]
fn switch_profile_guards_active_and_inactive_keys_without_blocking_recovery() {
    let root = tempfile::tempdir().unwrap();
    let store = AuthStore::new(root.path().join("auth.toml"));
    for damaged in [
        "",
        "  ",
        r"synthetic-\tinvalid",
        r"synthetic-\ninvalid",
        r"\u007fsynthetic-invalid",
    ] {
        let source = format!(
            "[providers.first]\nactive_profile='Home'\napi_key=\"{damaged}\"\n\
             [providers.first.inactive_profiles]\nAway=\"{damaged}\"\nGood='synthetic-valid'\n"
        );
        fs::write(store.path(), &source).unwrap();
        let auth = store.load().unwrap();
        let account = &auth.providers["first"];
        let review = account.revision();
        for target in ["Home", "Away"] {
            assert_eq!(account.has_profile_key(target), !damaged.trim().is_empty());
            assert!(!account.has_usable_profile_key(target));
            for result in [
                store.switch_profile_if_current("first", target, &review),
                store.switch_profile("first", target),
            ] {
                let error = result.unwrap_err();
                assert!(matches!(error, ConfigError::Invalid { .. }));
                assert!(!format!("{error:?} {error}").contains("synthetic-"));
                assert!(fs::read_to_string(store.path()).unwrap() == source);
            }
        }
        assert!(account.has_usable_profile_key("Good"));
        assert!(!account.has_usable_profile_key("good"));
        store
            .switch_profile_if_current("first", "Good", &review)
            .unwrap();
        let recovered = store.load().unwrap();
        assert_eq!(recovered.providers["first"].active_profile(), "Good");
        assert!(recovered.providers["first"].api_key == "synthetic-valid");
        let bytes = fs::read(store.path()).unwrap();
        assert!(store
            .switch_profile_if_current("first", "Good", &review)
            .is_err());
        store.switch_profile("first", "Good").unwrap();
        assert!(fs::read(store.path()).unwrap() == bytes);
        store.remove_profile("first", "Away").unwrap();
        assert!(!store.load().unwrap().providers["first"]
            .profile_names()
            .contains(&"Away"));
    }
}

#[test]
fn reviewed_switch_rejects_irreversible_state_even_on_noop() {
    let root = tempfile::tempdir().unwrap();
    let store = AuthStore::new(root.path().join("auth.toml"));
    for (active, key, extra) in [
        ("default", "", ""),
        ("default", "   ", ""),
        ("bad label", "synthetic-first", ""),
        ("", "synthetic-first", ""),
        (
            "default",
            "synthetic-first",
            "default='synthetic-duplicate'",
        ),
        ("default", "synthetic-first", "'bad label'='synthetic-bad'"),
        ("default", "synthetic-first", "blank='  '"),
        (
            "default",
            "synthetic-first",
            "controls=\"synthetic-\\tkey\"",
        ),
    ] {
        let source = format!(
            "[providers.first]\nactive_profile='{active}'\napi_key='{key}'\n\
             [providers.first.inactive_profiles]\nTeam='synthetic-team'\n{extra}\n"
        );
        fs::write(store.path(), &source).unwrap();
        let review = store.load().unwrap().providers["first"].revision();
        for target in [active, "Team"] {
            let error = store
                .switch_profile_reviewed("first", target, &review)
                .unwrap_err();
            assert!(!format!("{error} {error:?}").contains("synthetic-"));
            assert_eq!(fs::read_to_string(store.path()).unwrap(), source);
        }
        if key.is_empty() {
            // Ordinary CLI selection still permits recovery from a blank
            // current key. Only the reversible operation requires both keys.
            store
                .switch_profile_if_current("first", "Team", &review)
                .unwrap();
            assert_eq!(
                store.load().unwrap().providers["first"].active_profile(),
                "Team"
            );
        }
    }
}

#[test]
fn reviewed_switch_serializes_with_rotations_and_preserves_independent_writers() {
    let root = tempfile::tempdir().unwrap();
    let store = AuthStore::new(root.path().join("auth.toml"));
    store.save_api_key("first", "synthetic-default").unwrap();
    store
        .save_profile("first", "work", "synthetic-work")
        .unwrap();
    store.save_api_key("other", "synthetic-original").unwrap();
    let review = store.load().unwrap().providers["first"].revision();
    let start = Barrier::new(3);
    let (selection, rotation) = std::thread::scope(|threads| {
        let select = threads.spawn(|| {
            start.wait();
            store.switch_profile_reviewed("first", "default", &review)
        });
        let rotate = threads.spawn(|| {
            start.wait();
            store.save_api_key_if_current("first", "synthetic-rotated", Some(&review))
        });
        start.wait();
        store
            .save_profile("other", "work", "synthetic-independent")
            .unwrap();
        (select.join().unwrap(), rotate.join().unwrap())
    });
    let file = store.load().unwrap();
    let first = &file.providers["first"];
    match selection {
        Ok(revision) => {
            assert!(rotation.is_err());
            assert_eq!(first.active_profile(), "default");
            assert_eq!(first.revision(), revision);
        }
        Err(error) => {
            assert!(error.to_string().contains("changed"));
            rotation.unwrap();
            assert_eq!(first.active_profile(), "work");
            assert_eq!(first.api_key, "synthetic-rotated");
        }
    }
    assert_eq!(file.providers["other"].api_key, "synthetic-independent");
    store.switch_profile("other", "default").unwrap();
    assert_eq!(
        store.load().unwrap().providers["other"].api_key,
        "synthetic-original"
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
    let review = AuthStore::new(&target).load().unwrap().providers["first"].revision();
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
        assert!(store
            .switch_profile_reviewed("first", "default", &review)
            .is_err());
    }
    assert_eq!(fs::read(target).unwrap(), before);
}
