//! /cd suggestions use the same guarded, cancellable metadata walk as
//! @mentions. Stored visits are hints for the current workspace and profile.
//! Accepting a completion edits the draft. A later, explicit command still
//! goes through the normal cd tool and permission checks.
#[path = "directory/store.rs"]
mod store;

use super::{
    excerpt_host::reference_protection, workspace_host::directory_id, Host, NoticeKind, Overlay,
    Uuid,
};
use crate::{
    runtime::{cd, Runtime},
    tui::{
        completions::{directory_candidates, included_now, FileMatch, MAX_COMPLETION_ITEMS},
        file_search::{Access, Target, MAX_QUERY},
        state::UserShell,
        workspace::DirectoryId,
    },
    worktrees::WorkspaceDirectory,
};
use std::path::{Component, Path, PathBuf};
use store::Visit;

#[derive(Default)]
pub(super) struct Directories {
    pending: Option<WorkspaceDirectory>,
    pub(super) listing: Option<Listing>,
    chosen: Option<Chosen>,
}

struct Chosen {
    session: Uuid,
    cwd: PathBuf,
    cwd_identity: DirectoryId,
    draft: String,
    item: Choice,
}

#[derive(Clone)]
struct Choice {
    label: String,
    recent: Option<Visit>,
    relative: String,
    stamp: DirectoryId,
}

impl Choice {
    fn permitted(&self, values: &crate::tui::editor::ProtectedValues, destination: &Path) -> bool {
        [&self.relative, &self.label].into_iter().all(|name| {
            !values.contains_diff_value(name) && crate::tui::editor::validate(name, values).is_ok()
        }) && (self.recent.is_none()
            || !values.contains_diff_value(&opencode_core::normalize_path(destination)))
    }
}

#[derive(Clone)]
pub(super) struct Listing {
    cwd: PathBuf,
    cwd_identity: DirectoryId,
    pub(super) relative: String,
    parent: PathBuf,
    prefix: String,
    needle: String,
    quote: String,
    recent: Vec<Visit>,
    choices: Vec<Choice>,
}

// Resolve navigation lexically. Only leading ../ can walk to parents,
// without ever walking above the authorized root or collapsing an alias.
fn resolve(root: &Path, cwd: &Path, prefix: &str) -> Option<PathBuf> {
    let path = Path::new(prefix);
    let (mut parent, relative) = if path.is_absolute() {
        (root.to_owned(), path.strip_prefix(root).ok()?)
    } else {
        (cwd.to_owned(), path)
    };
    let mut down = false;
    for part in relative.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if !down && parent != root => {
                parent.pop();
            }
            Component::Normal(name) => {
                parent.push(name);
                down = true;
            }
            _ => return None,
        }
    }
    parent.starts_with(root).then_some(parent)
}

fn relative_to(cwd: &Path, destination: &Path) -> Option<String> {
    let mut prefix = String::new();
    for parent in cwd.ancestors() {
        if let Ok(tail) = destination.strip_prefix(parent) {
            if !tail.as_os_str().is_empty() {
                prefix.push_str(&opencode_core::normalize_path(tail));
                prefix.push('/');
            }
            return Some(prefix);
        }
        prefix.push_str("../");
    }
    None
}

/// A label is always workspace-relative, even when the typed /cd
/// destination starts with ".." or an absolute path.
fn relative_folder(access: &Access, cwd: &Path) -> Option<String> {
    let root = &access.ctx.workspace_root;
    if !access.directory(cwd) || !access.directory(root) {
        return None;
    }
    let path = cwd.strip_prefix(root).ok()?;
    if path.as_os_str().is_empty() {
        return Some(".".into());
    }
    let mut relative = opencode_core::normalize_path(path);
    relative.push('/');
    access.entry(&relative).then_some(relative)
}

fn visible_components(root: &Path, path: &Path) -> bool {
    path.starts_with(root)
        && path
            .ancestors()
            .take_while(|part| *part != root)
            .all(crate::reference::visible)
}

pub(super) fn visible_folder(access: &Access, relative: &str) -> bool {
    let root = &access.ctx.workspace_root;
    if relative == "." {
        return access.directory(root);
    }
    if !included_now(access, relative) {
        return false;
    }
    visible_components(root, &root.join(relative))
}

impl Listing {
    /// Preserve the native spelling, including Windows separators.
    /// A replacement character or invisible control would make the
    /// absolute clipboard value impossible to verify on screen.
    pub(super) fn copy_path(&self) -> Option<(&str, DirectoryId)> {
        let path = self.cwd.to_str()?;
        if path.len() > 8192
            || !self.cwd.is_absolute()
            || path.chars().any(|ch| {
                crate::reference::lines::unsafe_character(ch)
                    || matches!(ch, '\u{00ad}' | '\u{2060}'..='\u{206f}' | '\u{fffd}')
            })
        {
            return None;
        }
        Some((path, self.cwd_identity))
    }

