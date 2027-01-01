//! Local, named references selected by a person. A reference yields a single
//! reviewed text attachment or a flat list of names. It is not a new root
//! for tools, instruction discovery, shell execution or model input parsing.
//!
//! Only an explicit user action may call this API. Catalog loading and reads
//! are blocking, so use a worker outside a UI event loop.
pub mod change;
mod children;
pub(crate) mod lines;
mod workspace;
use children::{Child, Chosen};
pub(crate) use workspace::read_excerpt;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use opencode_core::permission::engine::{PermissionEngine, PermissionMode};
use opencode_core::{normalize_path, EventBus, PermissionAction, PermissionRequester, ToolContext};
use opencode_integrations::config::{
    load_config, load_references, ConfigPaths, ConfigScope, LocalReference, ReferenceCatalog,
};
use opencode_tools::path_guard::{protected_component, DenyFilter};
use uuid::Uuid;

use crate::local_context::{
    file::{open, stamp, verify, Stamp},
    validate_user_path, LocalContext, MAX_CONTEXT_BYTES, MAX_LISTED_ENTRIES, MAX_SCANNED,
};
use crate::runtime::strip_verbatim_prefix;

mod management;
pub use management::{reference_listing, ReferenceDocument, ReferenceFolder, ReferenceVersion};
mod picker;
pub use picker::{ReferenceRoot, ReferenceSelection};

const INVALID: &str = "Choose a local reference, name/folder/ or name/file.txt.";
const STALE: &str = "The reference or its configuration changed. Select it again.";
const DENIED: &str = "Read denied or cancelled. No reference was attached.";
const UNSUPPORTED: &str =
    "Choose visible, unlinked local text or a folder without links in its path.";
const TOO_LARGE: &str = "Reference exceeds the remaining text budget or folder limit.";
const CONFIG: &str = "Could not load the local reference settings.";

/// Parsed user intent. No Debug or serialization of the private source path.
#[derive(Clone, Eq, PartialEq)]
pub struct ReferenceRequest {
    entry: LocalReference,
    spec: String,
    relative: PathBuf,
    range: Option<lines::Lines>,
    chosen: Option<Box<Chosen>>,
    directory: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct Selection {
    root: Stamp,
    path: PathBuf,
    target: Stamp,
}

#[derive(Clone)]
pub struct Permit {
    request: ReferenceRequest,
    selection: Selection,
    session: Uuid,
    paths: ConfigPaths,
}

/// Keep the checked snapshot private. The user can inspect the text, and
/// insertion can confirm that the same selection still produces those bytes.
#[derive(Clone)]
pub struct Reviewed {
    permit: Permit,
    snapshot: Arc<Snapshot>,
}

struct Snapshot {
    context: LocalContext,
    range: Option<RangeSource>,
    entries: Vec<Child>,
}

// A selected span must still belong to the exact source file. Keep
// the complete bytes private and erase them after the last review.
#[derive(PartialEq, Eq)]
struct RangeSource {
    complete: zeroize::Zeroizing<String>,
    plain: zeroize::Zeroizing<String>,
}

fn valid_component(s: &str) -> bool {
    !s.is_empty() && s.trim()==s && !s.starts_with('.') && !s.ends_with('.')
        && !s.contains(['\\','/',':','#','*','?','<','>','"','|'])
        && !s.chars().any(|c| c.is_control() || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'))
        && !protected_component(s)
}

impl Selection {
    /// Both a named reference and an explicitly selected workspace excerpt
    /// require the same unlinked ancestry and precise file identity.
    fn inspect(
        base: &Path,
        relative: &Path,
        directory: bool,
        policy: &Policy<'_>,
    ) -> Result<Self, &'static str> {
        let logical = if relative.as_os_str().is_empty() {
            base.to_owned()
        } else {
            base.join(relative)
        };
        validate_user_path(&logical).map_err(|_| UNSUPPORTED)?;
        // Reject links in the configured directory too, including ancestors.
        // OS aliases such as /var on macOS have a known physical spelling.
        let configured = physical_spelling(base);
        let requested = physical_spelling(&logical);
        if !requested.starts_with(&configured) || policy.blocked(&logical, &requested) {
            return Err(DENIED);
        }
        let root = registered_root(&configured)?;
        let path = if requested == configured {
            root.clone()
        } else {
            root.join(
                requested
                    .strip_prefix(&configured)
                    .map_err(|_| UNSUPPORTED)?,
            )
        };
        if !path.starts_with(&root) || policy.blocked(&logical, &path) {
            return Err(DENIED);
        }
        let mut root_stamp = None;
        let mut last = None;
        let ancestors: Vec<_> = path
            .ancestors()
            .filter(|part| part.file_name().is_some())
            .collect();
        for part in ancestors.into_iter().rev() {
            let name = part
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or(UNSUPPORTED)?;
            if (part == root && !valid_component(name))
                || (part.starts_with(&root) && !visible(part))
                || matches!(
                    name.to_ascii_lowercase().as_str(),
                    ".ssh" | ".gnupg" | ".git" | ".aws" | ".azure" | ".kube" | ".docker"
                )
            {
                return Err(UNSUPPORTED);
            }
            let identity = stamp(part, part != path || directory).map_err(|_| UNSUPPORTED)?;
            if part == root {
                root_stamp = Some(identity);
            }
            last = Some(identity);
        }
        let root = root_stamp.ok_or(UNSUPPORTED)?;
        let target = last.ok_or(UNSUPPORTED)?;
        let canonical = logical.canonicalize().map_err(|_| UNSUPPORTED)?;
        if !root.directory || strip_verbatim_prefix(canonical.clone()) != path {
            return Err(UNSUPPORTED);
        }
        if policy.blocked(&logical, &canonical) {
            return Err(DENIED);
        }
        if !target.directory && target.length > MAX_CONTEXT_BYTES as u64 {
            return Err(TOO_LARGE);
        }
        Ok(Selection { root, path, target })
    }
}

impl ReferenceRequest {
    pub fn parse(paths: &ConfigPaths, spec: &str) -> Result<Self, &'static str> {
        let catalog = load_references(paths).map_err(|_| CONFIG)?;
        Self::from_catalog(&catalog, spec)
    }

