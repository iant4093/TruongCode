//! Attach credentials to a picker selection without starting over in onboarding.
//! The webview receives a destination and an opaque, single-use review ID.
//! It cannot supply a different endpoint, model, session or key source at apply.
use super::*;
use crate::setup::{detect_key_source, KeySource, PreferenceRevision};
use opencode_integrations::config::{discovery, AuthRevision, SetupKeyReceipt};
use std::sync::Weak;
use std::time::{Instant, SystemTime};

const CHANGED: &str = "The chat, model or provider changed. Refresh and review the model again.";
const FAILED: &str =
    "Could not apply that model. Check the provider and review your selection again.";
const LIFETIME: Duration = Duration::from_secs(600);

#[derive(Clone, serde::Serialize)]
pub struct Preview {
    pub review_id: Uuid,
    pub provider: String,
    pub model_id: String,
    pub origin: String,
    pub key_source: KeySource,
    pub key_required: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub env_only: bool,
}

#[derive(Default)]
pub(super) struct Slot {
    latest: Option<Uuid>,
    pending: Option<Review>,
    pub(super) public_models: Option<super::provider_models::Pending>,
}

pub(super) struct Owner {
    pub(super) id: Uuid,
    pub(super) target: EffortTarget,
    session: Option<SessionOwner>,
    mode: AgentMode,
    window: u64,
    runtime: Weak<Runtime>,
    started: Instant,
    wall: SystemTime,
}

fn within_lifetime(started: Instant, wall: SystemTime) -> bool {
    started.elapsed() < LIFETIME && wall.elapsed().is_ok_and(|age| age < LIFETIME)
}

impl Owner {
    pub(super) fn check(&self, app: &AppRuntime, state: &Inner) -> Result<(), String> {
        let runtime = state.runtime.as_ref().ok_or(CHANGED)?;
        if state.retired
            || state.display_switching
            || state.model_setup.latest != Some(self.id)
            || self.window != app.review_window.load(Ordering::Acquire)
            || !within_lifetime(self.started, self.wall)
            || !self.runtime.ptr_eq(&Arc::downgrade(runtime))
            || !self.target.owns_paired_prompt(self.mode, state, runtime)
            || self.target.ensure_idle(state).is_err()
            || !match (&self.session, &state.session) {
                (Some(owner), Some(row)) => owner.matches(row) && owner.read(runtime).is_ok(),
                (None, None) => true,
                _ => false,
            }
        {
            return Err(CHANGED.to_owned());
        }
        Ok(())
    }
}

struct Review {
    owner: Owner,
    preview: Preview,
    binding: Binding,
}

/// Keep only revisions, never a copy of the key or config while a dialog
/// is open. The full provider and model must also equal the live catalog.
#[derive(PartialEq, Eq)]
struct Binding {
    global: PreferenceRevision,
    project: PreferenceRevision,
    profile: Option<AuthRevision>,
    source: KeySource,
    required: bool,
    env_only: bool,
}

pub(super) fn profile(runtime: &Runtime, provider: &str) -> Result<Option<AuthRevision>, String> {
    Ok(runtime
        .loaded
        .auth_store()
        .load()
        .map_err(|_| CHANGED)?
        .providers
        .get(provider)
        .map(|p| p.revision()))
}

