//! Integration tests for API-key resolution and `auth.toml` persistence (T2.G1).
//!
//! All tests use explicit temp auth paths and injected environment lookups, so
//! they are parallel-safe and never touch the real home directory, OS keychain
//! or process environment.

use std::fs;
use std::path::{Path, PathBuf};

use opencode_core::{ProviderKind, ProviderSpec};
use opencode_integrations::config::{
    load_auth_file, load_model_catalog, resolve_api_key, resolve_api_key_with_env, save_api_key,
    AuthProvider, AuthStore, ConfigError, ConfigPaths, MissingApiKey,
};
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
    auth_path: PathBuf,
    store: AuthStore,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("create temp dir");
        let auth_path = dir
            .path()
            .join("data")
            .join("opencode-rs")
            .join("auth.toml");
        let store = AuthStore::new(&auth_path);
        Self {
            dir,
            auth_path,
            store,
        }
    }

    fn load(&self) -> opencode_integrations::config::AuthFile {
        load_auth_file(&self.auth_path).expect("load auth file")
    }
}

fn provider(id: &str, env_var: &str) -> ProviderSpec {
    ProviderSpec {
        id: id.to_owned(),
        kind: ProviderKind::Anthropic,
        base_url: "https://example.invalid".to_owned(),
        api_key_env: env_var.to_owned(),
        env_only: false,
        api: None,
        model_aliases: Default::default(),
    }
}

fn anthropic() -> ProviderSpec {
    provider("anthropic", "ANTHROPIC_API_KEY")
}

fn openai() -> ProviderSpec {
    provider("openai", "OPENAI_API_KEY")
}

fn no_env(_name: &str) -> Option<String> {
    None
}

#[test]
fn env_takes_precedence_over_auth_file() {
    let fixture = Fixture::new();
    fixture
        .store
        .save_api_key("anthropic", "file-key")
        .expect("save file key");

    let key = fixture
        .store
        .resolve_api_key_with_env(&anthropic(), |name| {
            assert_eq!(name, "ANTHROPIC_API_KEY", "lookup uses api_key_env");
            Some("  env-key  ".to_owned())
        })
        .expect("resolve key");
    assert_eq!(key, "env-key", "environment value wins and is trimmed");

    // The auth file is not rewritten or otherwise preferred over the environment.
    assert_eq!(
        fixture
            .store
            .stored_api_key("anthropic")
            .expect("stored key"),
        Some("file-key".to_owned())
    );

    // A blank environment value falls through to the auth file.
    let key = fixture
        .store
        .resolve_api_key_with_env(&anthropic(), |_| Some("   ".to_owned()))
        .expect("fallback to auth file");
    assert_eq!(key, "file-key");
}

#[test]
fn auth_file_is_used_when_the_environment_is_missing() {
    let fixture = Fixture::new();
    fixture
        .store
        .save_api_key("openai", "file-openai-key")
        .expect("save openai key");

    let key = fixture
        .store
        .resolve_api_key_with_env(&openai(), |name| {
            assert_eq!(name, "OPENAI_API_KEY", "lookup uses api_key_env");
            None
        })
        .expect("resolve from auth file");
    assert_eq!(key, "file-openai-key");
    assert!(fixture
        .store
        .has_api_key_with_env(&openai(), no_env)
        .expect("has file key"));

    // Provider lookup through the catalog delegates to the same order.
    let catalog = load_model_catalog(None).expect("bundled catalog");
    let key = fixture
        .store
        .resolve_provider_key_with_env(&catalog, "openai", |_| None)
        .expect("resolve provider key");
    assert_eq!(key, "file-openai-key");
}

