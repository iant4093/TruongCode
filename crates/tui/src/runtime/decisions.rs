//! Classification is a separate paid request. Never infer support from
//! protocol compatibility or send another provider's credentials.

use std::sync::Arc;

use opencode_core::model::{ModelCatalog, ModelSpec, ProviderKind};
use opencode_integrations::config::{catalog_for, load_config, Config, LoadedConfig};
use opencode_storage::repository::{SessionRecord, SqliteRepository};
use opencode_tools::classify::{ClassifyTool, GeminiDecision};

pub(super) const PROVIDER: &str = "openai";
pub(super) const DECISION_MODEL: &str = "gpt-6-luna";
pub(super) const GOOGLE: &str = "google";

fn enabled(config: &Config, provider: &str) -> bool {
    match provider {
        PROVIDER => config.openai_decisions,
        GOOGLE => config.google_decisions,
        _ => false,
    }
}

pub(super) fn tool(
    loaded: &LoadedConfig,
    active: &ModelSpec,
    repository: &SqliteRepository,
    session: &SessionRecord,
) -> Option<Arc<ClassifyTool>> {
    tool_with_env(loaded, active, repository, session, |name| {
        std::env::var(name).ok()
    })
}

fn tool_with_env(
    loaded: &LoadedConfig,
    active: &ModelSpec,
    repository: &SqliteRepository,
    session: &SessionRecord,
    env: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
) -> Option<Arc<ClassifyTool>> {
    if !enabled(&loaded.config, &active.provider) || session.parent_id.is_some() {
        return None;
    }
    let paths = loaded.paths.clone();
    let permissions = loaded.config.permissions.clone();
    let active = active.clone();
    let provider = active.provider.clone();
    let original = loaded.catalog.provider(&active.provider)?.clone();
    if !eligible(&loaded.catalog, &active) {
        return None;
    }
    let repo = repository.clone();
    let selected = session.clone();
    // Never transfer a review or approval to a different account, project
    // or routing table while a permission prompt is on screen.
    let current = move || -> Option<String> {
        let row = repo.get_session(selected.id).ok()??;
        if row.parent_id.is_some()
            || row.created_at != selected.created_at
            || row.workspace_path != selected.workspace_path
            || row.model_id != selected.model_id
        {
            return None;
        }
        let policy = load_config(&paths).ok()?;
        if !enabled(&policy, &active.provider) || policy.permissions != permissions {
            return None;
        }
        let catalog = catalog_for(&paths).ok()?;
        if catalog.provider(&active.provider) != Some(&original)
            || catalog.model(&active.id) != Some(&active)
        {
            return None;
        }
        resolve(true, &catalog, &active, || {
            paths
                .auth_store()
                .resolve_provider_key_with_env(&catalog, &active.provider, &env)
                .ok()
        })
    };
    let key = current()?;
    let tool = match provider.as_str() {
        GOOGLE => ClassifyTool::google(key.clone()),
        PROVIDER => ClassifyTool::new(key.clone()),
        _ => return None,
    };
    Some(Arc::new(tool.with_availability_check(move || {
        current().as_ref() == Some(&key)
    })))
}

fn eligible(catalog: &ModelCatalog, active: &ModelSpec) -> bool {
    if active.retired_replacement.is_some() || active.supports_tools == Some(false) {
        return false;
    }
    let mut providers = catalog.providers.iter().filter(|p| p.id == active.provider);
    let Some(route) = providers.next() else {
        return false;
    };
    if providers.next().is_some()
        || route.kind != ProviderKind::OpenAiCompat
        || route.api.is_some()
        || route.model_aliases.contains_key(&active.id)
    {
        return false;
    }
    let unique = |id: &str| {
        let mut models = catalog.models.iter().filter(|model| model.id == id);
        models.next().is_some_and(|model| {
            model.provider == active.provider && model.retired_replacement.is_none()
        }) && models.next().is_none()
    };
    if !unique(&active.id) {
        return false;
    }
    let url = route.base_url.strip_suffix('/').unwrap_or(&route.base_url);
    match active.provider.as_str() {
        PROVIDER => {
            route.api_key_env == "OPENAI_API_KEY"
                && matches!(
                    url,
                    "https://api.openai.com/v1/responses"
                        | "https://api.openai.com/v1"
                        | "https://api.openai.com/v1/chat/completions"
                )
                && unique(DECISION_MODEL)
                && !route.model_aliases.contains_key(DECISION_MODEL)
        }
        GOOGLE => {
            route.api_key_env == "GEMINI_API_KEY"
                && url == "https://generativelanguage.googleapis.com/v1beta/openai"
                && GeminiDecision::ALL.into_iter().all(|version| {
                    !catalog.models.iter().any(|m| {
                        m.id == version.reference()
                            || (m.provider == GOOGLE && m.id == version.id())
                    }) && !route.model_aliases.values().any(|id| id == version.id())
                })
        }
        _ => false,
    }
}

