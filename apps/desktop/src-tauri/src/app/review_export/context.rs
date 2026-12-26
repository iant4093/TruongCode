//! Explicit, read-only expansion for one path already named in Review.
//! Keep only path digests on the ticket. Neither the source nor the expanded
//! display participates in export, saving or subsequent context requests.

use super::{
    digest, stamp, AppRuntime, Plan, Runtime, SessionReview, Uuid, WorkspaceDirectory, CHANGED,
};
use opencode_core::{
    permission::engine::{PermissionEngine, PermissionMode},
    PermissionAction, PermissionRequester,
};
use opencode_storage::{guarded_file::read_regular_prefix, review::MAX_REVIEW_FILE_DIFF_BYTES};
use opencode_tools::path_guard::{protected_component, DenyFilter};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

mod committed;
mod expand;

const UNAVAILABLE: &str = "Full context is unavailable for this file.";

#[derive(serde::Serialize)]
pub(crate) struct ContextReply {
    review_ticket: Uuid,
    path: String,
    diff: Option<String>,
}

pub(in crate::app) fn visible_name(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && !path.contains(['\\', ':', '\u{fffd}'])
        && !path.chars().any(|ch| {
            ch.is_control() || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        && path.split('/').count() <= 128
        && path.split('/').all(|name| {
            !name.is_empty()
                && !name.starts_with('.')
                && !name.ends_with('.')
                && name.trim() == name
                && !protected_component(name)
        })
}

pub(in crate::app) fn visible_path(path: &str) -> bool {
    visible_name(path)
        && !path.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "doc"
                    | "docx"
                    | "docm"
                    | "xls"
                    | "xlsx"
                    | "xlsm"
                    | "ppt"
                    | "pptx"
                    | "pptm"
                    | "odt"
                    | "ods"
                    | "odp"
                    | "pdf"
                    | "pages"
                    | "numbers"
                    | "key"
            )
        })
}

pub(super) fn approved_paths(
    review: &SessionReview,
    ignore_whitespace: bool,
) -> HashSet<blake3::Hash> {
    // These paths are expanded against current files. A committed review
    // must never borrow content from the working tree.
    if review.source == super::ReviewSource::Committed {
        return HashSet::new();
    }
    candidates(review, ignore_whitespace)
}

pub(super) fn committed_paths(
    review: &SessionReview,
    ignore_whitespace: bool,
) -> HashSet<blake3::Hash> {
    if review.source != super::ReviewSource::Committed || review.totals.truncated {
        return HashSet::new();
    }
    candidates(review, ignore_whitespace)
}

fn candidates(review: &SessionReview, ignore_whitespace: bool) -> HashSet<blake3::Hash> {
    let mut paths = HashMap::new();
    if !ignore_whitespace && !review.ignore_whitespace {
        for file in &review.files {
            paths
                .entry(blake3::hash(file.path.as_bytes()))
                .and_modify(|eligible| *eligible = false)
                .or_insert_with(|| visible_path(&file.path) && expand::eligible(file));
        }
    }
    paths
        .into_iter()
        .filter_map(|(path, eligible)| eligible.then_some(path))
        .collect()
}

#[derive(PartialEq, Eq)]
struct Image {
    identity: String,
    text: String,
}

// A non-dot name can still be hidden by Finder or Explorer. Reject links
// and alternate spellings before opening any part of the requested path.
// Restore previews may name a deleted file or missing parent, but any
// ancestor that still exists must pass the regular viewer's visibility rules.
pub(in crate::app) fn visible_target(root: &Path, path: &str, allow_missing: bool) -> Option<()> {
    let mut current = root.to_owned();
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        current.push(part);
        let meta = match current.symlink_metadata() {
            Ok(meta) => meta,
            Err(error) if allow_missing && error.kind() == std::io::ErrorKind::NotFound => {
                return Some(())
            }
            Err(_) => return None,
        };
        // Windows may report NotFound for a path beneath a regular file.
        // Check each existing parent before interpreting a missing suffix.
        let expected_type = if parts.peek().is_some() {
            meta.is_dir()
        } else {
            meta.is_file()
        };
        if !expected_type {
            return None;
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::macos::fs::MetadataExt;
            if meta.st_flags() & libc::UF_HIDDEN != 0 {
                return None;
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM,
            };
            if meta.file_attributes()
                & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_REPARSE_POINT)
                != 0
            {
                return None;
            }
        }
    }
    if current.canonicalize().ok()? != current || !current.is_file() {
        return None;
    }
    Some(())
}

pub(in crate::app) fn visible_file(root: &Path, path: &str) -> Option<String> {
    visible_target(root, path, false)?;
    stamp(&root.join(path), false, true)
}

/// Combine current rules, the running agent's denials and freshly loaded
/// workspace restrictions. Check both logical and physical parent paths.
pub(in crate::app) fn permitted(
    runtime: &Runtime,
    runner: Option<&std::sync::Weak<super::AgentRunner>>,
    root: &Path,
    path: &str,
) -> Option<()> {
    let logical = &runtime.workspace_root;
    let paths = &runtime.loaded.paths;
    if paths
        .project_config
        .symlink_metadata()
        .is_ok_and(|meta| !meta.is_file())
    {
        return None;
    }
    let fresh = opencode_integrations::config::load_config(paths).ok()?;
    let configured = PermissionEngine::new(
        runtime.events.clone(),
        fresh.permission_rules().to_vec(),
        PermissionMode::NonInteractive,
    )
    .ok()?;
    let mut policies: Vec<Arc<dyn PermissionRequester>> =
        vec![runtime.permission_engine.clone(), Arc::new(configured)];
    if let Some(runner) = runner {
        policies.push(runner.upgrade()?.config().permission_requester.clone());
    }
    for policy in policies {
        let filter =
            DenyFilter::for_workspace(policy.clone(), PermissionAction::Glob, logical).ok()?;
        for part in Path::new(path).ancestors() {
            let target = if part.as_os_str().is_empty() {
                "."
            } else {
                part.to_str()?
            };
            if policy.is_explicitly_denied(PermissionAction::Read, target)
                || policy.is_explicitly_denied(PermissionAction::Glob, target)
                || filter.selection_blocked(&logical.join(part), &root.join(part))
            {
                return None;
            }
        }
    }
    Some(())
}