    pub fn from_catalog(catalog: &ReferenceCatalog, spec: &str) -> Result<Self, &'static str> {
        if spec.len() > 2048 {
            return Err(INVALID);
        }
        let (path, range) = lines::split(spec)?;
        let (name, rest) = path.split_once('/').unwrap_or((path, ""));
        let entry = catalog.get(name).ok_or(INVALID)?.clone();
        let directory = rest.is_empty() || rest.ends_with('/');
        let relative = rest.strip_suffix('/').unwrap_or(rest);
        if (!rest.is_empty() && relative.is_empty())
            || (!relative.is_empty()
                && (relative.split('/').count() > 64 || !relative.split('/').all(valid_component)))
        {
            return Err(INVALID);
        }
        Ok(Self {
            entry,
            spec: spec.to_owned(),
            relative: PathBuf::from(relative),
            range,
            chosen: None,
            directory,
        })
    }

    pub fn name(&self) -> &str {
        &self.entry.name
    }
    pub fn spec(&self) -> &str {
        &self.spec
    }
    /// Only the logical name and the original alias cross a parent jump.
    /// Drop any range, child identity, preview and permission decision.
    pub(crate) fn parent_spec(&self) -> Option<(String, Box<LocalReference>)> {
        let (folder, _) = self.spec.trim_end_matches('/').rsplit_once('/')?;
        let spec = if folder == self.name() {
            folder.to_owned()
        } else {
            format!("{folder}/")
        };
        Some((spec, Box::new(self.entry.clone())))
    }

    pub(crate) fn has_parent(&self) -> bool {
        !self.relative.as_os_str().is_empty()
    }

    pub(crate) fn ranged(&self) -> bool {
        self.range.is_some()
    }
    pub fn directory(&self) -> bool {
        self.directory
    }
    pub fn scope(&self) -> ConfigScope {
        self.entry.scope
    }

    /// Ask the active agent's read policy about the exact user selection.
    /// Reading bytes is a separate step so switching chats can void consent.
    pub async fn authorize(
        &self,
        ctx: &ToolContext,
        paths: &ConfigPaths,
    ) -> Result<Permit, &'static str> {
        let permit = {
            let request = self.clone();
            let paths = paths.clone();
            let current = ctx.clone();
            tokio::task::spawn_blocking(move || {
                let policy = Policy::interactive(&current, &paths)?;
                let selection = request.inspect(&paths, &policy)?;
                Ok::<_, &'static str>(Permit {
                    request,
                    selection,
                    paths,
                    session: current.session_id,
                })
            })
            .await
            .map_err(|_| STALE)??
        };
        let target = normalize_path(&permit.selection.path);
        tokio::select! {
            biased;
            _=ctx.cancel.cancelled()=>Err(DENIED),
            result=ctx.check_permission(PermissionAction::Read,target)=> {
                result.map_err(|_|DENIED)?;
                Ok(permit)
            }
        }
    }

    /// A direct CLI flag or a native user selection already expresses the
    /// user's intent. Always honor on-disk read/glob denials and, when
    /// attached to a running session, its additional live restrictions.
    pub fn read_explicit(
        &self,
        paths: &ConfigPaths,
        live: Option<Arc<dyn PermissionRequester>>,
        budget: usize,
    ) -> Result<LocalContext, &'static str> {
        let policy = Policy::new(paths, live)?;
        let selected = self.inspect(paths, &policy)?;
        self.read(paths, &policy, &selected, budget)
    }

    fn inspect(&self, paths: &ConfigPaths, policy: &Policy<'_>) -> Result<Selection, &'static str> {
        policy.check()?;
        if load_references(paths).map_err(|_| CONFIG)?.get(self.name()) != Some(&self.entry) {
            return Err(STALE);
        }
        let selected = self.inspect_target(paths, policy)?;
        if let Some(expected) = &self.chosen {
            let parent = selected.path.parent().ok_or(STALE)?;
            let logical = self
                .entry
                .directory()
                .join(self.relative.parent().ok_or(STALE)?);
            if policy.blocked(&logical, parent)
                || expected.root != selected.root
                || expected.child != selected.target
                || stamp(parent, true).map_err(|_| STALE)? != expected.parent
            {
                return Err(STALE);
            }
        }
        Ok(selected)
    }

    // Also used to validate the proposed global registration *before*
    // writing it. Only inspect() authorizes a subsequent read.
    fn inspect_target(
        &self,
        paths: &ConfigPaths,
        policy: &Policy<'_>,
    ) -> Result<Selection, &'static str> {
        let base = self.entry.directory();
        validate_user_path(base).map_err(|_| UNSUPPORTED)?;
        if !base.is_absolute() || base.parent().is_none() {
            return Err(UNSUPPORTED);
        }
        if self.scope() == ConfigScope::Project && !base.starts_with(&paths.workspace_root) {
            return Err(UNSUPPORTED);
        }
        Selection::inspect(base, &self.relative, self.directory, policy)
    }

    fn read(
        &self,
        paths: &ConfigPaths,
        policy: &Policy<'_>,
        selected: &Selection,
        budget: usize,
    ) -> Result<LocalContext, &'static str> {
        self.snapshot(paths, policy, selected, budget)
            .map(|item| item.context)
    }

    fn snapshot(
        &self,
        paths: &ConfigPaths,
        policy: &Policy<'_>,
        selected: &Selection,
        budget: usize,
    ) -> Result<Snapshot, &'static str> {
        let limit = budget.min(MAX_CONTEXT_BYTES);
        let read_limit = if self.ranged() {
            MAX_CONTEXT_BYTES
        } else {
            limit
        };
        if limit == 0 || !self.directory && selected.target.length > read_limit as u64 {
            return Err(TOO_LARGE);
        }
        policy.check()?;
        let path = &selected.path;
        let handle = open(path, self.directory).map_err(|_| STALE)?;
        let confirm = || verify(path, &handle, selected.target).map_err(|_| STALE);
        confirm()?;
        let name = self
            .relative
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(self.name());
        let mut entries = Vec::new();
        let value = if self.directory {
            let listing = std::fs::read_dir(path).map_err(|_| UNSUPPORTED)?;
            confirm()?;
            entries = policy.list(listing, path, &self.entry.directory().join(&self.relative))?;
            let names = entries
                .iter()
                .map(|item| (item.name.clone(), item.stamp.directory));
            LocalContext::directory(name, names).map_err(|_| UNSUPPORTED)?
        } else {
            let bytes = crate::cli::attachments::read_opened(&handle, read_limit)
                .map_err(|_| UNSUPPORTED)?;
            let text = String::from_utf8(bytes).map_err(|_| UNSUPPORTED)?;
            LocalContext::file(name, text).map_err(|_| UNSUPPORTED)?
        };
        confirm()?;
        if self.inspect(paths, policy)? != *selected {
            return Err(STALE);
        }
        let (context, range) = checked_context(paths, self.spec(), self.range, value, limit)?;
        policy.check()?;
        Ok(Snapshot {
            context,
            range,
            entries,
        })
    }
}

