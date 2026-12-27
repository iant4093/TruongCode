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
    if !super::variables(provider).all(valid_binding) {
        return Err(unavailable());
    }
    if !super::variables(provider).any(super::env_present) {
        return Err(error(
            "No nonblank environment key is set for this provider.",
        ));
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
    pub(in crate::cli) fn parse(values: &'a [String]) -> Result<Option<Self>, CliError> {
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
    ) -> Result<String, CliError> {
        let action = match self.action {
            Some(action) => action,
            None if interactive() => choose_action()?,
            None => {
                return Err(error(
                    "Supply --answer action=create or action=replace without a terminal.",
                ))
            }
        };
        let entry = auth.providers.get(provider);
        let names = entry.map(profile_choices).transpose()?.unwrap_or_default();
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
            (Action::Replace, None) => {
                pick_profile(&names, auth, store, provider, environment)?.to_owned()
            }
            (Action::Create, None) => new_name()?,
        };
        store.validate_profile(provider, &name)?;
        if auth.contains_saved_key(&name) || crate::tui::sensitive_line(&name) {
            return Err(error(
                "Choose a public profile name without credential material.",
            ));
        }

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

// An action can be missing only when a profile was supplied. In that
// case the implicit current profile is not an eligible choice.
fn choose_action() -> Result<Action, CliError> {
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
            private: false,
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
