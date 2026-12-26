//! A Git binary row describes a change, not a content digest. Record local
//! file identities without loading images. Only a click on that exact row
//! may read the current working file and return it to this document.
use super::{
    context, digest, AppRuntime, Inner, Plan, ReviewSource, Runtime, SessionReview, Uuid,
    WorkspaceDirectory,
};
use crate::{
    app::{
        chat_image::checked_raster,
        file_outline::{displayable_path, Owner},
    },
    workspace_files::{
        review_image::{mime, Identity},
        WorkspaceMedia,
    },
};
use opencode_storage::review::{ReviewFile, ReviewFileStatus, MAX_REVIEW_FILES};
use std::{collections::HashMap, path::Path};

pub(crate) const IMAGE_UNAVAILABLE: &str = "The reviewed image is unavailable.";

#[derive(serde::Serialize)]
pub(crate) struct ImageReply {
    review_ticket: Uuid,
    media: WorkspaceMedia,
}

pub(super) type Images = HashMap<blake3::Hash, Target>;

#[derive(Clone)]
pub(super) struct Target {
    identity: Identity,
    // Retain the visible original name only for a rename, so its policy
    // can also be checked before the first read.
    old: Option<String>,
}

// Match the path shown by the workbench. Also reject fragments, percent
// escapes and invisible selectors which could disguise a path component.
fn visible(workspace: &str, name: &str) -> bool {
    displayable_path(workspace, name)
        && !name.chars().any(|c| {
            matches!(c,
            '#' | '%' | '\u{034f}' | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{ffa0}'
            | '\u{fff0}'..='\u{fff8}' | '\u{e0000}'..='\u{e0fff}')
        })
}

fn eligible(workspace: &str, file: &ReviewFile) -> bool {
    if !file.binary
        || file.truncated
        || !file.diff.is_empty()
        || file.additions != 0
        || file.deletions != 0
        || !visible(workspace, &file.path)
        || mime(&file.path).is_none()
    {
        return false;
    }
    match (file.status, &file.old_path) {
        (ReviewFileStatus::Added | ReviewFileStatus::Modified, None) => true,
        (ReviewFileStatus::Renamed, Some(old)) => old != &file.path && visible(workspace, old),
        _ => false,
    }
}

fn identify(root: &Path, path: &str, old: Option<&str>) -> Option<Identity> {
    for name in [Some(path), old].into_iter().flatten() {
        #[cfg(windows)]
        opencode_tools::path_guard::validate_windows_input(Path::new(name), root).ok()?;
        context::visible_target(root, name, name != path)?;
    }
    Identity::capture(root, path, old)
}

