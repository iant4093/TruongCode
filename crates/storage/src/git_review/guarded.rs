//! Workspace review for clients that must enforce per-file read policy.
//! Name discovery stays internal. No denied endpoint goes into a patch,
//! per-file stat, untracked read, public result or error.
use super::*;

#[path = "authorized.rs"]
mod authorized;
pub use authorized::{review_committed_changes_guarded, CommittedRevision};

pub(super) type Policy<'a> = Option<&'a dyn Fn(&str) -> bool>;

pub(super) fn unavailable() -> SnapshotError {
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
    let result = run_review(
        workspace_root,
        session_id,
        source,
        base,
        GitReviewOptions::default(),
        policy,
    )
    .map_err(|_| unavailable())?;
    finish(result, policy)
}

pub(super) fn finish(
    mut result: SessionReview,
    policy: Policy<'_>,
) -> Result<SessionReview, SnapshotError> {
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

/// An approved ref observed in a particular checkout. Keep the full object
/// IDs and HEAD identity private. No caller can supply a revision expression.
#[derive(Clone, PartialEq, Eq)]
pub struct GitReviewBase {
    reference: String,
    commit: String,
    checkout: Arc<Checkout>,
}

#[derive(PartialEq, Eq)]
struct Checkout {
    workspace: PathBuf,
    prefix: String,
    head: String,
    branch: Option<String>,
}

const LOCAL: &str = "refs/heads/";
const REMOTE: &str = "refs/remotes/";

fn permitted_ref(reference: &str, allow: &dyn Fn(&str) -> bool) -> bool {
    let Some(name) = reference
        .strip_prefix(LOCAL)
        .or_else(|| reference.strip_prefix(REMOTE))
    else {
        return false;
    };
    !name.is_empty()
        && name.len() <= MAX_REVIEW_BASE_LABEL_CHARS
        && name.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with(['.', '-'])
                && !part.ends_with(['.', ' '])
                && !part.ends_with(".lock")
                && !part.contains("..")
                && part
                    .chars()
                    .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.' | '+'))
        })
        && allow(reference)
}

fn checkout(repo: &RepoContext, allow: &dyn Fn(&str) -> bool) -> Result<Checkout, SnapshotError> {
    root(Some(allow))?;
    let head = head_commit(&repo.runner)?.ok_or_else(unavailable)?;
    let symbolic = repo
        .runner
        .run_output(&["symbolic-ref", "--quiet", "HEAD"], 4096)?;
    if symbolic.truncated {
        return Err(unavailable());
    }
    let branch = if symbolic.success {
        let name = std::str::from_utf8(&symbolic.stdout)
            .map_err(|_| unavailable())?
            .trim_end_matches(['\n', '\r']);
        if !name.starts_with(LOCAL) || !permitted_ref(name, allow) {
            return Err(unavailable());
        }
        Some(name.to_owned())
    } else if symbolic.stderr.is_empty() {
        None
    } else {
        return Err(unavailable());
    };
    Ok(Checkout {
        workspace: repo.workspace.clone(),
        prefix: repo.runner.prefix.clone(),
        head,
        branch,
    })
}

fn ref_args(scope: &str) -> [&str; 5] {
    [
        "for-each-ref",
        "--sort=refname",
        "--count=256",
        "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(symref)",
        scope,
    ]
}

/// Check complete argument patterns in addition to the operation-level
/// policy. Use the very same enumeration arguments as the metadata reader.
pub fn git_base_commands_allowed(
    selected: Option<&GitReviewBase>,
    allow: impl Fn(&str) -> bool,
) -> bool {
    [
        "git rev-parse --show-toplevel",
        "git config --local --no-includes --null --name-only --list",
        &super::isolation::text_command(),
        "git rev-parse --verify --quiet --end-of-options HEAD^{commit}",
        "git symbolic-ref --quiet HEAD",
    ]
    .into_iter()
    .all(&allow)
        && [LOCAL, REMOTE]
            .into_iter()
            .all(|scope| allow(&format!("git {}", ref_args(scope).join(" "))))
        && selected.is_none_or(|base| {
            allow(&format!(
                "git rev-parse --verify --quiet --end-of-options {}^{{commit}}",
                base.commit
            )) && allow(&format!("git merge-base {} HEAD", base.commit))
                && allow(&format!(
                    "git merge-base {} {}",
                    base.commit, base.checkout.head
                ))
        })
}

/// Only static namespace arguments reach Git. A candidate cannot become
/// a command-line option. Exclude symbolic aliases (including remote HEAD),
/// malformed records, non-commit refs and names denied by the caller.
fn candidates(
    repo: &RepoContext,
    scope: &str,
    owner: Arc<Checkout>,
    allow: &dyn Fn(&str) -> bool,
) -> Result<Vec<GitReviewBase>, SnapshotError> {
    list_references(repo, scope, owner, allow, false)
}

