//! Command overrides and per-call workers resolve credentials after startup.
//! Never pair a newly read key with the previous owner of a provider ID.
use opencode_core::{ModelCatalog, ModelSpec, PermissionRule, ProviderSpec};
use opencode_integrations::config::{catalog_from_source, load_config, ConfigError, ConfigPaths};
use zeroize::Zeroizing;

pub(super) const STALE: &str =
    "Provider settings changed or unavailable. Use a regular local model catalog and reload the workspace.";
const MAX_CATALOG_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub(super) enum KeyError {
    Stale,
    Unavailable(ConfigError),
}

type Source = Option<Zeroizing<Vec<u8>>>;

fn source(paths: &ConfigPaths) -> Result<Source, KeyError> {
    source_with(paths, |file| {
        crate::cli::attachments::read_bounded(file, MAX_CATALOG_BYTES).ok()
    })
}

fn source_with(
    paths: &ConfigPaths,
    read: impl FnOnce(&std::path::Path) -> Option<Vec<u8>>,
) -> Result<Source, KeyError> {
    let file = paths
        .model_catalog
        .clone()
        .unwrap_or_else(|| paths.user_model_catalog());
    crate::local_context::validate_user_path(&file).map_err(|_| KeyError::Stale)?;
    let selected = match std::fs::symlink_metadata(&file) {
        Ok(metadata) => metadata,
        Err(error)
            if paths.model_catalog.is_none() && error.kind() == std::io::ErrorKind::NotFound =>
        {
            return Ok(None)
        }
        Err(_) => return Err(KeyError::Stale),
    };
    // Keep an empty optional overlay distinct from a missing one.
    if selected.len() == 0 && selected.is_file() && !crate::local_context::is_link(&selected) {
        return Ok(Some(Zeroizing::new(Vec::new())));
    }
    read(&file)
        .map(|bytes| Some(Zeroizing::new(bytes)))
        .ok_or(KeyError::Stale)
}

/// A presence check needs the same catalog precedence and size bound as a
/// live selection. Never let its override turn into a credential, linked
/// file, device or pipe read. Report no source text or path to the caller.
pub(crate) fn offline_catalog(paths: &ConfigPaths) -> Option<ModelCatalog> {
    let source = source_with(paths, |file| {
        let parent = file.parent()?.canonicalize().ok()?;
        let name = file.file_name()?;
        if name.eq_ignore_ascii_case(paths.auth_file.file_name()?)
            && paths.auth_file.parent()?.canonicalize().ok()? == parent
        {
            return None;
        }
        opencode_storage::guarded_file::read_regular_prefix(
            &parent,
            std::path::Path::new(name),
            MAX_CATALOG_BYTES + 1,
        )
        .filter(|bytes| !bytes.is_empty() && bytes.len() <= MAX_CATALOG_BYTES)
    })
    .ok()?;
    let text = source
        .as_ref()
        .map(|bytes| std::str::from_utf8(bytes))
        .transpose()
        .ok()?;
    catalog_from_source(paths, text).ok()
}