    pub(super) fn caption(
        &self,
        access: &Access,
        protected: &crate::tui::editor::ProtectedValues,
    ) -> Option<String> {
        if relative_folder(access, &self.cwd).as_deref() != Some(&self.relative)
            || directory_id(&self.cwd).ok()? != self.cwd_identity
        {
            return None;
        }
        if self.relative == "." {
            return Some("workspace root".to_owned());
        }
        if !visible_components(&access.ctx.workspace_root, &self.cwd)
            || protected.contains_diff_value(&self.relative)
            || protected.contains_diff_value(&opencode_core::normalize_path(&self.cwd))
            || crate::tui::editor::validate(&self.relative, protected).is_err()
        {
            return None;
        }
        Some(format!("./{}", self.relative))
    }

    // Empty /cd is an explicit request for history. Status and copy also
    // use a listing but have no reason to open the preference file.
    pub(super) fn restore(&mut self, runtime: &Runtime) {
        if self.prefix.is_empty() && self.needle.is_empty() {
            self.recent = store::load(runtime);
            self.recent
                .retain(|entry| runtime.workspace_root.join(&entry.path) != self.cwd);
        }
    }

    pub(super) fn refresh(&mut self, runtime: &Runtime) {
        if !self.recent.is_empty() {
            let current = store::load(runtime);
            self.recent.retain(|entry| current.contains(entry));
        }
    }

    pub(super) fn search(&self, access: &Access) -> (Vec<String>, bool) {
        let root = &access.ctx.workspace_root;
        let targets: Vec<_> = self
            .recent
            .iter()
            .map(|entry| root.join(&entry.path))
            .collect();
        let (mut paths, partial) = directory_candidates(access, &self.parent, &targets);
        // Only rank physical matches found by the guarded walker. A new
        // directory at the same path can still be a normal direct child.
        let recent: Vec<_> = self
            .recent
            .iter()
            .zip(targets)
            .filter_map(|(entry, path)| {
                let name = format!("{}/", entry.path);
                (paths.contains(&name) && entry.matches(&path)).then_some(name)
            })
            .collect();
        paths.retain(|name| {
            if access.cancelled() {
                return false;
            }
            let path = root.join(name);
            (path.parent() == Some(self.parent.as_path())
                && path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|leaf| leaf.to_lowercase().starts_with(&self.needle)))
                || recent.contains(name)
        });
        // The worker does the ranking. Keep credential and identity
        // rechecks on the UI thread limited to a single popup's worth.
        paths.sort_by_cached_key(|name| {
            (
                recent
                    .iter()
                    .position(|dir| dir == name)
                    .unwrap_or(usize::MAX),
                name.to_lowercase(),
                name.clone(),
            )
        });
        paths.truncate(MAX_COMPLETION_ITEMS);
        (paths, partial)
    }

    pub(super) fn recent_rows(&self) -> Vec<usize> {
        self.choices
            .iter()
            .enumerate()
            .filter_map(|(i, choice)| choice.recent.is_some().then_some(i))
            .collect()
    }

    pub(super) fn publish(
        &mut self,
        raw: &str,
        access: &Access,
        allowed: impl Fn(&str) -> bool,
    ) -> Option<FileMatch> {
        if !raw.ends_with('/') || !access.entry(raw) || !allowed(raw) {
            return None;
        }
        let relative = raw.strip_suffix('/')?;
        let path = access.ctx.workspace_root.join(relative);
        if !visible_components(&access.ctx.workspace_root, &path) {
            return None;
        }
        let recent = self
            .recent
            .iter()
            .find(|visit| visit.path == relative && visit.matches(&path))
            .cloned();
        let mut label = if recent.is_some() {
            if !allowed(&opencode_core::normalize_path(&path)) || !visible_folder(access, raw) {
                return None;
            }
            relative_to(&self.cwd, &path)?
        } else {
            let name = path.file_name()?.to_str()?;
            if path.parent() != Some(self.parent.as_path())
                || !name.to_lowercase().starts_with(&self.needle)
            {
                return None;
            }
            format!("{}{name}/", self.prefix)
        };
        if self.quote.is_empty() && label.starts_with(['@', '~', '\'', '"']) {
            label.insert_str(0, "./");
        }
        if label.is_empty()
            || label.len() + self.quote.len() * 2 > MAX_QUERY
            || !allowed(&label)
            || (!self.quote.is_empty() && label.contains(&self.quote))
        {
            return None;
        }
        self.choices.push(Choice {
            label: label.clone(),
            recent,
            relative: raw.to_owned(),
            stamp: directory_id(&path).ok()?,
        });
        let mut indices = Vec::new();
        if !self.needle.is_empty() {
            let start = self.prefix.chars().count();
            indices.extend(start..start + self.needle.chars().count());
        }
        Some(FileMatch {
            path: label,
            score: 0,
            indices,
        })
    }
}

