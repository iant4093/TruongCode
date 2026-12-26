//! Changed images stay local to a single worktree review. Neither the
//! patch reader nor the renderer opens a path to create an image preview.
use super::{Access, Path, ReviewSource, WorkspaceDirectory};
use crate::{
    cli::attachments::read_opened,
    local_context::file,
    tui::{
        state::diff::image::Raster,
        thumbnail::{self, Thumbnail},
    },
};
use opencode_core::document::MAX_MESSAGE_IMAGE_BYTES;
use opencode_storage::review::SessionReview;
use opencode_storage::review::{ReviewFile, ReviewFileStatus};
use zeroize::Zeroizing;

pub(super) fn complete(review: &SessionReview) -> bool {
    if review.source != ReviewSource::Uncommitted
        || !review.is_git
        || review.base.is_some()
        || review.baseline.is_some()
        || review.ignore_whitespace
        || review.totals.truncated
        || review.totals.files != review.files.len()
    {
        return false;
    }
    let mut names = std::collections::HashSet::new();
    review.files.iter().all(|item| {
        !item.truncated
            && names.insert(&item.path)
            && item.old_path.as_ref().is_none_or(|old| names.insert(old))
    })
}

impl Access {
    fn image(&self, path: &str, status: ReviewFileStatus) -> Option<Raster> {
        if self.source != ReviewSource::Uncommitted
            || !matches!(status, ReviewFileStatus::Added | ReviewFileStatus::Modified)
            || path.split('/').any(|part| part.starts_with('.'))
            || path.split('/').count() > 32
            || path.chars().any(|c| {
                matches!(c, '#' | '%' | '\u{034f}' | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{200c}'..='\u{200d}'
                | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{ffa0}' | '\u{fff0}'..='\u{fff8}'
                | '\u{e0000}'..='\u{e0fff}')
            })
        {
            return None;
        }
        let mime = match Path::new(path)
            .extension()?
            .to_str()?
            .to_ascii_lowercase()
            .as_str()
        {
            "png" => "image/png",
            "webp" => "image/webp",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            _ => return None,
        };
        if !self.file(path) {
            return None;
        }
        let target = self.ctx.workspace_root.join(path);
        // Reparse points can alias the same path on Windows. Require
        // ordinary directories, including the path into the checkout.
        let mut parents = blake3::Hasher::new();
        for parent in Path::new(path).ancestors().skip(1) {
            let (volume, dir) = WorkspaceDirectory::open(&self.ctx.workspace_root.join(parent))
                .ok()?
                .identity();
            parents
                .update(&volume.to_le_bytes())
                .update(&dir.to_le_bytes());
        }
        let stamp = file::stamp(&target, false).ok()?;
        (stamp.length > 0 && stamp.length <= MAX_MESSAGE_IMAGE_BYTES as u64).then_some(Raster {
            stamp,
            parents: parents.finalize(),
            mime,
            status,
        })
    }

    pub(super) fn image_card(&self, item: &ReviewFile) -> Option<Raster> {
        if !item.binary
            || item.old_path.is_some()
            || item.truncated
            || !item.diff.is_empty()
            || item.additions != 0
            || item.deletions != 0
        {
            return None;
        }
        self.image(&item.path, item.status)
    }

    pub(super) fn current_image(&self, path: &str, raster: Raster) -> bool {
        self.image(path, raster.status) == Some(raster)
    }

    pub(super) fn load_image(
        &self,
        path: &str,
        raster: Raster,
        live: impl Fn() -> bool,
    ) -> Option<Thumbnail> {
        if !live() || !self.current_image(path, raster) {
            return None;
        }
        let name = self.ctx.workspace_root.join(path);
        let handle = file::open(&name, false).ok()?;
        let current = || {
            live()
                && self.current_image(path, raster)
                && file::verify(&name, &handle, raster.stamp).is_ok()
        };
        if !current() {
            return None;
        }
        let bytes = Zeroizing::new(read_opened(&handle, raster.stamp.length as usize).ok()?);
        if bytes.len() as u64 != raster.stamp.length || !current() {
            return None;
        }
        let preview = thumbnail::raster(raster.mime, &bytes, None)?;
        current().then_some(preview)
    }
}