fn checked_context(
    paths: &ConfigPaths,
    spec: &str,
    requested: Option<lines::Lines>,
    value: LocalContext,
    limit: usize,
) -> Result<(LocalContext, Option<RangeSource>), &'static str> {
    let check = crate::runtime::reference_text_check(paths)
        .ok_or("Could not check for saved credentials.")?;
    const SECRET: &str = "This reference contains a saved credential and cannot be attached.";
    if !check(spec) || !check(value.name()) || !check(value.text()) {
        return Err(SECRET);
    }
    let (context, range) = if let Some(lines) = requested {
        let (selected, plain) = lines.project(&value)?;
        let plain = zeroize::Zeroizing::new(plain);
        if !check(&plain) || !check(selected.name()) || !check(selected.text()) {
            return Err(SECRET);
        }
        let complete = zeroize::Zeroizing::new(value.text().to_owned());
        (selected, Some(RangeSource { complete, plain }))
    } else {
        (value, None)
    };
    if context.text().len() > limit {
        return Err(TOO_LARGE);
    }
    Ok((context, range))
}

// Finder and Explorer can hide otherwise ordinary, non-dot names.
#[cfg(windows)]
pub(crate) fn visible(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM};
    path.symlink_metadata().is_ok_and(|meta| {
        meta.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) == 0
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn visible(path: &Path) -> bool {
    use std::os::macos::fs::MetadataExt;
    path.symlink_metadata()
        .is_ok_and(|meta| meta.st_flags() & libc::UF_HIDDEN == 0)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn visible(_: &Path) -> bool {
    true
}

// A Windows profile or TEMP path may contain 8.3 aliases such as
// RUNNER~1. Expand only ancestors *above* the configured directory,
// checking each one for reparse points before following it. The root
// name and every selected component must still match canonical spelling.
fn registered_root(configured: &Path) -> Result<PathBuf, &'static str> {
    #[cfg(windows)]
    {
        let parent = configured.parent().ok_or(UNSUPPORTED)?;
        let physical = crate::worktrees::checked_user_directory(parent).map_err(|_| UNSUPPORTED)?;
        Ok(physical.join(configured.file_name().ok_or(UNSUPPORTED)?))
    }
    #[cfg(not(windows))]
    Ok(configured.to_owned())
}

fn physical_spelling(input: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    for alias in ["/var", "/tmp", "/etc"] {
        if input.starts_with(alias) {
            if let Ok(relative) = input.strip_prefix("/") {
                return Path::new("/private").join(relative);
            }
        }
    }
    strip_verbatim_prefix(input.to_owned())
}

impl Permit {
    pub fn read(self, ctx: &ToolContext, paths: &ConfigPaths) -> Result<Reviewed, &'static str> {
        let snapshot = Arc::new(self.load(ctx, paths)?);
        Ok(Reviewed {
            permit: self,
            snapshot,
        })
    }
    fn load(&self, ctx: &ToolContext, paths: &ConfigPaths) -> Result<Snapshot, &'static str> {
        if ctx.session_id != self.session || paths != &self.paths {
            return Err(STALE);
        }
        let policy = Policy::interactive(ctx, paths)?;
        if self.request.inspect(paths, &policy)? != self.selection {
            return Err(STALE);
        }
        self.request
            .snapshot(paths, &policy, &self.selection, MAX_CONTEXT_BYTES)
    }
}

