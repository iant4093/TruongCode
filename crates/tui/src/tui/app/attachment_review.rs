//! One local attachment, initiated and confirmed by separate physical keys.
//! Keep the batch on the UI thread, even if a blocking read fails or panics.
use super::{search_host::run_metadata, Host, Overlay};
use crate::{
    cli::attachments::ReviewedFile,
    local_context::{file, is_link, validate_user_path},
    tui::{
        attachments::{Review, Selection},
        file_search::workspace_context,
        state::NoticeKind,
    },
};
use opencode_core::PermissionAction;
use opencode_tools::path_guard::{guard_workspace_path, DenyFilter};
use std::path::{Path, PathBuf};
use uuid::Uuid;

impl Host {
    fn attachment_owner(&self, pick: &Selection) -> bool {
        pick.current(&self.state)
            && self.live_tabs.is_empty()
            && self.active_clipboard.is_none()
            && !self.runner.is_cancelled()
            && self.directory_owner()
            && self.runner.config().tools.iter().any(|tool| {
                tool.name() == "read"
                    && tool.is_read_only()
                    && tool.permission_action() == Some(PermissionAction::Read)
            })
            && self
                .check_excerpt_text(&[
                    &pick.path,
                    &zeroize::Zeroizing::new(self.state.composer.text()),
                ])
                .is_ok()
    }

    /// Recheck the workspace picker, current ignores and both sets of
    /// denials on each pass. No access to a file body comes from this check.
    fn attachment_check(
        &self,
        pick: &Selection,
    ) -> impl FnOnce() -> Option<(PathBuf, file::Stamp)> + Send + 'static {
        let ctx = workspace_context(&self.runner, "attachment-review".into());
        let policy = self.runtime.permission_engine.clone();
        let path = pick.path.clone();
        let allowed = self.context_picker_check(path.to_string());
        let limit = pick.limit;
        move || {
            let root = &ctx.workspace_root;
            let absolute = root.join(path.as_str());
            validate_user_path(&absolute).ok()?;
            let base = DenyFilter::for_workspace(policy, PermissionAction::Glob, root).ok()?;
            let agent = DenyFilter::new(&ctx, PermissionAction::Glob).ok()?;
            if ctx.cancel.is_cancelled()
                || base.selection_blocked(&absolute, &absolute)
                || agent.selection_blocked(&absolute, &absolute)
            {
                return None;
            }
            let mut at = root.clone();
            for part in path.split('/') {
                at.push(part);
                let meta = at.symlink_metadata().ok()?;
                if is_link(&meta)
                    || !crate::reference::visible(&at)
                    || if at == absolute {
                        !meta.is_file()
                    } else {
                        !meta.is_dir()
                    }
                {
                    return None;
                }
            }
            let target = guard_workspace_path(&ctx, &path).ok()?;
            if target.logical != absolute
                || base.blocked(&target)
                || agent.blocked(&target)
                || crate::runtime::strip_verbatim_prefix(target.canonical) != absolute
                || !allowed()
                || ctx.cancel.is_cancelled()
            {
                return None;
            }
            let stamp = file::stamp(&absolute, false).ok()?;
            (stamp.length > 0 && stamp.length <= limit as u64).then_some((absolute, stamp))
        }
    }

    async fn selected_attachment_review(&self, session: Uuid) -> Option<Review> {
        let pick = Selection::capture(&self.state, session)?;
        if !self.attachment_owner(&pick) {
            return None;
        }
        let (_, stamp) = run_metadata(self.attachment_check(&pick)).await?;
        self.attachment_owner(&pick)
            .then(|| Review::new(pick, stamp))
    }

    pub(super) async fn review_attachment(&mut self, session: Uuid) {
        self.state.suppress_repeat = true;
        if let Some(menu) = self.selected_attachment_review(session).await {
            self.state.overlay = Overlay::AttachmentReview(Box::new(menu));
        } else {
            self.state.picker_barrier = true;
            self.state.push_notice(
                NoticeKind::Warning,
                "Use one visible project image or PDF path in an idle chat. Your draft was kept.",
            );
        }
    }

    async fn read_reviewed_attachment(&self, menu: &Review) -> Option<ReviewedFile> {
        let pick = &menu.selection;
        if !menu.current(&self.state) || !self.attachment_owner(pick) {
            return None;
        }
        let load = self
            .state
            .pending_files
            .prepare_review(Path::new(pick.path.as_str()))?;
        let (path, stamp) = run_metadata(self.attachment_check(pick)).await?;
        if stamp != menu.file || !self.attachment_owner(pick) {
            return None;
        }
        let result = tokio::task::spawn_blocking(move || {
            let handle = file::open(&path, false).ok()?;
            file::verify(&path, &handle, stamp).ok()?;
            let result = load(&handle)?;
            file::verify(&path, &handle, stamp).ok()?;
            Some(result)
        })
        .await
        .ok()??;
        let (_, current) = run_metadata(self.attachment_check(pick)).await?;
        (current == stamp && self.attachment_owner(pick)).then_some(result)
    }

    pub(super) async fn confirm_attachment_review(&mut self) {
        let Overlay::AttachmentReview(menu) = &self.state.overlay else {
            return;
        };
        if menu.screen.is_none() {
            return;
        }
        let previous = self.state.pending_files.batch_id();
        let paste = menu.selection.paste.clone();
        let received = self.read_reviewed_attachment(menu).await;
        self.state.close_attachment_review();
        if received.is_some_and(|file| {
            let stage = || self.state.pending_files.accept_review(file);
            match &paste {
                Some(span) => self.state.composer.stage_path_paste(span, stage),
                None => stage(),
            }
        }) {
            self.state
                .staged_append(self.session_id, previous, paste.is_none());
            self.state.note_staged_files();
        } else {
            self.state.push_notice(
                NoticeKind::Warning,
                "File unavailable or changed. Review the path again. Your draft was kept.",
            );
        }
    }
}
