//! Single-use workbench review. Only known settings and approved model IDs
//! cross IPC. Neither a provider credential nor the imported file is stored
//! in the pending review. A late picker cannot replace a newer review.
use super::{AppRuntime, Runtime, SettingsOverview};
use opencode_integrations::config::opencode_settings::{read_source, Review};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc, Weak},
    time::{Duration, Instant},
};
use uuid::Uuid;

const CHANGED: &str = "Settings changed. Choose the OpenCode file again.";
const UNAVAILABLE: &str =
    "Could not review this OpenCode configuration. Choose a readable JSON or JSONC file.";
const FAILED: &str = "Could not safely apply these preferences. Review the file and try again.";
const BUSY: &str = "Finish running chats before importing settings.";

#[derive(Default)]
pub(super) struct Slot {
    latest: Option<Uuid>,
    pending: Option<Pending>,
}

struct Pending {
    id: Uuid,
    owner: Weak<Runtime>,
    window: u64,
    created: Instant,
    path: PathBuf,
    review: Review,
}

#[derive(serde::Serialize)]
pub(crate) struct Preview {
    review_id: Uuid,
    #[serde(flatten)]
    review: Review,
}

fn previous(path: &Path) -> Result<Option<String>, &'static str> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => read_source(path)
            .map(|value| Some(value.to_string()))
            .map_err(|_| FAILED),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(FAILED),
    }
}

fn read(runtime: &Runtime, path: &Path) -> Result<(Review, Option<String>), &'static str> {
    if !path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json") || ext.eq_ignore_ascii_case("jsonc"))
    {
        return Err(UNAVAILABLE);
    }
    if !runtime.handoff_settings_current() {
        return Err(CHANGED);
    }
    let original = previous(&runtime.loaded.paths.global_config)?;
    let text = read_source(path).map_err(|_| UNAVAILABLE)?;
    let guard = runtime.task_guard()();
    let review = Review::parse_for_workspace(
        &runtime.loaded.paths,
        &text,
        original.as_deref().unwrap_or_default(),
        &runtime.loaded.catalog,
        |provider, model| {
            let check = guard.as_ref()?;
            if !check(provider) || !check(model) || !check(&format!("{provider}/{model}")) {
                return None;
            }
            let choice = runtime.loaded.resolve_model(model).ok()?;
            if choice.provider.id != provider || choice.model.id != model {
                return None;
            }
            Some(
                runtime
                    .loaded
                    .resolve_api_key_for_provider(provider)
                    .is_ok(),
            )
        },
    )
    .map_err(|_| UNAVAILABLE)?;
    Ok((review, original))
}

impl AppRuntime {
    pub(crate) async fn preview_opencode_settings(
        &self,
        workspace: &str,
        path: PathBuf,
    ) -> Result<Preview, String> {
        let id = Uuid::new_v4();
        let window = self.review_window.load(Ordering::Acquire);
        let runtime = {
            let mut state = self.inner.lock().await;
            if state.retired || state.transitioning || state.display_switching {
                return Err(CHANGED.into());
            }
            let runtime = state.runtime.clone().ok_or(CHANGED)?;
            if runtime.workspace_key != workspace {
                return Err(CHANGED.into());
            }
            state.settings_import = Slot {
                latest: Some(id),
                pending: None,
            };
            runtime
        };
        let owner = Arc::downgrade(&runtime);
        let (path, review) = tokio::task::spawn_blocking(move || {
            let (review, _) = read(&runtime, &path)?;
            Ok::<_, &'static str>((path, review))
        })
        .await
        .map_err(|_| UNAVAILABLE)??;
        let mut state = self.inner.lock().await;
        if state.retired
            || state.transitioning
            || state.display_switching
            || !state
                .runtime
                .as_ref()
                .is_some_and(|r| Weak::ptr_eq(&owner, &Arc::downgrade(r)))
            || self.review_window.load(Ordering::Acquire) != window
            || state.settings_import.latest != Some(id)
        {
            return Err(CHANGED.into());
        }
        state.settings_import.pending = Some(Pending {
            id,
            owner,
            window,
            created: Instant::now(),
            path,
            review: review.clone(),
        });
        Ok(Preview {
            review_id: id,
            review,
        })
    }

    pub(crate) async fn apply_opencode_settings(
        &self,
        workspace: &str,
        id: Uuid,
        selected: &[String],
    ) -> Result<SettingsOverview, String> {
        let (runtime, ticket) = {
            let mut state = self.inner.lock().await;
            if !state.idle_for_maintenance() || state.aside.is_some() {
                return Err(BUSY.into());
            }
            let runtime = state.runtime.clone().ok_or(CHANGED)?;
            if runtime.workspace_key != workspace || state.settings_import.latest != Some(id) {
                return Err(CHANGED.into());
            }
            let ticket = state.settings_import.pending.take().ok_or(CHANGED)?;
            if ticket.id != id
                || ticket.window != self.review_window.load(Ordering::Acquire)
                || ticket.created.elapsed() > Duration::from_secs(600)
                || !Weak::ptr_eq(&ticket.owner, &Arc::downgrade(&runtime))
            {
                return Err(CHANGED.into());
            }
            Self::claim_idle_transition(&mut state, &[], BUSY)?;
            (runtime, ticket)
        };
        let result: Result<(), &'static str> = async {
            let current = Arc::clone(&runtime);
            let offered = ticket.review.choices();
            if selected.len() > offered.len()
                || selected
                    .iter()
                    .any(|key| !offered.iter().any(|row| row.ready && row.key == key))
            {
                return Err(FAILED);
            }
            let selected = selected.to_owned();
            let (original, next) = tokio::task::spawn_blocking(move || {
                let (review, original) = read(&current, &ticket.path)?;
                if ticket.review != review {
                    return Err(CHANGED);
                }
                let (next, _) = review
                    .proposal(
                        &current.loaded.paths,
                        original.as_deref().unwrap_or_default(),
                        &selected,
                    )
                    .map_err(|_| FAILED)?;
                Ok((original, next))
            })
            .await
            .map_err(|_| FAILED)??;
            if ticket.window != self.review_window.load(Ordering::Acquire)
                || !runtime.handoff_settings_current()
                || previous(&runtime.loaded.paths.global_config)? != original
            {
                return Err(CHANGED);
            }
            self.rebuild_with_config(
                &runtime,
                original.as_deref(),
                Some(&next),
                "imported preferences",
            )
            .await
            .map_err(|_| FAILED)
        }
        .await;
        self.end_transition().await;
        result?;
        self.settings_overview()
            .await
            .map_err(|_| FAILED.to_owned())
    }
}