impl Plan {
    fn permitted(&self, runtime: &Runtime, root: &Path, path: &str) -> Option<()> {
        permitted(runtime, self.runner.as_ref(), root, path)
    }

    async fn image(&self, app: &AppRuntime, path: &str) -> Result<Image, String> {
        let owner = app.handle.upgrade().ok_or(CHANGED)?;
        let plan = self.clone();
        app.read_preview(path, Some(&self.workspace), move |logical, name| {
            // A queued preview can outlive the document which requested it.
            plan.valid_display(&owner, &owner.inner.blocking_lock())?;
            let runtime = plan.runtime.upgrade().ok_or(CHANGED)?;
            let pin = WorkspaceDirectory::open(logical).map_err(|_| CHANGED)?;
            let root = logical.canonicalize().map_err(|_| UNAVAILABLE)?;
            #[cfg(windows)]
            opencode_tools::path_guard::validate_windows_input(Path::new(name), logical)
                .map_err(|_| UNAVAILABLE)?;
            let check = || {
                plan.valid_display(&owner, &owner.inner.blocking_lock())?;
                plan.valid_source(&runtime)?;
                if !pin.is_current() || runtime.workspace_root != logical {
                    return Err(CHANGED.to_owned());
                }
                plan.permitted(&runtime, &root, name)
                    .ok_or_else(|| UNAVAILABLE.to_owned())
            };
            check()?;
            let identity = visible_file(&root, name).ok_or(UNAVAILABLE)?;
            let bytes = read_regular_prefix(&root, Path::new(name), MAX_REVIEW_FILE_DIFF_BYTES + 1)
                .filter(|bytes| bytes.len() <= MAX_REVIEW_FILE_DIFF_BYTES)
                .ok_or(UNAVAILABLE)?;
            let text = String::from_utf8(bytes).map_err(|_| UNAVAILABLE)?;
            if visible_file(&root, name).as_ref() != Some(&identity) {
                return Err(CHANGED.into());
            }
            check()?;
            Ok(Image { identity, text })
        })
        .await
        .map_err(|error| {
            if error == UNAVAILABLE {
                error
            } else {
                CHANGED.to_owned()
            }
        })
    }
}

impl AppRuntime {
    pub(crate) async fn read_review_context(
        &self,
        review_ticket: Uuid,
        path: &str,
    ) -> Result<ContextReply, String> {
        let approved = {
            let state = self.inner.lock().await;
            let slot = &state.review_export;
            if slot.request != review_ticket {
                return Err(CHANGED.into());
            }
            let approved = slot.loaded.clone().ok_or(CHANGED)?;
            approved.plan.valid_display(self, &state)?;
            if approved.plan.source == super::ReviewSource::Committed
                || !visible_path(path)
                || !approved
                    .context_paths
                    .contains(&blake3::hash(path.as_bytes()))
            {
                return Err(UNAVAILABLE.into());
            }
            approved
        };
        // Bracket the fresh review with exact file reads. This also catches
        // replacements whose content (and thus patch) did not change.
        let before = approved.plan.image(self, path).await?;
        let review = approved.plan.read(self).await.map_err(|_| {
            // A new working-tree denial can now stop the Git read before the
            // second image check. Preserve the same private refusal in that case.
            let plan = &approved.plan;
            let denied = plan.working.is_some()
                && plan.runtime.upgrade().is_some_and(|runtime| {
                    let root = &runtime.workspace_root;
                    stamp(root, true, true).as_ref() == Some(&plan.directory)
                        && plan.permitted(&runtime, root, path).is_none()
                });
            if denied {
                UNAVAILABLE
            } else {
                CHANGED
            }
        })?;
        if digest(&review)? != approved.digest {
            return Err(CHANGED.into());
        }
        let file = review
            .files
            .iter()
            .find(|file| file.path == path)
            .ok_or(CHANGED)?;
        if before != approved.plan.image(self, path).await? {
            return Err(CHANGED.into());
        }
        let diff = expand::display(file, &before.text).ok_or(UNAVAILABLE)?;
        approved
            .plan
            .valid_display(self, &*self.inner.lock().await)?;
        Ok(ContextReply {
            review_ticket,
            path: path.to_owned(),
            diff,
        })
    }
}

#[cfg(test)]
#[test]
fn committed_review_never_approves_paths_for_working_tree_context() {
    use opencode_storage::review::{ReviewFile, ReviewFileStatus, ReviewSource};
    let mut review = SessionReview::empty(Uuid::nil(), None);
    review.files.push(ReviewFile {
        path: "app.txt".into(),
        status: ReviewFileStatus::Modified,
        old_path: None,
        additions: 1,
        deletions: 1,
        diff: "diff --git a/app.txt b/app.txt\nindex aaaaaaa..bbbbbbb 100644\n--- a/app.txt\n+++ b/app.txt\n@@ -1 +1 @@\n-old\n+new\n".into(),
        binary: false,
        truncated: false,
    });
    review.source = ReviewSource::Branch;
    assert_eq!(approved_paths(&review, false).len(), 1);
    review.source = ReviewSource::Committed;
    assert!(approved_paths(&review, false).is_empty());
}