#[test]
fn missing_api_key_is_a_typed_actionable_error() {
    let fixture = Fixture::new();
    let error = fixture
        .store
        .resolve_api_key_with_env(&anthropic(), no_env)
        .expect_err("missing key");
    let ConfigError::MissingApiKey(missing) = &error else {
        panic!("expected MissingApiKey, got {error:?}");
    };
    let expected: &MissingApiKey = missing;
    assert_eq!(expected.provider_id, "anthropic");
    assert_eq!(expected.env_var, "ANTHROPIC_API_KEY");
    assert_eq!(expected.auth_path, fixture.auth_path);

    let rendered = error.to_string();
    assert!(
        rendered.contains("ANTHROPIC_API_KEY"),
        "message: {rendered}"
    );
    assert!(
        rendered.contains("opencode-rs auth set anthropic"),
        "message must point at the auth set command: {rendered}"
    );
    assert!(
        rendered.contains(&fixture.auth_path.display().to_string()),
        "message must name the auth file: {rendered}"
    );

    // Empty stored keys count as absent.
    fs::create_dir_all(fixture.auth_path.parent().expect("auth parent")).expect("create auth dir");
    fs::write(
        &fixture.auth_path,
        "[providers.anthropic]\napi_key = \"   \"\n",
    )
    .expect("write auth");
    let error = fixture
        .store
        .resolve_api_key_with_env(&anthropic(), no_env)
        .expect_err("empty stored key is missing");
    assert!(matches!(error, ConfigError::MissingApiKey(_)));

    // has_api_key mirrors resolution without returning key material.
    assert!(!fixture
        .store
        .has_api_key_with_env(&anthropic(), no_env)
        .expect("has key"));
    assert!(fixture
        .store
        .has_api_key_with_env(&anthropic(), |_| Some("env-key".to_owned()))
        .expect("has env key"));
}