impl Reviewed {
    pub fn context(&self) -> &LocalContext {
        &self.snapshot.context
    }
    pub(crate) fn unnumbered(&self) -> Option<&str> {
        self.snapshot.range.as_ref().map(|data| data.plain.as_str())
    }
    pub fn into_context(self) -> LocalContext {
        match Arc::try_unwrap(self.snapshot) {
            Ok(snapshot) => snapshot.context,
            Err(shared) => shared.context.clone(),
        }
    }

    /// Recheck permissions and bytes, including the permitted subset of names
    /// in a folder. On Windows equal length and modification time alone are
    /// insufficient proof that the text is unchanged.
    pub fn unchanged(&self, ctx: &ToolContext, paths: &ConfigPaths) -> bool {
        self.permit.load(ctx, paths).is_ok_and(|candidate| {
            candidate.entries == self.snapshot.entries
                && candidate.range == self.snapshot.range
                && candidate.context.text() == self.context().text()
                && candidate.context.name() == self.context().name()
                && candidate.context.media_type() == self.context().media_type()
        })
    }
}

struct Policy<'a> {
    filters: Vec<DenyFilter>,
    ctx: Option<&'a ToolContext>,
}

impl<'a> Policy<'a> {
    fn interactive(ctx: &'a ToolContext, paths: &ConfigPaths) -> Result<Self, &'static str> {
        if ctx.cancel.is_cancelled() {
            return Err(DENIED);
        }
        if ctx.workspace_root.canonicalize().map_err(|_| STALE)?
            != paths.workspace_root.canonicalize().map_err(|_| STALE)?
        {
            return Err(STALE);
        }
        let mut policy = Self::new(paths, Some(ctx.permission_requester.clone()))?;
        policy.ctx = Some(ctx);
        Ok(policy)
    }

    fn new(
        paths: &ConfigPaths,
        live: Option<Arc<dyn PermissionRequester>>,
    ) -> Result<Self, &'static str> {
        // The project may have gained more restrictive rules since startup.
        // A newly removed rule cannot undo an existing runtime denial either.
        let config = load_config(paths).map_err(|_| CONFIG)?;
        let engine = PermissionEngine::new(
            EventBus::new(1),
            config.permission_rules().to_vec(),
            PermissionMode::NonInteractive,
        )
        .map_err(|_| CONFIG)?;
        let mut filters = Vec::new();
        let configured: Arc<dyn PermissionRequester> = Arc::new(engine);
        for requester in std::iter::once(configured).chain(live) {
            filters.push(
                DenyFilter::for_workspace(requester, PermissionAction::Glob, &paths.workspace_root)
                    .map_err(|_| STALE)?,
            );
        }
        Ok(Self { filters, ctx: None })
    }

