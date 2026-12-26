//! A reviewed MCP import can replace commands and credentials. Keep the
//! authority native and short-lived, including fields hidden in the preview.
use super::{AppRuntime, Inner, McpSignOut, Runtime, SessionOwner};
use crate::dto::{McpImportApplyResult, McpImportPreview};
use crate::mcp_import::{
    build_mcp_import_preview, imported_server_to_input, select_import_servers,
};
use crate::settings::{apply_imported_mcp_server, mcp_server_settings};
use crate::setup::{read_global_config_with_source, serialize_global_config};
use opencode_integrations::config::{
    load_opencode_mcp_import_with_digest, LoadedOpenCodeImport, OpenCodeImportError,
};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc, Weak},
    time::Duration,
};
use tokio::time::Instant;
use uuid::Uuid;

pub(crate) const CHANGED: &str =
    "The MCP review changed or expired. Choose the OpenCode file again.";
const FAILED: &str = "Could not safely import the selected MCP servers. Review the file again.";
const BUSY: &str =
    "Cannot change MCP servers while a turn is running; wait for it to finish or stop it first.";
const TTL: Duration = Duration::from_secs(600);

/// No source text, commands, header values or credentials survive the preview.
/// The opaque ID is independent of the two private file digests.
pub(super) struct Review {
    id: Uuid,
    runtime: Weak<Runtime>,
    session: Option<SessionOwner>,
    window: u64,
    created: Instant,
    path: String,
    files: Option<Files>,
}

impl Review {
    pub(super) fn current(&self, state: &Inner) -> bool {
        !state.retired
            && !state.display_switching
            && !state.transitioning
            && !state.pending_new_session
            && self.created.elapsed() < TTL
            && state
                .runtime
                .as_ref()
                .is_some_and(|runtime| self.runtime.ptr_eq(&Arc::downgrade(runtime)))
            && match (&self.session, &state.session) {
                (Some(owner), Some(displayed)) => owner.matches(displayed),
                (None, None) => true,
                _ => false,
            }
    }

    fn checked<'a>(state: &'a Inner, app: &AppRuntime, id: Uuid) -> Result<&'a Self, String> {
        let review = state.mcp_import_review.as_ref().ok_or(CHANGED)?;
        if review.id != id
            || !review.current(state)
            || review.window != app.review_window.load(Ordering::Acquire)
        {
            return Err(CHANGED.into());
        }
        let runtime = state.runtime.as_deref().ok_or(CHANGED)?;
        state.check_display_owner(runtime).map_err(|_| CHANGED)?;
        Ok(review)
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Files {
    canonical: PathBuf,
    source: [u8; 32],
    // Preserve the distinction between an absent config and an empty one.
    destination: Option<blake3::Hash>,
}

struct Read {
    files: Files,
    loaded: LoadedOpenCodeImport,
    previous: Option<String>,
    table: toml::Table,
}

fn read(path: &str, destination: &Path) -> Result<Read, String> {
    let (loaded, source) = load_opencode_mcp_import_with_digest(path).map_err(|err| match err {
        OpenCodeImportError::InvalidJson(_) => {
            "Could not parse the OpenCode config: check the JSON or JSONC syntax.".into()
        }
        _ => err.to_string(),
    })?;
    let (previous, table) = read_global_config_with_source(destination)
        .map_err(|_| "Your existing config could not be read. Correct the TOML, then retry.")?;
    let files = Files {
        canonical: loaded.path.clone(),
        source,
        destination: previous.as_ref().map(|text| blake3::hash(text.as_bytes())),
    };
    Ok(Read {
        files,
        loaded,
        previous,
        table,
    })
}

struct Prepared {
    result: McpImportApplyResult,
    forget: Vec<String>,
    previous: Option<String>,
    serialized: String,
}

fn prepare(
    path: &str,
    destination: &Path,
    reviewed: &Files,
    names: &[String],
) -> Result<Prepared, String> {
    let mut input = read(path, destination)?;
    if &input.files != reviewed {
        return Err(CHANGED.into());
    }
    let selected = select_import_servers(&input.loaded.outcome, names)?;
    let mut imported = Vec::new();
    let mut replaced = Vec::new();
    let mut forget = Vec::new();
    for row in selected {
        let server = imported_server_to_input(row);
        if apply_imported_mcp_server(&mut input.table, &server).map_err(|_| FAILED)? {
            replaced.push(row.name.clone());
        }
        if server.oauth.as_ref().is_some_and(|oauth| oauth.disabled) || server.transport == "stdio"
        {
            forget.push(row.name.clone());
        }
        imported.push(row.name.clone());
    }
    Ok(Prepared {
        result: McpImportApplyResult { imported, replaced },
        forget,
        previous: input.previous,
        serialized: serialize_global_config(&input.table).map_err(|_| FAILED)?,
    })
}

