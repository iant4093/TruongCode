//! A download is always an explicit main-window action. A preview retains
//! only its revision, never a second copy of the document or a save path.
use super::{
    file_outline::Owner,
    review_export::context::{permitted, visible_file},
    AppRuntime, Inner, Uuid,
};
use crate::workspace_files::{TreeOwner, WorkspaceFileContent};
use opencode_core::PermissionAction;
use opencode_storage::guarded_file::read_regular_prefix;
use opencode_tools::path_guard::DenyFilter;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant, SystemTime},
};

const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_TICKETS: usize = 32;
const LIFETIME: Duration = Duration::from_secs(30 * 60);
const CHANGED: &str = "This file or chat has changed. Reopen the preview before saving a copy.";

pub(super) fn modified(root: &Path, path: &str) -> Option<SystemTime> {
    root.join(path).symlink_metadata().ok()?.modified().ok()
}

pub(super) struct Fingerprint {
    len: usize,
    digest: blake3::Hash,
}

impl Fingerprint {
    pub(super) fn of(bytes: &[u8]) -> Self {
        Self {
            len: bytes.len(),
            digest: blake3::hash(bytes),
        }
    }

    fn matches(&self, bytes: &[u8]) -> bool {
        bytes
            .get(..self.len)
            .is_some_and(|part| blake3::hash(part) == self.digest)
    }
}

pub(super) struct Proof {
    id: Uuid,
    expires: Instant,
    owner: Owner,
    root: Arc<TreeOwner>,
    path: String,
    stamp: String,
    modified: SystemTime,
    size: usize,
    preview: Fingerprint,
    complete_text: bool,
}

impl Proof {
    pub(super) fn new(
        owner: &Owner,
        tree: &Arc<TreeOwner>,
        physical: &Path,
        stamp: &str,
        file: &WorkspaceFileContent,
        modified: SystemTime,
        preview: Fingerprint,
    ) -> Option<Self> {
        let size = usize::try_from(file.size).ok()?;
        if size > MAX_BYTES || preview.len > size {
            return None;
        }
        // Avoid reloading project configuration on each preview. The
        // explicit gesture checks fresh vetoes as well as both live engines.
        let runtime = owner.runtime.upgrade()?;
        let runner = owner.runner.upgrade()?;
        for policy in [
            &runtime.permission_requester,
            &runner.config().permission_requester,
        ] {
            let filter = DenyFilter::for_workspace(
                policy.clone(),
                PermissionAction::Glob,
                &runtime.workspace_root,
            )
            .ok()?;
            if filter.selection_blocked(
                &runtime.workspace_root.join(&file.path),
                &physical.join(&file.path),
            ) {
                return None;
            }
        }
        Some(Self {
            id: Uuid::new_v4(),
            expires: Instant::now().checked_add(LIFETIME)?,
            owner: owner.clone(),
            root: Arc::clone(tree),
            path: file.path.clone(),
            stamp: stamp.to_owned(),
            modified,
            size,
            complete_text: !file.binary
                && !file.truncated
                && file.office.is_none()
                && size <= crate::workspace_files::MAX_READ_BYTES
                && size == preview.len,
            preview,
        })
    }

    pub(super) fn current(&self, app: &AppRuntime, state: &Inner) -> bool {
        Instant::now() < self.expires
            && self.owner.document == app.review_window.load(Ordering::Acquire)
            && self.owner.matches(state)
    }

    // Editor dispatch must be for the complete document shown in the
    // preview. A partial download ticket alone does not authorize that.
    pub(super) fn editor_file(&self, path: &str) -> bool {
        self.complete_text && self.path == path
    }

    pub(super) fn verify_editor_file(&self, path: &str) -> bool {
        self.editor_file(path) && self.bytes().is_ok()
    }

    // The first complete read, including the undisplayed tail of a capped
    // file, happens only on request. Repeat it after the native dialog.
    fn bytes(&self) -> Result<Vec<u8>, String> {
        let runtime = self.owner.runtime.upgrade().ok_or(CHANGED)?;
        self.owner.session.read(&runtime).map_err(|_| CHANGED)?;
        let root = runtime.workspace_root.canonicalize().map_err(|_| CHANGED)?;
        let path = self.path.as_str();
        let exact = || {
            self.root.current(&runtime)
                && visible_file(&root, path).as_ref() == Some(&self.stamp)
                && modified(&root, path) == Some(self.modified)
        };
        if !exact() || permitted(&runtime, Some(&self.owner.runner), &root, path).is_none() {
            return Err(CHANGED.into());
        }
        read_regular_prefix(&root, Path::new(path), self.size + 1)
            .filter(|bytes| bytes.len() == self.size && self.preview.matches(bytes) && exact())
            .ok_or_else(|| CHANGED.to_owned())
    }
}

#[derive(Default)]
pub(super) struct Tickets(VecDeque<Arc<Proof>>);

impl Tickets {
    pub(super) fn current(&self, state: &Inner) -> bool {
        self.0.iter().all(|proof| proof.owner.matches(state))
    }

