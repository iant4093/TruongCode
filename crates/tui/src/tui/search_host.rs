//! Debounced local name completion on top of the guarded startup sample.
//! A request owns a single popup generation. Responses never choose a file,
//! change the composer or open an attachment by themselves.
use std::{
    cmp::Reverse,
    collections::VecDeque,
    hash::{BuildHasher, RandomState},
    sync::{Arc, Mutex},
    time::Duration,
};

use opencode_core::{agent::AgentRunner, PermissionRequester};
use tokio::task::AbortHandle;
use uuid::Uuid;

use super::{
    excerpt_host::reference_protection, Background, EnvSecretStore, Host, NoticeKind, Overlay,
    Runtime,
};
use crate::tui::{
    completions::{
        included_now, initial_files, search_files_with_range, FileMatch, MAX_COMPLETION_ITEMS,
        MAX_WORKSPACE_FILES, METADATA_CHECK_BUDGET,
    },
    editor,
    file_search::{mention_query, rank_picker, Access, Pick, Status, Target},
};

const DEBOUNCE: Duration = Duration::from_millis(110);

/// Waiting for a blocking thread is distinct from performing a local
/// metadata check. Give the scheduler a bounded grace period under load,
/// then enforce the same execution limit from the worker's actual start.
const METADATA_QUEUE_BUDGET: Duration = Duration::from_millis(500);

// The result type is either a predicate or an optional metadata receipt.
// In both cases the default is refusal, including late worker completion.
pub(super) async fn run_metadata<T: Default + Send + 'static>(
    check: impl FnOnce() -> T + Send + 'static,
) -> T {
    use tokio::time::{timeout_at, Instant};

    let admitted_by = Instant::now() + METADATA_QUEUE_BUDGET;
    let (admit, started) = tokio::sync::oneshot::channel();
    let mut worker = tokio::task::spawn_blocking(move || {
        let now = Instant::now();
        // Abort and admission can race. Never begin work after expiry
        // or after the host has abandoned this request.
        if now < admitted_by && admit.send(now).is_ok() {
            check()
        } else {
            T::default()
        }
    });
    let Ok(Ok(start)) = timeout_at(admitted_by, started).await else {
        worker.abort();
        tracing::debug!("Metadata worker was unavailable before its admission deadline");
        return T::default();
    };
    let deadline = start + METADATA_CHECK_BUDGET;
    match timeout_at(deadline, &mut worker).await {
        // A ready result wins timeout_at when both are ready. A late
        // result still cannot authorize a path or a clipboard action.
        Ok(Ok(accepted)) if Instant::now() < deadline => accepted,
        _ => {
            worker.abort();
            tracing::debug!("Metadata worker failed or exceeded its execution deadline");
            T::default()
        }
    }
}

/// Per-index preference only. Remember short-lived opaque keys instead of
/// paths. A collision can only reorder two permitted candidates.
#[derive(Default)]
struct RecentFiles {
    keys: RandomState,
    picks: VecDeque<u64>,
}

impl RecentFiles {
    const LIMIT: usize = 16;

    fn insert(&mut self, path: &str) {
        if self.picks.len() == Self::LIMIT {
            self.picks.pop_back();
        }
        self.picks.push_front(self.keys.hash_one(path));
    }

    fn bonus(&self, path: &str) -> i64 {
        let key = self.keys.hash_one(path);
        self.picks
            .iter()
            .enumerate()
            .filter(|(_, saved)| **saved == key)
            .map(|(age, _)| match age {
                0 => 6,
                1..=3 => 4,
                4..=7 => 2,
                _ => 1,
            })
            .sum::<i64>()
            // Smaller than one additional path-boundary match.
            .min(12)
    }

    fn prefer(&self, rows: &mut [FileMatch], query: &str, fresh: &[String]) {
        if self.picks.is_empty() || query.is_empty() || fresh.is_empty() {
            return;
        }
        let (base, _) = mention_query(query);
        // Reorder only real results. Never append a remembered name or
        // boost an old seed omitted by this search. Stable ties retain
        // the existing path length and lexical order.
        rows.sort_by_cached_key(|row| {
            let exact =
                row.path == query || row.path == base || row.path.strip_suffix('/') == Some(base);
            let extra = if fresh.contains(&row.path) {
                self.bonus(&row.path)
            } else {
                0
            };
            Reverse((exact, row.score.saturating_add(extra)))
        });
    }
}

