//! Cancellable, read-only Git review. Only validated display rows return
//! from the worker. Losing the modal drops the request's only strong token.
use super::{
    excerpt_host::reference_protection, Background, Host, NoticeKind, Overlay, SessionRecord,
};
use crate::{
    tui::{
        editor::ProtectedValues,
        file_search::workspace_context,
        state::diff::{git_path, review::Draft, GitChanges},
    },
    worktrees::WorkspaceDirectory,
};
use opencode_core::{secret_redaction::Redactor, PermissionAction, ToolContext};
use opencode_storage::{
    git_review::{
        git_base_commands_allowed, review_committed_changes_guarded, review_git_bases_guarded,
        review_git_changes_guarded, CommittedRevision, GitReviewBase, GitReviewOptions,
    },
    review::ReviewSource,
};
use opencode_tools::path_guard::{guard_workspace_path, DenyFilter, GuardedPath};
use std::{path::Path, sync::Arc};
use uuid::Uuid;

#[path = "git_diff_host/image.rs"]
mod image;
use crate::tui::media::Preview;

pub(super) struct Reply {
    ticket: Uuid,
    source: ReviewSource,
    session: SessionRecord,
    agent: Option<String>,
    pin: WorkspaceDirectory,
    payload: Option<Payload>,
}

enum Payload {
    Changes(GitChanges, Option<Box<(CommittedRevision, String)>>),
    Image(Option<Arc<crate::tui::thumbnail::Thumbnail>>),
    Bases(Vec<GitReviewBase>),
}

pub(super) struct Access {
    ctx: ToolContext,
    source: ReviewSource,
    base: ToolContext,
    filters: [DenyFilter; 2],
    protected: ProtectedValues,
    redactor: Redactor,
}

impl Access {
    fn new(host: &Host, source: ReviewSource, protected: ProtectedValues) -> Option<Self> {
        let ctx = workspace_context(&host.runner, "git-review".into());
        // A custom agent must not relax the project's own restrictions.
        let mut base = ctx.clone();
        base.permission_requester = host.runtime.permission_engine.clone();
        let filters = [
            DenyFilter::new(&ctx, PermissionAction::Glob).ok()?,
            DenyFilter::new(&base, PermissionAction::Glob).ok()?,
        ];
        let redactor = protected.output_redactor();
        let access = Self {
            ctx,
            source,
            base,
            filters,
            protected,
            redactor,
        };
        access.root().then_some(access)
    }

    // A user-facing rewind reviews existing hidden snapshots. In addition
    // to the same path and secret protections as Git review, honor edit
    // denials from both the active profile and the workspace.
    pub(super) fn rewind_allowed(&self, review: &opencode_storage::history::RewindReview) -> bool {
        self.rewind_paths(review.recorded_paths())
    }

