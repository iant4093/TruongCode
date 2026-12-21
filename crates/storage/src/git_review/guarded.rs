//! Workspace review for clients that must enforce per-file read policy.
//! Name discovery stays internal. No denied endpoint goes into a patch,
//! per-file stat, untracked read, public result or error.
use super::*;

pub(super) type Policy<'a> = Option<&'a dyn Fn(&str) -> bool>;

fn unavailable() -> SnapshotError {
    SnapshotError::Other("Cannot verify the selected Git changes.".to_owned())
}

pub(super) fn root(policy: Policy<'_>) -> Result<(), SnapshotError> {
    if policy.is_some_and(|check| !check(".")) {
        return Err(unavailable());
    }
    Ok(())
}

pub(super) fn allowed(policy: Policy<'_>, path: &str, old: Option<&str>) -> bool {
    policy.is_none_or(|check| check(path) && old.is_none_or(check))
}

/// Read visible changes only. The policy receives "." before repository
/// discovery, then workspace-relative paths including both sides of renames.
/// Git must enumerate names to discover the candidates. Only permitted
/// changes get file data and statistics. Refs and diagnostic text stay local.
pub fn review_git_changes_guarded(
    workspace_root: &Path,
    session_id: Uuid,
    source: ReviewSource,
    base: Option<&str>,
    allow_path: impl Fn(&str) -> bool,
) -> Result<SessionReview, SnapshotError> {
    let policy: Policy<'_> = Some(&allow_path);
    root(policy)?;
    let mut result = run_review(
        workspace_root,
        session_id,
        source,
        base,
        GitReviewOptions::default(),
        policy,
    )
    .map_err(|_| unavailable())?;
    root(policy)?;
    result.label = None;
    result.base = None;
    result.bases.clear();
    result.current_branch = None;
    result
        .files
        .retain(|file| allowed(policy, &file.path, file.old_path.as_deref()));
    result.totals = review_totals(&result.files, result.totals.truncated);
    Ok(result)
}

/// Keep literal pathspec groups below Windows' command line limit, never
/// separating rename endpoints. Empty selections must not become "-- .".
pub(super) fn stats(
    runner: &GitRunner,
    args: &[&str],
    entries: &[StatusEntry],
    policy: Policy<'_>,
    truncated: &mut bool,
) -> Result<HashMap<String, NumstatEntry>, SnapshotError> {
    let mut stats = HashMap::new();
    let mut rest = entries;
    while !rest.is_empty() {
        root(policy)?;
        let mut batch = args.to_vec();
        let mut room = 12 * 1024;
        let mut taken = 0;
        for item in rest {
            let endpoints = item.old_path.iter().chain(std::iter::once(&item.path));
            let size = endpoints
                .clone()
                .map(|s| s.len() + runner.prefix.len() + 4)
                .sum::<usize>();
            if size > room {
                break;
            }
            room -= size;
            taken += 1;
            if allowed(policy, &item.path, item.old_path.as_deref()) {
                batch.extend(endpoints.map(String::as_str));
            }
        }
        if taken == 0 {
            return Err(unavailable());
        }
        rest = &rest[taken..];
        if batch.len() == args.len() {
            continue;
        }
        let out = runner.run_output(&batch, MAX_REVIEW_GIT_LIST_BYTES)?;
        if !out.success && !out.truncated {
            return Err(unavailable());
        }
        *truncated |= out.truncated;
        stats.extend(parse_numstat(&out.stdout)?);
    }
    Ok(stats)
}

/// A pathspec can resolve to a directory after the initial listing.
pub(super) fn exact_patch(bytes: &[u8], path: &str, old: Option<&str>) -> bool {
    let expected = format!("diff --git a/{} b/{path}\n", old.unwrap_or(path));
    bytes.starts_with(expected.as_bytes())
        && !bytes[expected.len()..]
            .split(|&c| c == b'\n')
            .any(|line| line.starts_with(b"diff --git "))
}