pub(super) struct Index {
    recent: RecentFiles,
    policy: Arc<dyn PermissionRequester>,
    active: Option<Search>,
    pub(super) directories: super::directory::Directories,
}

/// The worker takes the query exactly once, after walking and before
/// ranking. From then on a new edit must start a new lookup. No lock is
/// held during a walk, ranking, policy check, event send or await.
#[derive(Clone)]
struct PendingRange(Arc<Mutex<Option<String>>>);

impl PendingRange {
    fn new(query: &str) -> Self {
        Self(Arc::new(Mutex::new(Some(query.to_owned()))))
    }

    fn revise(&self, query: &str) -> bool {
        let Ok(mut pending) = self.0.lock() else {
            return false;
        };
        let Some(current) = pending.as_mut() else {
            return false;
        };
        query.clone_into(current);
        true
    }

    fn take(&self) -> Option<String> {
        self.0.lock().ok()?.take()
    }
}

struct Search {
    id: Uuid,
    target: Target,
    latest: PendingRange,
    access: Access,
    task: AbortHandle,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.access.ctx.cancel.cancel();
        self.task.abort();
    }
}

impl Index {
    pub(super) fn new(
        runner: &AgentRunner,
        runtime: &Runtime,
        store: &EnvSecretStore,
    ) -> (Self, Vec<String>) {
        let mut files = Access::new(runner)
            .as_ref()
            .map(initial_files)
            .unwrap_or_default();
        match reference_protection(runtime, store) {
            Ok(values) => files.retain(|path| editor::validate(path, &values).is_ok()),
            Err(_) => files.clear(),
        }
        (
            Self {
                recent: Default::default(),
                policy: runner.config().permission_requester.clone(),
                active: None,
                directories: Default::default(),
            },
            files,
        )
    }

    pub(super) fn clear_preferences(&mut self) {
        self.recent = RecentFiles::default();
    }

    pub(super) fn cancel(&mut self) {
        self.active = None;
        self.directories.listing = None;
    }

    #[cfg(test)]
    pub(super) fn active(&self) -> Option<(Uuid, Access)> {
        self.active
            .as_ref()
            .map(|request| (request.id, request.access.clone()))
    }
}

impl Host {
    fn remember_file(&mut self, path: &str) {
        let files = &mut self.state.workspace_files;
        if files.iter().any(|file| file == path) {
            return;
        }
        if files.len() >= MAX_WORKSPACE_FILES {
            files.pop();
        }
        files.push(path.to_owned());
    }

    pub(super) fn sync_file_policy(&mut self) {
        if Arc::ptr_eq(
            &self.file_index.policy,
            &self.runner.config().permission_requester,
        ) {
            return;
        }
        self.file_index.cancel();
        // Rebuilding a cancelled custom runner can create an equivalent
        // fresh requester while a deep file is in review. Revalidate the
        // selected name independently from the startup sample.
        let reviewed = match &self.state.overlay {
            Overlay::Excerpt(review) if review.ticket.current(&self.state) => {
                Some(review.ticket.path.clone())
            }
            _ => None,
        };
        let (index, files) = Index::new(&self.runner, &self.runtime, &self.secret_store);
        self.file_index = index;
        self.state.workspace_files = files;
        self.state.file_menu.reset();
        if let Some(path) = reviewed.filter(|path| {
            Access::new(&self.runner).is_some_and(|access| access.file(path))
                && self.check_excerpt_text(&[path]).is_ok()
        }) {
            self.remember_file(&path);
        }
        if matches!(self.state.overlay, Overlay::Files { .. }) {
            self.state.refresh_completion_overlay();
        }
    }

    /// Mouse navigation has no read authority. The existing file picker
    /// still checks the live session, policy and filesystem on acceptance.
    pub(super) fn file_pointer_current(&self) -> bool {
        self.file_index.active.is_none()
            && Arc::ptr_eq(
                &self.file_index.policy,
                &self.runner.config().permission_requester,
            )
            && self.runner.mode() == self.state.mode
    }

    fn file_owner(&self, target: &Target) -> bool {
        if self.state.file_target().as_ref() != Some(target)
            || !Arc::ptr_eq(
                &self.file_index.policy,
                &self.runner.config().permission_requester,
            )
            || self.runner.mode() != self.state.mode
            || self.state.active_agent != self.active_agent
        {
            return false;
        }
        if target.directory {
            return self.directory_owner();
        }
        let Some(row) = self.prompt_owner(target.session) else {
            return false;
        };
        row.mode == self.state.mode
            && row.model_id == self.state.model_id
            && self
                .runtime
                .repository
                .get_session_agent(target.session)
                .is_ok_and(|agent| agent == self.active_agent)
    }