impl AppRuntime {
    /// Register the display owner before reading. An older picker completing
    /// late cannot replace a newer review or follow the user to another chat.
    pub async fn preview_opencode_mcp_import(
        &self,
        path: &str,
        workspace: &str,
        session_id: Option<Uuid>,
    ) -> Result<McpImportPreview, String> {
        let id = Uuid::new_v4();
        let destination = {
            let mut state = self.inner.lock().await;
            let runtime = state.runtime.as_ref().ok_or(CHANGED)?;
            if runtime.workspace_key != workspace
                || state.session.as_ref().map(|s| s.id) != session_id
            {
                return Err(CHANGED.into());
            }
            let destination = runtime.loaded.paths.global_config.clone();
            let review = Review {
                id,
                runtime: Arc::downgrade(runtime),
                session: state.session.as_ref().map(SessionOwner::capture),
                window: self.review_window.load(Ordering::Acquire),
                created: Instant::now(),
                path: path.to_owned(),
                files: None,
            };
            if !review.current(&state) {
                return Err(CHANGED.into());
            }
            state.check_display_owner(runtime).map_err(|_| CHANGED)?;
            state.mcp_import_review = Some(review);
            destination
        };
        let path = path.to_owned();
        let outcome = tokio::task::spawn_blocking(move || {
            let input = read(&path, &destination)?;
            let existing = mcp_server_settings(&input.table)
                .into_iter()
                .map(|server| server.name)
                .collect();
            let preview = build_mcp_import_preview(id, &input.loaded, &existing);
            Ok::<_, String>((input.files, preview))
        })
        .await
        .unwrap_or_else(|_| Err(FAILED.into()));
        let mut state = self.inner.lock().await;
        Review::checked(&state, self, id)?;
        match outcome {
            Ok((files, preview)) => {
                state.mcp_import_review.as_mut().ok_or(CHANGED)?.files = Some(files);
                Ok(preview)
            }
            Err(error) => {
                state.mcp_import_review = None;
                Err(error)
            }
        }
    }

    pub async fn cancel_opencode_mcp_import(&self, id: Uuid) {
        let mut state = self.inner.lock().await;
        if state
            .mcp_import_review
            .as_ref()
            .is_some_and(|review| review.id == id)
        {
            state.mcp_import_review = None;
        }
    }

    /// Use the reviewed source path only. Check the files and selection
    /// off the async executor, then consume exactly this review under the
    /// same lock used to claim the live settings transition.
    pub async fn apply_opencode_mcp_import(
        &self,
        id: Uuid,
        names: &[String],
    ) -> Result<McpImportApplyResult, String> {
        let (runtime, path, files) = {
            let state = self.inner.lock().await;
            let review = Review::checked(&state, self, id)?;
            if !state.idle_for_maintenance() || state.aside.is_some() {
                return Err(BUSY.into());
            }
            (
                state.runtime.clone().ok_or(CHANGED)?,
                review.path.clone(),
                review.files.clone().ok_or(CHANGED)?,
            )
        };
        let destination = runtime.loaded.paths.global_config.clone();
        let names = names.to_vec();
        let outcome =
            tokio::task::spawn_blocking(move || prepare(&path, &destination, &files, &names))
                .await
                .unwrap_or_else(|_| Err(FAILED.into()));
        let (prepared, cleanup) = {
            let mut state = self.inner.lock().await;
            Review::checked(&state, self, id)?;
            if !state.idle_for_maintenance() || state.aside.is_some() {
                return Err(BUSY.into());
            }
            state.mcp_import_review = None;
            let prepared = outcome?;
            let cleanup = McpSignOut::capture_many(&state, &prepared.forget)?;
            Self::claim_idle_transition(&mut state, &[], BUSY)?;
            (prepared, cleanup)
        };
        // The guarded commit compares the exact previous bytes once more
        // under the shared config lock and rolls back failed live rebuilds.
        let result = self
            .rebuild_with_config(
                &runtime,
                prepared.previous.as_deref(),
                Some(&prepared.serialized),
                "MCP server change",
            )
            .await;
        self.end_transition().await;
        result.map_err(|_| "failed to apply the MCP server change. Review the file again.")?;
        for review in cleanup {
            self.forget_mcp_auth(review).await;
        }
        Ok(prepared.result)
    }
}