    pub(super) fn disconnect(&mut self, previous: u64) {
        self.0.retain(|proof| proof.owner.document != previous);
    }

    pub(super) fn issue(&mut self, proof: Proof) -> Uuid {
        if self.0.len() >= MAX_TICKETS {
            self.0.pop_front();
        }
        let id = proof.id;
        self.0.push_back(Arc::new(proof));
        id
    }

    fn get(&self, id: Uuid) -> Option<&Arc<Proof>> {
        self.0.iter().find(|proof| proof.id == id)
    }
}

impl AppRuntime {
    pub(super) fn copy_source(&self, state: &Inner, id: Uuid) -> Result<Arc<Proof>, String> {
        state
            .copies
            .get(id)
            .filter(|proof| proof.current(self, state))
            .cloned()
            .ok_or_else(|| CHANGED.to_owned())
    }
}

pub(super) const BUSY: &str = "A file copy dialog is already open.";
pub(super) const INVALID: &str = "Choose a new local file with the suggested extension.";
pub(super) const FAILED: &str = "The copy could not be saved.";

// Use a passive extension for scripts, launchers and unknown formats. Do
// not carry execute bits or file associations from workspace metadata.
fn suggestion(path: &str, bytes: &[u8]) -> (String, String) {
    let leaf = path.rsplit('/').next().unwrap_or_default();
    let ext = Path::new(leaf)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let lower = ext.to_ascii_lowercase();
    let keep = matches!(
        lower.as_str(),
        "txt"
            | "md"
            | "rst"
            | "log"
            | "csv"
            | "tsv"
            | "json"
            | "jsonl"
            | "yaml"
            | "yml"
            | "bin"
            | "rs"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "go"
            | "swift"
            | "java"
            | "kt"
            | "ts"
            | "tsx"
            | "jsx"
            | "css"
            | "jpg"
            | "jpeg"
            | "png"
            | "gif"
            | "bmp"
            | "webp"
            | "avif"
            | "heic"
            | "pdf"
            | "mp3"
            | "wav"
            | "m4a"
            | "ogg"
            | "flac"
            | "mp4"
            | "webm"
            | "mov"
            | "docx"
            | "xlsx"
            | "pptx"
            | "odt"
            | "ods"
            | "odp"
    ) || (lower == "m4v" && opencode_core::recording::is_mp4_video(bytes));
    let (name, extension) = if keep {
        (leaf.to_owned(), lower)
    } else {
        let passive = if ext.is_empty()
            || matches!(
                lower.as_str(),
                "sh" | "bash"
                    | "zsh"
                    | "html"
                    | "htm"
                    | "svg"
                    | "js"
                    | "mjs"
                    | "py"
                    | "rb"
                    | "toml"
                    | "xml"
                    | "sql"
                    | "ps1"
                    | "cmd"
                    | "bat"
            ) {
            "txt"
        } else {
            "bin"
        };
        (format!("{leaf}.{passive}"), passive.to_owned())
    };
    let mut name = crate::browser_downloads::sanitize_download_filename(&name);
    if !valid_leaf(&name, &extension) || name.len() > 240 {
        name = format!("copy.{extension}");
    }
    (name, extension)
}

pub(super) fn valid_leaf(name: &str, ext: &str) -> bool {
    !name.contains(['/', '\\'])
        && crate::browser_downloads::sanitize_download_candidate(name).as_deref() == Some(name)
        && super::review_export::context::visible_name(name)
        && Path::new(name)
            .extension()
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(ext))
}

impl AppRuntime {
    pub(crate) async fn save_copy(
        self: &Arc<Self>,
        ticket: Uuid,
        choose: impl FnOnce(&str, &str) -> Result<Option<PathBuf>, String> + Send + 'static,
    ) -> Result<bool, String> {
        let source = self.copy_source(&*self.inner.lock().await, ticket)?;
        let permit = self
            .copy_dialog
            .clone()
            .try_acquire_owned()
            .map_err(|_| BUSY)?;
        let app = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            // The task owns the permit even when the IPC caller disappears.
            let _permit = permit;
            let check = || {
                let state = app.inner.blocking_lock();
                app.copy_source(&state, ticket).map(|_| ())
            };
            check()?;
            let (digest, (name, extension)) = {
                let bytes = source.bytes()?;
                (blake3::hash(&bytes), suggestion(&source.path, &bytes))
            };
            check()?;
            let Some(output) = choose(&name, &extension)? else {
                return Ok(false);
            };
            check()?;
            crate::attachments::recording::check_spelling(&output).map_err(|_| INVALID)?;
            if !output
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|leaf| valid_leaf(leaf, &extension))
            {
                return Err(INVALID.into());
            }
            let body = source.bytes()?;
            if blake3::hash(&body) != digest {
                return Err(CHANGED.into());
            }
            check()?;
            crate::export_file::write_new_local(&output, &body, INVALID, FAILED, check)?;
            Ok(true)
        })
        .await
        .map_err(|_| FAILED)?
    }
}

#[cfg(test)]
mod tests;
