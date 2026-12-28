//! Keep provider state and its revision in the application. Each public
//! settings receipt refers to exactly one workspace and main document.
use super::{
    provider_profiles::{self, Profiles},
    AppRuntime, Runtime, SettingsOverview,
};
use crate::dto::ProviderProfiles;
use opencode_integrations::config::{AuthRevision, AuthStore};
use std::sync::{atomic::Ordering, Arc, Weak};
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct Review {
    owner: Weak<Runtime>,
    document: u64,
    profiles: Profiles,
    revision: String,
}

pub(super) fn issue(
    slot: &mut Option<Review>,
    runtime: &Arc<Runtime>,
    document: u64,
    profiles: Option<Profiles>,
) -> Option<ProviderProfiles> {
    let Some(profiles) = profiles.filter(|current| !current.rows.is_empty()) else {
        *slot = None;
        return None;
    };
    let owner = Arc::downgrade(runtime);
    // A rotated key can leave every public field unchanged.
    let revision = if let Some(active) = slot.as_ref().filter(|entry| {
        entry.document == document && entry.owner.ptr_eq(&owner) && entry.profiles == profiles
    }) {
        active.revision.clone()
    } else {
        let revision = Uuid::new_v4().to_string();
        *slot = Some(Review {
            owner,
            document,
            profiles: profiles.clone(),
            revision: revision.clone(),
        });
        revision
    };
    Some(ProviderProfiles {
        workspace_path: runtime.workspace_key.clone(),
        revision,
        providers: profiles.rows,
    })
}

pub(crate) const CHANGED: &str =
    "Saved accounts changed. Refresh Settings and choose the account again.";
const BUSY: &str = "Wait for running chats to finish before switching accounts.";
const FAILED: &str = "The previous account is still selected. Check the provider and try again.";
const CONFLICT: &str =
    "The saved account changed during the switch. Refresh Settings before trying again.";
const RELOAD: &str = "The account switched. Refresh Settings to see the current selection.";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    pub(crate) workspace_path: String,
    pub(crate) revision: String,
    pub(crate) provider_id: String,
    pub(crate) profile: String,
}

// The previous name plus the revision produced by the atomic switch
// authorizes one conditional rollback. Never use a fresh read as authority
// to overwrite a selection or key rotated by another process.
struct Change<'a> {
    request: &'a Selection,
    prior: &'a str,
    written: AuthRevision,
    document: u64,
    environment_override: bool,
}

impl Change<'_> {
    fn current(&self, app: &AppRuntime, runtime: &Runtime) -> bool {
        let provider = &self.request.provider_id;
        self.document == app.review_window.load(Ordering::Acquire)
            && self.request.workspace_path == runtime.workspace_key
            && runtime.handoff_settings_current()
            && provider_profiles::read(runtime).is_some_and(|profiles| {
                profiles.revisions.get(provider) == Some(&self.written)
                    && profiles.rows.iter().any(|group| {
                        group.provider_id == *provider
                            && group.active == self.request.profile
                            && group.environment_override == self.environment_override
                    })
            })
    }

    fn restore(&self, store: &AuthStore, reviewed: &AuthRevision) -> &'static str {
        if store
            .switch_profile_reviewed(&self.request.provider_id, self.prior, &self.written)
            .is_ok_and(|restored| restored == *reviewed)
        {
            FAILED
        } else {
            CONFLICT
        }
    }
}

impl AppRuntime {
    pub(crate) async fn switch_provider_profile(
        &self,
        request: Selection,
    ) -> Result<SettingsOverview, String> {
        let (runtime, review, mode) = {
            let mut state = self.inner.lock().await;
            if !state.idle_for_maintenance() || state.aside.is_some() {
                return Err(BUSY.to_owned());
            }
            let runtime = state.runtime.clone().ok_or(CHANGED)?;
            let review = state.profile_review.clone().ok_or(CHANGED)?;
            if request.workspace_path != runtime.workspace_key
                || request.revision != review.revision
                || !review.owner.ptr_eq(&Arc::downgrade(&runtime))
                || self.review_window.load(Ordering::Acquire) != review.document
            {
                return Err(CHANGED.into());
            }
            Self::claim_idle_transition(&mut state, &[], BUSY)?;
            (runtime, review, state.mode)
        };
        let result: Result<bool, &'static str> = async {
            let provider = &request.provider_id;
            let selected = review
                .profiles
                .rows
                .iter()
                .find(|group| {
                    group.provider_id == *provider && group.choices.contains(&request.profile)
                })
                .ok_or(CHANGED)?;
            let expected = review.profiles.revisions.get(provider).ok_or(CHANGED)?;
            if !runtime.handoff_settings_current()
                || provider_profiles::read(&runtime).as_ref() != Some(&review.profiles)
                || self.review_window.load(Ordering::Acquire) != review.document
            {
                return Err(CHANGED);
            }
            if request.profile == selected.active {
                return Ok(false);
            }
            let store = runtime.loaded.auth_store();
            let written = store
                .switch_profile_reviewed(provider, &request.profile, expected)
                .map_err(|_| CHANGED)?;
            let change = Change {
                request: &request,
                prior: &selected.active,
                written,
                document: review.document,
                environment_override: selected.environment_override,
            };
            if Box::pin(self.rebuild_for_account(&runtime, mode, &change))
                .await
                .is_err()
            {
                return Err(change.restore(&store, expected));
            }
            Ok(true)
        }
        .await;
        self.end_transition().await;
        let switched = result?;
        self.settings_overview()
            .await
            .map_err(|_| if switched { RELOAD } else { CHANGED }.to_owned())
    }

    async fn rebuild_for_account(
        &self,
        prior: &Runtime,
        mode: opencode_core::AgentMode,
        change: &Change<'_>,
    ) -> Result<(), ()> {
        if !change.current(self, prior) {
            return Err(());
        }
        let next = Box::pin(super::build_runtime(
            &self.options,
            &prior.workspace_root,
            Some(prior.model.id.clone()),
            mode,
            self.shared_repository(),
            self.shared_snapshot_for(&prior.workspace_root),
        ))
        .await
        .map_err(|_| ())?;
        if next.loaded.catalog != prior.loaded.catalog
            || next.loaded.config != prior.loaded.config
            || next.loaded.custom_agents != prior.loaded.custom_agents
            || !change.current(self, &next)
        {
            next.shutdown().await;
            return Err(());
        }
        self.install_settings_runtime(prior, next, Some(change.document))
            .await
            .map_err(|_| ())
    }
}
