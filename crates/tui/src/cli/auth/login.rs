//! Offline environment checks and optional local profile review. Only a profile label can reach the key
//! store. The provider, endpoint and credential input stay out of the form.

use super::{
    choose, interactive, pick_profile, profile_choices, AuthFile, Choice, CliError, Labels,
};
use opencode_integrations::config::AuthStore;
use std::io::Write;

const MAX_NAME: usize = 64;

/// Check the configured binding only. Environment overrides and saved
/// profiles are independent, and presence says nothing about server access.
pub(in crate::cli) fn check_environment(args: &crate::cli::LoginArgs) -> Result<i32, CliError> {
    if args.profile.is_some() || !args.answer.is_empty() {
        return Err(error("Omit --profile and --answer with --method env."));
    }
    let exact = || error("Supply an exact, unique catalog provider ID with --method env.");
    let id = args
        .provider
        .as_deref()
        .filter(|id| {
            !id.is_empty()
                && id.trim() == *id
                && !id.chars().any(crate::reference::lines::unsafe_character)
        })
        .ok_or_else(exact)?;
    let unavailable =
        || error("The local model catalog or key variable is invalid or unavailable.");
    let root = crate::runtime::current_workspace_root().map_err(|_| unavailable())?;
    let paths = crate::runtime::config_paths(&root).map_err(|_| unavailable())?;
    let catalog = crate::runtime::offline_catalog(&paths).ok_or_else(unavailable)?;
    let mut matches = catalog.providers.iter().filter(|spec| spec.id == id);
    let provider = matches.next().ok_or_else(exact)?;
    if matches.next().is_some() {
        return Err(exact());
    }
    report_environment(provider)
}

pub(in crate::cli) fn environment_provider<'a>(
    catalog: &'a opencode_core::ModelCatalog,
    id: &str,
    can_check: bool,
) -> Result<Option<&'a opencode_core::ProviderSpec>, CliError> {
    let mut matches = catalog.providers.iter().filter(|spec| spec.id == id);
    let Some(spec) = matches.next() else {
        return Ok(None);
    };
    if !spec.env_only && !matches.clone().any(|other| other.env_only) {
        return Ok(None);
    }
    if matches.next().is_some()
        || id.is_empty()
        || id.trim() != id
        || id.chars().any(crate::reference::lines::unsafe_character)
    {
        return Err(error("Choose a unique catalog provider ID."));
    }
    if !can_check {
        return Err(error(super::ENV_ONLY));
    }
    Ok(Some(spec))
}

pub(in crate::cli) fn report_environment(
    provider: &opencode_core::ProviderSpec,
) -> Result<i32, CliError> {
    if !super::variables(provider).all(valid_binding) {
        return Err(error(
            "The local model catalog or key variable is invalid or unavailable.",
        ));
    }
    if !super::variables(provider).any(super::env_present) {
        return Err(error(if provider.env_only {
            "This provider uses environment credentials only. Set its key variable and retry."
        } else {
            "No nonblank environment key is set for this provider."
        }));
    }
    crate::cli::print_listing(|out| {
        writeln!(
            out,
            "An environment key is set. No provider request was made."
        )
    })
}

fn valid_binding(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Create,
    Replace,
    Current,
}

pub(in crate::cli) struct Form<'a> {
    action: Option<Action>,
    profile: Option<&'a str>,
}

fn error(text: &str) -> CliError {
    CliError::Message(text.to_owned())
}

impl<'a> Form<'a> {
    pub(in crate::cli) fn parse(args: &'a crate::cli::LoginArgs) -> Result<Option<Self>, CliError> {
        let values = &args.answer;
        if args.guided_profile() {
            if args.profile.is_some() || !values.is_empty() {
                return Err(error("Omit --profile and --answer with --method profile."));
            }
            if !interactive() {
                return Err(error("Use --method profile in a terminal. For scripts, use --answer with an action and profile."));
            }
            return Ok(Some(Self {
                action: None,
                profile: None,
            }));
        }
        if values.is_empty() {
            return Ok(None);
        }
        if values.len() > 2 {
            return Err(error("Supply at most one action and one profile."));
        }
        let mut action = None;
        let mut profile = None;
        for value in values {
            if value.len() > "profile=".len() + MAX_NAME {
                return Err(error(
                    "Login answer too long. Profile names use at most 64 bytes.",
                ));
            }
            let (field, value) = value
                .split_once('=')
                .filter(|(key, _)| !key.is_empty())
                .ok_or_else(|| error("Expected --answer FIELD=VALUE."))?;
            let slot = match field {
                "action" => &mut action,
                "profile" => &mut profile,
                _ => return Err(error("Unknown login field. Use only action and profile.")),
            };
            if slot.replace(value).is_some() {
                return Err(error("Supply each login field only once."));
            }
        }
        let action = match action {
            Some("create") => Some(Action::Create),
            Some("replace") => Some(Action::Replace),
            Some("current") if profile.is_some() => {
                return Err(error("The profile field is inactive for action=current."));
            }
            Some("current") => Some(Action::Current),
            None => None,
            _ => {
                return Err(error(
                    "Choose action=create, action=replace or action=current.",
                ))
            }
        };
        Ok(Some(Self { action, profile }))
    }