    pub(super) fn rewind_paths<'a>(&self, paths: impl Iterator<Item = &'a str>) -> bool {
        let (Ok(agent), Ok(base)) = (
            DenyFilter::new(&self.ctx, PermissionAction::Edit),
            DenyFilter::new(&self.base, PermissionAction::Edit),
        ) else {
            return false;
        };
        if ![
            "git ls-tree",
            "git cat-file",
            "git cat-file blob",
            "git check-attr",
        ]
        .into_iter()
        .all(|cmd| self.permitted(PermissionAction::Shell, cmd))
        {
            return false;
        }
        let mut bytes = 0usize;
        for (index, path) in paths.enumerate() {
            bytes = bytes.saturating_add(path.len());
            if index >= 512
                || bytes > 64 * 1024
                || !git_path(path, &self.protected, &self.redactor)
                || !self.permitted(PermissionAction::Edit, path)
            {
                return false;
            }
            let logical = self.ctx.workspace_root.join(path);
            let candidate = GuardedPath {
                canonical: logical.clone(),
                logical,
            };
            if agent.blocked(&candidate) || base.blocked(&candidate) || !self.file(path) {
                return false;
            }
        }
        true
    }

    fn permitted(&self, action: PermissionAction, value: &str) -> bool {
        [&self.ctx, &self.base].iter().all(|context| {
            !context
                .permission_requester
                .is_explicitly_denied(action, value)
        })
    }

    fn path_allowed(&self, path: &str) -> bool {
        // DenyFilter covers absolute spellings, ancestors and aliases.
        // Check relative rules before even resolving a candidate on disk.
        Path::new(path).ancestors().all(|ancestor| {
            let Some(value) = ancestor.to_str() else {
                return false;
            };
            value.is_empty()
                || (self.permitted(PermissionAction::Read, value)
                    && self.permitted(PermissionAction::Glob, value))
        }) && {
            let logical = self.ctx.workspace_root.join(path);
            let candidate = GuardedPath {
                canonical: logical.clone(),
                logical,
            };
            self.filters
                .iter()
                .all(|filter| !filter.blocked(&candidate))
        }
    }

    fn root(&self) -> bool {
        !self.ctx.cancel.is_cancelled()
            && [
                ".",
                ".git",
                ".git/config",
                ".git/HEAD",
                ".git/index",
                ".git/objects",
                ".git/refs",
            ]
            .into_iter()
            .all(|name| self.path_allowed(name))
            && [
                "git",
                "git config",
                "git rev-parse",
                "git status",
                "git diff",
                "git status --porcelain=v1",
                "git diff --name-status",
                "git diff --numstat",
            ]
            .into_iter()
            .all(|cmd| self.permitted(PermissionAction::Shell, cmd))
            && (!matches!(self.source, ReviewSource::Branch | ReviewSource::Committed)
                || [
                    "git branch",
                    "git merge-base",
                    "git symbolic-ref",
                    "git for-each-ref",
                    "git remote",
                ]
                .into_iter()
                .all(|cmd| self.permitted(PermissionAction::Shell, cmd)))
    }

    fn allow_bases(&self, selected: Option<&GitReviewBase>) -> bool {
        self.reference(".")
            && git_base_commands_allowed(selected, |cmd| {
                self.permitted(PermissionAction::Shell, cmd)
            })
    }

    // Only an automatic comparison needs the separate revision receipt.
    // Explicit choices retain the original GitReviewBase and its owner.
    fn automatic_allowed(
        &self,
        automatic: Option<&(CommittedRevision, String)>,
        explicit: bool,
    ) -> bool {
        if let Some((revision, label)) = automatic {
            self.source == ReviewSource::Committed
                && !explicit
                && self.allow_bases(None)
                && revision.permitted(|name| self.reference(name))
                && git_path(label, &self.protected, &self.redactor)
        } else {
            self.source != ReviewSource::Committed || explicit
        }
    }
    // Refuse redirected metadata in a local checkout. For a linked worktree
    // the .git marker is a regular file, and Git owns indirection to its
    // administrative directory.
    fn metadata_current(&self) -> bool {
        let direct = |path: &str| {
            guard_workspace_path(&self.ctx, path).is_ok_and(|guarded| {
                guarded.logical == self.ctx.workspace_root.join(path)
                    && crate::runtime::strip_verbatim_prefix(guarded.canonical) == guarded.logical
            })
        };
        direct(".git")
            && (!self.ctx.workspace_root.join(".git").is_dir()
                || [
                    ".git/config",
                    ".git/HEAD",
                    ".git/objects",
                    ".git/refs",
                    ".git/packed-refs",
                    ".git/refs/heads",
                    ".git/refs/remotes",
                ]
                .into_iter()
                .all(direct))
    }

    fn reference(&self, name: &str) -> bool {
        if name == "." {
            return self.root()
                && self.metadata_current()
                && [".git/packed-refs", ".git/refs/heads", ".git/refs/remotes"]
                    .into_iter()
                    .all(|path| self.path_allowed(path));
        }
        let Some(short) = name
            .strip_prefix("refs/heads/")
            .or_else(|| name.strip_prefix("refs/remotes/"))
        else {
            return false;
        };
        self.path_allowed(&format!(".git/{name}"))
            && git_path(short, &self.protected, &self.redactor)
            && git_path(name, &self.protected, &self.redactor)
    }

    fn file(&self, path: &str) -> bool {
        if !git_path(path, &self.protected, &self.redactor) || !self.path_allowed(path) {
            return false;
        }
        let Ok(guarded) = guard_workspace_path(&self.ctx, path) else {
            return false;
        };
        if guarded.logical != self.ctx.workspace_root.join(path)
            || self.filters.iter().any(|filter| filter.blocked(&guarded))
            || crate::runtime::strip_verbatim_prefix(guarded.canonical) != guarded.logical
        {
            return false;
        }
        match guarded.logical.symlink_metadata() {
            Ok(metadata) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if metadata.nlink() != 1 {
                        return false;
                    }
                }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if metadata.file_attributes() & 0x400 != 0 {
                        return false;
                    }
                }
                metadata.is_file()
            }
            // Deleted files and the source side of a rename may be gone.
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        }
    }
}

