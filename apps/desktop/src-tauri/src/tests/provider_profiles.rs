use super::{json, WorkspaceFixture, TEST_API_KEY_ENV};
use crate::app::provider_profiles::{inspect, ProfileGroup, Profiles};
use opencode_integrations::{
    config::{AuthStore, ConfigLoader, LoadedConfig},
    env_secrets::{EnvSecretScope, EnvSecretStore},
    mcp::OAuthTokenStore,
};
use std::fs;

fn loaded(fixture: &WorkspaceFixture) -> LoadedConfig {
    ConfigLoader::new(fixture.paths.clone()).load().unwrap()
}

fn review(fixture: &WorkspaceFixture) -> Option<Profiles> {
    inspect(&loaded(fixture))
}

fn pair() -> WorkspaceFixture {
    let f = WorkspaceFixture::new("https://example.invalid");
    f.paths
        .auth_store()
        .save_profile("anthropic", "work", "second-private-value")
        .unwrap();
    f
}

#[test]
fn saved_choices_have_one_current_owner_and_only_labels_cross_the_boundary() {
    let f = WorkspaceFixture::new("https://example.invalid");
    let store = f.paths.auth_store();
    assert!(review(&f).is_none());
    store
        .save_profile("anthropic", "work", "second-private-value")
        .unwrap();
    let before = fs::read(&f.paths.auth_file).unwrap();
    let profiles = review(&f).unwrap();
    assert_eq!(profiles.revisions.len(), 1);
    assert_eq!(
        profiles.revisions["anthropic"],
        store.inspect().unwrap().providers["anthropic"].revision()
    );
    assert_eq!(
        serde_json::to_value(&profiles.rows).unwrap(),
        json!([{
            "provider_id":"anthropic","active":"work","choices":["work","default"],"environment_override":false,
        }])
    );
    let row = &profiles.rows[0];
    assert_eq!(
        &serde_json::from_value::<ProfileGroup>(serde_json::to_value(row).unwrap()).unwrap(),
        row
    );
    assert!(!format!("{row:?}").contains("private"));
    assert_eq!(fs::read(&f.paths.auth_file).unwrap(), before);
    assert!(!OAuthTokenStore::for_paths(&f.paths)
        .unwrap()
        .path()
        .exists());
    assert!(!EnvSecretStore::from_paths(&f.paths).path().exists());
    store
        .save_profile("anthropic", "work", "replaced-private-value")
        .unwrap();
    let rotated = review(&f).unwrap();
    assert_eq!(profiles.rows, rotated.rows);
    assert!(profiles != rotated);
    store.switch_profile("anthropic", "default").unwrap();
    assert_eq!(review(&f).unwrap().rows[0].active, "default");
    store.remove_profile("anthropic", "work").unwrap();
    assert!(review(&f).is_none());
    fs::remove_file(&f.paths.auth_file).unwrap();
    assert!(review(&f).is_none());
    assert!(!f.paths.auth_file.exists());
}

#[test]
fn a_missing_duplicate_or_unsafe_choice_hides_the_whole_provider() {
    let f = pair();
    for (active, other, value) in [
        ("work", "work", "other"),
        ("work", "Work", "other"),
        ("work", "work ", "other"),
        ("work", "other", "  "),
        ("work", "other", "bad\\nkey"),
        ("work", "other", "work"),
        ("work", "start-private-end", "private"),
        ("work", "session-token", "other"),
        ("work", "label\u{202e}", "other"),
        ("work", "label\u{200b}", "other"),
        ("work", "label\u{001b}", "other"),
        ("work", "localhost/label", "other"),
        ("work", "password", "other"),
        ("work", "github_pat_notreal", "other"),
    ] {
        fs::write(&f.paths.auth_file,format!(
            "[providers.anthropic]\napi_key='current-value'\nactive_profile='{active}'\n[providers.anthropic.inactive_profiles]\n'{other}'=\"{value}\"\n"
        )).unwrap();
        assert!(review(&f).is_none());
    }
}

#[test]
fn collision_checks_include_other_providers_inactive_keys_and_workspace_credentials() {
    let f = pair();
    let store = f.paths.auth_store();
    store.save_profile("removed", "first", "work").unwrap();
    store
        .save_profile("removed", "second", "unknown-value")
        .unwrap();
    assert!(review(&f).is_none());
    store.remove_api_key("removed").unwrap();
    assert!(review(&f).is_some());
    store.save_api_key("removed", "anthropic").unwrap();
    assert!(review(&f).is_none());
    store.remove_api_key("removed").unwrap();
    EnvSecretStore::from_paths(&f.paths)
        .set(&f.workspace, "LOCAL_PROOF", "work", EnvSecretScope::Project)
        .unwrap();
    assert!(review(&f).is_none());
}

