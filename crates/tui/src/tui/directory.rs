//! /cd suggestions use the same guarded, cancellable metadata walk as
//! @mentions. Only the active host keeps recently visited physical paths.
//! Accepting a completion edits the draft. A later, explicit command still
//! goes through the normal cd tool and permission checks.
use super::{workspace_host::directory_id, Host, NoticeKind, Overlay, Uuid};
use crate::{
    runtime::cd,
    tui::{
        completions::{directory_candidates, included_now, FileMatch, MAX_COMPLETION_ITEMS},
        file_search::{Access, Target, MAX_QUERY},
        state::UserShell,
        workspace::DirectoryId,
    },
};
use std::path::{Component, Path, PathBuf};

#[derive(Default)]
pub(super) struct Directories {
    recent: Vec<PathBuf>,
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
    recent: bool,
    relative: String,
    stamp: DirectoryId,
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
    recent: Vec<PathBuf>,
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

    pub(super) fn search(&self, access: &Access) -> (Vec<String>, bool) {
        let (mut paths, partial) = directory_candidates(access, &self.parent, &self.recent);
        let root = &access.ctx.workspace_root;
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
                || self.recent.contains(&path)
        });
        // The worker does the ranking. Keep credential and identity
        // rechecks on the UI thread limited to a single popup's worth.
        paths.sort_by_cached_key(|name| {
            let path = root.join(name);
            (
                self.recent
                    .iter()
                    .position(|dir| dir == &path)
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
            .filter_map(|(i, choice)| choice.recent.then_some(i))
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
        let path = access.ctx.workspace_root.join(raw.strip_suffix('/')?);
        if !visible_components(&access.ctx.workspace_root, &path) {
            return None;
        }
        let recent = self.recent.contains(&path);
        let mut label = if recent {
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

    pub(super) fn remember_directory(&mut self, job: u64, session: Uuid, kind: NoticeKind) {
        if kind != NoticeKind::Success
            || self.active_job != Some(job)
            || self.session_id != session
            || self.state.session_id != Some(session)
            || self.state.user_shell != UserShell::ChangingDirectory
        {
            return;
        }
        let Some(cwd) = self.current_cd() else {
            return;
        };
        if cwd == self.runtime.workspace_root {
            return;
        }
        let recent = &mut self.file_index.directories.recent;
        recent.retain(|path| *path != cwd);
        recent.insert(0, cwd);
        recent.truncate(MAX_COMPLETION_ITEMS);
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
        let recent = if input.is_empty() {
            self.file_index
                .directories
                .recent
                .iter()
                .filter(|path| *path != &cwd && path.starts_with(root))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        Some(Listing {
            cwd_identity: directory_id(&cwd).ok()?,
            cwd,
            relative,
            parent,
            prefix: prefix.to_owned(),
            needle: needle.to_lowercase(),
            quote: quote.to_owned(),
            recent,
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
        if self.current_cd()?.as_path() != cwd
            || directory_id(cwd).ok()? != cwd_identity
            || !access.directory(cwd)
            || !access.entry(&item.relative)
            || directory_id(&destination).ok()? != item.stamp
            || resolve(&access.ctx.workspace_root, cwd, &item.label)? != destination
            || self
                .check_excerpt_text(&[&item.relative, &item.label])
                .is_err()
        {
            return None;
        }
        destination.to_str().map(str::to_owned)
    }

    pub(super) fn chosen_destination(&self, index: usize, label: &str) -> Option<(&str, &str)> {
        let listing = self.file_index.directories.listing.as_ref()?;
        let item = listing.choices.get(index)?;
        (item.label == label).then_some((&listing.relative, &item.relative))
    }

    pub(super) fn forget_directory(&mut self, index: usize, label: &str) -> Option<()> {
        let listing = self.file_index.directories.listing.as_ref()?;
        let item = listing.choices.get(index)?;
        if !item.recent || item.label != label {
            return None;
        }
        let destination = self.verified_destination(&listing.cwd, listing.cwd_identity, item)?;
        // Recents live only in this workspace index. An ordinary child
        // may still be offered by the next scan, without its ranking.
        let recent = &mut self.file_index.directories.recent;
        let position = recent
            .iter()
            .position(|path| path == Path::new(&destination))?;
        recent.remove(position);
        Some(())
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