impl Host {
    pub(super) fn rewind_access(&self) -> Option<Access> {
        if self.state.mode.is_read_only()
            || !self.runner.config().tools.iter().any(|tool| {
                !tool.is_read_only() && tool.permission_action() == Some(PermissionAction::Edit)
            })
        {
            return None;
        }
        let protected = reference_protection(&self.runtime, &self.secret_store).ok()?;
        Access::new(self, ReviewSource::Session, protected)
    }

    pub(super) fn git_owner(&self) -> Option<SessionRecord> {
        let row = self.prompt_owner(self.session_id)?;
        let config = self.runner.config();
        if self.active_job.is_some()
            || self.turn_runner.is_some()
            || !self.state.tab_idle()
            || self.runner.is_cancelled()
            || self.active_agent != self.state.active_agent
            || self.runner.mode() != self.state.mode
            || row.mode != self.state.mode
            || row.model_id != self.state.model_id
            || config.model.id != self.state.model_id
            || self.runtime.repository.get_session_agent(row.id).ok()? != self.active_agent
            || !config.tools.iter().any(|tool| {
                tool.name() == "read"
                    && tool.is_read_only()
                    && tool.permission_action() == Some(PermissionAction::Read)
            })
        {
            return None;
        }
        Some(row)
    }

    /// Recheck access without running another Git command. The user
    /// explicitly requested the displayed snapshot, even if a file changed.
    fn checked_review_draft(&self, ticket: Uuid) -> Option<Draft> {
        let menu = self.state.displayed_diff()?;
        let session = self.git_owner()?;
        let file = menu.confirmed_review(&self.state, ticket, &session, &self.active_agent)?;
        let protected = reference_protection(&self.runtime, &self.secret_store).ok()?;
        let access = Access::new(self, menu.source, protected)?;
        if menu.source == ReviewSource::Committed && !self.directory_policy_current()
            || !access.file(&file.path)
            || !access.automatic_allowed(menu.automatic.as_deref(), menu.base.is_some())
            || menu.base.as_ref().is_some_and(|base| {
                !access.allow_bases(Some(&base.value))
                    || !base.value.permitted(|name| access.reference(name))
            })
        {
            return None;
        }
        file.review_draft(menu.review_scope(), &access.protected)
    }

    pub(super) fn draft_git_review(&mut self, ticket: Uuid) {
        if !matches!(&self.state.overlay,Overlay::Diff(menu) if menu.review_confirmation()==Some(ticket))
        {
            return;
        }
        if let Some(draft) = self.checked_review_draft(ticket) {
            draft.install(&mut self.state);
        } else {
            self.state.close_overlay();
            self.state.push_notice(
                NoticeKind::Warning,
                "Cannot verify this review. Draft kept. Reopen the changes.",
            );
        }
    }

    fn git_unavailable(&mut self) {
        self.state.close_overlay();
        self.state.push_notice(
            NoticeKind::Warning,
            "Git review unavailable. Check the workspace, permissions and comparison base.",
        );
    }

