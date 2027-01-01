//! Review a public model list without disturbing the active project.
//! A connected account makes its gateway eligible. It never participates
//! in discovery, and the only accepted edit is one exact reviewed wire ID.
use super::*;
use crate::setup::{detect_key_source, KeySource, PreferenceRevision};
use opencode_integrations::config::{gateway_models::Candidate, AuthRevision};
use opencode_tui::gateway_models::{InstalledModel, Request, Review};

const CHANGED: &str = "The chat, provider or model list changed. Find models again.";
const UNAVAILABLE: &str = "Connect this provider in Settings before finding models.";
const BUSY: &str = "Finish the current turn or shell before adding a model.";
const FAILED: &str = "Could not refresh the workspace. The model was not added.";

#[derive(serde::Serialize)]
pub(crate) struct Preview {
    pub review_id: Uuid,
    pub provider: String,
    pub models: Vec<Candidate>,
    pub omitted: usize,
}

#[derive(serde::Serialize)]
pub(crate) struct Added {
    pub added_model_id: String,
    pub setup: SetupInfo,
    pub models: Vec<ModelDto>,
}

pub(super) struct Pending {
    owner: model_setup::Owner,
    binding: Binding,
    review: Review,
}

#[derive(PartialEq, Eq)]
struct Binding {
    global: PreferenceRevision,
    project: PreferenceRevision,
    connected: KeySource,
    profile: Option<AuthRevision>,
    active: Option<AuthRevision>,
}

impl Binding {
    fn read(runtime: &Runtime, provider: &str) -> Result<Self, String> {
        let loaded = &runtime.loaded;
        let route = loaded.catalog.provider(provider).ok_or(CHANGED)?;
        let connected = detect_key_source(&loaded.auth_store(), route, &|name| {
            std::env::var(name).ok()
        })
        .map_err(|_| CHANGED)?;
        if connected == KeySource::Missing {
            return Err(UNAVAILABLE.into());
        }
        let paths = &loaded.paths;
        let global = PreferenceRevision::read(&paths.global_config)?;
        let project = PreferenceRevision::read(&paths.project_config)?;
        if load_config(paths).map_err(|_| CHANGED)? != loaded.config {
            return Err(CHANGED.into());
        }
        let profile = |name: &str| {
            if loaded
                .catalog
                .provider(name)
                .is_some_and(|spec| spec.env_only)
            {
                Ok(None)
            } else {
                model_setup::profile(runtime, name)
            }
        };
        Ok(Self {
            global,
            project,
            connected,
            profile: profile(provider)?,
            active: profile(&runtime.model.provider)?,
        })
    }
}

pub(super) struct Reload<'a> {
    owner: &'a model_setup::Owner,
    binding: &'a Binding,
    provider: &'a str,
    installed: &'a InstalledModel,
}

impl Reload<'_> {
    /// Recheck immediately before adopting the newly built display. A
    /// changed primary agent must not be silently reset by this operation.
    pub(super) fn allows(
        &self,
        app: &AppRuntime,
        state: &Inner,
        display: &Runtime,
        fresh: &Runtime,
    ) -> bool {
        self.owner.check(app, state).is_ok()
            && fresh.loaded.paths == display.loaded.paths
            && fresh.loaded.config == display.loaded.config
            && fresh.model == display.model
            && (state.agent == DEFAULT_AGENT_ID
                || fresh.custom_primary_agent(&state.agent).is_some())
            && fresh.effective_model_for_agent(&state.agent)
                == display.effective_model_for_agent(&state.agent)
            && self.installed.catalog() == &fresh.loaded.catalog
            && Binding::read(fresh, self.provider).as_ref().ok() == Some(self.binding)
            && self.installed.current()
    }
}

fn safe_ids(runtime: &Runtime, review: &Review) -> bool {
    let mut ids = String::new();
    for row in review.models() {
        ids.push_str(&row.model().id);
        ids.push('\n');
        ids.push_str(row.local_id());
        ids.push('\n');
    }
    // One snapshot of both secret stores for the entire list.
    ids.is_empty() || runtime.can_forward_verbatim(&ids)
}

impl AppRuntime {
    pub(crate) async fn preview_provider_models(
        &self,
        provider: &str,
        target: EffortTarget,
    ) -> Result<Preview, String> {
        self.preview_provider_models_with(provider, target, Request::fetch)
            .await
    }