pub(super) async fn approved_images(plan: &Plan, review: &SessionReview) -> Images {
    if review.source != ReviewSource::Uncommitted
        || !review.is_git
        || review.base.is_some()
        || review.baseline.is_some()
        || review.files.len() > MAX_REVIEW_FILES
        || review.files.iter().any(|file| file.truncated)
        || review.ignore_whitespace
        || review.totals.truncated
        || review.totals.files != review.files.len()
        || review.session_id != plan.displayed.map_or_else(Uuid::nil, |chat| chat.0)
    {
        return Images::new();
    }
    let mut counts = HashMap::new();
    for file in &review.files {
        for name in std::iter::once(&file.path).chain(&file.old_path) {
            *counts.entry(name).or_insert(0) += 1;
        }
    }
    let candidates: Vec<_> = review
        .files
        .iter()
        .filter(|file| {
            eligible(&plan.workspace, file)
                && counts.get(&file.path) == Some(&1)
                && file
                    .old_path
                    .as_ref()
                    .is_none_or(|old| counts.get(old) == Some(&1))
        })
        .map(|file| (file.path.clone(), file.old_path.clone()))
        .collect();
    if candidates.is_empty() {
        return Images::new();
    }
    let plan = plan.clone();
    tokio::task::spawn_blocking(move || {
        let root = Path::new(&plan.workspace).canonicalize().ok()?;
        let runtime = plan.runtime.upgrade()?;
        plan.current_image_owner(&runtime)?;
        let images = candidates
            .into_iter()
            .filter_map(|(path, old)| {
                let identity = identify(&root, &path, old.as_deref())?;
                Some((blake3::hash(path.as_bytes()), Target { identity, old }))
            })
            .collect();
        plan.current_image_owner(&runtime)?;
        Some(images)
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default()
}

impl Plan {
    fn image_display(&self, app: &AppRuntime, state: &Inner) -> Option<()> {
        self.valid_display(app, state).ok()?;
        state.check_local_root(state.runtime.as_ref()?).ok()?;
        if self.displayed.is_some() {
            Owner::displayed(app, state, &self.workspace)?;
        } else if state.runner.is_some() {
            return None;
        }
        Some(())
    }

    fn current_image_owner(&self, runtime: &Runtime) -> Option<()> {
        self.valid_source(runtime).ok()?;
        if let Some((id, created)) = self.displayed {
            let current = runtime
                .repository
                .unarchived_session_owners(&[id], false)
                .ok()?;
            if !matches!(current.as_slice(), [(_, root, time)] if root == &self.workspace && *time == created)
            {
                return None;
            }
        }
        Some(())
    }

    async fn read_raster<T: Send + 'static>(
        &self,
        app: &AppRuntime,
        path: &str,
        target: &Target,
        visible: impl Fn() -> bool + Send + 'static,
        inspect: impl FnOnce(&Identity, &str, &[u8]) -> Option<T> + Send + 'static,
    ) -> Option<T> {
        let owner = app.handle.upgrade()?;
        let plan = self.clone();
        let target = target.clone();
        app.read_preview(path, Some(&self.workspace), move |logical, name| {
            let runtime = plan.runtime.upgrade().ok_or(IMAGE_UNAVAILABLE)?;
            let pin = WorkspaceDirectory::open(logical).map_err(|_| IMAGE_UNAVAILABLE)?;
            let root = logical.canonicalize().map_err(|_| IMAGE_UNAVAILABLE)?;
            let check = || {
                visible().then_some(())?;
                plan.image_display(&owner, &owner.inner.blocking_lock())?;
                plan.current_image_owner(&runtime)?;
                if !pin.is_current() || runtime.workspace_root != logical {
                    return None;
                }
                for path in std::iter::once(name).chain(target.old.as_deref()) {
                    context::permitted(&runtime, plan.runner.as_ref(), &root, path)?;
                }
                (identify(&root, name, target.old.as_deref())? == target.identity).then_some(())
            };
            check().ok_or(IMAGE_UNAVAILABLE)?;
            let data = target.identity.read(&root, name).ok_or(IMAGE_UNAVAILABLE)?;
            let result = inspect(&target.identity, name, &data).ok_or(IMAGE_UNAVAILABLE)?;
            check().ok_or(IMAGE_UNAVAILABLE)?;
            Ok(result)
        })
        .await
        .ok()
    }
}

impl AppRuntime {
    pub(crate) async fn read_review_image(
        &self,
        review_ticket: Uuid,
        path: &str,
        visible: impl Fn() -> bool + Clone + Send + 'static,
    ) -> Result<ImageReply, String> {
        if !visible() || !context::visible_name(path) || mime(path).is_none() {
            return Err(IMAGE_UNAVAILABLE.into());
        }
        let approved = {
            let state = self.inner.lock().await;
            let slot = &state.review_export;
            let approved = slot
                .loaded
                .clone()
                .filter(|_| slot.request == review_ticket)
                .ok_or(IMAGE_UNAVAILABLE)?;
            approved
                .plan
                .image_display(self, &state)
                .ok_or(IMAGE_UNAVAILABLE)?;
            approved
        };
        let target = approved
            .images
            .get(&blake3::hash(path.as_bytes()))
            .ok_or(IMAGE_UNAVAILABLE)?;
        let plan = &approved.plan;
        // Bracket the fresh review with two guarded reads. Only retain a
        // digest across the await, never a queued buffer of image bytes.
        let before = plan
            .read_raster(self, path, target, visible.clone(), |_, _, data| {
                Some(blake3::hash(data))
            })
            .await
            .ok_or(IMAGE_UNAVAILABLE)?;
        let review = plan.read(self).await.map_err(|_| IMAGE_UNAVAILABLE)?;
        if !visible() || digest(&review).ok() != Some(approved.digest) {
            return Err(IMAGE_UNAVAILABLE.into());
        }
        let media = plan
            .read_raster(
                self,
                path,
                target,
                visible.clone(),
                move |identity, name, data| {
                    if blake3::hash(data) != before {
                        return None;
                    }
                    checked_raster(mime(name)?, data)?;
                    identity.media(name, data)
                },
            )
            .await
            .ok_or(IMAGE_UNAVAILABLE)?;
        if !visible() {
            return Err(IMAGE_UNAVAILABLE.into());
        }
        plan.image_display(self, &*self.inner.lock().await)
            .ok_or(IMAGE_UNAVAILABLE)?;
        Ok(ImageReply {
            review_ticket,
            media,
        })
    }
}
