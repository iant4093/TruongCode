//! Never collect a key for a catalog controlled by the open project.
use std::{collections::HashMap, fs, io, net::IpAddr, path::PathBuf};

use opencode_core::ModelCatalog;
use opencode_integrations::config::{catalog_for, provider_key_env_aliases, ConfigPaths};
use zeroize::Zeroizing;

use super::Provider;

const UNTRUSTED: &str = "Choose a provider catalog outside the project to connect.";
const UNAVAILABLE: &str =
    "Cannot read the local credential store. Check its permissions and format.";

pub(in crate::tui) fn source(paths: &ConfigPaths) -> Result<Option<PathBuf>, &'static str> {
    // Explicit catalogs can be relative to the workspace. Reject those as
    // well as user catalog symlinks leading back into the project.
    let path = paths
        .model_catalog
        .clone()
        .unwrap_or_else(|| paths.user_model_catalog());
    match fs::symlink_metadata(&path) {
        Err(err) if paths.model_catalog.is_none() && err.kind() == io::ErrorKind::NotFound => {
            Ok(None)
        }
        Ok(_) => {
            let root = fs::canonicalize(&paths.workspace_root).map_err(|_| UNTRUSTED)?;
            let canonical = fs::canonicalize(&path).map_err(|_| UNTRUSTED)?;
            if !path.is_absolute()
                || path.starts_with(&paths.workspace_root)
                || canonical.starts_with(root)
                || !canonical.is_file()
            {
                return Err(UNTRUSTED);
            }
            Ok(Some(canonical))
        }
        Err(_) => Err(UNTRUSTED),
    }
}

fn origin(raw: &str) -> Option<String> {
    if raw
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || ch == '\\')
    {
        return None;
    }
    let url = reqwest::Url::parse(raw).ok()?;
    let host = url.host_str()?;
    let local = host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    if !(url.scheme() == "https" || (url.scheme() == "http" && local))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn env_set(id: &str, name: &str, present: impl Fn(&str) -> bool) -> bool {
    present(name)
        || provider_key_env_aliases(id)
            .iter()
            .any(|alias| present(alias))
}

pub(in crate::tui) fn provider_rows(
    paths: &ConfigPaths,
    expected: &ModelCatalog,
) -> Result<Vec<Provider>, &'static str> {
    source(paths)?;
    let current = catalog_for(paths).map_err(|_| "Cannot read the provider catalog.")?;
    if &current != expected {
        return Err("The provider catalog changed. Reload before connecting.");
    }
    let auth = paths.auth_store().load().map_err(|_| UNAVAILABLE)?;
    let mut counts = HashMap::new();
    for spec in &expected.providers {
        *counts.entry(spec.id.to_ascii_lowercase()).or_insert(0usize) += 1;
    }
    let rows = current
        .providers
        .iter()
        .filter_map(|spec| {
            let stored = auth.providers.get(&spec.id);
            let profile = stored.map_or("default", |entry| entry.active_profile());
            if !valid_id(&spec.id)
                || !valid_id(profile)
                || counts.get(&spec.id.to_ascii_lowercase()) != Some(&1)
                || spec.api_key_env.is_empty()
                || !spec
                    .api_key_env
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return None;
            }
            Some(Provider {
                origin: origin(&spec.base_url)?,
                id: spec.id.clone(),
                stored: stored.is_some_and(|entry| !entry.api_key.trim().is_empty()),
                profile: profile.to_owned(),
                environment: env_set(&spec.id, &spec.api_key_env, |name| {
                    std::env::var(name)
                        .ok()
                        .map(Zeroizing::new)
                        .is_some_and(|key| !key.trim().is_empty())
                }),
            })
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return Err("No trusted, unambiguous provider is available in the catalog.");
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_origin_uses_https_or_loopback_only_and_hides_path() {
        for (raw, expected) in [
            (
                "https://api.example.test:8200/hidden/part",
                "https://api.example.test:8200",
            ),
            ("http://127.0.0.1:144/v1", "http://127.0.0.1:144"),
            ("http://[::1]/v1", "http://[::1]"),
            ("http://localhost/v1", "http://localhost"),
        ] {
            assert_eq!(origin(raw).as_deref(), Some(expected));
        }
        for raw in [
            "http://example.test",
            "http://localhost.attacker.test",
            "https://name:value@example.test",
            "https://example.test?key=value",
            "https://example.test#old",
            "ftp://localhost",
            "https://exam\nple.test",
        ] {
            assert!(origin(raw).is_none());
        }
    }

    #[test]
    fn provider_environment_status_respects_aliases_without_reading_any_real_keys() {
        assert!(env_set("google", "PRIMARY", |key| key == "GOOGLE_API_KEY"));
        assert!(env_set("meta", "PRIMARY", |key| key == "META_MODEL_API_KEY"));
        assert!(env_set("other", "PRIMARY", |key| key == "PRIMARY"));
        assert!(!env_set("other", "PRIMARY", |key| key == "GOOGLE_API_KEY"));
    }
}
