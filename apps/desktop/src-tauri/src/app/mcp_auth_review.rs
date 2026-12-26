//! Desktop consent for one HTTP registration and one local account state.
//! Only a random revision leaves the host. The browser callback never holds
//! the app lock, and the token store still compares inside its writer lease.
use super::{
    AppRuntime, Inner, McpServerConfig, McpTransport, OAuthTokenStore, Runtime, StoredServerAuth,
};
use crate::{dto::McpServerSettingDto, setup::read_global_config};
use opencode_integrations::mcp::oauth::{system_browser_opener, OAuthBrowserOpener, OAuthError};
use std::sync::{atomic::Ordering, Arc, Weak};
use uuid::Uuid;

pub(crate) const CHANGED: &str =
    "The MCP sign-in changed. Refresh the server list and review it again.";

#[derive(Clone)]
pub(super) struct Review {
    pub(super) name: String,
    runtime: Weak<Runtime>,
    window: u64,
    registration: blake3::Hash,
    account: Option<blake3::Hash>,
    generation: u64,
    revision: String,
}

fn registration(raw: &toml::Table, runtime: &Runtime, name: &str) -> Option<blake3::Hash> {
    let config = runtime.loaded.config.mcp_servers.get(name)?;
    if config.transport != McpTransport::StreamableHttp {
        return None;
    }
    let saved = raw.get("mcp")?.get("servers")?.get(name)?;
    let mut row: McpServerConfig = saved.clone().try_into().ok()?;
    row.name = name.to_owned();
    if &row != config {
        return None;
    }
    Some(blake3::hash(&serde_json::to_vec(saved).ok()?))
}

fn account(value: Option<&StoredServerAuth>) -> Result<Option<blake3::Hash>, &'static str> {
    value
        .map(|auth| {
            serde_json::to_vec(auth)
                .map(|data| blake3::hash(&data))
                .map_err(|_| CHANGED)
        })
        .transpose()
}

fn store(runtime: &Runtime) -> Option<OAuthTokenStore> {
    OAuthTokenStore::default_store()
        .filter(|store| store.path().parent() == Some(runtime.loaded.paths.data_dir.as_path()))
}

pub(super) fn issue(
    state: &mut Inner,
    runtime: &Arc<Runtime>,
    window: u64,
    raw: &toml::Table,
    rows: &mut [McpServerSettingDto],
) {
    let mut previous = std::mem::take(&mut state.mcp_auth_reviews);
    if state.mcp_auth_document != window {
        state.mcp_auth_overrides.clear();
        state.mcp_auth_document = window;
    }
    if !rows.iter().any(|row| row.transport == "http") {
        return;
    }
    let Some(accounts) = store(runtime).and_then(|store| {
        store
            .read_servers(
                rows.iter()
                    .filter(|row| row.transport == "http")
                    .map(|row| row.name.as_str()),
            )
            .ok()
    }) else {
        return;
    };
    for row in rows {
        let name = &row.name;
        let Some(registration) = registration(raw, runtime, name) else {
            continue;
        };
        let Ok(account) = account(accounts.get(name)) else {
            continue;
        };
        let generation = state.mcp_auth_generations.get(name).copied().unwrap_or(0);
        let owner = Arc::downgrade(runtime);
        let review = previous
            .remove(name)
            .filter(|review| {
                review.window == window
                    && review.runtime.ptr_eq(&owner)
                    && review.registration == registration
                    && review.account == account
                    && review.generation == generation
            })
            .unwrap_or_else(|| Review {
                name: name.clone(),
                runtime: owner,
                registration,
                account,
                window,
                generation,
                revision: Uuid::new_v4().simple().to_string(),
            });
        row.auth_revision = Some(review.revision.clone());
        state.mcp_auth_reviews.insert(name.clone(), review);
    }
}

pub(super) fn idle(state: &Inner) -> bool {
    !state.busy
        && !state.transitioning
        && !state.display_switching
        && state.pending_turns.is_empty()
        && !state.pending_new_session
}

