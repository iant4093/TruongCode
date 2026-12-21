//! Trust only the active runtime's catalog and stores. No model calls, config
//! reloads or endpoint probes occur when opening or saving a credential.

use opencode_integrations::env_secrets::{validate_env_secret_name, EnvSecretScope};

use crate::tui::credentials::{
    catalog::provider_rows, Command, Discovery, Form, Model, Page, Target,
};

use super::{Host, NoticeKind, Overlay, Uuid};

const UNAVAILABLE: &str =
    "Cannot read the local credential store. Check its permissions and format.";
const NOT_SAVED: &str = "Could not save this credential. Check the local store and try again.";
const CHANGED: &str = "The destination changed. Reopen credential setup and review it again.";

impl Host {
    fn provider_rows(&self) -> Result<Vec<crate::tui::credentials::Provider>, &'static str> {
        let loaded = &self.runtime.loaded;
        provider_rows(&loaded.paths, &loaded.catalog)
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
        if self.check_workspace_owner(session).is_err() || self.state.followups.running(session) {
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

    fn connection_provider(&self, ticket: Uuid) -> Result<&str, &'static str> {
        let (session, selected) = self.state.model_connection(ticket).ok_or(CHANGED)?;
        if !self.model_owner(session) {
            return Err("The active chat changed. Reopen the model picker.");
        }
        // A missing key is exactly why someone might be here. Require a
        // unique current catalog row, without resolving a key or probing it.
        let mut matches = self
            .runtime
            .loaded
            .catalog
            .models
            .iter()
            .filter(|model| model.id == selected.id);
        if matches.next() != Some(selected)
            || matches.next().is_some()
            || selected.id.is_empty()
            || selected.id.len() > 128
            || !selected.id.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err("Choose an available model with a unique catalog entry.");
        }
        Ok(&selected.provider)
    }

    fn model_provider_target(&self, session: Uuid, ticket: Uuid) -> Result<Target, &'static str> {
        self.check_workspace_owner(session)?;
        let provider = self.connection_provider(ticket)?;
        let rows = self.provider_rows()?;
        let selected = rows
            .iter()
            .position(|row| row.id == provider)
            .ok_or("This model has no trusted API key destination.")?;
        Ok(Target::Providers { rows, selected })
    }

    pub(super) fn connect_model(&mut self, ticket: Uuid) {
        let Some((session, selected)) = self.state.model_connection(ticket) else {
            return;
        };
        if self.state.selected_model() != Some(selected) {
            return;
        }
        self.state.close_overlay();
        match self.model_provider_target(session, ticket) {
            Ok(target) => {
                let mut form = Form::new(session, self.runtime.workspace_root.clone(), target);
                form.return_to_models = Some(ticket);
                self.state.overlay = Overlay::Credentials(Box::new(form));
            }
            Err(reason) => self.state.resume_models(ticket, Some(reason)),
        }
    }

    fn write_credential(&self, form: &Form) -> Result<&'static str, &'static str> {
        // check_workspace_owner verifies the runner, current database record,
        // primary chat, directory identity and pending decisions under the
        // same host turn that writes the local file.
        if !form.visible
            || self.runtime.workspace_root != form.workspace
            || self.check_workspace_owner(form.session).is_err()
            || self.state.followups.running(form.session)
        {
            return Err(CHANGED);
        }
        if let Some(ticket) = form.return_to_models {
            self.connection_provider(ticket)?;
        }
        match &form.target {
            Target::Providers { rows, selected } => {
                let provider = rows.get(*selected).ok_or(CHANGED)?;
                if self.provider_rows()?.get(*selected) != Some(provider) {
                    return Err(CHANGED);
                }
                let store = self.runtime.loaded.paths.auth_store();
                if form.page.is_some() {
                    let name = form.reviewed_profile().ok_or(CHANGED)?;
                    let revision = provider.revision.as_ref().ok_or(CHANGED)?;
                    store
                        .switch_profile_if_current(&provider.id, name, revision)
                        .map_err(|_| CHANGED)?;
                    return Ok(
                        "Saved profile switched. Use /reload to update the running provider.",
                    );
                }
                let value = form.validated_value()?;
                store
                    .save_api_key_if_current(&provider.id, value, provider.revision.as_ref())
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
                let value = form.validated_value()?;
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

    // Use a new form, never the previous key buffer. An account with no
    // usable catalog models simply dismisses to the original draft.
    fn connected_models(&self, saved: &Form, notice: &'static str) -> Option<Form> {
        let Target::Providers { rows, selected } = &saved.target else {
            return None;
        };
        let previous = rows.get(*selected)?;
        let current = self
            .provider_rows()
            .ok()?
            .into_iter()
            .find(|row| row.id == previous.id)?;
        if current.origin != previous.origin
            || current.environment != previous.environment
            || current.location != previous.location
            || current.profile != saved.reviewed_profile().unwrap_or(&previous.profile)
            || self.check_workspace_owner(saved.session).is_err()
        {
            return None;
        }
        let catalog = &self.runtime.loaded.catalog;
        let auth = self.runtime.loaded.paths.auth_store().load().ok()?;
        let mut ids = std::collections::HashMap::new();
        for model in &catalog.models {
            *ids.entry(&model.id).or_insert(0usize) += 1;
        }
        let models: Vec<_> = catalog
            .models
            .iter()
            .filter(|model| {
                model.provider == current.id
                    && model.retired_replacement.is_none()
                    && !model.id.is_empty()
                    && model.id.len() <= 128
                    && model.id.bytes().all(|b| b.is_ascii_graphic())
                    && ids.get(&model.id) == Some(&1)
                    && !auth.contains_saved_key(&model.id)
            })
            .map(|model| Model {
                id: model.id.clone(),
                context: model.context_window,
                output: model.max_output,
            })
            .collect();
        if models.is_empty() {
            return None;
        }
        let mut next = Form::new(
            saved.session,
            saved.workspace.clone(),
            Target::Providers {
                rows: vec![current],
                selected: 0,
            },
        );
        next.return_to_models = saved.return_to_models;
        next.page = Some(Page::Models(Discovery {
            models,
            selected: 0,
            notice,
        }));
        Some(next)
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
            Ok(text) => {
                self.state.push_notice(NoticeKind::Info, text);
                if let Some(discovery) = self.connected_models(&form, text) {
                    self.state.overlay = Overlay::Credentials(Box::new(discovery));
                }
            }
            Err(reason) => self.state.push_notice(NoticeKind::Warning, reason),
        }
    }
}
