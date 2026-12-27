//! Favorite persistence and explicit model changes stay on the host side.
//! Switching never consumes composer text, attachments or waiting prompts.
use super::{Host, NoticeKind, Overlay, Uuid};
use crate::runtime::offline_catalog;
use crate::tui::favorites::Favorites;
use crate::tui::models::ModelEffort;
use crate::tui::models::{FavoriteAction, FavoriteRequest};
use opencode_core::{
    model::{ModelCatalog, ModelSpec},
    ReasoningEffort,
};
use opencode_integrations::config::resolve_model;

const UNAVAILABLE: &str = "No available model for this selection. Check the provider and catalog.";
const STALE: &str = "The active chat has changed. Reopen the model picker.";

impl Host {
    pub(super) fn model_owner(&self, session: Uuid) -> bool {
        self.state.tab_idle()
            && self.active_job.is_none()
            && self.active_agent == self.state.active_agent
            && self.runner.config().model.id == self.state.displayed_model()
            && self.runtime.model.id == self.state.model_id
            && self.prompt_owner(session).is_some_and(|row| {
                row.mode == self.state.mode
                    && self.runner.mode() == self.state.mode
                    && row.model_id == self.state.model_menu.stored_model
                    && matches!(self.runtime.repository.get_session_agent(session),
                        Ok(agent) if agent == self.active_agent)
            })
    }

    fn available_model(&self, model: &ModelSpec) -> bool {
        offline_catalog(&self.runtime.loaded.paths)
            .is_some_and(|catalog| self.available_in_catalog(model, &catalog))
    }

    fn available_in_catalog(&self, model: &ModelSpec, catalog: &ModelCatalog) -> bool {
        let loaded = &self.runtime.loaded;
        let Ok(reviewed) = loaded.resolve_model(&model.id) else {
            return false;
        };
        model.retired_replacement.is_none()
            && reviewed.model == model
            && resolve_model(catalog, &model.id).is_ok_and(|current| current == reviewed)
            && (model.provider == self.runtime.model.provider
                || loaded.resolve_api_key_for_provider(&model.provider).is_ok())
    }

    pub(super) fn favorite_model(&mut self, request: FavoriteRequest) {
        if !self.state.consume_favorite_request(&request) {
            return;
        }
        if !self.model_owner(request.session) {
            self.state.model_menu.notice = Some(STALE);
            return;
        }
        let directory = &self.runtime.loaded.paths.data_dir;
        let catalog = &self.state.catalog_models;
        let selected = self.state.selected_model();
        let focus = selected.map(|model| model.id.clone());
        let (result, failure) = match request.action {
            FavoriteAction::Refresh => (
                Favorites::load(directory, catalog),
                "Could not refresh favorites. Your choices were kept.",
            ),
            FavoriteAction::Set { enabled, .. } => {
                let Some(model) = selected else { return };
                // Let users remove an unavailable provider from favorites.
                if enabled && !self.available_model(model) {
                    self.state.model_menu.notice = Some(UNAVAILABLE);
                    return;
                }
                (
                    Favorites::set(directory, catalog, model, enabled),
                    "Could not save favorites. Your choices were kept.",
                )
            }
        };
        let Ok(favorites) = result else {
            self.state.model_menu.notice = Some(failure);
            return;
        };
        self.state.favorites = favorites;
        self.state.model_menu.load_failed = false;
        // Keep focus on the actual model even if its star moved it across the list.
        let index = focus
            .and_then(|id| {
                self.state
                    .model_picker_rows()
                    .iter()
                    .position(|model| model.id == id)
            })
            .unwrap_or_default();
        self.state.overlay = Overlay::Model { selected: index };
    }

    /// Both lists wrap, but only an explicit favorite selection promotes a
    /// recent. Reordering on every F2 would just flip between the first two.
    pub(super) async fn cycle_model(&mut self, session: Uuid, reverse: bool, favorite: bool) {
        if !self.model_owner(session) || self.state.overlay.is_modal() {
            return;
        }
        if favorite
            && !self
                .state
                .load_favorites(&self.runtime.loaded.paths.data_dir)
        {
            self.state.push_notice(
                NoticeKind::Warning,
                "Could not refresh favorites. Your model was kept.",
            );
            return;
        }
        let ids: Vec<_> = if favorite {
            self.state.favorites.ids().collect()
        } else {
            self.state
                .recent_models
                .iter()
                .map(String::as_str)
                .collect()
        };
        let count = ids.len();
        let current = self.state.displayed_model();
        let start = ids.iter().position(|id| *id == current);
        // Recheck all cycling candidates against one fresh snapshot, then
        // validate the winner again immediately before applying the choice.
        let catalog = (!ids.is_empty())
            .then(|| offline_catalog(&self.runtime.loaded.paths))
            .flatten();
        let next = (0..count).find_map(|offset| {
            let index = if reverse {
                (start.unwrap_or(0) + count - 1 - offset) % count
            } else {
                (start.map_or(0, |i| i + 1) + offset) % count
            };
            let id = ids[index];
            let model = self
                .state
                .catalog_models
                .iter()
                .find(|model| model.id == id)?;
            (id != current && self.available_in_catalog(model, catalog.as_ref()?))
                .then(|| id.to_owned())
        });
        if let Some(id) = next {
            self.switch_model(id, favorite).await;
        } else if favorite && start.is_some() {
            self.state.push_notice(
                NoticeKind::Info,
                "Already using the only available favorite.",
            );
        } else {
            self.state.open_models();
            if favorite {
                self.state.model_menu.notice =
                    Some("No available favorites. Choose a model and press Ctrl+F.");
            }
        }
    }