impl Host {
    fn current_cd(&self) -> Option<PathBuf> {
        let config = self.runner.config();
        if !config.tools.iter().any(|tool| tool.name() == "cd")
            || !self.workspace_identity_matches()
        {
            return None;
        }
        cd::current(
            &self.runtime.repository,
            self.session_id,
            &config.workspace_root,
            &config.working_dir,
        )
        .ok()
    }

    // Pin the intended physical destination before the permission prompt.
    // A second terminal can change the saved cwd between an approved /cd
    // and delivery of the success notification.
    fn pending_visit(&self, input: &str) -> Option<WorkspaceDirectory> {
        let root = &self.runtime.workspace_root;
        let cwd = if Path::new(input).is_absolute() {
            root.clone()
        } else {
            self.current_cd()?
        };
        let path = resolve(root, &cwd, input)?;
        if path == *root || !Access::new(&self.runner)?.directory(&path) {
            return None;
        }
        WorkspaceDirectory::open(&path).ok()
    }

    pub(super) fn remember_directory(&mut self, job: u64, session: Uuid, kind: NoticeKind) {
        if self.active_job != Some(job)
            || self.session_id != session
            || self.state.session_id != Some(session)
            || self.state.user_shell != UserShell::ChangingDirectory
        {
            return;
        }
        let Some(pin) = self.file_index.directories.pending.take() else {
            return;
        };
        if kind != NoticeKind::Success || self.directory_access.is_none() {
            return;
        }
        let (Some(cwd), Some(access)) = (self.current_cd(), Access::new(&self.runner)) else {
            return;
        };
        let Some(relative) = relative_folder(&access, &cwd) else {
            return;
        };
        if !WorkspaceDirectory::open(&cwd).is_ok_and(|actual| actual == pin)
            || !self.directory_policy_current()
            || !visible_folder(&access, &relative)
        {
            return;
        }
        let Some(visit) = Visit::new(&self.runtime.workspace_root, &cwd) else {
            return;
        };
        let current = || {
            pin.is_current()
                && self.current_cd().as_ref() == Some(&cwd)
                && self
                    .runtime
                    .repository
                    .get_session(session)
                    .ok()
                    .flatten()
                    .is_some_and(|row| self.directory_session(row))
                && self.directory_policy_current()
                && reference_protection(&self.runtime, &self.secret_store).is_ok_and(|protected| {
                    !protected.contains_diff_value(&relative)
                        && !protected.contains_diff_value(&opencode_core::normalize_path(&cwd))
                })
        };
        // A missing or unsafe preference store never fails an approved cd.
        let _ = store::update(&self.runtime, current, |rows| {
            rows.retain(|old| old.path != visit.path);
            rows.insert(0, visit);
            Some(())
        });
    }

    pub(super) fn directory_listing(&self, query: &str, access: &Access) -> Option<Listing> {
        let cwd = self.current_cd()?;
        let root = &access.ctx.workspace_root;
        let relative = relative_folder(access, &cwd)?;
        #[cfg(windows)]
        let query = query.replace('\\', "/");
        let quote = if query.starts_with(['\'', '"']) {
            &query[..1]
        } else {
            ""
        };
        let input = &query[quote.len()..];
        let split = input.rfind('/').map_or(0, |index| index + 1);
        let (prefix, needle) = input.split_at(split);
        let parent = resolve(root, &cwd, prefix)?;
        Some(Listing {
            cwd_identity: directory_id(&cwd).ok()?,
            cwd,
            relative,
            parent,
            prefix: prefix.to_owned(),
            needle: needle.to_lowercase(),
            quote: quote.to_owned(),
            recent: Vec::new(),
            choices: Vec::new(),
        })
    }

    pub(super) fn still_here(&self, listing: &Listing) -> bool {
        self.current_cd().as_ref() == Some(&listing.cwd)
            && directory_id(&listing.cwd).ok() == Some(listing.cwd_identity)
    }

    pub(super) fn current_listing(&self) -> bool {
        self.file_index
            .directories
            .listing
            .as_ref()
            .is_some_and(|listing| self.still_here(listing))
    }

    fn verified_destination(
        &self,
        cwd: &Path,
        cwd_identity: DirectoryId,
        item: &Choice,
    ) -> Option<String> {
        let access = Access::new(&self.runner)?;
        let destination = access
            .ctx
            .workspace_root
            .join(item.relative.strip_suffix('/')?);
        let protected = reference_protection(&self.runtime, &self.secret_store).ok()?;
        if self.current_cd()?.as_path() != cwd
            || directory_id(cwd).ok()? != cwd_identity
            || !access.directory(cwd)
            || !access.entry(&item.relative)
            || directory_id(&destination).ok()? != item.stamp
            || resolve(&access.ctx.workspace_root, cwd, &item.label)? != destination
            || !item.permitted(&protected, &destination)
            || item.recent.as_ref().is_some_and(|entry| {
                !entry.matches(&destination)
                    || !store::load(&self.runtime).contains(entry)
                    || !visible_folder(&access, &item.relative)
            })
        {
            return None;
        }
        destination.to_str().map(str::to_owned)
    }

