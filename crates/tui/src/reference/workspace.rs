//! One explicit CLI line selection, scoped to the invoking workspace.
//! A missing or invalid range never falls back to the entire file.
use super::{
    checked_context, lines, open, valid_component, validate_user_path, verify, ConfigPaths,
    LocalContext, Policy, Selection, MAX_CONTEXT_BYTES, STALE, TOO_LARGE, UNSUPPORTED,
};
use std::path::Path;

const USAGE: &str =
    "Use a workspace file and a closed range, such as src/main.rs#7 or src/main.rs#7-12.";

pub(crate) fn read_excerpt(
    paths: &ConfigPaths,
    spec: &str,
    budget: usize,
) -> Result<LocalContext, &'static str> {
    if spec.len() > 2048 {
        return Err(USAGE);
    }
    let (name, suffix) = spec.rsplit_once('#').ok_or(USAGE)?;
    let range = lines::closed(suffix).map_err(|_| USAGE)?;
    #[cfg(windows)]
    let name = name.replace('\\', "/");
    if name.split('/').count() > 64 || !name.split('/').all(valid_component) {
        return Err(USAGE);
    }
    if budget == 0 {
        return Err(TOO_LARGE);
    }
    let base = &paths.workspace_root;
    validate_user_path(base).map_err(|_| UNSUPPORTED)?;
    if !base.is_absolute() || base.parent().is_none() {
        return Err(UNSUPPORTED);
    }
    let relative = Path::new(&name);
    let label = relative.file_name().and_then(|s| s.to_str()).ok_or(USAGE)?;
    let inspect = || Selection::inspect(base, relative, false, &Policy::new(paths, None)?);
    let selection = inspect()?;
    let file = open(&selection.path, false).map_err(|_| STALE)?;
    let confirm = || verify(&selection.path, &file, selection.target).map_err(|_| STALE);
    confirm()?;
    let bytes =
        crate::cli::attachments::read_opened(&file, MAX_CONTEXT_BYTES).map_err(|_| UNSUPPORTED)?;
    let text = String::from_utf8(bytes).map_err(|_| UNSUPPORTED)?;
    let source = LocalContext::file(label, text).map_err(|_| UNSUPPORTED)?;
    confirm()?;
    if inspect()? != selection {
        return Err(STALE);
    }
    let (excerpt, _) = checked_context(paths, spec, Some(range), source, budget)?;
    Ok(excerpt)
}