impl Binding {
    fn read(runtime: &Runtime, provider: &str, model_id: &str) -> Result<Self, String> {
        let paths = &runtime.loaded.paths;
        let (spec, model) = validate_provider_model(&runtime.loaded.catalog, provider, model_id)
            .map_err(|_| CHANGED)?;
        if provider != spec.id || model_id != model.id {
            return Err(CHANGED.into());
        }
        let current = catalog_for(paths).map_err(|_| CHANGED)?;
        if current.provider(provider) != Some(spec) || current.model(model_id) != Some(model) {
            return Err(CHANGED.into());
        }
        let global = PreferenceRevision::read(&paths.global_config)?;
        let project = PreferenceRevision::read(&paths.project_config)?;
        load_config(paths).map_err(|_| CHANGED)?;
        let required = spec.env_only
            || load_model_catalog(None)
                .map_err(|_| CHANGED)?
                .provider(provider)
                .is_some();
        let source = detect_key_source(&runtime.loaded.auth_store(), spec, &|name| {
            std::env::var(name).ok()
        })
        .map_err(|_| CHANGED)?;
        Ok(Self {
            global,
            project,
            profile: if spec.env_only {
                None
            } else {
                profile(runtime, provider)?
            },
            source,
            required,
            env_only: spec.env_only,
        })
    }
}

fn endpoint(runtime: &Runtime, provider: &str) -> Result<tauri::Url, String> {
    let spec = runtime.loaded.catalog.provider(provider).ok_or(CHANGED)?;
    discovery::parse_gateway_base(&spec.base_url).map_err(|_| CHANGED.into())
}

pub(super) struct Approval<'a> {
    review: Review,
    key: Option<&'a str>,
}

impl Approval<'_> {
    pub(super) fn check(&self, app: &AppRuntime, state: &Inner) -> Result<(), String> {
        self.review.owner.check(app, state)
    }

    pub(super) fn save_key(&self, runtime: &Runtime) -> Result<Option<SetupKeyReceipt>, String> {
        let preview = &self.review.preview;
        let provider = &preview.provider;
        let binding = Binding::read(runtime, provider, &preview.model_id)?;
        if binding != self.review.binding {
            return Err(CHANGED.into());
        }
        if binding.env_only {
            return if self.key.is_none() && binding.source == KeySource::Environment {
                Ok(None)
            } else {
                Err(CHANGED.into())
            };
        }
        let key = match (binding.source, self.key) {
            (KeySource::Missing, Some(value)) => {
                if !discovery::accepts_new_credentials(&endpoint(runtime, provider)?)
                    || value.len() > 16 * 1024
                    || value.chars().any(char::is_control)
                {
                    return Err(FAILED.into());
                }
                value
            }
            (KeySource::Missing, None) if !binding.required => CUSTOM_LOCAL_KEY_PLACEHOLDER,
            (KeySource::Missing, None) | (_, Some(_)) => return Err(CHANGED.into()),
            (_, None) => return Ok(None),
        };
        runtime
            .loaded
            .auth_store()
            .save_setup_key(provider, key, binding.profile.as_ref())
            .map(Some)
            .map_err(|_| FAILED.into())
    }

    pub(super) fn save_preferences(&self, paths: &ConfigPaths) -> Result<ModelConfigEdit, String> {
        ModelConfigEdit::save_checked(
            paths,
            Some(&self.review.preview.model_id),
            None,
            Some(self.review.binding.global),
        )
    }

    pub(super) fn verify(
        &self,
        runtime: &Runtime,
        edit: Option<&ModelConfigEdit>,
        key: Option<&SetupKeyReceipt>,
    ) -> bool {
        let binding = &self.review.binding;
        if !self
            .review
            .owner
            .runtime
            .upgrade()
            .is_some_and(|original| original.loaded.paths == runtime.loaded.paths)
        {
            return false;
        }
        let provider = &self.review.preview.provider;
        if !edit.is_some_and(ModelConfigEdit::is_current)
            || PreferenceRevision::read(&runtime.loaded.paths.project_config) != Ok(binding.project)
        {
            return false;
        }
        let Some(spec) = runtime.loaded.catalog.provider(provider) else {
            return false;
        };
        let source = detect_key_source(&runtime.loaded.auth_store(), spec, &|name| {
            std::env::var(name).ok()
        });
        if spec.env_only != binding.env_only {
            return false;
        }
        if binding.env_only {
            return key.is_none() && source == Ok(KeySource::Environment);
        }
        match key {
            Some(receipt) => {
                source == Ok(KeySource::Stored) && receipt.is_current().is_ok_and(|current| current)
            }
            None => {
                source == Ok(binding.source)
                    && profile(runtime, provider).is_ok_and(|p| p == binding.profile)
            }
        }
    }
}