fn list_references(
    repo: &RepoContext,
    scope: &str,
    owner: Arc<Checkout>,
    allow: &dyn Fn(&str) -> bool,
    include_current: bool,
) -> Result<Vec<GitReviewBase>, SnapshotError> {
    root(Some(allow))?;
    let output = repo.runner.run_output(&ref_args(scope), 256 * 1024)?;
    if !output.success || output.truncated {
        return Err(unavailable());
    }
    let mut items = Vec::new();
    for line in output.stdout.split(|ch| *ch == b'\n') {
        let Ok(line) = std::str::from_utf8(line) else {
            continue;
        };
        let mut fields = line.trim_end_matches('\r').split('\0');
        let (Some(name), Some(oid), Some("commit"), Some(""), None) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            continue;
        };
        if !name.starts_with(scope)
            || !is_hex_oid(oid)
            || (!include_current && owner.branch.as_deref() == Some(name))
            || !permitted_ref(name, allow)
        {
            continue;
        }
        items.push(GitReviewBase {
            reference: name.into(),
            commit: oid.into(),
            checkout: owner.clone(),
        });
        if !include_current && items.len() >= MAX_REVIEW_BASES {
            break;
        }
    }
    root(Some(allow))?;
    Ok(items)
}

/// List up to 50 local and 50 remote-tracking branches from existing local
/// metadata. The policy must approve "." before discovery and the full
/// reference name before it is retained. No file diffs or network requests.
pub fn review_git_bases_guarded(
    workspace_root: &Path,
    allow: impl Fn(&str) -> bool,
) -> Result<Vec<GitReviewBase>, SnapshotError> {
    root(Some(&allow))?;
    let repo = detect_repo(workspace_root, Instant::now() + MAX_REVIEW_GIT_TIME)
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)?;
    let owner = Arc::new(checkout(&repo, &allow).map_err(|_| unavailable())?);
    let mut bases = candidates(&repo, LOCAL, owner.clone(), &allow).map_err(|_| unavailable())?;
    bases.extend(candidates(&repo, REMOTE, owner.clone(), &allow).map_err(|_| unavailable())?);
    if checkout(&repo, &allow).map_err(|_| unavailable())? != *owner {
        return Err(unavailable());
    }
    Ok(bases)
}

impl GitReviewBase {
    /// Full approved ref name for display and rechecking the access policy.
    pub fn reference(&self) -> &str {
        &self.reference
    }

    /// Re-evaluate visibility without running Git. Includes the checkout's
    /// current branch so a newly protected name cannot be carried forward.
    pub fn permitted(&self, allow: impl Fn(&str) -> bool) -> bool {
        allow(".")
            && permitted_ref(&self.reference, &allow)
            && self
                .checkout
                .branch
                .as_deref()
                .is_none_or(|branch| permitted_ref(branch, &allow))
    }

    fn verify(
        &self,
        repo: &RepoContext,
        allow: &dyn Fn(&str) -> bool,
    ) -> Result<(), SnapshotError> {
        let scope = if self.reference.starts_with(LOCAL) {
            LOCAL
        } else {
            REMOTE
        };
        if !self.permitted(allow)
            || checkout(repo, allow)? != *self.checkout
            || !candidates(repo, scope, self.checkout.clone(), allow)?.contains(self)
        {
            return Err(unavailable());
        }
        Ok(())
    }

    /// Compare the pinned commit only after verifying the selected ref,
    /// checkout, and HEAD. Reject movement during the read and strip all
    /// metadata using the same guarded path as an automatic comparison.
    pub fn review_guarded(
        &self,
        workspace_root: &Path,
        session_id: Uuid,
        allow_ref: impl Fn(&str) -> bool,
        allow_path: impl Fn(&str) -> bool,
    ) -> Result<SessionReview, SnapshotError> {
        self.compare(
            workspace_root,
            session_id,
            ReviewSource::Branch,
            allow_ref,
            allow_path,
        )
    }

    /// Compare only committed changes against the exact selected ref.
    /// The same ref and checkout must be authorized at both boundaries.
    pub fn review_committed_guarded(
        &self,
        workspace_root: &Path,
        session_id: Uuid,
        allow_ref: impl Fn(&str) -> bool,
        allow_path: impl Fn(&str) -> bool,
    ) -> Result<SessionReview, SnapshotError> {
        self.compare(
            workspace_root,
            session_id,
            ReviewSource::Committed,
            allow_ref,
            allow_path,
        )
    }

    fn compare(
        &self,
        workspace_root: &Path,
        session_id: Uuid,
        source: ReviewSource,
        allow_ref: impl Fn(&str) -> bool,
        allow_path: impl Fn(&str) -> bool,
    ) -> Result<SessionReview, SnapshotError> {
        let policy: Policy<'_> = Some(&allow_path);
        root(policy)?;
        if !self.permitted(&allow_ref) {
            return Err(unavailable());
        }
        let repo = detect_repo(workspace_root, Instant::now() + MAX_REVIEW_GIT_TIME)
            .map_err(|_| unavailable())?
            .ok_or_else(unavailable)?;
        self.verify(&repo, &allow_ref).map_err(|_| unavailable())?;
        root(policy)?;
        let review = review_in_repo(
            &repo,
            session_id,
            source,
            Some(&self.commit),
            GitReviewOptions::default(),
            policy,
        )
        .map_err(|_| unavailable())?;
        self.verify(&repo, &allow_ref).map_err(|_| unavailable())?;
        finish(review, policy)
    }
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
        let (parsed, omitted) = parse_numstat(&out.stdout, out.truncated)?;
        *truncated |= omitted;
        stats.extend(parsed);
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
