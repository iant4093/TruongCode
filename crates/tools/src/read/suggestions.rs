//! Optional recovery on a missing agent read. A granted filename never
//! authorizes listing its parent or disclosing any other path. Only a unique
//! spelling equivalent can be opened, and it needs a separate approval.

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use opencode_core::{normalize_path, PermissionAction, ToolContext, ToolError};
use std::path::Path;
use tokio::fs;

use super::alternate::{self, Found, Policies};
use crate::path_guard::{guard_workspace_path, DenyFilter, GuardedPath};

const MAX_COMPONENTS: usize = 24;
pub(super) const MAX_ENTRIES: usize = 512;
const MAX_RESULTS: usize = 3;
const MAX_IGNORE_BYTES: usize = 32 * 1024;
const MAX_IGNORE_LINES: usize = 512;

pub(super) async fn missing(
    ctx: &ToolContext,
    requested: &GuardedPath,
    target: &str,
    recover: bool,
) -> Result<Found, ToolError> {
    let mut names = Vec::new();
    let result = nearby(ctx, requested, recover, &mut names).await;
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    result.ok_or_else(|| {
        if names.is_empty() {
            ToolError::NotFound(target.to_owned())
        } else {
            ToolError::NotFound(format!(
                "{target}\nDid you mean one of these?\n{}",
                names.join("\n")
            ))
        }
    })
}

pub(super) fn visible(name: &str) -> bool {
    !name.starts_with('.')
        && !name.contains(|c:char| c.is_control() || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'))
        && !name.contains('\\')
        && name.len() <= 255
}

async fn allowed(ctx: &ToolContext, path: &Path) -> bool {
    !ctx.cancel.is_cancelled()
        && ctx
            .check_permission(PermissionAction::Read, normalize_path(path))
            .await
            .is_ok()
}

// Reject links on the entire path below the workspace, even internal aliases.
// A path-scoped grant for the missing name must not reveal a different subtree.
pub(super) async fn unchanged(ctx: &ToolContext, path: &Path) -> bool {
    let Some(input) = path.to_str() else {
        return false;
    };
    let Ok(guarded) = guard_workspace_path(ctx, input) else {
        return false;
    };
    let Ok(filter) = DenyFilter::new(ctx, PermissionAction::Read) else {
        return false;
    };
    if filter.blocked(&guarded) {
        return false;
    }
    let Ok(root) = fs::canonicalize(&ctx.workspace_root).await else {
        return false;
    };
    let Ok(relative) = path.strip_prefix(&ctx.workspace_root) else {
        return false;
    };
    guarded.canonical == root.join(relative)
}

async fn nearby(
    ctx: &ToolContext,
    requested: &GuardedPath,
    recover: bool,
    names: &mut Vec<String>,
) -> Option<Found> {
    let relative = requested.logical.strip_prefix(&ctx.workspace_root).ok()?;
    if relative.components().count() > MAX_COMPONENTS || relative.as_os_str().len() > 2048 {
        return None;
    }
    let mut parent = ctx.workspace_root.clone();
    let mut missing = relative.iter();
    let wanted = loop {
        let name = missing.next()?.to_str()?;
        if !visible(name) || ctx.cancel.is_cancelled() {
            return None;
        }
        let path = parent.join(name);
        match fs::symlink_metadata(&path).await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break name,
            Ok(meta) if meta.is_dir() => parent = path,
            _ => return None,
        }
    };
    let folders_only = missing.next().is_some();
    if !allowed(ctx, &parent).await || !unchanged(ctx, &parent).await {
        return None;
    }
    let mut policies = Policies::default();
    let rules = ignore_rules(ctx, &parent, &mut policies).await?;
    if !unchanged(ctx, &parent).await {
        return None;
    }
    let mut entries = fs::read_dir(&parent).await.ok()?;
    let mut ranked = Vec::new();
    let equivalent = (recover && !folders_only).then(|| alternate::key(wanted));
    let mut candidate = None;
    let wanted = wanted.to_lowercase();
    for _ in 0..MAX_ENTRIES {
        if ctx.cancel.is_cancelled() {
            return None;
        }
        let Some(entry) = entries.next_entry().await.ok()? else {
            break;
        };
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        // Count all equivalent names *before* any filtering. A hidden,
        // ignored or denied second name cannot make the first one unique.
        if equivalent
            .as_ref()
            .is_some_and(|key| alternate::key(&name) == *key)
        {
            if candidate.replace(entry.path()).is_some() {
                return None;
            }
            continue;
        }
        if !visible(&name) {
            continue;
        }
        let Some(rank) = score(&wanted, &name.to_lowercase()) else {
            continue;
        };
        let Ok(kind) = entry.file_type().await else {
            continue;
        };
        if !kind.is_dir() && (folders_only || !kind.is_file()) {
            continue;
        }
        let path = entry.path();
        if rules
            .iter()
            .any(|rule| rule.matched(&path, kind.is_dir()).is_ignore())
        {
            continue;
        }
        ranked.push((rank, path, kind.is_dir()));
    }
    if let Some(path) = candidate {
        if entries.next_entry().await.ok()?.is_some()
            || rules.iter().any(|r| {
                r.matched(&path, false).is_ignore()
                    || r.matched(&requested.logical, false).is_ignore()
            })
        {
            return None;
        }
        drop(entries);
        return alternate::authorize(ctx, requested, &path, &policies).await;
    }
    ranked.sort_unstable();
    for (_, path, dir) in ranked.into_iter().take(MAX_RESULTS) {
        if !unchanged(ctx, &path).await
            || !allowed(ctx, &path).await
            || !unchanged(ctx, &path).await
        {
            continue;
        }
        let Ok(kind) = fs::symlink_metadata(&path).await else {
            continue;
        };
        if (dir && kind.is_dir()) || (!dir && kind.is_file()) {
            let shown = path.strip_prefix(&ctx.working_dir).unwrap_or(&path);
            let name = normalize_path(shown);
            if name.len() <= 2048 {
                names.push(if dir { format!("{name}/") } else { name });
            }
        }
    }
    None
}

