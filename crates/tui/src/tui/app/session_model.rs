//! Prepare the saved route while the current owner, draft and runner are intact.
//! Reviewed deletes can prepare their replacement before committing the removal.
use super::{Host, Message, NoticeKind, Runtime, SessionRecord, TuiOptions};
use crate::runtime::{catalog_route_current, offline_catalog, primary_override};
use opencode_integrations::config::{resolve_model, ConfigError, ResolvedModel};

const AMBIGUOUS: &str = "Duplicate model or provider IDs. Check the catalog and use /reload.";
const CHANGED: &str = "The saved model or its provider changed. Use /reload and try again.";
const UNAVAILABLE: &str =
    "Could not open the saved model. Check its provider and API key, then retry.";

pub(super) enum SessionModel {
    Current(Option<String>),
    Missing(Option<String>),
    Switch(Box<(TuiOptions, Runtime)>, Option<String>),
}

impl SessionModel {
    pub(super) async fn discard(self) {
        if let Self::Switch(prepared, _) = self {
            prepared.1.shutdown().await;
        }
    }
}

impl Host {
    // The running model can carry additional input capabilities. Keep those
    // when reusing it. The two catalogs must still match in full below.
    fn running_session_route(&self, selected: ResolvedModel<'_>) -> bool {
        self.runtime.model.id == selected.model.id
            && self.runtime.model.provider == selected.provider.id
    }

    /// Only a model genuinely absent from both catalogs can use the
    /// historical fallback. A conflicting or changed route must be reviewed.
    fn saved_route(&self, id: &str) -> Result<Option<ResolvedModel<'_>>, &'static str> {
        use ConfigError::{AmbiguousModel, AmbiguousProvider, UnknownModel};
        let loaded = &self.runtime.loaded;
        let fresh = offline_catalog(&loaded.paths).ok_or(CHANGED)?;
        match (loaded.resolve_model(id), resolve_model(&fresh, id)) {
            (Ok(saved), Ok(current)) if saved == current => Ok(Some(saved)),
            (Err(UnknownModel { .. }), Err(UnknownModel { .. })) => {
                // A legacy chat can recover only onto the exact running route.
                let active = &self.runtime.model;
                let fallback = loaded.resolve_model(&active.id).map_err(|_| CHANGED)?;
                if !self.running_session_route(fallback)
                    || !resolve_model(&fresh, &active.id).is_ok_and(|route| route == fallback)
                {
                    return Err(CHANGED);
                }
                Ok(None)
            }
            (Err(AmbiguousModel | AmbiguousProvider), _)
            | (_, Err(AmbiguousModel | AmbiguousProvider)) => Err(AMBIGUOUS),
            _ => Err(CHANGED),
        }
    }

    pub(super) fn current_session_route(&self) -> bool {
        matches!(self.saved_route(&self.runtime.model.id), Ok(Some(route)) if self.running_session_route(route))
    }

    pub(super) async fn prepare_session_model(
        &self,
        session: &SessionRecord,
    ) -> Result<SessionModel, &'static str> {
        if !self.live_tabs.is_empty() && !self.idle_tab_target(session) {
            return Err(super::live_tabs::BLOCKED);
        }
        // A worker transcript is read-only. It never adopts its saved route.
        if session.parent_id.is_some() {
            return Ok(SessionModel::Current(None));
        }
        let agent = self
            .runtime
            .repository
            .get_session_agent(session.id)
            .map_err(|_| CHANGED)?;
        let agent_route = primary_override(&self.runtime.loaded, agent.as_deref())?;
        let Some(reviewed) = self.saved_route(&session.model_id)? else {
            return Ok(SessionModel::Missing(agent));
        };
        if self.running_session_route(reviewed) {
            return Ok(SessionModel::Current(agent));
        }
        if !self.workspace_identity_matches()
            || !self
                .runtime
                .snapshot_manager
                .history_matches(&self.runtime.repository)
        {
            return Err(CHANGED);
        }
        let options = self.options.clone().with_model(session.model_id.clone());
        let runtime = Runtime::build(options.runtime_options())
            .await
            .map_err(|_| UNAVAILABLE)?;
        if runtime.model != *reviewed.model
            || !runtime
                .loaded
                .resolve_model(&session.model_id)
                .is_ok_and(|route| route == reviewed)
            || !catalog_route_current(&runtime.loaded.paths, reviewed)
            || runtime.workspace_root != self.runtime.workspace_root
            || runtime.loaded.paths.data_dir != self.runtime.loaded.paths.data_dir
            || runtime.db_path != self.runtime.db_path
            || !self.workspace_identity_matches()
            || !self
                .runtime
                .snapshot_manager
                .history_matches(&runtime.repository)
            || !runtime
                .repository
                .get_session(session.id)
                .is_ok_and(|row| row.as_ref() == Some(session))
            || !runtime
                .repository
                .get_session_agent(session.id)
                .is_ok_and(|current| current == agent)
            || primary_override(&runtime.loaded, agent.as_deref()) != Ok(agent_route)
        {
            runtime.shutdown().await;
            return Err(CHANGED);
        }
        Ok(SessionModel::Switch(Box::new((options, runtime)), agent))
    }

    pub(super) fn check_fork_route(&self, source: &SessionRecord) -> Result<(), &'static str> {
        if self.session_id != source.id
            || self.state.session_id != Some(source.id)
            || source.parent_id.is_some()
            || source.workspace_path != self.runtime.workspace_key
            || !self.workspace_identity_matches()
            || !self
                .runtime
                .snapshot_manager
                .history_matches(&self.runtime.repository)
            || !self.live_tabs.is_empty() && !self.idle_tab_target(source)
            || !self
                .saved_route(&source.model_id)?
                .is_some_and(|route| self.running_session_route(route))
        {
            return Err(CHANGED);
        }
        primary_override(&self.runtime.loaded, self.active_agent.as_deref())?;
        Ok(())
    }

    /// A fork has already been saved. Recheck both rows before moving any
    /// composer state, and never turn a failed handoff into another copy.
    pub(super) async fn open_saved_fork(
        &mut self,
        source: &SessionRecord,
        fork: SessionRecord,
        messages: &[Message],
        clear_command: bool,
    ) -> bool {
        let repo = &self.runtime.repository;
        if self.check_fork_route(source).is_err()
            || fork.parent_id.is_some()
            || fork.workspace_path != source.workspace_path
            || fork.model_id != source.model_id
            || fork.mode != source.mode
            || fork.id == source.id
            || !repo
                .session_fork_origin(fork.id, &source.workspace_path)
                .is_ok_and(|origin| {
                    origin.is_some_and(|origin| {
                        origin.session_id == source.id
                            && origin.copied_messages == messages.len() as u64
                    })
                })
            || ![source, &fork].into_iter().all(|expected| {
                repo.get_session(expected.id)
                    .is_ok_and(|row| row.as_ref() == Some(expected))
                    && repo
                        .get_session_agent(expected.id)
                        .is_ok_and(|agent| agent == self.active_agent)
            })
        {
            self.state.close_overlay();
            self.state.push_notice(
                NoticeKind::Warning,
                "The fork was saved but could not be opened. Review it in /sessions.",
            );
            return false;
        }
        self.state.remember_fork(&fork, messages);
        if clear_command {
            self.state.composer.clear();
        }
        let id = fork.id;
        self.runtime.announce_session(&fork);
        self.activate_prepared_session(
            fork,
            messages,
            SessionModel::Current(self.active_agent.clone()),
        )
        .await;
        self.session_id == id && self.state.session_id == Some(id)
    }
}