#[test]
fn save_api_key_is_atomic_round_trips_and_sets_0600_on_unix() {
    let fixture = Fixture::new();
    assert!(!fixture.auth_path.exists());

    fixture
        .store
        .save_api_key("anthropic", "sk-ant-test")
        .expect("save anthropic key");
    assert!(fixture.auth_path.starts_with(fixture.dir.path()));
    assert!(fixture.auth_path.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&fixture.auth_path)
            .expect("auth metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "auth.toml must be owner read/write only");
    }

    let rendered = fs::read_to_string(&fixture.auth_path).expect("read auth toml");
    assert!(
        rendered.contains("[providers.anthropic]"),
        "content: {rendered}"
    );
    assert!(
        rendered.contains("api_key = \"sk-ant-test\""),
        "content: {rendered}"
    );

    fixture
        .store
        .save_api_key("openai", "sk-openai-test")
        .expect("save openai key");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&fixture.auth_path)
            .expect("auth metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "rewrites must keep 0600");
    }

    let auth = fixture.load();
    assert_eq!(auth.providers.len(), 2);
    assert_eq!(auth.providers["anthropic"].api_key, "sk-ant-test");
    assert_eq!(auth.providers["openai"].api_key, "sk-openai-test");
    assert_eq!(
        fixture
            .store
            .stored_api_key("anthropic")
            .expect("stored key"),
        Some("sk-ant-test".to_owned())
    );

    // Overwriting one key preserves the other; no temp files are left behind.
    fixture
        .store
        .save_api_key("anthropic", "sk-ant-rotated")
        .expect("rotate anthropic key");
    let auth = fixture.load();
    assert_eq!(auth.providers["anthropic"].api_key, "sk-ant-rotated");
    assert_eq!(auth.providers["openai"].api_key, "sk-openai-test");

    let names: Vec<String> = fs::read_dir(fixture.auth_path.parent().expect("auth parent"))
        .expect("read auth dir")
        .map(|entry| {
            entry
                .expect("auth dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, ["auth.toml"], "no temporary auth files may leak");
}

#[test]
fn save_api_key_trims_whitespace_and_rejects_empty_inputs() {
    let fixture = Fixture::new();
    fixture
        .store
        .save_api_key("  anthropic  ", "  sk-trimmed  ")
        .expect("save trimmed key");
    assert_eq!(
        fixture
            .store
            .stored_api_key("anthropic")
            .expect("stored key"),
        Some("sk-trimmed".to_owned())
    );

    let error = fixture
        .store
        .save_api_key("anthropic", "   ")
        .expect_err("empty key rejected");
    assert!(matches!(error, ConfigError::Invalid { .. }));
    assert!(error.to_string().contains("must not be empty"));
    assert!(error.to_string().contains("anthropic"));

    let error = fixture
        .store
        .save_api_key("  ", "sk-key")
        .expect_err("empty provider id rejected");
    assert!(matches!(error, ConfigError::Invalid { .. }));
    assert!(error.to_string().contains("provider id must not be empty"));

    // Failed validation never corrupts the stored key.
    assert_eq!(
        fixture
            .store
            .stored_api_key("anthropic")
            .expect("stored key"),
        Some("sk-trimmed".to_owned())
    );
}

#[test]
fn remove_api_key_only_removes_the_requested_provider() {
    let fixture = Fixture::new();
    fixture
        .store
        .save_api_key("anthropic", "sk-ant")
        .expect("save anthropic");
    fixture
        .store
        .save_api_key("openai", "sk-openai")
        .expect("save openai");

    assert!(fixture
        .store
        .remove_api_key("anthropic")
        .expect("remove anthropic"));
    let auth = fixture.load();
    assert!(!auth.providers.contains_key("anthropic"));
    assert_eq!(auth.providers["openai"].api_key, "sk-openai");

    assert!(!fixture
        .store
        .remove_api_key("anthropic")
        .expect("remove absent"));
    assert!(fixture
        .store
        .remove_api_key("openai")
        .expect("remove openai"));
    assert!(fixture.load().providers.is_empty());

    // Removing from a missing auth file reports false and does not create it.
    let fresh = Fixture::new();
    assert!(!fresh
        .store
        .remove_api_key("anthropic")
        .expect("remove from missing file"));
    assert!(!fresh.auth_path.exists());
}

#[test]
fn malformed_auth_files_report_parse_errors_with_the_path_and_are_not_overwritten() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.auth_path.parent().expect("auth parent")).expect("create auth dir");
    let malformed = "this is not = [valid toml\n";
    fs::write(&fixture.auth_path, malformed).expect("write malformed auth");

    let error = fixture
        .store
        .resolve_api_key_with_env(&anthropic(), no_env)
        .expect_err("malformed auth file");
    assert!(matches!(error, ConfigError::Parse { .. }));
    assert_eq!(error_path(&error), Some(fixture.auth_path.as_path()));
    let rendered = error.to_string();
    assert!(rendered.contains("failed to parse"));
    assert!(rendered.contains(&fixture.auth_path.display().to_string()));

    // Saving refuses to overwrite a malformed auth file.
    let error = fixture
        .store
        .save_api_key("anthropic", "sk-new")
        .expect_err("save must not clobber malformed auth");
    assert!(matches!(error, ConfigError::Parse { .. }));
    assert_eq!(
        fs::read_to_string(&fixture.auth_path).expect("read auth"),
        malformed
    );

    // Environment resolution wins before the auth file is read.
    let key = fixture
        .store
        .resolve_api_key_with_env(&anthropic(), |_| Some("env-key".to_owned()))
        .expect("env short-circuits auth parsing");
    assert_eq!(key, "env-key");

    // Wrong value shapes are also parse errors with the path.
    fs::write(&fixture.auth_path, "[providers.anthropic]\napi_key = 5\n").expect("write bad shape");
    let error = fixture.store.load().expect_err("bad auth shape");
    assert!(matches!(error, ConfigError::Parse { .. }));
    assert_eq!(error_path(&error), Some(fixture.auth_path.as_path()));
}

#[test]
fn provider_lookup_reports_unknown_providers() {
    let fixture = Fixture::new();
    let catalog = load_model_catalog(None).expect("bundled catalog");
    let error = fixture
        .store
        .resolve_provider_key_with_env(&catalog, "does-not-exist", no_env)
        .expect_err("unknown provider");
    assert!(
        matches!(error, ConfigError::UnknownProvider { ref provider } if provider == "does-not-exist")
    );
    assert!(error
        .to_string()
        .contains("unknown provider `does-not-exist`"));
    assert!(error.to_string().contains("model catalog"));
}