impl AppRuntime {
    /// Both model pickers share one expiring review. Opening either
    /// picker invalidates pending replies from the previous one.
    pub(super) async fn reserve_model_review(
        &self,
        target: EffortTarget,
    ) -> Result<(Owner, Arc<Runtime>), String> {
        let window = self.review_window.load(Ordering::Acquire);
        let (owner, runtime) = {
            let mut state = self.inner.lock().await;
            let runtime = state.runtime.clone().ok_or(CHANGED)?;
            if state.retired
                || state.transitioning
                || state.display_switching
                || !target.owns_paired_prompt(state.mode, &state, &runtime)
                || target.ensure_idle(&state).is_err()
                || state.check_display_owner(&runtime).is_err()
                || window != self.review_window.load(Ordering::Acquire)
            {
                return Err(CHANGED.into());
            }
            let owner = Owner {
                id: Uuid::new_v4(),
                mode: state.mode,
                session: state.session.as_ref().map(SessionOwner::capture),
                target,
                window,
                runtime: Arc::downgrade(&runtime),
                started: Instant::now(),
                wall: SystemTime::now(),
            };
            state.model_setup = Slot {
                latest: Some(owner.id),
                ..Slot::default()
            };
            (owner, runtime)
        };
        Ok((owner, runtime))
    }

    pub(crate) async fn prepare_model_setup(
        &self,
        provider: &str,
        model_id: &str,
        target: EffortTarget,
    ) -> Result<Preview, String> {
        let (owner, runtime) = self.reserve_model_review(target).await?;
        let binding = Binding::read(&runtime, provider, model_id)?;
        let preview = Preview {
            review_id: owner.id,
            provider: provider.to_owned(),
            model_id: model_id.to_owned(),
            origin: endpoint(&runtime, provider)?.origin().ascii_serialization(),
            key_source: binding.source,
            key_required: binding.required,
            env_only: binding.env_only,
        };
        let mut state = self.inner.lock().await;
        if state.transitioning {
            return Err(CHANGED.into());
        }
        owner.check(self, &state)?;
        state.model_setup.pending = Some(Review {
            owner,
            preview: preview.clone(),
            binding,
        });
        Ok(preview)
    }

    pub(crate) async fn cancel_model_setup(&self, id: Uuid) {
        let mut state = self.inner.lock().await;
        if state.model_setup.latest == Some(id) {
            state.model_setup = Slot::default();
        }
    }

    pub(crate) async fn complete_model_setup(
        &self,
        id: Uuid,
        key: Option<&str>,
    ) -> Result<WorkspaceSnapshot, String> {
        let review = {
            let mut state = self.inner.lock().await;
            if state.model_setup.latest != Some(id) {
                return Err(CHANGED.into());
            }
            let review = state.model_setup.pending.take().ok_or(CHANGED)?;
            review.owner.check(self, &state)?;
            if state.transitioning {
                return Err(CHANGED.into());
            }
            review
        };
        let approval = Approval {
            review,
            key: key.map(str::trim).filter(|s| !s.is_empty()),
        };
        self.switch_model(
            &approval.review.preview.model_id,
            None,
            Some(approval.review.owner.target.clone().into()),
            Some(&approval),
        )
        .await
        .map_err(|_| FAILED.to_owned())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_setup_reviews_expire_on_sleep_or_clock_change() {
        let now = SystemTime::now();
        let tick = Instant::now();
        assert!(within_lifetime(tick, now));
        assert!(!within_lifetime(tick, now - LIFETIME));
        assert!(!within_lifetime(tick, now + LIFETIME));
        if let Some(earlier) = tick.checked_sub(LIFETIME) {
            assert!(!within_lifetime(earlier, now));
        }
    }
}
