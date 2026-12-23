//! Optional discovery of names in a project skill. The registry supplies
//! the directory. The model chooses only a skill ID, never a raw path.
use super::{escape_text, SkillInfo};
use crate::{
    file_io::{linked, Directory},
    path_guard::{guard_workspace_path, protected_component, DenyFilter},
    search,
};
use opencode_core::{normalize_path, PermissionAction, ToolContext, ToolError, ToolOutput};
use std::{collections::BTreeSet, fs, path::Path};

const SAMPLE: usize = 10;
const ENTRIES: usize = 512;
const MAX_NAME: usize = 256;
const CHANGED: &str = "The project skill folder is no longer available.";

fn eligible(name: &str) -> bool {
    let unsafe_char = |ch: char| {
        ch.is_control()
            || matches!(ch, '\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}')
    };
    !name.starts_with('.')
        && name.len() <= MAX_NAME
        && !protected_component(name)
        && !name.eq_ignore_ascii_case("SKILL.md")
        && !name.contains(['\\', ':'])
        && !name.chars().any(unsafe_char)
}

// Check every component beneath the workspace. A skill folder may not
// redirect into another project directory even if both are readable.
fn current(ctx: &ToolContext, manifest: &Path) -> bool {
    let Ok(parts) = manifest.strip_prefix(&ctx.workspace_root) else {
        return false;
    };
    if parts.components().count() < 2 || manifest.file_name().is_none_or(|name| name != "SKILL.md")
    {
        return false;
    }
    let mut path = ctx.workspace_root.clone();
    for part in parts.components() {
        let std::path::Component::Normal(name) = part else {
            return false;
        };
        path.push(name);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            return false;
        };
        let valid_kind = if path == manifest {
            meta.is_file()
        } else {
            meta.is_dir()
        };
        if linked(&meta) || !valid_kind {
            return false;
        }
    }
    true
}

// Keep the approved root open. Windows' Directory already pins the whole
// ancestor chain without delete sharing. Unix additionally needs an inode
// comparison because an open directory may still move during approval.
#[cfg(unix)]
fn unchanged(pin: &Directory, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (pin.descriptor().metadata(), fs::symlink_metadata(path)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

#[cfg(windows)]
fn unchanged(pin: &Directory, path: &Path) -> bool {
    pin.path() == path
}

pub(super) async fn sample(ctx: &ToolContext, skill: &SkillInfo) -> Result<String, ToolError> {
    let invalid = || ToolError::InvalidInput(CHANGED.into());
    let manifest = skill.path.clone();
    let directory = manifest
        .parent()
        .and_then(Path::to_str)
        .ok_or_else(invalid)?;
    if !current(ctx, &manifest) {
        return Err(invalid());
    }
    let guarded =
        guard_workspace_path(ctx, manifest.to_str().ok_or_else(invalid)?).map_err(|_| invalid())?;
    let action = PermissionAction::Read;
    if DenyFilter::new(ctx, action)?.blocked(&guarded) {
        return Err(ToolError::PermissionDenied {
            action,
            target: format!("skill:{}", skill.id),
        });
    }
    let pin =
        Directory::open(guarded.canonical.parent().ok_or_else(invalid)?).map_err(|_| invalid())?;
    let output = search::run(
        ctx,
        action,
        Some(directory.to_owned()),
        move |root, ctx, filter| {
            if !unchanged(&pin, &root.canonical)
                || !current(&ctx, &manifest)
                || guarded.canonical.parent() != Some(root.canonical.as_path())
            {
                return Err(invalid());
            }
            let cancel = ctx.cancel.clone();
            let walk = search::Options::default()
                .walker_filtered(&root, filter, move |entry| {
                    !cancel.is_cancelled()
                        && entry.file_name().to_str().is_some_and(eligible)
                        && !entry.path_is_symlink()
                        && fs::symlink_metadata(entry.path()).is_ok_and(|m| !linked(&m))
                })
                .parents(false)
                .max_depth(Some(6))
                .build();
            let mut names = BTreeSet::new();
            for item in walk.take(ENTRIES + 1) {
                if ctx.cancel.is_cancelled() {
                    return Err(ToolError::Cancelled);
                }
                let Ok(entry) = item else { continue };
                if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                    continue;
                }
                let path = entry.path();
                let Ok(relative) = path.strip_prefix(&root.logical) else {
                    continue;
                };
                let Some(raw) = path.to_str() else { continue };
                if !guard_workspace_path(&ctx, raw)
                    .is_ok_and(|file| file.canonical == root.canonical.join(relative))
                {
                    continue;
                }
                let name = normalize_path(relative);
                if escape_text(&name).len() <= MAX_NAME {
                    names.insert(name);
                    if names.len() > SAMPLE {
                        names.pop_last();
                    }
                }
            }
            if !unchanged(&pin, &root.canonical)
                || !current(&ctx, &manifest)
                || guard_workspace_path(&ctx, &normalize_path(&manifest)).ok() != Some(guarded)
            {
                return Err(invalid());
            }
            if ctx.cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            let mut block =
                String::from("\nSupporting files (sample, relative to this skill):\n<skill_files>");
            for name in names {
                block.push_str(&format!("<file>{}</file>", escape_text(&name)));
            }
            block.push_str("</skill_files>");
            Ok(ToolOutput::text(block))
        },
    )
    .await?;
    Ok(output.content)
}