#[test]
fn debug_output_redacts_key_material() {
    let fixture = Fixture::new();
    fixture
        .store
        .save_api_key("anthropic", "sk-super-secret-value")
        .expect("save key");
    let auth = fixture.load();
    let debug = format!("{auth:?}");
    assert!(
        !debug.contains("sk-super-secret-value"),
        "AuthFile Debug leaked key: {debug}"
    );
    assert!(debug.contains("<redacted>"), "debug: {debug}");

    let provider = AuthProvider::new("sk-another-secret");
    assert_eq!(provider.profile_names(), ["default"]);
    let provider_debug = format!("{provider:?}");
    assert!(!provider_debug.contains("sk-another-secret"));
    assert!(provider_debug.contains("<redacted>"));

    let store_debug = format!("{:?}", fixture.store);
    assert!(!store_debug.contains("sk-"));
}

#[test]
fn free_functions_round_trip_and_use_the_injected_environment() {
    let dir = tempfile::tempdir().expect("create temp dir");
    let auth_path = dir.path().join("nested").join("auth.toml");

    save_api_key(&auth_path, "anthropic", "sk-free").expect("save free key");
    let key = resolve_api_key_with_env(&auth_path, &anthropic(), no_env).expect("resolve free key");
    assert_eq!(key, "sk-free");
    let key = resolve_api_key_with_env(&auth_path, &anthropic(), |_| Some("env-free".to_owned()))
        .expect("resolve env key");
    assert_eq!(key, "env-free");

    // Process-env lookup path: a unique, unset env var falls back to the file.
    let custom = provider("anthropic", "OPENCODE_RS_G1_TEST_UNSET_API_KEY_ENV");
    let key = resolve_api_key(&auth_path, &custom).expect("fallback to auth file");
    assert_eq!(key, "sk-free");
    assert_eq!(
        load_auth_file(&auth_path)
            .expect("load auth")
            .providers
            .len(),
        1
    );
}

#[test]
fn keychain_fallback_is_explicit_opt_in_only() {
    let store = AuthStore::new("/tmp/opencode-rs-g1-never-touched-auth.toml");
    assert!(!store.keychain_enabled(), "keychain must be off by default");
    assert_eq!(
        store.path(),
        Path::new("/tmp/opencode-rs-g1-never-touched-auth.toml")
    );
    let opted_in = store.clone().with_keychain(true);
    assert!(opted_in.keychain_enabled());
    assert_eq!(opted_in.path(), store.path());
}

#[test]
fn config_paths_auth_store_is_bound_to_the_resolved_auth_file() {
    let dir = tempfile::tempdir().expect("create temp dir");
    let paths = ConfigPaths::from_roots(
        dir.path().join("config"),
        dir.path().join("data"),
        dir.path().join("workspace"),
    );
    let store = paths.auth_store();
    assert_eq!(store.path(), paths.auth_file.as_path());
    assert!(!store.keychain_enabled());
}

fn error_path(error: &ConfigError) -> Option<&Path> {
    match error {
        ConfigError::Parse { path, .. } | ConfigError::Invalid { path, .. } => Some(path),
        _ => None,
    }
}

