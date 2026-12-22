//! Protect existing session routes when a gateway offers a model name
//! already in use. Only setup allocates local IDs. Hand-written overlays
//! retain their existing explicit override semantics.

use super::{ModelCatalog, PreparedCustomProvider, ProviderSpec, CUSTOM_LOCAL_KEY_PLACEHOLDER};
use opencode_integrations::config::provider_key_env_aliases;
use opencode_integrations::config::{AuthProvider, AuthStore, ConfigError};
use std::collections::{BTreeMap, HashSet};

type Aliases = BTreeMap<String, String>;

impl PreparedCustomProvider {
    /// A provider ID is a credential namespace. Protect retained profiles
    /// as well as the active account, including an environment key which
    /// would take precedence over a newly pasted key.
    pub(crate) fn check_key_binding(
        &self,
        auth: &AuthStore,
        provider: &ProviderSpec,
        saved: Option<&AuthProvider>,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<(), String> {
        if !self.new_endpoint {
            return Ok(());
        }
        let bound = saved.is_some_and(|profile| {
            profile.profile_names().len() > 1
                || !matches!(profile.api_key.trim(), "" | CUSTOM_LOCAL_KEY_PLACEHOLDER)
        });
        let resolved = match auth.resolve_api_key_with_env(provider, env) {
            Ok(key) => key != CUSTOM_LOCAL_KEY_PLACEHOLDER,
            Err(ConfigError::MissingApiKey(_)) => false,
            Err(_) => return Err("Could not review the gateway's saved credentials.".to_owned()),
        };
        if bound || resolved {
            return Err("That provider ID already has credentials for another address. Choose a new provider ID to keep the keys separate.".to_owned());
        }
        Ok(())
    }

    pub(crate) fn selected_model<'a>(&'a self, remote: &'a str) -> &'a str {
        let remote = remote.trim();
        self.catalog
            .provider(&self.id)
            .and_then(|provider| {
                provider
                    .model_aliases
                    .iter()
                    .find(|(_, wire)| wire.as_str() == remote)
            })
            .map_or(remote, |(local, _)| local.as_str())
    }
}

pub(super) fn resolve_ids(
    bundled: &ModelCatalog,
    user: &ModelCatalog,
    provider_id: &str,
    api_key_env: &str,
    remote_ids: &[String],
) -> Result<(Aliases, Vec<String>), String> {
    // '-' and '_' normalize to the same environment variable. A new
    // endpoint must never silently inherit a different provider's key.
    if bundled
        .providers
        .iter()
        .chain(&user.providers)
        .any(|other| {
            other.id != provider_id
                && (other.api_key_env.eq_ignore_ascii_case(api_key_env)
                    || provider_key_env_aliases(&other.id)
                        .iter()
                        .any(|key| key.eq_ignore_ascii_case(api_key_env)))
        })
    {
        return Err("That provider ID shares a key environment variable with another provider. Choose a different ID.".to_owned());
    }

    let prior = user.provider(provider_id);
    let mut reserved = HashSet::new();
    for model in bundled.models.iter().chain(&user.models) {
        if model.provider != provider_id {
            reserved.insert(model.id.clone());
            reserved.insert(format!("{}/{}", model.provider, model.id));
        }
    }
    let mut aliases = Aliases::new();
    let mut ids = Vec::with_capacity(remote_ids.len());
    let conflict = || {
        "Those model IDs would change an existing route. Choose a different provider ID or remove the conflicting model.".to_owned()
    };
    for remote in remote_ids {
        let qualified = format!("{provider_id}/{remote}");
        let old_wire = prior.and_then(|p| p.model_aliases.get(remote));
        let was_aliased = prior.is_some_and(|p| p.model_aliases.get(&qualified) == Some(remote));
        // Preserve a legacy unqualified override instead of silently changing
        // the provider used by a saved session on the next setup edit.
        let was_literal = old_wire.is_none()
            && user
                .models
                .iter()
                .any(|m| m.id == *remote && m.provider == provider_id);
        let alias =
            was_aliased || old_wire.is_some() || (!was_literal && reserved.contains(remote));
        if reserved.contains(&qualified)
            || remote_ids.contains(&qualified)
            || user
                .models
                .iter()
                .any(|m| m.provider != provider_id && m.id == *remote && was_literal)
        {
            return Err(conflict());
        }
        if alias {
            // A different literal on this provider may have used the same
            // qualified name in earlier sessions.
            if !was_aliased
                && user
                    .models
                    .iter()
                    .any(|m| m.provider == provider_id && m.id == qualified)
            {
                return Err(conflict());
            }
            aliases.insert(qualified.clone(), remote.clone());
            ids.push(qualified);
        } else {
            ids.push(remote.clone());
        }
    }
    Ok((aliases, ids))
}