    pub(super) fn open_git_diff(
        &mut self,
        ticket: Uuid,
        source: ReviewSource,
        protected: ProtectedValues,
    ) {
        let Some(session) = self.git_owner() else {
            return self.git_unavailable();
        };
        let Some(access) = Access::new(self, source, protected) else {
            return self.git_unavailable();
        };
        let Ok(pin) = WorkspaceDirectory::open(&self.runtime.workspace_root) else {
            return self.git_unavailable();
        };
        // A cancelled Git command may still be draining its bounded pipes.
        // Keep room for an immediate retry without allowing unbounded jobs.
        let Ok(permit) = self.git_reviews.clone().try_acquire_owned() else {
            self.state.close_overlay();
            self.state.push_notice(
                NoticeKind::Info,
                "Wait for the previous Git review to stop.",
            );
            return;
        };
        let Overlay::Diff(menu) = &mut self.state.overlay else {
            return;
        };
        let image = if menu.preview.is_some() {
            if source != ReviewSource::Uncommitted {
                return self.git_unavailable();
            }
            let Some((path, raster)) = menu.requested_image(&session, &self.active_agent) else {
                return self.git_unavailable();
            };
            Some((path.to_owned(), raster))
        } else {
            None
        };
        let listing = menu.bases.is_some();
        let selected = if listing { None } else { menu.base.clone() };
        if (listing || selected.is_some() || source == ReviewSource::Committed)
            && !access.allow_bases(selected.as_ref().map(|item| &item.value))
        {
            return self.git_unavailable();
        }
        if selected.as_ref().is_some_and(|base| {
            !matches!(source, ReviewSource::Branch | ReviewSource::Committed)
                || !base.current(&session, &self.active_agent, &pin)
        }) {
            return self.git_unavailable();
        }
        menu.pending = None;
        let cancel = Arc::downgrade(menu.loading.insert(Arc::new(ticket)));
        let sender = self.bg_tx.clone();
        let agent = self.active_agent.clone();
        let policy = self.directory_policy();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let active = || cancel.strong_count() != 0 && !access.ctx.cancel.is_cancelled();
            let allow_ref = |name: &str| {
                active() && (name != "." || pin.is_current()) && access.reference(name)
            };
            let allow_file = |path: &str| {
                active()
                    && if path == "." {
                        pin.is_current() && access.root()
                    } else {
                        access.file(path)
                    }
            };
            let workspace = &access.ctx.workspace_root;
            let payload = if let Some((path, raster)) = image {
                let live = || active() && pin.is_current();
                let thumbnail = (|| {
                    if !live() || !policy() || !access.current_image(&path, raster) {
                        return None;
                    }
                    // Re-check membership as well as identity. A commit
                    // can remove a change without touching its file.
                    let review =
                        review_git_changes_guarded(workspace, session.id, source, None, allow_file)
                            .ok()?;
                    if !image::complete(&review) || review.session_id != session.id || !live() {
                        return None;
                    }
                    let mut matches = review.files.iter().filter(|file| file.path == path);
                    if access.image_card(matches.next()?)? != raster || matches.next().is_some() {
                        return None;
                    }
                    access.load_image(&path, raster, live).map(Arc::new)
                })();
                Some(Payload::Image(thumbnail))
            } else if source == ReviewSource::Committed && !policy() {
                None
            } else if listing {
                review_git_bases_guarded(workspace, allow_ref)
                    .ok()
                    .map(Payload::Bases)
            } else {
                let review = match (source, selected) {
                    (ReviewSource::Committed, Some(base)) => base
                        .value
                        .review_committed_guarded(workspace, session.id, allow_ref, allow_file)
                        .map(|review| (review, None)),
                    (ReviewSource::Committed, None) => review_committed_changes_guarded(
                        workspace,
                        session.id,
                        None,
                        GitReviewOptions::default(),
                        allow_file,
                        allow_ref,
                        |cmd| active() && access.permitted(PermissionAction::Shell, cmd),
                    )
                    .map(|(review, revision)| (review, Some(revision))),
                    (_, Some(base)) => base
                        .value
                        .review_guarded(workspace, session.id, allow_ref, allow_file)
                        .map(|review| (review, None)),
                    (_, None) => {
                        review_git_changes_guarded(workspace, session.id, source, None, allow_file)
                            .map(|review| (review, None))
                    }
                };
                review
                    .ok()
                    .filter(|(review, _)| {
                        review.session_id == session.id && review.source == source && review.is_git
                    })
                    .and_then(|(mut review, revision)| {
                        let automatic = if let Some(revision) = revision {
                            let label = review.base.take()?;
                            if !git_path(&label, &access.protected, &access.redactor) {
                                return None;
                            }
                            Some(Box::new((revision, label)))
                        } else {
                            None
                        };
                        let images =
                            source == ReviewSource::Uncommitted && image::complete(&review);
                        let changes =
                            GitChanges::read(review, &access.protected, &access.redactor, |file| {
                                if images && active() && pin.is_current() {
                                    access.image_card(file)
                                } else {
                                    None
                                }
                            });
                        Some(Payload::Changes(changes, automatic))
                    })
            };
            if cancel.strong_count() != 0 {
                let _ = sender.send(Background::GitDiff(Box::new(Reply {
                    ticket,
                    source,
                    session,
                    agent,
                    pin,
                    payload,
                })));
            }
        });
    }

    pub(super) fn finish_git_diff(&mut self, reply: Reply) {
        if !matches!(&self.state.overlay, Overlay::Diff(menu)
            if menu.loading.as_deref() == Some(&reply.ticket) && menu.requested_source() == reply.source)
        {
            return;
        }
        if self.state.displayed_diff().is_none()
            || self.git_owner().as_ref() != Some(&reply.session)
            || self.active_agent != reply.agent
            || !reply.pin.is_current()
        {
            return self.git_unavailable();
        }
        let Some(access) = reference_protection(&self.runtime, &self.secret_store)
            .ok()
            .and_then(|protected| Access::new(self, reply.source, protected))
        else {
            return self.git_unavailable();
        };
        if (reply.source == ReviewSource::Committed
            || matches!(reply.payload, Some(Payload::Image(_))))
            && !self.directory_policy_current()
        {
            return self.git_unavailable();
        }
        let Some(payload) = reply.payload else {
            // A failed initial read can have no default base. Keep the
            // reviewer open for an explicit choice, but never redisplay a
            // previous snapshot after stale metadata, preview or owner loss.
            if let Overlay::Diff(menu) = &mut self.state.overlay {
                if menu.base.is_none()
                    && menu.bases.is_none()
                    && menu.preview.is_none()
                    && menu.files.is_empty()
                    && menu.source == reply.source
                {
                    menu.loading = None;
                    menu.invalidate_files();
                    menu.failed = true;
                    return;
                }
            }
            return self.git_unavailable();
        };
        if let Overlay::Diff(menu) = &mut self.state.overlay {
            match payload {
                Payload::Image(thumbnail) => {
                    let Some((path, raster)) = menu.requested_image(&reply.session, &reply.agent)
                    else {
                        return self.git_unavailable();
                    };
                    // The result can have waited in a queue. Do not paint stale
                    // bytes, or redisplay a newly denied or protected filename.
                    if !access.current_image(path, raster) {
                        return self.git_unavailable();
                    }
                    if let Some(window) = &mut menu.preview {
                        window.preview = thumbnail.map_or(Preview::Metadata, Preview::Ready);
                    }
                    menu.loading = None;
                }
                Payload::Bases(mut bases) if menu.bases.is_some() && access.allow_bases(None) => {
                    bases.retain(|value| {
                        value.permitted(|name| name == "." || access.reference(name))
                    });
                    menu.install_bases(reply.session, reply.agent, reply.pin, bases);
                }
                Payload::Changes(changes, automatic)
                    if menu.bases.is_none()
                        && access.automatic_allowed(automatic.as_deref(), menu.base.is_some())
                        && menu.base.as_ref().is_none_or(|base| {
                            base.current(&reply.session, &reply.agent, &reply.pin)
                                && access.allow_bases(Some(&base.value))
                                && base.value.permitted(|name| access.reference(name))
                        }) =>
                {
                    menu.automatic = automatic;
                    menu.bind_review(reply.session, reply.agent, reply.pin);
                    changes.install(
                        menu,
                        &access.protected,
                        &access.redactor,
                        |path| access.file(path),
                        |path, raster| access.current_image(path, raster),
                    );
                }
                _ => self.git_unavailable(),
            }
        }
    }
}
