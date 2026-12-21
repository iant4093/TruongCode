//! Git review displays link text without following the target.
use super::{validate_relative_path, MAX_REVIEW_UNTRACKED_READ};
use crate::guarded_file;
pub(super) use guarded_file::Contents;
use std::path::Path;

pub(super) fn read(root: &Path, relative: &str) -> Option<Contents> {
    let path = validate_relative_path(relative).ok()?;
    if path
        .components()
        .any(|item| item.as_os_str().eq_ignore_ascii_case(".git"))
    {
        return None;
    }
    guarded_file::read_with_links(root, &path, MAX_REVIEW_UNTRACKED_READ)
}