// Bound ignore-file inputs as well as the directory walk. On an unreadable,
// oversized or malformed policy, suppress hints rather than guessing.
async fn ignore_rules(
    ctx: &ToolContext,
    parent: &Path,
    policies: &mut Policies,
) -> Option<Vec<Gitignore>> {
    let mut rules: Vec<Gitignore> = Vec::new();
    let root = fs::canonicalize(&ctx.workspace_root).await.ok()?;
    let mut bytes = MAX_IGNORE_BYTES;
    let mut lines = MAX_IGNORE_LINES;
    let mut dir = ctx.workspace_root.clone();
    let relative = parent.strip_prefix(&dir).ok()?;
    for component in std::iter::once(std::ffi::OsStr::new("")).chain(relative.iter()) {
        dir.push(component);
        if rules.iter().any(|r| r.matched(&dir, true).is_ignore()) {
            return None;
        }
        for file in [".ignore", ".gitignore", ".git/info/exclude"] {
            let path = dir.join(file);
            if !unchanged(ctx, &path).await {
                return None;
            }
            let info = match fs::symlink_metadata(&path).await {
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    policies.record(path, None);
                    continue;
                }
                other => other.ok()?,
            };
            policies.record(path.clone(), Some(&info));
            if !info.is_file()
                || info.len() > bytes as u64
                || !allowed(ctx, &path).await
                || !unchanged(ctx, &path).await
            {
                return None;
            }
            let canonical = root.join(path.strip_prefix(&ctx.workspace_root).ok()?);
            let body = super::source::bounded(&root, &canonical, bytes)
                .await
                .ok()?;
            if ctx.cancel.is_cancelled() || !unchanged(ctx, &path).await {
                return None;
            }
            bytes = bytes.checked_sub(body.len())?;
            let mut builder = GitignoreBuilder::new(&dir);
            for line in std::str::from_utf8(&body).ok()?.lines() {
                lines = lines.checked_sub(1)?;
                builder.add_line(None, line).ok()?;
            }
            rules.push(builder.build().ok()?);
        }
    }
    Some(rules)
}

fn score(wanted: &str, candidate: &str) -> Option<u8> {
    if wanted == candidate {
        return Some(0);
    }
    let left = Path::new(wanted).file_stem()?.to_str()?;
    let right = Path::new(candidate).file_stem()?.to_str()?;
    if left == right {
        return Some(1);
    }
    if left.chars().count().min(right.chars().count()) >= 3 {
        // Prefer a match for the whole requested stem over a shorter fragment.
        if right.contains(left) {
            return Some(2);
        }
        if left.contains(right) {
            return Some(3);
        }
    }
    let length = left.chars().count();
    let limit = if length < 5 { 1 } else { 2 };
    if !(3..=96).contains(&length) || length.abs_diff(right.chars().count()) > limit {
        return None;
    }
    // Two-row Levenshtein, stopping early if every prefix is too far away.
    let chars: Vec<_> = left.chars().collect();
    let mut previous: Vec<_> = (0..=length).collect();
    let mut current = vec![0; length + 1];
    for (i, a) in right.chars().enumerate() {
        current[0] = i + 1;
        for (j, b) in chars.iter().enumerate() {
            current[j + 1] = (current[j] + 1)
                .min(previous[j + 1] + 1)
                .min(previous[j] + usize::from(a != *b));
        }
        if current.iter().all(|n| *n > limit) {
            return None;
        }
        std::mem::swap(&mut previous, &mut current);
    }
    (previous[length] <= limit).then_some(4)
}