impl Review {
    pub(super) fn current(&self, app: &AppRuntime, state: &Inner) -> bool {
        !state.retired
            && app.review_window.load(Ordering::Acquire) == self.window
            && state
                .mcp_auth_generations
                .get(&self.name)
                .copied()
                .unwrap_or(0)
                == self.generation
            && state
                .runtime
                .as_ref()
                .is_some_and(|runtime| self.runtime.ptr_eq(&Arc::downgrade(runtime)))
    }

    pub(super) fn check(&self, app: &AppRuntime, state: &Inner) -> Result<(), &'static str> {
        if !self.current(app, state) {
            return Err(CHANGED);
        }
        let runtime = state.runtime.as_ref().ok_or(CHANGED)?;
        let raw = read_global_config(&runtime.loaded.paths.global_config).map_err(|_| CHANGED)?;
        if registration(&raw, runtime, &self.name) != Some(self.registration) {
            return Err(CHANGED);
        }
        Ok(())
    }

    pub(super) fn check_account(
        &self,
        app: &AppRuntime,
        state: &Inner,
    ) -> Result<(), &'static str> {
        self.read(app, state).map(|_| ())
    }

    fn read(
        &self,
        app: &AppRuntime,
        state: &Inner,
    ) -> Result<(OAuthTokenStore, Option<StoredServerAuth>), &'static str> {
        self.check(app, state)?;
        let store = store(state.runtime.as_ref().ok_or(CHANGED)?).ok_or(CHANGED)?;
        let selected = store.read_server(&self.name).map_err(|_| CHANGED)?;
        if self.account != account(selected.as_ref())? {
            return Err(CHANGED);
        }
        Ok((store, selected))
    }

    pub(super) fn take(
        app: &AppRuntime,
        state: &mut Inner,
        name: &str,
        revision: Option<&str>,
    ) -> Result<(Self, OAuthTokenStore, Option<StoredServerAuth>), String> {
        if !idle(state) {
            return Err(CHANGED.into());
        }
        if state
            .mcp_auth_reviews
            .get(name)
            .is_none_or(|review| Some(review.revision.as_str()) != revision)
        {
            return Err(CHANGED.into());
        }
        // A rejected stale action may not be replayed after a file is restored.
        let review = state.mcp_auth_reviews.remove(name).ok_or(CHANGED)?;
        let (store, selected) = review.read(app, state)?;
        Ok((review, store, selected))
    }

    pub(super) fn advance(&mut self, state: &mut Inner) {
        self.generation = self.generation.saturating_add(1);
        state
            .mcp_auth_generations
            .insert(self.name.clone(), self.generation);
        state.mcp_auth_overrides.remove(&self.name);
    }

    pub(super) fn after_write(
        &mut self,
        written: Option<&StoredServerAuth>,
    ) -> Result<(), &'static str> {
        self.account = account(written)?;
        Ok(())
    }

    pub(super) fn adopted(&mut self, runtime: &Arc<Runtime>) {
        self.runtime = Arc::downgrade(runtime);
    }

    pub(super) fn opener(&self, app: &Arc<AppRuntime>) -> OAuthBrowserOpener {
        let review = self.clone();
        let open = app
            .oauth_opener
            .clone()
            .unwrap_or_else(system_browser_opener);
        let owner = Arc::downgrade(app);
        Arc::new(move |url| {
            let app = owner
                .upgrade()
                .ok_or_else(|| OAuthError::browser(CHANGED))?;
            {
                // Discovery and the settings refresh can finish in the same
                // frame. Yield a multithreaded worker while the refresh owns
                // the lock. A single-thread executor must never block here.
                let state = if let Ok(state) = app.inner.try_lock() {
                    state
                } else if tokio::runtime::Handle::try_current().is_ok_and(|handle| {
                    matches!(
                        handle.runtime_flavor(),
                        tokio::runtime::RuntimeFlavor::MultiThread
                    )
                }) {
                    tokio::task::block_in_place(|| app.inner.blocking_lock())
                } else {
                    return Err(OAuthError::browser(CHANGED));
                };
                if !idle(&state) || review.check_account(&app, &state).is_err() {
                    return Err(OAuthError::browser(CHANGED));
                }
            }
            open(url)
        })
    }
}
