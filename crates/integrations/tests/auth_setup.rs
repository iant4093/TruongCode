use opencode_integrations::config::AuthStore;
use std::fs;

#[test]
fn setup_rollback_restores_exact_original_bytes_or_absence() {
    let home = tempfile::tempdir().unwrap();
    let store = AuthStore::new(home.path().join("auth.toml"));
    let created = store.save_setup_key("example", "one", None).unwrap();
    assert_eq!(
        store.stored_api_key("example").unwrap().as_deref(),
        Some("one")
    );
    assert!(created.rollback().unwrap());
    assert!(!store.path().exists());
    let original = "# local profile\r\n[providers.example]\r\napi_key = 'previous'\r\n";
    fs::write(store.path(), original).unwrap();
    let expected = store.load().unwrap().providers["example"].revision();
    let receipt = store
        .save_setup_key("example", "replacement", Some(&expected))
        .unwrap();
    assert_eq!(
        store.stored_api_key("example").unwrap().as_deref(),
        Some("replacement")
    );
    assert!(receipt.rollback().unwrap());
    assert_eq!(fs::read_to_string(store.path()).unwrap(), original);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(store.path().metadata().unwrap().mode() & 0o777, 0o600);
    }
}

#[test]
fn stale_profile_and_later_writers_take_precedence_over_setup() {
    let home = tempfile::tempdir().unwrap();
    let store = AuthStore::new(home.path().join("auth.toml"));
    let created = store.save_setup_key("example", "one", None).unwrap();
    assert!(store.save_setup_key("example", "two", None).is_err());
    let expected = store.load().unwrap().providers["example"].revision();
    store.save_api_key("example", "three").unwrap();
    assert!(store
        .save_setup_key("example", "four", Some(&expected))
        .is_err());
    assert!(!created.rollback().unwrap());
    assert_eq!(
        store.stored_api_key("example").unwrap().as_deref(),
        Some("three")
    );
    let receipt = store.save_setup_key("additional", "two", None).unwrap();
    store.save_profile("example", "work", "profile").unwrap();
    let updated = fs::read(store.path()).unwrap();
    assert!(!receipt.rollback().unwrap());
    assert_eq!(fs::read(store.path()).unwrap(), updated);
}