#[test]
fn local_credential_metadata_is_bounded_and_failure_does_not_modify_it() {
    let f = pair();
    let oauth = OAuthTokenStore::for_paths(&f.paths).unwrap();
    let data = |value: &str| {
        json!({"servers":{"former":{
            "server_url":"https://example.invalid/mcp",
            "tokens":{"access_token":"other-private","refresh_token":value}
        }}})
        .to_string()
    };
    fs::write(oauth.path(), data("safe-other")).unwrap();
    assert!(review(&f).is_some());
    for content in [
        data("work"),
        "{".to_owned(),
        format!("{}{}", data("safe-other"), " ".repeat(1024 * 1024)),
    ] {
        fs::write(oauth.path(), &content).unwrap();
        assert!(review(&f).is_none());
        assert_eq!(fs::read_to_string(oauth.path()).unwrap(), content);
    }
    fs::remove_file(oauth.path()).unwrap();
    let valid = fs::read_to_string(&f.paths.auth_file).unwrap();
    for content in [
        "malformed [".to_owned(),
        format!("{valid}{}", " ".repeat(AuthStore::BACKUP_MAX_BYTES)),
    ] {
        fs::write(&f.paths.auth_file, &content).unwrap();
        assert!(review(&f).is_none());
        assert_eq!(fs::read_to_string(&f.paths.auth_file).unwrap(), content);
    }
}

#[cfg(unix)]
#[test]
fn linked_local_account_stores_are_never_reviewed() {
    let f = pair();
    let sibling = f.paths.data_dir.join("sibling");
    fs::hard_link(&f.paths.auth_file, &sibling).unwrap();
    assert!(review(&f).is_none());
    fs::remove_file(&f.paths.auth_file).unwrap();
    std::os::unix::fs::symlink(&sibling, &f.paths.auth_file).unwrap();
    assert!(review(&f).is_none());
}

#[test]
fn review_budget_includes_invisible_accounts() {
    let f = pair();
    let mut source = fs::read_to_string(&f.paths.auth_file).unwrap();
    source.push_str(
        "\n[providers.retired]\napi_key='other'\n[providers.retired.inactive_profiles]\n",
    );
    for i in 0..4096 {
        source.push_str(&format!("slot{i}='irrelevant'\n"));
    }
    fs::write(&f.paths.auth_file, source).unwrap();
    let parsed = f.paths.auth_store().inspect().unwrap();
    assert_eq!(parsed.providers["retired"].profile_names().len(), 4097);
    assert!(review(&f).is_none());
}

#[test]
fn the_catalog_must_still_offer_an_exact_active_provider() {
    let f = pair();
    let path = f.paths.model_catalog.as_ref().unwrap();
    let original = fs::read_to_string(path).unwrap();
    let snapshot = loaded(&f);
    assert!(inspect(&snapshot).is_some());
    fs::write(path, original.replace("anthropic", "retired")).unwrap();
    assert!(inspect(&snapshot).is_none());
    let first = original.split("[[models]]").next().unwrap();
    fs::write(path, format!("{first}{original}")).unwrap();
    assert!(review(&f).is_none());
    fs::write(
        path,
        original.replace(
            "context_window =",
            "retired_replacement='replacement'\ncontext_window =",
        ),
    )
    .unwrap();
    assert!(review(&f).is_none());
    fs::write(path, &original).unwrap();
    f.paths
        .auth_store()
        .save_api_key("Anthropic", "ambiguous-neighbor")
        .unwrap();
    assert!(review(&f).is_none());
}

#[test]
fn environment_aliases_override_only_the_catalog_binding_and_shadowed_values_stay_private() {
    const CHILD: &str = "TRUONGCODE_SAVED_PROFILE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact","tests::provider_profiles::environment_aliases_override_only_the_catalog_binding_and_shadowed_values_stay_private"])
            .env(CHILD,"1")
            .env("GOOGLE_API_KEY","aliasvalue")
            .env_remove("GEMINI_API_KEY")
            .env("T2555_TEST_API_KEY","unlistedvalue")
            .env_remove(TEST_API_KEY_ENV)
            .output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        return;
    }
    let f = pair();
    let path = f.paths.model_catalog.as_ref().unwrap();
    let model = fs::read_to_string(path)
        .unwrap()
        .replace("kind = \"anthropic\"", "kind = \"openai_compat\"")
        .replace("anthropic", "google")
        .replace(TEST_API_KEY_ENV, "GEMINI_API_KEY");
    fs::write(path, &model).unwrap();
    let store = f.paths.auth_store();
    store.save_profile("google", "first", "test-one").unwrap();
    store.save_profile("google", "second", "test-two").unwrap();
    assert!(review(&f).unwrap().rows[0].environment_override);
    fs::write(path, model.replace("GEMINI_API_KEY", TEST_API_KEY_ENV)).unwrap();
    assert!(!review(&f).unwrap().rows[0].environment_override);
    for name in ["aliasvalue", "unlistedvalue"] {
        store.save_profile("google", name, "temporary").unwrap();
        assert!(review(&f).is_none());
        store.switch_profile("google", "second").unwrap();
        assert!(review(&f).is_none());
        store.remove_profile("google", name).unwrap();
        assert!(review(&f).is_some());
    }
}

#[test]
fn environment_only_routes_do_not_offer_inert_profiles() {
    let fixture = pair();
    assert!(review(&fixture).is_some());
    let catalog = fixture.paths.model_catalog.as_ref().unwrap();
    let source = fs::read_to_string(catalog).unwrap();
    fs::write(
        catalog,
        source.replace("api_key_env =", "env_only = true\napi_key_env ="),
    )
    .unwrap();
    assert!(review(&fixture).is_none());
    fs::write(catalog, source).unwrap();
    assert!(review(&fixture).is_some());
}
