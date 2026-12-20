//! Trust only the active runtime's catalog and stores. No model calls, config
//! reloads or endpoint probes occur when opening or saving a credential.

use opencode_integrations::env_secrets::{validate_env_secret_name, EnvSecretScope};

use crate::tui::credentials::{catalog::provider_rows, Command, Form, Target};

use super::{Host, NoticeKind, Overlay, Uuid};

const UNAVAILABLE: &str =
    "Cannot read the local credential store. Check its permissions and format.";
const NOT_SAVED: &str = "Could not save this credential. Check the local store and try again.";
const CHANGED: &str = "The destination changed. Reopen credential setup and review it again.";

impl Host {
    fn provider_rows(&self) -> Result<Vec<crate::tui::credentials::Provider>, &'static str> {
        let loaded = &self.runtime.loaded;
        provider_rows(&loaded.paths, &loaded.catalog.providers)
    }

    fn credential_target(&self, command: Command) -> Result<Target, &'static str> {
        match command {
            Command::Connect => Ok(Target::Providers {
                rows: self.provider_rows()?,
                selected: 0,
            }),
            Command::Secret(name) => {
                if !name.is_empty() && validate_env_secret_name(&name).is_err() {
                    return Err("Choose an unreserved shell variable name.");
                }
                Ok(Target::Secret {
                    name,
                    scope: EnvSecretScope::Project,
                    existing: self
                        .secret_store
                        .list(&self.runtime.workspace_root)
                        .map_err(|_| UNAVAILABLE)?,
                })
            }
        }
    }

    pub(super) fn open_credentials(&mut self, session: Uuid, command: Command) {
        if self.check_workspace_owner(session).is_err() {
            self.state.push_notice(
                NoticeKind::Warning,
                "Return to the idle primary chat to open credential setup.",
            );
            return;
        }
        match self.credential_target(command) {
            Ok(target) => {
                self.state.overlay = Overlay::Credentials(Box::new(Form::new(
                    session,
                    self.runtime.workspace_root.clone(),
                    target,
                )));
            }
            Err(reason) => self.state.push_notice(NoticeKind::Warning, reason),
        }
    }

    fn write_credential(&self, form: &Form) -> Result<&'static str, &'static str> {
        // check_workspace_owner verifies the runner, current database record,
        // primary chat, directory identity and pending decisions under the
        // same host turn that writes the local file.
        if !form.visible
            || self.runtime.workspace_root != form.workspace
            || self.check_workspace_owner(form.session).is_err()
        {
            return Err(CHANGED);
        }
        let value = form.validated_value()?;
        match &form.target {
            Target::Providers { rows, selected } => {
                let provider = rows.get(*selected).ok_or(CHANGED)?;
                if self.provider_rows()?.get(*selected) != Some(provider) {
                    return Err(CHANGED);
                }
                self.runtime
                    .loaded
                    .paths
                    .auth_store()
                    .save_api_key(&provider.id, value)
                    .map_err(|_| NOT_SAVED)?;
                Ok(if provider.environment {
                    "Key saved locally. The environment key still takes precedence."
                } else {
                    "Key saved locally. Use /reload to refresh the current provider."
                })
            }
            Target::Secret {
                name,
                scope,
                existing,
            } => {
                let current = self
                    .secret_store
                    .list(&form.workspace)
                    .map_err(|_| UNAVAILABLE)?;
                if current
                    .iter()
                    .filter(|row| row.name == *name)
                    .ne(existing.iter().filter(|row| row.name == *name))
                {
                    return Err(CHANGED);
                }
                self.secret_store
                    .set(&form.workspace, name, value, *scope)
                    .map_err(|_| NOT_SAVED)?;
                Ok(match scope {
                    EnvSecretScope::Project => "Project secret saved for future shell commands.",
                    EnvSecretScope::Global => {
                        "Global secret saved. Project secrets take precedence."
                    }
                })
            }
        }
    }

    pub(super) fn save_credentials(&mut self, ticket: Uuid) {
        if !matches!(&self.state.overlay, Overlay::Credentials(form) if form.ticket == Some(ticket))
        {
            return;
        }
        let Overlay::Credentials(form) = std::mem::replace(&mut self.state.overlay, Overlay::None)
        else {
            return;
        };
        self.state.suppress_repeat = true;
        match self.write_credential(&form) {
            Ok(text) => self.state.push_notice(NoticeKind::Info, text),
            Err(reason) => self.state.push_notice(NoticeKind::Warning, reason),
        }
    }
}