    // A second terminal may forget a visit or change credentials while
    // this popup is blurred. Revalidate all painted recent rows together.
    pub(super) async fn recent_choices_current(&self) -> bool {
        let Some(listing) = &self.file_index.directories.listing else {
            return false;
        };
        let visits: Vec<_> = listing
            .choices
            .iter()
            .filter_map(|choice| choice.recent.as_ref().map(|visit| (choice, visit)))
            .collect();
        if visits.is_empty() {
            return true;
        }
        let names: Vec<_> = visits
            .iter()
            .map(|(choice, _)| choice.relative.clone())
            .collect();
        if !self
            .checked_metadata(move |access| names.iter().all(|name| visible_folder(access, name)))
            .await
        {
            return false;
        }
        let Ok(protected) = reference_protection(&self.runtime, &self.secret_store) else {
            return false;
        };
        let current = store::load(&self.runtime);
        visits.into_iter().all(|(item, entry)| {
            let path = self.runtime.workspace_root.join(&entry.path);
            current.contains(entry) && entry.matches(&path) && item.permitted(&protected, &path)
        })
    }

    pub(super) fn chosen_destination(&self, index: usize, label: &str) -> Option<(&str, &str)> {
        let listing = self.file_index.directories.listing.as_ref()?;
        let item = listing.choices.get(index)?;
        (item.label == label).then_some((&listing.relative, &item.relative))
    }

    pub(super) fn forget_directory(
        &self,
        index: usize,
        label: &str,
        deadline: std::time::Instant,
    ) -> Option<()> {
        let listing = self.file_index.directories.listing.as_ref()?;
        let item = listing
            .choices
            .get(index)
            .filter(|choice| choice.label == label)?;
        let visit = item.recent.as_ref()?;
        let destination = self.verified_destination(&listing.cwd, listing.cwd_identity, item)?;
        let current = || {
            std::time::Instant::now() < deadline
                && self.directory_owner()
                && self.still_here(listing)
                && self.directory_policy_current()
                && visit.matches(Path::new(&destination))
        };
        store::update(&self.runtime, current, |rows| {
            let index = rows.iter().position(|row| row == visit)?;
            rows.remove(index);
            Some(())
        })
        .ok()
    }

    pub(super) fn fill_directory(
        &mut self,
        target: &Target,
        label: &str,
        expand: bool,
    ) -> Option<()> {
        let listing = self.file_index.directories.listing.take()?;
        let item = listing.choices.into_iter().find(|c| c.label == label)?;
        self.verified_destination(&listing.cwd, listing.cwd_identity, &item)?;
        let end = self.state.composer.chars().len();
        let quote = listing.quote;
        self.state
            .composer
            .replace_token(target.start, end, &format!("{quote}{label}{quote}"));
        self.state.mark_directory_command(true);
        if expand && !quote.is_empty() {
            self.state.composer.move_left();
        }
        self.state.overlay = Overlay::None;
        self.state.file_menu.reset();
        self.file_index.directories.chosen = Some(Chosen {
            session: target.session,
            cwd: listing.cwd,
            cwd_identity: listing.cwd_identity,
            draft: self.state.composer.text(),
            item,
        });
        if expand {
            self.state.refresh_completion_overlay();
            self.state.file_menu.needs_frame = true;
        }
        Some(())
    }

    /// A different app window can change this session's directory between
    /// selection and Enter. Never silently retarget an accepted relative path.
    pub(super) fn directory_argument(
        &mut self,
        session: Uuid,
        path: Option<String>,
    ) -> Result<Option<String>, ()> {
        let path = self.checked_argument(session, path)?;
        self.file_index.directories.pending =
            path.as_deref().and_then(|input| self.pending_visit(input));
        Ok(path)
    }

    fn checked_argument(
        &mut self,
        session: Uuid,
        path: Option<String>,
    ) -> Result<Option<String>, ()> {
        let Some(chosen) = self
            .file_index
            .directories
            .chosen
            .as_ref()
            .filter(|c| c.session == session && self.state.composer.text() == c.draft)
        else {
            return Ok(path);
        };
        if path.as_deref() != Some(chosen.item.label.as_str()) {
            return Err(());
        }
        let destination = self
            .verified_destination(&chosen.cwd, chosen.cwd_identity, &chosen.item)
            .ok_or(())?;
        self.file_index.directories.chosen = None;
        Ok(Some(destination))
    }
}