    pub(in crate::cli) fn profile(
        self,
        store: &AuthStore,
        auth: &AuthFile,
        provider: &str,
        environment: &super::Environment<'_>,
        overridden: bool,
        reviewed_account: impl Fn() -> Result<AuthFile, CliError>,
    ) -> Result<String, CliError> {
        if self.action.is_none() && !interactive() {
            return Err(error(
                "Supply --answer action=create or action=replace without a terminal.",
            ));
        }
        // Only --method profile starts with both fields unset.
        let guided = self.action.is_none() && self.profile.is_none();
        // Provider selection may itself have taken place in a picker.
        let fresh = guided.then(&reviewed_account).transpose()?;
        let auth = fresh.as_ref().unwrap_or(auth);
        let entry = auth.providers.get(provider);
        let names = entry.map(profile_choices).transpose()?.unwrap_or_default();
        let candidates = if guided {
            Some(replacements(&names, auth, store, provider, environment)?)
        } else {
            None
        };
        let action = match self.action {
            Some(action) => action,
            None => choose_action(candidates.as_ref().is_none_or(|c| !c.is_empty()))?,
        };
        // Do not display any names or enter the next field if the chosen
        // provider, route or visible replacements changed during review.
        if let Some(choices) = &candidates {
            let current = reviewed_account()?;
            if action == Action::Replace
                && current != *auth
                && *choices != replacements(&names, &current, store, provider, environment)?
            {
                return Err(error("Saved profiles changed. Review them again."));
            }
        }
        if action != Action::Create && entry.is_none() {
            return Err(error(
                "No saved profile to replace. Use action=create to add one.",
            ));
        }

        let name = match (action, self.profile) {
            // The selected name comes only from the reviewed account.
            (Action::Current, _) => names
                .first()
                .ok_or_else(|| error("No selected profile."))?
                .to_string(),
            (_, Some(name)) => name.to_owned(),
            (_, None) if !interactive() => {
                return Err(error("Supply --answer profile=NAME without a terminal."))
            }
            (Action::Replace, None) => pick_profile(
                candidates.as_deref().unwrap_or(&names),
                auth,
                store,
                provider,
                environment,
                super::ProfileAction::Replace,
                overridden,
            )?
            .to_owned(),
            (Action::Create, None) => new_name()?,
        };
        environment.validate_login_profile(auth, store, provider, &name)?;

        // For key replacement require an exact, unique spelling. Also
        // reserve case and padding variants so a creation cannot shadow it.
        let mut matches = names
            .into_iter()
            .filter(|s| s.trim().eq_ignore_ascii_case(&name));
        let first = matches.next();
        if matches.next().is_some() {
            return Err(error("Ambiguous saved profile name. Check auth.toml."));
        }
        if action == Action::Create {
            if first.is_some() {
                return Err(error(
                    "That profile name is already in use. Choose another name.",
                ));
            }
        } else if first != Some(name.as_str()) || !entry.is_some_and(|e| e.has_profile_key(&name)) {
            return Err(error(
                "Choose an exact saved profile name with an existing key.",
            ));
        }
        Ok(name)
    }
}

// Match the final exact-name check. Even a private, padded or empty-key
// entry can make a public label ambiguous, so count it before filtering.
fn replacements<'a>(
    names: &[&'a str],
    auth: &AuthFile,
    store: &AuthStore,
    provider: &str,
    environment: &super::Environment<'_>,
) -> Result<Vec<&'a str>, CliError> {
    let Some(entry) = auth.providers.get(provider) else {
        return Ok(Vec::new());
    };
    if names.len() > crate::cli::auth_picker::MAX_CHOICES {
        return Err(error(
            "Too many saved profiles for guided login. Use --answer with the exact profile name.",
        ));
    }
    let mut counts = std::collections::BTreeMap::new();
    for name in names {
        let trimmed = name.trim();
        if trimmed.len() <= MAX_NAME {
            *counts.entry(trimmed.to_ascii_lowercase()).or_insert(0usize) += 1;
        }
    }
    Ok(names
        .iter()
        .copied()
        .filter(|name| {
            name.len() <= MAX_NAME
                && counts.get(&name.to_ascii_lowercase()) == Some(&1)
                && entry.has_profile_key(name)
                && environment.public_profile(auth, store, provider, name)
        })
        .collect())
}

fn choose_action(allow_replace: bool) -> Result<Action, CliError> {
    let labels = Labels {
        title: "Choose a profile action",
        prompt: "Action number or name",
        empty: "No actions found",
        invalid_number: "Choose a profile action from the list.",
    };
    let choices = [
        Choice {
            name: "create",
            hint: " (new profile)",
            private: false,
        },
        Choice {
            name: "replace",
            hint: " (saved profile)",
            private: !allow_replace,
        },
    ];
    match choose(labels, &choices)? {
        Some(0) => Ok(Action::Create),
        Some(1) => Ok(Action::Replace),
        _ => Err(error("Cancelled.")),
    }
}

fn new_name() -> Result<String, CliError> {
    loop {
        let input = crate::cli::read_masked_input(
            Some("New profile name (hidden, up to 64 characters): "),
            MAX_NAME,
        );
        eprintln!();
        let name = input?;
        if !name.is_empty() {
            return Ok(name);
        }
        eprintln!("Profile name required. Enter a name or press Esc to cancel.");
    }
}