#[test]
fn opencode_requires_a_real_key_and_env_or_stored_keys_take_precedence() {
    let fixture = Fixture::new();
    let catalog = load_model_catalog(None).expect("bundled catalog");

    // No env, no stored key → clean MissingApiKey. OpenCode's free models are
    // only free inside OpenCode; this build must never use the shared `public`
    // bearer as a silent key.
    let error = fixture
        .store
        .resolve_provider_key_with_env(&catalog, "opencode", no_env)
        .expect_err("opencode requires a real API key");
    assert!(
        matches!(error, ConfigError::MissingApiKey(ref missing) if missing.provider_id == "opencode" && missing.env_var == "OPENCODE_API_KEY"),
        "unexpected error: {error:?}"
    );

    // A real OPENCODE_API_KEY environment value is used.
    let key = fixture
        .store
        .resolve_provider_key_with_env(&catalog, "opencode", |name| {
            (name == "OPENCODE_API_KEY").then(|| "sk-env-opencode".to_owned())
        })
        .expect("env key");
    assert_eq!(key, "sk-env-opencode");

    // A stored key is used when env is absent.
    fixture
        .store
        .save_api_key("opencode", "sk-stored-opencode")
        .expect("save stored opencode key");
    let key = fixture
        .store
        .resolve_provider_key_with_env(&catalog, "opencode", no_env)
        .expect("stored key");
    assert_eq!(key, "sk-stored-opencode");
    // A blank/whitespace env value is ignored → stored key still used.
    let key = fixture
        .store
        .resolve_provider_key_with_env(&catalog, "opencode", |_| Some("   ".to_owned()))
        .expect("blank env falls through");
    assert_eq!(key, "sk-stored-opencode");
}

#[test]
fn no_bundled_provider_gets_a_fallback_key_without_config() {
    let fixture = Fixture::new();
    let catalog = load_model_catalog(None).expect("bundled catalog");
    for id in [
        "anthropic",
        "opencode",
        "openai",
        "google",
        "openrouter",
        "meta",
        "deepseek",
        "groq",
    ] {
        let result = fixture
            .store
            .resolve_provider_key_with_env(&catalog, id, no_env);
        assert!(result.is_err(), "{id} must require a real configured key");
    }
}

#[test]
fn environment_only_providers_skip_saved_keys_and_malformed_stores() {
    let fixture = Fixture::new();
    let mut route = anthropic();
    route.env_only = true;
    fixture
        .store
        .save_api_key("anthropic", "fixture-fallback")
        .unwrap();
    for contents in [None, Some("broken [ provider")] {
        if let Some(contents) = contents {
            fs::write(&fixture.auth_path, contents).unwrap();
        }
        let before = fs::read(&fixture.auth_path).unwrap();
        for value in [None, Some("  ")] {
            let env = |name: &str| {
                assert_eq!(name, "ANTHROPIC_API_KEY");
                value.map(str::to_owned)
            };
            let error = fixture
                .store
                .resolve_api_key_with_env(&route, env)
                .unwrap_err();
            let text = error.to_string();
            assert!(matches!(error,ConfigError::MissingApiKey(missing) if missing.env_only));
            assert!(text.contains("ANTHROPIC_API_KEY") && text.contains("environment only"));
            for hidden in ["fixture-fallback", "broken", "auth set", "auth.toml"] {
                assert!(!text.contains(hidden));
            }
            assert!(!fixture.store.has_api_key_with_env(&route, env).unwrap());
        }
        assert_eq!(
            fixture
                .store
                .resolve_api_key_with_env(&route, |_| Some("  fixture-env  ".into()))
                .unwrap(),
            "fixture-env"
        );
        assert_eq!(fs::read(&fixture.auth_path).unwrap(), before);
    }
    assert!(fixture
        .store
        .resolve_api_key_with_env(&anthropic(), no_env)
        .is_err());
}

#[test]
fn environment_only_providers_honor_declared_aliases_without_falling_back() {
    let fixture = Fixture::new();
    let mut route = provider("google", "GEMINI_API_KEY");
    route.kind = ProviderKind::OpenAiCompat;
    route.env_only = true;
    let alias = |name: &str| (name == "GOOGLE_API_KEY").then(|| "fixture-alias".to_owned());
    assert_eq!(
        fixture
            .store
            .resolve_api_key_with_env(&route, alias)
            .unwrap(),
        "fixture-alias"
    );
    assert_eq!(
        fixture
            .store
            .resolve_api_key_with_env(&route, |name| Some(name.to_owned()))
            .unwrap(),
        "GEMINI_API_KEY"
    );
    route.api_key_env = "TEAM_PROXY_KEY".to_owned();
    assert!(!fixture.store.has_api_key_with_env(&route, alias).unwrap());
    assert!(!fixture.auth_path.exists());
}