pub(super) fn key(
    paths: &ConfigPaths,
    rules: &[PermissionRule],
    provider: &ProviderSpec,
    model: &ModelSpec,
    selection: impl FnOnce(&ModelCatalog) -> bool,
    read_key: impl FnOnce() -> Result<String, ConfigError>,
) -> Result<Zeroizing<String>, KeyError> {
    let policy_current =
        || load_config(paths).is_ok_and(|config| config.permission_rules() == rules);
    let before = source(paths)?;
    let text = before
        .as_ref()
        .map(|bytes| std::str::from_utf8(bytes))
        .transpose()
        .map_err(|_| KeyError::Stale)?;
    let current = catalog_from_source(paths, text).map_err(|_| KeyError::Stale)?;
    if model.provider != provider.id
        || !current
            .providers
            .iter()
            .filter(|p| p.id == provider.id)
            .eq([provider])
        || !current
            .models
            .iter()
            .filter(|m| m.id == model.id)
            .eq([model])
        || !selection(&current)
        || !policy_current()
    {
        return Err(KeyError::Stale);
    }
    let result = read_key().map(Zeroizing::new);
    // The parser is deterministic given the same bytes, catalog path and
    // bundled defaults. Recheck on errors too, before surfacing a key error.
    if !policy_current() || source(paths)? != before {
        return Err(KeyError::Stale);
    }
    result.map_err(KeyError::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_integrations::config::{catalog_for, load_model_catalog, BUNDLED_MODELS_TOML};
    use std::{fs, path::Path};

    fn paths(root: &Path) -> ConfigPaths {
        let project = root.join("project");
        fs::create_dir_all(&project).unwrap();
        let paths = ConfigPaths::from_roots(root.join("cfg"), root.join("state"), project);
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        paths
    }

    fn read(
        paths: &ConfigPaths,
        key_read: impl FnOnce() -> Result<String, ConfigError>,
    ) -> Result<Zeroizing<String>, KeyError> {
        let bundled = load_model_catalog(None).unwrap();
        let model = bundled.model("gpt-6-luna").unwrap();
        let spec = bundled.provider(&model.provider).unwrap();
        key(paths, &[], spec, model, |_| true, key_read)
    }

    #[test]
    fn live_provider_rechecks_raw_source_after_loading_both_present_and_missing_keys() {
        let root = tempfile::tempdir().unwrap();
        let paths = paths(root.path());
        let file = paths.user_model_catalog();
        let ok = || Ok("fixture-key".to_owned());
        for content in [None, Some(""), Some("# empty overlay\n")] {
            if let Some(text) = content {
                fs::write(&file, text).unwrap();
            }
            assert_eq!(*read(&paths, ok).unwrap(), "fixture-key");
        }
        let original = catalog_for(&paths).unwrap();
        for present in [true, false] {
            fs::write(&file, "# original").unwrap();
            let result = read(&paths, || {
                fs::write(&file, "# edited during credential lookup").unwrap();
                if present {
                    ok()
                } else {
                    Err(ConfigError::UnknownProvider {
                        provider: "never-display".into(),
                    })
                }
            });
            assert!(matches!(result, Err(KeyError::Stale)));
            assert_eq!(catalog_for(&paths).unwrap(), original);
        }
        let result = read(&paths, || {
            fs::write(&paths.project_config, "[permissions]\nsubagent='deny'").unwrap();
            ok()
        });
        assert!(matches!(result, Err(KeyError::Stale)));
        assert!(matches!(
            read(&paths, || panic!("project policy changed")),
            Err(KeyError::Stale)
        ));
    }

    #[test]
    fn live_provider_verifies_explicit_catalog_without_opening_hidden_or_broken_overlays() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("explicit.toml");
        let paths = paths(root.path()).with_model_catalog(&file);
        fs::write(paths.user_model_catalog(), "[[bad overlay").unwrap();
        let never = || panic!("unverifiable catalog must not reach auth");
        assert!(matches!(read(&paths, never), Err(KeyError::Stale)));
        fs::write(&file, BUNDLED_MODELS_TOML).unwrap();
        assert_eq!(
            *read(&paths, || Ok("direct-key".into())).unwrap(),
            "direct-key"
        );
        assert!(matches!(
            read(&paths, || {
                fs::remove_file(&file).unwrap();
                Ok("changed".into())
            }),
            Err(KeyError::Stale)
        ));
        fs::File::create(&file)
            .unwrap()
            .set_len(MAX_CATALOG_BYTES as u64 + 1)
            .unwrap();
        assert!(matches!(read(&paths, never), Err(KeyError::Stale)));
        fs::write(&file, b"\xff").unwrap();
        assert!(matches!(read(&paths, never), Err(KeyError::Stale)));
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(matches!(read(&paths, never), Err(KeyError::Stale)));
        #[cfg(unix)]
        {
            fs::remove_dir(&file).unwrap();
            let direct = root.path().join("direct.toml");
            fs::write(&direct, BUNDLED_MODELS_TOML).unwrap();
            std::os::unix::fs::symlink(&direct, &file).unwrap();
            assert!(catalog_for(&paths).is_ok());
            assert!(matches!(read(&paths, never), Err(KeyError::Stale)));
        }
    }
}