    fn record_recent(&mut self, previous: &ModelSpec) {
        if self.state.worker_parent.is_none()
            && self.workspace_identity_matches()
            && crate::tui::favorites::recent::record(&self.runtime, previous).is_err()
        {
            self.state.push_notice(
                NoticeKind::Warning,
                "Model selected. Could not save recent models for this workspace.",
            );
        }
    }

    pub(super) async fn switch_model(&mut self, model_id: String, promote: bool) {
        self.choose_model(model_id, promote, None).await;
    }

    pub(super) async fn apply_model_effort(&mut self, pick: &ModelEffort) {
        let Some(&choice) = pick.choices.get(pick.selected) else {
            return;
        };
        if !pick.owner_current(&self.state)
            || !self.state.overlay.is_none()
            || !self.foreground_owner_matches_pick()
            || !self
                .runtime
                .snapshot_manager
                .history_matches(&self.runtime.repository)
        {
            self.state.push_notice(NoticeKind::Warning, STALE);
            return;
        }
        self.choose_model(pick.model.id.clone(), true, Some(choice))
            .await;
    }

    fn foreground_owner_matches_pick(&self) -> bool {
        self.prompt_owner(self.session_id).is_some_and(|session| {
            self.foreground_owner_matches(&session)
                && self.state.tabs.open.iter().any(|tab| tab.owns(&session))
        })
    }

    async fn choose_model(
        &mut self,
        model_id: String,
        promote: bool,
        effort: Option<Option<ReasoningEffort>>,
    ) {
        if !self.model_owner(self.session_id) || self.state.overlay.is_modal() {
            self.state.push_notice(NoticeKind::Warning, STALE);
            return;
        }
        let Some(model) = self
            .state
            .catalog_models
            .iter()
            .find(|model| model.id == model_id)
        else {
            self.state.push_notice(NoticeKind::Warning, UNAVAILABLE);
            return;
        };
        if !self.available_model(model) {
            let reason = if effort.is_some() { STALE } else { UNAVAILABLE };
            self.state.push_notice(NoticeKind::Warning, reason);
            return;
        }
        if self.active_agent.as_deref().is_some_and(|name| {
            self.runtime
                .custom_primary_agent(name)
                .is_none_or(|custom| custom.definition.model.is_some())
        }) {
            self.state.push_notice(
                NoticeKind::Warning,
                "This agent selects its own model. Switch to Build with /agent first.",
            );
            return;
        }
        let Some(session) = self.prompt_owner(self.session_id).filter(|row| {
            row.model_id == self.state.model_menu.stored_model
                && self.state.tabs.open.iter().any(|tab| tab.owns(row))
        }) else {
            self.state.push_notice(NoticeKind::Warning, STALE);
            return;
        };
        // Capture the previous trusted route before a successful picker
        // change replaces the only copy in the chat row. Cycling with F2
        // keeps the existing order, including on the next launch.
        let previous = promote.then(|| self.runtime.model.clone());
        if model_id == self.runtime.model.id {
            if effort.is_some() || model_id != self.state.model_menu.stored_model {
                if self
                    .runtime
                    .repository
                    .change_primary_model(
                        &session,
                        self.active_agent.as_deref().unwrap_or("build"),
                        &model_id,
                        effort.filter(|_| !self.runtime.loaded.config.project_effort),
                    )
                    .is_err()
                {
                    self.state
                        .push_notice(NoticeKind::Warning, "Could not save the selected model.");
                    return;
                }
                self.state.model_menu.stored_model = model_id.clone();
            }
            self.state.set_model(&model_id);
            if let Some(previous) = previous.as_ref() {
                self.record_recent(previous);
            }
            if let Some(choice) = effort {
                self.activate_picked_effort(choice);
                self.rebuild_runner();
                self.announce_effort(&model_id, choice);
            } else {
                self.state
                    .push_notice(NoticeKind::Info, format!("Already using {model_id}"));
            }
            return;
        }
        match Box::pin(self.switch_model_runtime(&model_id, Some(&session), effort)).await {
            Ok(()) => {
                if let Some(choice) = effort {
                    self.activate_picked_effort(choice);
                }
                self.rebuild_runner();
                self.state.model_menu.stored_model = model_id.clone();
                if let Some(previous) = previous.as_ref() {
                    self.state.set_model(&model_id);
                    self.record_recent(previous);
                } else {
                    self.state.model_id = model_id.clone();
                }
                self.refresh_agent_choices();
                if let Some(choice) = effort {
                    self.announce_effort(&model_id, choice);
                } else {
                    self.state
                        .push_notice(NoticeKind::Success, format!("Model switched to {model_id}"));
                }
                self.state.note_staged_files();
            }
            Err(error) => self.state.push_notice(
                NoticeKind::Error,
                format!("Could not switch models. {error}"),
            ),
        }
    }

    fn announce_effort(&mut self, model: &str, choice: Option<ReasoningEffort>) {
        self.discard_turn_redo();
        let label = choice.map_or("Default", ReasoningEffort::label);
        let scope = if self.runtime.loaded.config.project_effort {
            "temporary project override"
        } else {
            "saved for this chat"
        };
        self.state.push_notice(
            NoticeKind::Success,
            format!("{model} · {label} reasoning · {scope}"),
        );
    }
}
