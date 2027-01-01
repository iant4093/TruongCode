//! Snapshot one approved local text folder. Collect only names until every
//! source has been approved. The same revision, redaction and storage checks
//! as inline files still apply after the snapshot.
use super::{check_names, content, invalid, run};
use crate::{
    file_io::{identity, open_source, Listing, SourceVersion},
    path_guard::{guard_workspace_path, protected_component, DenyFilter, GuardedPath},
};
use opencode_core::{PermissionAction, ToolContext, ToolError};
use std::{collections::BTreeMap, io::Read, path::Path};

type Files = BTreeMap<String, String>;
type Entries = BTreeMap<String, bool>;
const MAX_ENTRIES: usize = 512;
const MAX_FOLDERS: usize = 64;

pub(super) fn source(
    files: Option<Files>,
    directory: Option<String>,
) -> Result<(Files, Option<String>), ToolError> {
    let directory = directory.map(|value| {
        #[cfg(windows)]
        let value = value.replace('\\', "/");
        let name = value.strip_prefix("./").unwrap_or(&value);
        name.strip_suffix('/').unwrap_or(name).to_owned()
    });
    match (files, directory) {
        (Some(files), None) => Ok((files, None)),
        (None, Some(path)) if content::validate_path(&path).is_ok() => {
            Ok((Files::new(), Some(path)))
        }
        _ => Err(ToolError::InvalidArguments(
            "Invalid arguments: provide either files or one named relative project directory."
                .into(),
        )),
    }
}

fn changed() -> ToolError {
    ToolError::StaleFile("artifact source folder changed during review".into())
}

fn unsafe_source() -> ToolError {
    invalid("use a project folder containing only portable UTF-8 text files without links, special files, server manifests or protected names")
}

fn live(ctx: &ToolContext) -> Result<(), ToolError> {
    if ctx.cancel.is_cancelled() {
        Err(ToolError::Cancelled)
    } else {
        Ok(())
    }
}

fn resolve(ctx: &ToolContext, root: &Path, path: &str) -> Result<GuardedPath, ToolError> {
    live(ctx)?;
    let target = guard_workspace_path(ctx, path).map_err(|_| unsafe_source())?;
    // A working directory may be nested. Include it in the component
    // checks without treating a host alias of the workspace as a link.
    let relative = target
        .logical
        .strip_prefix(&ctx.workspace_root)
        .or_else(|_| target.logical.strip_prefix(root))
        .map_err(|_| unsafe_source())?;
    if relative.as_os_str().is_empty()
        || relative.iter().any(|part| {
            part.to_str()
                .is_none_or(|s| s.starts_with('.') || protected_component(s))
        })
        || root.join(relative) != target.canonical
    {
        return Err(unsafe_source());
    }
    Ok(target)
}

#[derive(PartialEq)]
struct Inventory {
    id: (u64, u64),
    children: Entries,
    count: usize,
}

fn listing(path: &Path, limit: usize) -> Result<Inventory, ToolError> {
    let directory = Listing::open(path).map_err(|_| unsafe_source())?;
    let mut children = Entries::new();
    let mut count = 0;
    for item in directory.entries_for_copy().map_err(|_| unsafe_source())? {
        count += 1;
        if count > limit {
            return Err(invalid("too many directory entries for one artifact"));
        }
        let (name, is_dir) = item.map_err(|_| unsafe_source())?;
        let name = name.into_string().map_err(|_| unsafe_source())?;
        if name.starts_with('.') || name.eq_ignore_ascii_case("node_modules") {
            continue;
        }
        // Validate the entry as a component before using it to join a path.
        content::validate_path(&name)?;
        if children.insert(name, is_dir).is_some() {
            return Err(changed());
        }
    }
    if !directory.current() {
        return Err(changed());
    }
    Ok(Inventory {
        id: directory.copy_identity().map_err(|_| changed())?,
        children,
        count,
    })
}

fn recheck(
    ctx: &ToolContext,
    root: &Path,
    policy: &DenyFilter,
    target: &GuardedPath,
) -> Result<(), ToolError> {
    let path = target.logical.to_str().ok_or_else(unsafe_source)?;
    if resolve(ctx, root, path)? != *target || policy.blocked(target) {
        return Err(changed());
    }
    Ok(())
}