    pub(crate) async fn preview_provider_models_with<F>(
        &self,
        provider: &str,
        target: EffortTarget,
        fetch: impl FnOnce(Request) -> F,
    ) -> Result<Preview, String>
    where
        F: std::future::Future<Output = Result<Review, &'static str>>,
    {
        let (owner, runtime) = self.reserve_model_review(target).await?;
        let loaded = &runtime.loaded;
        let request = Request::capture(&loaded.paths, &loaded.catalog, provider)?;
        let binding = Binding::read(&runtime, provider)?;
        let review = fetch(request).await?;
        if review.provider() != provider
            || !safe_ids(&runtime, &review)
            || !review.current(&loaded.paths, &loaded.catalog)
            || binding != Binding::read(&runtime, provider)?
        {
            return Err(CHANGED.into());
        }
        let mut state = self.inner.lock().await;
        if state.transitioning || state.user_shell.is_some() {
            return Err(BUSY.into());
        }
        owner.check(self, &state)?;
        let preview = Preview {
            review_id: owner.id,
            provider: provider.to_owned(),
            models: review.models().to_vec(),
            omitted: review.omitted(),
        };
        state.model_setup.public_models = Some(Pending {
            owner,
            binding,
            review,
        });
        Ok(preview)
    }

    pub(crate) async fn add_provider_model(
        &self,
        id: Uuid,
        remote: String,
    ) -> Result<Added, String> {
        let app = self.handle.upgrade().ok_or(CHANGED)?;
        let serial = self.display_refresh.clone().lock_owned().await;
        let (pending, runtime) = {
            let mut state = self.inner.lock().await;
            let slot = &mut state.model_setup.public_models;
            if slot.as_ref().is_none_or(|pending| pending.owner.id != id) {
                return Err(CHANGED.into());
            }
            let pending = slot.take().ok_or(CHANGED)?;
            pending.owner.check(self, &state)?;
            if state.user_shell.is_some() {
                return Err(BUSY.into());
            }
            let runtime = state.runtime.clone().ok_or(CHANGED)?;
            Self::claim_idle_transition(&mut state, &[], BUSY)?;
            (pending, runtime)
        };
        // A closed webview cannot leave an installed catalog without its
        // reload or conditional rollback. Own the transition through both.
        tokio::spawn(async move {
            let _serial = serial;
            let result = app.install_public_model(pending, &runtime, &remote).await;
            app.end_transition().await;
            result
        })
        .await
        .map_err(|_| CHANGED.to_owned())?
    }

    async fn install_public_model(
        &self,
        pending: Pending,
        runtime: &Runtime,
        remote: &str,
    ) -> Result<Added, String> {
        let Pending {
            owner,
            binding,
            review,
        } = pending;
        let provider = review.provider();
        let paths = &runtime.loaded.paths;
        if binding != Binding::read(runtime, provider)?
            || !review.current(paths, &runtime.loaded.catalog)
            || !safe_ids(runtime, &review)
        {
            return Err(CHANGED.into());
        }
        let installed = {
            let state = self.inner.lock().await;
            owner.check(self, &state)?;
            if !state.transitioning || state.user_shell.is_some() {
                return Err(BUSY.into());
            }
            review.install(remote)?
        };
        let guard = Reload {
            owner: &owner,
            binding: &binding,
            provider,
            installed: &installed,
        };
        let result = async {
            let setup = build_setup_info(paths, &runtime.workspace_root, |name| {
                std::env::var(name).ok()
            })
            .map_err(|_| FAILED)?
            .selectable();
            if !setup.providers.iter().any(|p| {
                p.id == provider
                    && p.public_models
                    && p.models.iter().any(|model| model.id == installed.id())
            }) || !installed.current()
            {
                return Err(CHANGED);
            }
            self.rebuild_display(Some(&owner.target), Some(&guard))
                .await
                .map_err(|_| FAILED)?;
            Ok(setup)
        }
        .await;
        let setup = match result {
            Ok(setup) => setup,
            Err(error) => {
                installed.rollback()?;
                return Err(error.into());
            }
        };
        let state = self.inner.lock().await;
        let display = state.runtime.as_ref().ok_or(CHANGED)?;
        Ok(Added {
            added_model_id: installed.id().to_owned(),
            setup,
            models: models(display),
        })
    }
}
