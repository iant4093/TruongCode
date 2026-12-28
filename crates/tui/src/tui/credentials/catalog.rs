//! Never collect a key for a catalog controlled by the open project.
use std::{
    collections::HashMap,
    fs, io,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use opencode_core::ModelCatalog;
use opencode_integrations::config::{catalog_for, provider_auth_env_aliases, ConfigPaths};
use zeroize::Zeroizing;

use super::Provider;

#[derive(PartialEq, Eq)]
pub(in crate::tui) struct Location {
    source: Option<PathBuf>,
    auth: PathBuf,
}

// An empty first-run data directory need not exist yet. Pin the resolved
// parent path without creating anything, including on Escape.
pub(in crate::tui) fn user_destination(path: &Path) -> Result<PathBuf, &'static str> {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    {
        return Err(UNAVAILABLE);
    }
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_file() => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        _ => return Err(UNAVAILABLE),
    }
    for parent in path.ancestors().skip(1) {
        match fs::canonicalize(parent) {
            Ok(dir) if dir.is_dir() => {
                return Ok(dir.join(path.strip_prefix(parent).map_err(|_| UNAVAILABLE)?));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(UNAVAILABLE),
        }
    }
    Err(UNAVAILABLE)
}

fn location(paths: &ConfigPaths) -> Result<Location, &'static str> {
    if paths.auth_file != paths.data_dir.join("auth.toml") {
        return Err(UNAVAILABLE);
    }
    // Match the writer's direct-file policy before collecting any key or
    // loading profile labels. A redirected per-user parent is not a store.
    for path in [&paths.data_dir, &paths.auth_file] {
        match fs::symlink_metadata(path) {
            Ok(info) => {
                if info.is_symlink() {
                    return Err(UNAVAILABLE);
                }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
                    if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                        return Err(UNAVAILABLE);
                    }
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(UNAVAILABLE),
        }
    }
    let auth = user_destination(&paths.auth_file)?;
    let root = paths
        .workspace_root
        .canonicalize()
        .map_err(|_| UNAVAILABLE)?;
    if auth.starts_with(&root) {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .and_then(|dir| PathBuf::from(dir).canonicalize().ok());
        let data = if cfg!(windows) {
            "AppData/Local/opencode-rs/auth.toml"
        } else {
            ".local/share/opencode-rs/auth.toml"
        };
        if home.as_ref() != Some(&root) || auth != root.join(data) {
            return Err("Use the global credential store outside this project.");
        }
    }
    Ok(Location {
        auth,
        source: source(paths)?,
    })
}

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

fn env_set(aliases: &[&str], name: &str, present: impl Fn(&str) -> bool) -> bool {
    present(name) || aliases.iter().any(|alias| present(alias))
}

pub(in crate::tui) fn provider_rows(
    paths: &ConfigPaths,
    expected: &ModelCatalog,
) -> Result<Vec<Provider>, &'static str> {
    let location = Arc::new(location(paths)?);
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
            // A previously saved profile may remain for explicit CLI removal.
            // It is neither a key source nor a destination in this form.
            let stored = auth.providers.get(&spec.id).filter(|_| !spec.env_only);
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
            let origin = origin(&spec.base_url)?;
            if auth.contains_saved_key(profile)
                || auth.contains_saved_key(&spec.id)
                || auth.contains_saved_key(&origin)
            {
                return None;
            }
            let profiles = stored
                .map(|entry| {
                    entry
                        .profile_names()
                        .into_iter()
                        .filter(|name| valid_id(name) && !auth.contains_saved_key(name))
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            Some(Provider {
                profiles,
                revision: stored.map(|entry| entry.revision()),
                location: Arc::clone(&location),
                origin,
                id: spec.id.clone(),
                stored: stored.is_some_and(|entry| !entry.api_key.trim().is_empty()),
                env_only: spec.env_only,
                profile: profile.to_owned(),
                environment: env_set(provider_auth_env_aliases(spec), &spec.api_key_env, |name| {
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
    use opencode_integrations::config::provider_key_env_aliases;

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
    fn provider_auth_env_aliases_do_not_shadow_custom_bindings_in_the_connection_picker() {
        let catalog = opencode_integrations::config::load_model_catalog(None).unwrap();
        let mut provider = catalog.provider("meta").unwrap().clone();
        let present = |name: &str| name == "META_MODEL_API_KEY";
        assert!(env_set(
            provider_auth_env_aliases(&provider),
            &provider.api_key_env,
            present
        ));
        provider.api_key_env = "PRIVATE_GATEWAY_KEY".into();
        assert!(!env_set(
            provider_auth_env_aliases(&provider),
            &provider.api_key_env,
            present
        ));
        assert!(env_set(
            provider_auth_env_aliases(&provider),
            &provider.api_key_env,
            |name| name == "PRIVATE_GATEWAY_KEY"
        ));
    }

    #[test]
    fn provider_environment_status_respects_aliases_without_reading_any_real_keys() {
        assert!(env_set(
            provider_key_env_aliases("google"),
            "PRIMARY",
            |key| key == "GOOGLE_API_KEY"
        ));
        assert!(env_set(
            provider_key_env_aliases("meta"),
            "PRIMARY",
            |key| key == "META_MODEL_API_KEY"
        ));
        assert!(env_set(
            provider_key_env_aliases("other"),
            "PRIMARY",
            |key| key == "PRIMARY"
        ));
        assert!(!env_set(
            provider_key_env_aliases("other"),
            "PRIMARY",
            |key| key == "GOOGLE_API_KEY"
        ));
    }
}