    // A visible role belongs to the exact, unarchived primary tab.
    // This also excludes per-command model and permission overrides.
    fn worker_picker_owner(&self, target: &Target) -> bool {
        target.worker_owner(&self.runner)
            && self.turn_runner.as_ref().is_none_or(|runner| {
                !runner.is_cancelled() && self.same_tab_route(runner) && target.worker_owner(runner)
            })
            && self
                .runtime
                .repository
                .try_primary_chat_pair(target.session, self.active_agent.as_deref(), target.session)
                .is_ok_and(|pair| {
                    pair.is_some_and(|(row, _)| {
                        row.workspace_path == self.runtime.workspace_key
                            && row.mode == self.state.mode
                            && row.model_id == self.state.model_id
                            && self
                                .state
                                .tabs
                                .find(row.id)
                                .is_some_and(|tab| tab.owns(&row))
                    })
                })
    }

    pub(super) fn directory_owner(&self) -> bool {
        let session = self.session_id;
        let Some(row) = self.prompt_owner(session) else {
            return false;
        };
        self.state.tab_idle()
            && self.active_job.is_none()
            && self.state.workspace_root == self.runtime.workspace_root
            && self.state.active_agent == self.active_agent
            && self.runner.mode() == self.state.mode
            && self.runner.config().model.id == self.state.displayed_model()
            && self.directory_session(row)
    }

    pub(super) fn directory_session(&self, row: super::SessionRecord) -> bool {
        let session = self.session_id;
        row.mode == self.state.mode
            && row.model_id == self.state.model_id
            && row.workspace_path == self.runtime.workspace_key
            && row.parent_id.is_none()
            && self
                .state
                .tabs
                .find(session)
                .is_some_and(|tab| tab.owns(&row))
            && self
                .runtime
                .repository
                .get_session_agent(session)
                .is_ok_and(|agent| agent == self.active_agent)
            && self
                .runtime
                .repository
                .unarchived_session_owners(&[session], false)
                .is_ok_and(|rows| rows == [(session, row.workspace_path, row.created_at)])
    }