struct Approved {
    folders: Vec<(GuardedPath, Inventory)>,
    files: BTreeMap<String, (GuardedPath, SourceVersion)>,
}

impl Approved {
    fn read(self, ctx: &ToolContext, root: &Path) -> Result<Files, ToolError> {
        let policy = DenyFilter::new(ctx, PermissionAction::Read)?;
        let mut files = Files::new();
        let mut remaining = content::MAX_TOTAL_BYTES;
        for (name, (target, approved)) in &self.files {
            recheck(ctx, root, &policy, target)?;
            let (mut file, version) =
                open_source(root, &target.canonical).map_err(|_| unsafe_source())?;
            if version != *approved {
                return Err(changed());
            }
            let id = identity(&file).map_err(|_| unsafe_source())?;
            let limit = remaining.min(content::MAX_FILE_BYTES) as u64;
            if version.len > limit {
                return Err(invalid(
                    "artifact limit is 64 KiB per file and 256 KiB per revision",
                ));
            }
            let mut body = String::new();
            Read::by_ref(&mut file)
                .take(limit + 1)
                .read_to_string(&mut body)
                .map_err(|_| unsafe_source())?;
            if body.len() as u64 != version.len || identity(&file).map_err(|_| changed())? != id {
                return Err(changed());
            }
            remaining -= body.len();
            files.insert(name.clone(), body);
        }
        // The user may have rebuilt or moved the output while reviewing.
        // Never record a partial directory or a mixture of changed files.
        let mut room = MAX_ENTRIES;
        for (folder, children) in self.folders {
            recheck(ctx, root, &policy, &folder)?;
            let now = listing(&folder.canonical, room)?;
            if now != children {
                return Err(changed());
            }
            room -= now.count;
        }
        for (target, version) in self.files.values() {
            recheck(ctx, root, &policy, target)?;
            if !version.current(root, &target.canonical) {
                return Err(changed());
            }
        }
        Ok(files)
    }
}

pub(super) async fn capture(
    ctx: &ToolContext,
    root: &Path,
    path: &str,
    destination: &str,
) -> Result<Files, ToolError> {
    let mut plan = Approved {
        folders: vec![],
        files: BTreeMap::new(),
    };
    let mut sources = BTreeMap::new();
    let mut pending = vec![(String::new(), path.to_string())];
    let mut remaining = MAX_ENTRIES;
    while let Some((prefix, source)) = pending.pop() {
        let folder = resolve(ctx, root, &source)?;
        folder.check_artifact_read(ctx).await?;
        live(ctx)?;
        let location = folder.canonical.clone();
        let inventory = run(move || listing(&location, remaining)).await?;
        remaining -= inventory.count;
        for (name, is_dir) in &inventory.children {
            let relative = format!("{prefix}{name}");
            content::validate_path(&relative)?;
            let child = format!("{path}/{relative}");
            if *is_dir {
                if pending.len() + plan.folders.len() + 1 >= MAX_FOLDERS {
                    return Err(invalid("too many folders for one artifact"));
                }
                pending.push((format!("{relative}/"), child));
            } else {
                if sources.len() >= content::MAX_FILES {
                    return Err(invalid("an artifact can contain at most 64 files"));
                }
                let target = resolve(ctx, root, &child)?;
                sources.insert(relative, target);
            }
        }
        plan.folders.push((folder, inventory));
    }
    if sources.is_empty() {
        return Err(invalid("no files in the artifact folder"));
    }
    check_names(ctx, destination, sources.keys(), PermissionAction::Edit)?;
    for (name, target) in sources {
        live(ctx)?;
        target.check_artifact_read(ctx).await?;
        live(ctx)?;
        // Record metadata only. No file content is read while another
        // source still awaits approval.
        let parent = root.to_path_buf();
        let reviewed = run(move || {
            let (file, version) =
                open_source(&parent, &target.canonical).map_err(|_| unsafe_source())?;
            identity(&file).map_err(|_| unsafe_source())?;
            Ok((target, version))
        })
        .await?;
        plan.files.insert(name, reviewed);
    }
    let ctx = ctx.clone();
    let root = root.to_path_buf();
    run(move || plan.read(&ctx, &root)).await
}
