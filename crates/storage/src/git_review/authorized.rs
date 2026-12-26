//! Authorized commit comparisons for clients that display their base.
//! Resolve exact local ref identities. Only the checked labels cross the
//! display boundary. The separate revision proof stays in the native host.
use super::*;

/// Opaque, native-only identity for revalidating a commit review. Equal
/// patch text is insufficient if the checkout, HEAD or base has moved.
#[derive(Clone, PartialEq, Eq)]
pub struct CommittedRevision(GitReviewBase);

impl CommittedRevision {
    /// Recheck the selected and current refs against a fresh display or
    /// draft policy. A later export also requires an identical fresh read.
    pub fn permitted(&self, allow: impl Fn(&str) -> bool) -> bool {
        self.0.permitted(allow)
    }
}

struct Selection {
    target: GitReviewBase,
    label: String,
    choices: Vec<String>,
}

fn short_name(name: &str) -> Option<&str> {
    name.strip_prefix(LOCAL)
        .or_else(|| name.strip_prefix(REMOTE))
}

fn select(
    repo: &RepoContext,
    requested: Option<&str>,
    allow: &dyn Fn(&str) -> bool,
) -> Result<Selection, SnapshotError> {
    let owner = Arc::new(checkout(repo, allow)?);
    let expression = match requested {
        Some(label) => label.to_owned(),
        None => inspect_repo(&repo.runner)
            .default_base
            .ok_or_else(unavailable)?,
    };
    if expression.is_empty()
        || expression.trim() != expression
        || expression.chars().any(char::is_control)
    {
        return Err(unavailable());
    }
    // A short name can identify two branches. Count both even when policy
    // hides one, so denial never silently retargets the requested base.
    let full = expression.starts_with("refs/");
    let candidates = std::cell::Cell::new(0usize);
    let matches = |name: &str| {
        if full {
            name == expression
        } else {
            short_name(name) == Some(expression.as_str())
        }
    };
    let gate = |name: &str| {
        if name != "." && matches(name) {
            candidates.set(candidates.get() + 1);
        }
        allow(name)
    };
    let mut refs = list_references(repo, LOCAL, owner.clone(), &gate, true)?;
    refs.extend(list_references(repo, REMOTE, owner.clone(), &gate, true)?);
    if candidates.get() != 1 || checkout(repo, allow)? != *owner {
        return Err(unavailable());
    }
    let target = refs
        .iter()
        .find(|item| matches(item.reference()))
        .ok_or_else(unavailable)?
        .clone();
    let mut choices = vec![expression.clone()];
    for item in &refs {
        if choices.len() >= MAX_REVIEW_BASES {
            break;
        }
        if item == &target || !item.permitted(allow) {
            continue;
        }
        let name = short_name(item.reference()).ok_or_else(unavailable)?;
        let ambiguous = refs
            .iter()
            .any(|other| other != item && short_name(other.reference()) == Some(name));
        choices.push(if ambiguous || name.starts_with("refs/") {
            item.reference().to_owned()
        } else {
            name.to_owned()
        });
    }
    Ok(Selection {
        target,
        label: expression,
        choices,
    })
}

/// Compare only committed changes with a named branch or the repository's
/// default. Path and ref callbacks receive "." before discovery. The ref
/// policy additionally receives fully qualified branch names, the path
/// policy receives workspace-relative changes including rename endpoints.
/// The command policy receives Git base commands, including the merge
/// base invocation with the selected commit IDs.
/// The returned metadata names only permitted refs. Re-run this operation
/// and compare its revision as well as its review before exporting.
pub fn review_committed_changes_guarded(
    root_path: &Path,
    session_id: Uuid,
    base: Option<&str>,
    options: GitReviewOptions,
    allow_path: impl Fn(&str) -> bool,
    allow_ref: impl Fn(&str) -> bool,
    allow_command: impl Fn(&str) -> bool,
) -> Result<(SessionReview, CommittedRevision), SnapshotError> {
    let policy: Policy<'_> = Some(&allow_path);
    root(policy)?;
    root(Some(&allow_ref))?;
    if !git_base_commands_allowed(None, &allow_command) {
        return Err(unavailable());
    }
    let repo = detect_repo(root_path, Instant::now() + MAX_REVIEW_GIT_TIME)
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)?;
    let before = select(&repo, base, &allow_ref).map_err(|_| unavailable())?;
    root(policy)?;
    if !before.target.permitted(&allow_ref)
        || !git_base_commands_allowed(Some(&before.target), &allow_command)
    {
        return Err(unavailable());
    }
    let raw = review_in_repo(
        &repo,
        session_id,
        ReviewSource::Committed,
        Some(&before.target.commit),
        options,
        policy,
    )
    .map_err(|_| unavailable())?;
    let mut review = finish(raw, policy)?;
    let after = select(&repo, base, &allow_ref).map_err(|_| unavailable())?;
    root(policy)?;
    if before.target != after.target
        || before.label != after.label
        || !after.target.permitted(&allow_ref)
        || !git_base_commands_allowed(Some(&after.target), &allow_command)
    {
        return Err(unavailable());
    }
    review.label = Some(format!("Commits vs {}", after.label));
    review.base = Some(after.label);
    review.bases = after.choices;
    review.current_branch = after
        .target
        .checkout
        .branch
        .as_deref()
        .and_then(short_name)
        .map(str::to_owned);
    Ok((review, CommittedRevision(after.target)))
}