    pub(super) fn directory_policy(&self) -> impl FnOnce() -> bool + Send + 'static {
        let paths = self.runtime.loaded.paths.clone();
        let rules = self.runtime.loaded.config.permission_rules().to_vec();
        move || {
            opencode_integrations::config::load_config(&paths)
                .is_ok_and(|config| config.permission_rules() == rules)
        }
    }

    async fn status_caption(&self) -> Option<String> {
        self.guarded_directory().await.map(|(_, label)| label)
    }

    pub(super) async fn guarded_directory(&self) -> Option<(super::directory::Listing, String)> {
        let access = Access::new(&self.runner)?;
        let listing = self.directory_listing("", &access)?;
        let relative = listing.relative.clone();
        let policy = self.directory_policy();
        if !self
            .checked_metadata(move |scope| {
                policy() && super::directory::visible_folder(scope, &relative)
            })
            .await
            || !self.still_here(&listing)
        {
            return None;
        }
        let protected = reference_protection(&self.runtime, &self.secret_store).ok()?;
        let label = listing.caption(&access, &protected)?;
        Some((listing, label))
    }

    pub(super) fn directory_policy_current(&self) -> bool {
        self.directory_policy()()
    }

    /// A command from the palette, a queued draft, or an internal status
    /// refresh does not opt into a working directory lookup.
    pub(super) async fn status_from_key(&mut self) {
        self.show_status();
        if self.directory_owner() {
            let caption = self.status_caption().await;
            if self.directory_owner() {
                self.state.show_status_folder(self.session_id, caption);
            }
        }
    }

    pub(super) fn suspend_directory_view(&mut self) {
        self.state.file_menu.location = None;
        if self.state.file_menu.directory
            && matches!(self.state.file_menu.status, Status::Searching)
        {
            // A late result must not republish the path while blurred.
            self.file_index.cancel();
        }
    }

    /// A focus transition can coincide with a directory change in
    /// another terminal. Never attach the old choices to a new location.
    pub(super) async fn resume_directory_view(&mut self) {
        if !self.state.file_menu.directory {
            return;
        }
        if matches!(self.state.file_menu.status, Status::Searching)
            && self.file_index.active.is_none()
        {
            self.state.file_menu.status = Status::Idle;
            self.sync_file_search();
            return;
        }
        if !matches!(self.state.file_menu.status, Status::Ready | Status::Partial) {
            return;
        }
        let Some(target) = self
            .state
            .file_target()
            .filter(|target| self.file_owner(target) && self.current_listing())
        else {
            return self.clear_file_results(Status::Unavailable);
        };
        if !self.recent_choices_current().await {
            return self.clear_file_results(Status::Unavailable);
        }
        let Some(label) = self
            .status_caption()
            .await
            .filter(|_| self.file_owner(&target) && self.current_listing())
        else {
            return self.clear_file_results(Status::Unavailable);
        };
        self.state.file_menu.location = Some((target, zeroize::Zeroizing::new(label)));
    }

    async fn fresh_choice(&self, index: usize, label: &str) -> bool {
        let Some((from, to)) = self.chosen_destination(index, label) else {
            return false;
        };
        let (from, to) = (from.to_owned(), to.to_owned());
        let policy = self.directory_policy();
        if !self
            .checked_metadata(move |scope| {
                policy()
                    && super::directory::visible_folder(scope, &from)
                    && super::directory::visible_folder(scope, &to)
            })
            .await
        {
            return false;
        }
        let Some(access) = Access::new(&self.runner) else {
            return false;
        };
        let Ok(protected) = reference_protection(&self.runtime, &self.secret_store) else {
            return false;
        };
        self.file_index
            .directories
            .listing
            .as_ref()
            .is_some_and(|listing| {
                listing.caption(&access, &protected).is_some() && self.still_here(listing)
            })
    }

    fn clear_file_results(&mut self, status: Status) {
        self.file_index.cancel();
        let directory = self.state.file_menu.directory;
        self.state.file_menu.reset();
        self.state.file_menu.directory = directory;
        self.state.file_menu.status = status;
        if let Overlay::Files {
            matches, selected, ..
        } = &mut self.state.overlay
        {
            matches.clear();
            *selected = 0;
        }
    }

    pub(super) fn sync_file_search(&mut self) {
        self.prepare_file_search(false);
    }

    pub(super) fn prepare_file_search(&mut self, before_draw: bool) {
        self.sync_file_policy();
        let Some(target) = self.state.file_target() else {
            self.file_index.cancel();
            if matches!(self.state.overlay, Overlay::Files { .. }) {
                self.clear_file_results(Status::Idle);
            } else {
                self.state.file_menu.reset();
            }
            return;
        };
        if let Some(active) = &self.file_index.active {
            if active.target == target {
                return;
            }
            if target.continues_walk(&active.target, &self.state.file_menu)
                && !active.access.cancelled()
                && self.file_owner(&target)
                && active.latest.revise(&target.query)
            {
                if let Some(search) = self.file_index.active.as_mut() {
                    search.target = target;
                    self.state.file_menu.status = Status::Searching;
                    return;
                }
            }
            self.file_index.cancel();
            self.state.file_menu.status = Status::Idle;
        }
        if self.state.file_menu.status != Status::Idle {
            return;
        }
        if target.query.is_empty() && !target.directory {
            // A bare @ that never makes it to a frame should do no work.
            // Startup names may now be ignored even if metadata is unchanged.
            self.state.file_menu.needs_frame = true;
            if !before_draw {
                return;
            }
        }
        if !self.file_owner(&target) {
            self.clear_file_results(Status::Unavailable);
            return;
        }
        let Some(access) = Access::new(&self.runner) else {
            self.clear_file_results(Status::Unavailable);
            return;
        };
        if target.directory {
            let Some(mut listing) = self.directory_listing(&target.query, &access) else {
                self.clear_file_results(Status::Unavailable);
                return;
            };
            listing.restore(&self.runtime);
            self.file_index.directories.listing = Some(listing);
        }
        // Prune cached names again to catch deletions and link swaps since
        // startup. The asynchronous lookup may then add more candidates.
        if let Overlay::Files {
            matches, selected, ..
        } = &mut self.state.overlay
        {
            let old_len = matches.len();
            if !matches.is_empty() {
                // A credential can be saved after startup, including one
                // appearing in a cached folder. Check before the first draw.
                let Ok(values) = reference_protection(&self.runtime, &self.secret_store) else {
                    self.clear_file_results(Status::Unavailable);
                    return;
                };
                matches.retain(|row| {
                    (!target.folders_only || row.path.ends_with('/'))
                        && access.entry(&row.path)
                        && editor::validate(&row.path, &values).is_ok()
                });
            }
            self.state.file_menu.needs_frame |= matches.len() != old_len;
            *selected = (*selected).min(matches.len().saturating_sub(1));
        }
        let seeds = match &self.state.overlay {
            Overlay::Files { matches, .. } if !target.directory => matches
                .iter()
                .map(|row| row.path.clone())
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let id = Uuid::new_v4();
        let sender = self.bg_tx.clone();
        let worker = access.clone();
        let query = target.query.clone();
        let latest = PendingRange::new(&query);
        let final_query = latest.clone();
        let folder = target.folder.clone();
        let directory_operand = target.folders_only.then_some(target.start);
        let listing = self.file_index.directories.listing.clone();
        let policy = listing.as_ref().map(|_| self.directory_policy());
        let task = tokio::spawn(async move {
            tokio::time::sleep(DEBOUNCE).await;
            if worker.cancelled() {
                return;
            }
            let scoped = worker.clone();
            let result = tokio::task::spawn_blocking(move || {
                if let Some(listing) = listing {
                    if !policy?() || !super::directory::visible_folder(&scoped, &listing.relative) {
                        return None;
                    }
                    Some(listing.search(&scoped))
                } else if query.is_empty() && directory_operand.is_none() {
                    let mut files = initial_files(&scoped);
                    files.truncate(MAX_COMPLETION_ITEMS);
                    Some((files, false))
                } else {
                    Some(search_files_with_range(
                        &scoped,
                        &query,
                        folder.as_deref(),
                        &seeds,
                        directory_operand,
                        || final_query.take(),
                    ))
                }
            })
            .await
            .ok()
            .flatten();
            if !worker.cancelled() {
                let _ = sender.send(Background::Files { id, result });
            }
        });
        self.state.file_menu.status = Status::Searching;
        self.file_index.active = Some(Search {
            id,
            target,
            latest,
            access,
            task: task.abort_handle(),
        });
    }

    pub(super) fn file_results(&mut self, id: Uuid, result: Option<(Vec<String>, bool)>) {
        if self
            .file_index
            .active
            .as_ref()
            .is_none_or(|active| active.id != id)
        {
            return;
        }
        let Some(active) = self.file_index.active.take() else {
            return;
        };
        if self.state.file_target().as_ref() != Some(&active.target) {
            self.state.file_menu.status = Status::Idle;
            return;
        }
        if active.access.cancelled() || !self.file_owner(&active.target) {
            self.clear_file_results(Status::Unavailable);
            return;
        }
        let Ok(values) = reference_protection(&self.runtime, &self.secret_store) else {
            self.clear_file_results(Status::Unavailable);
            return;
        };
        if active.target.directory && (!self.current_listing() || !self.directory_policy_current())
        {
            self.clear_file_results(Status::Unavailable);
            return;
        }
        let visible =
            |path: &str| active.access.entry(path) && editor::validate(path, &values).is_ok();
        let Overlay::Files {
            query,
            matches,
            selected,
            ..
        } = &mut self.state.overlay
        else {
            return;
        };
        if active.target.directory {
            let Some(listing) = self.file_index.directories.listing.as_mut() else {
                return;
            };
            let Some((paths, partial)) = result else {
                self.clear_file_results(Status::Unavailable);
                return;
            };
            let Some(label) = listing.caption(&active.access, &values) else {
                self.clear_file_results(Status::Unavailable);
                return;
            };
            self.state.file_menu.location =
                Some((active.target.clone(), zeroize::Zeroizing::new(label)));
            listing.refresh(&self.runtime);
            *matches = paths
                .iter()
                .take(crate::tui::completions::MAX_COMPLETION_ITEMS)
                .filter_map(|path| {
                    listing.publish(path, &active.access, |value| {
                        !values.contains_diff_value(value)
                            && editor::validate(value, &values).is_ok()
                    })
                })
                .collect();
            *selected = 0;
            self.state.file_menu.recent_rows(listing.recent_rows());
            self.state.file_menu.status = if partial {
                Status::Partial
            } else {
                Status::Ready
            };
            self.state.file_menu.needs_frame = true;
            return;
        }
        let retained = self.state.file_menu.row_owner.take().is_some();
        let selected_path = if self.state.file_menu.navigated {
            matches.get(*selected).map(|row| row.path.clone())
        } else {
            None
        };

        let Some((mut paths, partial)) = result else {
            // Retain the local position for retry, but never show or act
            // on a cached name in place of an unavailable result.
            self.state.file_menu.status = Status::Unavailable;
            self.state.file_menu.needs_frame = true;
            return;
        };
        paths.truncate(MAX_COMPLETION_ITEMS * 2);
        paths.retain(|name| {
            (!active.target.folders_only
                || name.ends_with('/')
                    && crate::tui::excerpt::fits_operand(active.target.start, name))
                && visible(name)
        });
        self.state.file_menu.status = if partial {
            Status::Partial
        } else {
            Status::Ready
        };
        let mut ranked = rank_picker(
            &paths,
            query,
            active.target.folder.as_deref(),
            active.target.folders_only,
        );
        self.file_index.recent.prefer(&mut ranked, query, &paths);
        *selected = 0;
        // Retain an explicitly highlighted seed, even when a dozen deep
        // matches outrank it. A delayed result must not retarget Enter.
        if let Some(path) = selected_path.filter(|p| {
            paths.contains(p) && !(retained && mention_query(query).1 && paths.contains(query))
        }) {
            if let Some(index) = ranked.iter().position(|row| row.path == path) {
                *selected = index;
            } else if let Some(row) = matches.iter().find(|row| row.path == path) {
                if !ranked.is_empty() {
                    ranked.pop();
                }
                *selected = ranked.len();
                ranked.push(row.clone());
            }
        }
        self.state.file_menu.row_owner = Some(Box::new(active.target.clone()));
        self.state.file_menu.needs_frame = true;
        *matches = ranked;
        if self.state.accepts_worker(&active.target) && self.worker_picker_owner(&active.target) {
            self.state
                .publish_workers(&self.runner, &active.target, |name| {
                    editor::validate(name, &values).is_ok()
                        && editor::validate(&format!("@{name}"), &values).is_ok()
                });
        }
    }

    pub(super) fn receive_editor_selection(
        &mut self,
        incoming: Option<crate::tui::editor_context::Incoming>,
    ) -> bool {
        let next = incoming
            .filter(|_| {
                self.state.view.file_context
                    && self.state.worker_parent.is_none()
                    && self.state.workspace_root == self.runtime.workspace_root
            })
            .and_then(|update| update.resolve(&self.runtime.workspace_root))
            .filter(|selection| {
                self.check_excerpt_text(&[&selection.path]).is_ok()
                    && Access::new(&self.runner).is_some_and(|access| access.file(&selection.path))
            });
        let changed = next.is_some() || self.state.editor_context.is_some();
        self.state.editor_context = next;
        changed
    }

    pub(super) fn review_editor_selection(&mut self, id: Uuid) {
        let Some(ctx) = self
            .state
            .current_editor()
            .filter(|ctx| ctx.id == id)
            .cloned()
        else {
            return;
        };
        if self.check_workspace_owner(self.session_id).is_err()
            || !Access::new(&self.runner).is_some_and(|access| access.file(&ctx.path))
            || self.check_excerpt_text(&[&ctx.path]).is_err()
        {
            self.state.push_notice(
                NoticeKind::Warning,
                "Editor selection unavailable. Select the file again.",
            );
            return;
        }
        self.remember_file(&ctx.path);
        self.state
            .review_editor_lines(self.session_id, &ctx.path, ctx.lines());
    }

    async fn current_file_candidate(&self, path: &str) -> bool {
        let path = path.to_owned();
        self.checked_metadata(move |scope| included_now(scope, &path))
            .await
    }

    pub(super) async fn checked_metadata(
        &self,
        guard: impl FnOnce(&Access) -> bool + Send + 'static,
    ) -> bool {
        let Some(access) = Access::new(&self.runner) else {
            return false;
        };
        // spawn_blocking cannot interrupt work already in progress.
        // Signal the walker even if the host drops this future.
        let _cancel = access.ctx.cancel.clone().drop_guard();
        run_metadata(move || !access.cancelled() && guard(&access)).await
    }

    async fn forget_selected_directory(
        &mut self,
        target: &Target,
        index: usize,
        label: &str,
        deadline: std::time::Instant,
    ) {
        if !target.directory
            || !target.query.is_empty()
            || !self.state.file_menu.is_recent(index)
            || !self.file_owner(target)
            || !self.current_listing()
            || std::time::Instant::now() >= deadline
        {
            self.clear_file_results(Status::Unavailable);
            return;
        }
        if !self.fresh_choice(index, label).await
            || !self.file_owner(target)
            || std::time::Instant::now() >= deadline
            || self.forget_directory(index, label, deadline).is_none()
        {
            self.clear_file_results(Status::Unavailable);
            self.state.push_notice(
                NoticeKind::Warning,
                "Directory or permissions changed. Refresh the suggestions.",
            );
            return;
        }
        self.clear_file_results(Status::Idle);
        // Keep feedback above the refreshed rows. A transcript notice
        // could be hidden underneath a still-open directory popup.
        self.state.file_menu.forgot_recent = true;
        self.sync_file_search();
    }

    /// Run this only on a metadata or excerpt worker. Recheck the picker
    /// scope, including changed ignores and saved policy, across approval.
    pub(super) fn context_picker_check(
        &self,
        path: String,
    ) -> impl FnOnce() -> bool + Send + 'static {
        let access = Access::new(&self.runner);
        let current_policy = self.directory_policy();
        move || access.is_some_and(|scope| current_policy() && included_now(&scope, &path))
    }

    async fn choose_context_path(&mut self, target: &Target, path: &str, expand: bool) {
        if !self.state.context_candidate(target, path, expand) {
            return;
        }
        let eligible = |host: &Self| {
            host.file_owner(target)
                && host.workspace_identity_matches()
                && host.check_excerpt_text(&[path]).is_ok()
                && host.active_job.is_none()
                && host.live_tabs.is_empty()
        };
        let receipt = if eligible(self) {
            let ctx = crate::tui::file_search::workspace_context(
                &self.runner,
                "context-completion".into(),
            );
            let allowed = self.context_picker_check(path.to_owned());
            let directory = path.ends_with('/');
            let name = path.strip_suffix('/').unwrap_or(path).to_owned();
            run_metadata(move || {
                if !allowed() {
                    return None;
                }
                crate::tui::excerpt::file::inspect(&ctx, &name, directory)
                    .ok()
                    .map(|(_, stamp)| stamp)
            })
            .await
        } else {
            None
        };
        let Some(stamp) = receipt.filter(|_| eligible(self)) else {
            self.clear_file_results(Status::Unavailable);
            self.state.push_notice(
                NoticeKind::Warning,
                "Path unavailable. Refresh the suggestions to choose again.",
            );
            return;
        };
        self.state.fill_context_path(target, path, expand, stamp);
        if !expand && !stamp.directory && self.state.overlay.is_none() {
            self.file_index.recent.insert(path);
        }
    }

    pub(super) async fn choose_workspace_file(&mut self, id: Uuid) {
        let Some((target, index, path, pick)) = self.state.file_menu.consume(id) else {
            return;
        };
        if self.state.file_menu.needs_frame || self.state.file_target().as_ref() != Some(&target) {
            return;
        }
        let expand = match pick {
            Pick::Worker => {
                if !self.state.worker_current(&target, index, &path) {
                    return;
                }
                if !self.file_pointer_current()
                    || !self.file_owner(&target)
                    || !self.worker_picker_owner(&target)
                    || !self.runner.can_mention_worker(&path)
                    || self
                        .check_excerpt_text(&[&path, &format!("@{path}")])
                        .is_err()
                {
                    self.clear_file_results(Status::Unavailable);
                    return;
                }
                if let Err(warning) = self.state.composer.insert_worker_name(target.start, &path) {
                    self.state.push_notice(NoticeKind::Warning, warning);
                    return;
                }
                self.state.overlay = Overlay::None;
                self.state.file_menu.reset();
                return;
            }
            _ if !matches!(&self.state.overlay,
                Overlay::Files{selected,matches,..} if *selected==index && matches.get(index).is_some_and(|row|row.path==path)) =>
            {
                return
            }
            Pick::Fill { expand } => expand,
            Pick::Forget { deadline } => {
                self.forget_selected_directory(&target, index, &path, deadline)
                    .await;
                return;
            }
        };
        if target.directory {
            if !self.file_owner(&target)
                || !self.fresh_choice(index, &path).await
                || !self.file_owner(&target)
                || self.fill_directory(&target, &path, expand).is_none()
            {
                self.clear_file_results(Status::Unavailable);
                self.state.push_notice(
                    NoticeKind::Warning,
                    "Directory unavailable. Refresh the suggestions to choose again.",
                );
            }
            self.file_index.cancel();
            return;
        }
        if self.state.context_file_menu() {
            return self.choose_context_path(&target, &path, expand).await;
        }
        if self.state.file_menu.status == Status::Unavailable {
            self.clear_file_results(Status::Unavailable);
            return;
        }
        // A fully typed path can be verified directly. A line suffix
        // opens its own mandatory path confirmation before any read.
        // A fuzzy name alone cannot insert an unseen suggestion.
        if self.state.file_menu.awaiting_scan()
            && target.query != path
            && (!mention_query(&target.query).1
                || self.state.file_menu.navigated
                    && self.state.file_menu.row_owner.as_deref() != Some(&target))
        {
            return;
        }
        self.file_index.cancel();
        if !self.file_owner(&target)
            || self.check_excerpt_text(&[&path]).is_err()
            || !self.current_file_candidate(&path).await
            || !self.file_owner(&target)
            || self.check_excerpt_text(&[&path]).is_err()
        {
            self.clear_file_results(Status::Unavailable);
            self.state.push_notice(
                NoticeKind::Warning,
                "File unavailable. Refresh the reference to choose again.",
            );
            return;
        }
        self.remember_file(&path);
        self.state.file_menu.reset();
        if !expand && target.query != path && mention_query(&target.query).1 {
            self.state.file_menu.folder = target.folder.map(|folder| (target.start, folder));
        }
        self.state
            .apply_workspace_entry(&target.query, index, target.start, &path, expand);
        // Completing a folder, opening a range review or typing a query
        // isn't an accepted file reference.
        if !expand
            && !path.ends_with('/')
            && self.state.overlay.is_none()
            && (target.query == path || !mention_query(&target.query).1)
        {
            self.file_index.recent.insert(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_can_change_right_until_ranking_freezes_the_final_query() {
        let pending = PendingRange::new("a.txt#3");
        let worker = pending.clone();
        assert!(pending.revise("a.txt#3-"));
        assert!(pending.revise("a.txt#3-9"));
        assert_eq!(worker.take().as_deref(), Some("a.txt#3-9"));
        assert!(!pending.revise("a.txt#3-91"));
        assert!(worker.take().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn metadata_deadline_rejects_blocked_and_already_completed_late_results() {
        for late_result in [false, true] {
            let (release, blocked) = std::sync::mpsc::channel();
            let (started, ready) = tokio::sync::oneshot::channel();
            let (returned, done) = tokio::sync::oneshot::channel();
            let mut waiting = std::pin::pin!(run_metadata(move || {
                started.send(()).unwrap();
                let _ = blocked.recv();
                let _ = returned.send(());
                true
            }));
            assert!(futures::poll!(waiting.as_mut()).is_pending());
            ready.await.unwrap();
            assert!(futures::poll!(waiting.as_mut()).is_pending());
            tokio::time::advance(METADATA_CHECK_BUDGET + Duration::from_millis(1)).await;
            tokio::task::yield_now().await;
            if late_result {
                release.send(()).unwrap();
                done.await.unwrap();
                assert!(!waiting.await);
            } else {
                assert_eq!(
                    futures::poll!(waiting.as_mut()),
                    std::task::Poll::Ready(false)
                );
                release.send(()).unwrap();
                done.await.unwrap();
            }
        }
    }
    #[test]
    fn preference_is_bounded_and_only_helps_tied_or_close_current_results() {
        let mut recent = RecentFiles::default();
        let a = "file-a.rs";
        let b = "file-b.rs";
        recent.insert(a);
        for _ in 0..(RecentFiles::LIMIT + 2) {
            recent.insert(b);
        }
        assert_eq!(recent.picks.len(), RecentFiles::LIMIT);
        assert_eq!(recent.bonus(a), 0);
        assert_eq!(recent.bonus(b), 12);
        let names = vec![a.to_owned(), b.to_owned()];
        let mut rows = crate::tui::file_search::rank(&names, "file", None);
        let original = rows.clone();
        recent.prefer(&mut rows, "file", &names[..1]);
        assert_eq!(rows, original);
        recent.prefer(&mut rows, "file", &names);
        assert_eq!(rows[0], original[1]);
        let mut rows = original;
        rows[0].score += 14;
        recent.prefer(&mut rows, "file", &names);
        assert_eq!(rows[0].path, a);
        let mut absent = crate::tui::file_search::rank(&names[..1], "file", None);
        recent.prefer(&mut absent, "file", &names);
        assert_eq!(absent.len(), 1);
        assert_eq!(absent[0].path, a);
    }
}