    fn check(&self) -> Result<(), &'static str> {
        if self.ctx.is_some_and(|ctx| ctx.cancel.is_cancelled()) {
            Err(DENIED)
        } else {
            Ok(())
        }
    }

    fn blocked(&self, logical: &Path, canonical: &Path) -> bool {
        self.filters
            .iter()
            .any(|filter| filter.selection_blocked(logical, canonical))
    }

    fn list(
        &self,
        entries: std::fs::ReadDir,
        path: &Path,
        logical: &Path,
    ) -> Result<Vec<Child>, &'static str> {
        let mut found = false;
        let mut names = Vec::new();
        for (index, item) in entries.enumerate() {
            self.check()?;
            if index >= MAX_SCANNED {
                return Err(TOO_LARGE);
            }
            let item = item.map_err(|_| STALE)?;
            found = true;
            let Ok(name) = item.file_name().into_string() else {
                continue;
            };
            if !valid_component(&name) {
                continue;
            }
            let child = path.join(&name);
            if validate_user_path(&child).is_err()
                || self.blocked(&logical.join(&name), &child)
                || !visible(&child)
            {
                continue;
            }
            let kind = item.file_type().map_err(|_| STALE)?;
            if !kind.is_file() && !kind.is_dir() {
                continue;
            }
            let Ok(stamp) = stamp(&child, kind.is_dir()) else {
                continue;
            };
            let Ok(canonical) = child.canonicalize() else {
                continue;
            };
            if self.blocked(&child, &canonical) || strip_verbatim_prefix(canonical) != child {
                continue;
            }
            if names.len() >= MAX_LISTED_ENTRIES {
                return Err(TOO_LARGE);
            }
            names.push(Child { name, stamp });
        }
        if found && names.is_empty() {
            return Err("This folder has no shareable entries.");
        }
        names.sort_by_cached_key(Child::label);
        Ok(names)
    }
}