fn resolve(
    enabled: bool,
    catalog: &ModelCatalog,
    active: &ModelSpec,
    key: impl FnOnce() -> Option<String>,
) -> Option<String> {
    if !enabled || !eligible(catalog, active) {
        return None;
    }
    key().filter(|key| {
        !key.is_empty()
            && !key.eq_ignore_ascii_case("public")
            && key.bytes().all(|c| c.is_ascii_graphic())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::Tool;
    use opencode_integrations::config::load_model_catalog;

    fn forbidden() -> Option<String> {
        panic!("Ineligible routes must not resolve credentials")
    }

    #[test]
    fn direct_active_route_with_a_key_is_required() {
        let catalog = load_model_catalog(None).unwrap();
        let active = catalog.model("gpt-6.3-astra").unwrap();
        let other = catalog.model("claude-haiku-5-5").unwrap();
        assert!(resolve(false, &catalog, active, forbidden).is_none());
        assert!(resolve(true, &catalog, other, forbidden).is_none());
        assert!(resolve(true, &catalog, active, || None).is_none());
        assert!(resolve(true, &catalog, active, || Some("   ".into())).is_none());
        let tool =
            ClassifyTool::new(resolve(true, &catalog, active, || Some("fixture".into())).unwrap());
        assert_eq!(tool.name(), "classify");
        assert!(tool.is_read_only());
        assert!(!tool.definition().description.contains("fixture"));
    }

    #[test]
    fn ambiguous_custom_or_retired_models_never_look_up_a_key() {
        let catalog = load_model_catalog(None).unwrap();
        let active = catalog.model("gpt-6.3-astra").unwrap();
        let mut altered = catalog.clone();
        let idx = altered
            .providers
            .iter()
            .position(|entry| entry.id == PROVIDER)
            .unwrap();
        for url in [
            "http://api.openai.com/v1",
            "https://api.openai.com.invalid/v1",
            "https://api.openai.com/v1?proxy",
            "https://user@api.openai.com/v1",
            "https://proxy.test/v1/responses",
        ] {
            altered.providers[idx].base_url = url.into();
            assert!(resolve(true, &altered, active, forbidden).is_none());
        }
        altered.providers[idx] = catalog.providers[idx].clone();
        altered.providers[idx].api_key_env = "CUSTOM_KEY".into();
        assert!(resolve(true, &altered, active, forbidden).is_none());
        altered.providers[idx] = catalog.providers[idx].clone();
        altered.providers.push(catalog.providers[idx].clone());
        assert!(resolve(true, &altered, active, forbidden).is_none());
        let mut altered = catalog.clone();
        altered
            .models
            .push(catalog.model(DECISION_MODEL).unwrap().clone());
        assert!(resolve(true, &altered, active, forbidden).is_none());
        altered.models.retain(|model| model.id != DECISION_MODEL);
        assert!(resolve(true, &altered, active, forbidden).is_none());
        let mut luna = catalog.model(DECISION_MODEL).unwrap().clone();
        luna.retired_replacement = Some("other".into());
        altered.models.push(luna);
        assert!(resolve(true, &altered, active, forbidden).is_none());
    }

    #[test]
    fn google_requires_an_exact_chat_route_and_never_falls_back_to_another_provider() {
        let catalog = load_model_catalog(None).unwrap();
        let model = catalog.model("gemini-4-neon").unwrap();
        let provider = catalog
            .providers
            .iter()
            .position(|p| p.id == GOOGLE)
            .unwrap();
        assert_eq!(
            resolve(true, &catalog, model, || Some("synthetic".into())).as_deref(),
            Some("synthetic")
        );
        assert!(resolve(false, &catalog, model, forbidden).is_none());
        for bad in ["", " ", "public", "some key", "evil\r\nheader"] {
            assert!(resolve(true, &catalog, model, || Some(bad.to_owned())).is_none());
        }
        for url in [
            "https://api.openai.com/v1",
            "http://generativelanguage.googleapis.com/v1beta/openai/",
            "https://generativelanguage.googleapis.com/v1beta/openai?key=private",
            "https://generativelanguage.googleapis.com.invalid/v1beta/openai",
            "https://x@generativelanguage.googleapis.com/v1beta/openai",
            "https://generativelanguage.googleapis.com/v1beta/decisions",
        ] {
            let mut bad = catalog.clone();
            bad.providers[provider].base_url = url.into();
            assert!(resolve(true, &bad, model, forbidden).is_none());
        }
        for change in 0..7 {
            let mut bad = catalog.clone();
            let route = &mut bad.providers[provider];
            match change {
                0 => route.api_key_env = "OPENAI_API_KEY".into(),
                1 => route.kind = ProviderKind::Anthropic,
                2 => {
                    route
                        .model_aliases
                        .insert(model.id.clone(), "alternate".into());
                }
                3 => bad.providers.push(catalog.providers[provider].clone()),
                4 => bad.models.push(model.clone()),
                5 => {
                    let mut chat = model.clone();
                    chat.id = GeminiDecision::One.id().into();
                    bad.models.push(chat);
                }
                _ => {
                    bad.models.retain(|item| item.id != model.id);
                }
            }
            assert!(resolve(true, &bad, model, forbidden).is_none());
        }
        let mut text = model.clone();
        text.supports_tools = Some(false);
        assert!(resolve(true, &catalog, &text, forbidden).is_none());
    }

    #[tokio::test]
    async fn paid_tool_checks_live_policy_credential_route_and_chat_ownership() {
        use opencode_integrations::config::{ConfigLoader, ConfigPaths};
        use opencode_storage::repository::NewSession;
        use std::fs;
        for (provider, id, setting) in [
            ("google", "gemini-4-neon", "google_decisions"),
            ("openai", "gpt-6-luna", "openai_decisions"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let workspace = root.join("project");
            fs::create_dir_all(&workspace).unwrap();
            let paths = ConfigPaths::from_roots(root.join("config"), root.join("data"), &workspace);
            fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
            let repo = SqliteRepository::open_in_memory().unwrap();
            let session = repo
                .create_session(&NewSession::new(
                    opencode_core::normalize_path(&workspace),
                    id,
                ))
                .unwrap();
            let off = format!("{setting}=false\n");
            let on = format!("{setting}=true\n");
            fs::write(&paths.global_config, &on).unwrap();
            let loaded = ConfigLoader::new(paths.clone()).load().unwrap();
            let model = loaded.catalog.model(id).unwrap();
            let tool = || tool_with_env(&loaded, model, &repo, &session, |_| None);
            assert!(tool().is_none());
            let auth = paths.auth_store();
            let key = "synthetic-private-route-key";
            auth.save_api_key(provider, key).unwrap();
            let classifier = tool().unwrap();
            assert!(classifier.available().await);
            let exposed = format!("{classifier:?} {:?}", classifier.definition());
            assert!(!exposed.contains(key));
            assert!(exposed.contains(provider));
            let other = if provider == "google" {
                "gpt-6-luna"
            } else {
                "gemini-4-neon"
            };
            let alternate = loaded.catalog.model(other).unwrap();
            assert!(
                tool_with_env(&loaded, alternate, &repo, &session, |_| panic!(
                    "other credential"
                ))
                .is_none()
            );
            fs::write(&paths.project_config, &off).unwrap();
            assert!(!classifier.available().await);
            assert!(tool().is_none());
            fs::write(&paths.project_config, "[permissions]\nsubagent='deny'\n").unwrap();
            assert!(!classifier.available().await);
            fs::remove_file(&paths.project_config).unwrap();
            assert!(classifier.available().await);
            auth.save_api_key(provider, "rotated-test-key").unwrap();
            assert!(!classifier.available().await);
            assert!(tool().unwrap().available().await);
            auth.save_api_key(provider, key).unwrap();
            fs::write(&paths.global_config, &off).unwrap();
            assert!(!classifier.available().await);
            fs::write(&paths.global_config, &on).unwrap();
            let overlay = paths.user_model_catalog();
            fs::write(&overlay,format!("[[providers]]\nid={provider:?}\nkind=\"openai_compat\"\nbase_url=\"https://gateway.invalid\"\napi_key_env=\"UNTRUSTED\"\n")).unwrap();
            assert!(!classifier.available().await);
            fs::remove_file(overlay).unwrap();
            assert!(classifier.available().await);
            repo.move_session_to_workspace(session.id, "/elsewhere")
                .unwrap();
            assert!(!classifier.available().await);
            assert!(tool().is_none());
        }
    }
}
