//! Authorized Git comparisons for clients that display their base.
//! Resolve exact local ref identities. Only the checked labels cross the
//! display boundary. The separate revision proof stays in the native host.
use super::*;

#[path = "context.rs"]
mod context;

/// Opaque, native-only identity for the commits behind a comparison. Equal
/// patch text is insufficient if the checkout, HEAD or base has moved.
/// For a branch review, also compare the full snapshot for local changes.
#[derive(Clone)]
pub struct CommittedRevision {
    target: GitReviewBase,
    source: ReviewSource,
    requested: Option<String>,
    commands: Vec<String>,
    issued: GitReviewCommands,
}

// Equality proves the selected checkout and refs. The actual invocations
// (including transient Windows junction names) must pass a fresh policy
// check, and callers exporting a patch must also compare the entire review.
impl PartialEq for CommittedRevision {
    fn eq(&self, other: &Self) -> bool {
        self.target == other.target
            && self.source == other.source
            && self.requested == other.requested
            && self.commands == other.commands
    }
}

impl Eq for CommittedRevision {}

impl CommittedRevision {
    /// Recheck the selected and current refs against a fresh display or
    /// draft policy. A later export also requires an identical fresh read.
    pub fn permitted(&self, allow: impl Fn(&str) -> bool) -> bool {
        self.target.permitted(allow)
    }

    /// Match the original ref, commit and checkout in a newly loaded picker.
    pub fn matches_base(&self, candidate: &GitReviewBase) -> bool {
        &self.target == candidate
    }

    /// Recheck the exact discovery, listing and patch commands before display.
    pub fn commands_permitted(&self, allow: impl Fn(&str) -> bool) -> bool {
        git_base_commands_allowed(Some(&self.target), &allow)
            && self.commands.iter().all(|cmd| allow(cmd))
            && self.issued.permitted(allow)
    }

    /// Recheck the original selection and checkout after a dialog, without
    /// listing worktree changes. Supplement a full comparison before export.
    /// This check alone cannot detect local edits.
    pub fn current(
        &self,
        root: &Path,
        allow_ref: impl Fn(&str) -> bool,
        allow_command: impl Fn(&str) -> bool,
    ) -> bool {
        if !self.permitted(&allow_ref)
            || !self.commands_permitted(&allow_command)
            || !std::fs::canonicalize(root).is_ok_and(|path| path == self.target.checkout.workspace)
        {
            return false;
        }
        let commands = Commands::new(&allow_command);
        let Ok(Some(repo)) = detect_with_commands(
            &self.target.checkout.workspace,
            Instant::now() + MAX_REVIEW_GIT_TIME,
            Some(&commands),
        ) else {
            return false;
        };
        let Ok(Some(active)) = select(
            &repo,
            self.requested.as_deref(),
            self.source,
            &allow_ref,
            &allow_command,
        ) else {
            return false;
        };
        active.revision == *self
            && commands.finish().is_ok()
            && self.permitted(allow_ref)
            && self.commands_permitted(allow_command)
    }
}

struct Selection {
    revision: CommittedRevision,
    label: String,
    choices: Vec<String>,
}

fn short_name(name: &str) -> Option<&str> {
    name.strip_prefix(LOCAL)
        .or_else(|| name.strip_prefix(REMOTE))
}

fn discover_default(
    repo: &RepoContext,
    commands: &mut Vec<String>,
    allow_command: &dyn Fn(&str) -> bool,
) -> Result<String, SnapshotError> {
    // Discovery normally tolerates an absent remote or upstream.
    // A denied or truncated query must not change the selected base.
    let mut blocked = false;
    let metadata = inspect_with(&mut |args, cap| {
        let command = format!("git {}", args.join(" "));
        if blocked
            || command.len() > 4096
            || command.chars().any(char::is_control)
            || !allow_command(&command)
        {
            blocked = true;
            return Err(unavailable());
        }
        commands.push(command);
        let result = repo.runner.run_output(args, cap);
        blocked = !matches!(&result, Ok(output) if !output.truncated);
        result
    });
    if blocked {
        return Err(unavailable());
    }
    metadata.default_base.ok_or_else(unavailable)
}

fn select(
    repo: &RepoContext,
    requested: Option<&str>,
    source: ReviewSource,
    allow: &dyn Fn(&str) -> bool,
    allow_command: &dyn Fn(&str) -> bool,
) -> Result<Option<Selection>, SnapshotError> {
    let Some(owner) = read_checkout(repo, allow)? else {
        return Ok(None);
    };
    let owner = Arc::new(owner);
    let mut commands = Vec::new();
    if source == ReviewSource::Branch {
        commands.push(format!("git {}", WORKTREE_STATUS.join(" ")));
    }
    let expression = match requested {
        Some(label) => label.to_owned(),
        None => discover_default(repo, &mut commands, allow_command)?,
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
    let observe = |name: &str| {
        if matches(name) {
            candidates.set(candidates.get() + 1);
        }
    };
    let local = list_references(repo, LOCAL, owner.clone(), allow, true, observe)?;
    let remote = list_references(repo, REMOTE, owner.clone(), allow, true, observe)?;
    let complete = local.complete && remote.complete;
    if !full && !complete {
        return Err(unavailable());
    }
    let mut refs = local.items;
    refs.extend(remote.items);
    // A fully qualified ref beyond the listing cap is unambiguous. Limit the
    // extra lookup to that exact, authorized name and reject aliases.
    let targeted = candidates.get() == 0
        && ((!local.complete && expression.starts_with(LOCAL))
            || (!remote.complete && expression.starts_with(REMOTE)));
    if targeted {
        let command = ref_command(&expression);
        if !permitted_ref(&expression, allow) || !allow_command(&command) {
            return Err(unavailable());
        }
        commands.push(command);
        let exact = |name: &str| (name == "." || name == expression) && allow(name);
        let listed = list_references(repo, &expression, owner.clone(), &exact, true, observe)?;
        refs.extend(listed.items);
    }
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
        choices.push(if !complete || ambiguous || name.starts_with("refs/") {
            item.reference().to_owned()
        } else {
            name.to_owned()
        });
    }
    Ok(Some(Selection {
        revision: CommittedRevision {
            target,
            source,
            requested: requested.map(str::to_owned),
            commands,
            issued: GitReviewCommands(Arc::default()),
        },
        label: expression,
        choices,
    }))
}

/// Compare only committed changes with a named branch or the repository's
/// default. Path and ref callbacks receive "." before discovery. The ref
/// policy additionally receives fully qualified branch names, the path
/// policy receives workspace-relative changes including rename endpoints.
/// The command policy checks Git commands before execution and before
/// display. It receives operations, workspace and checkout spellings and
/// the complete hardened invocation, including approved file pathspecs.
/// The returned metadata names only permitted refs. Re-run this operation
/// and compare its revision as well as its review before exporting.
pub fn review_committed_changes_guarded<'a>(
    root_path: &Path,
    session_id: Uuid,
    base: Option<&str>,
    options: impl Into<GitReviewPage<'a>>,
    allow_path: impl Fn(&str) -> bool,
    allow_ref: impl Fn(&str) -> bool,
    allow_command: impl Fn(&str) -> bool,
) -> Result<(SessionReview, CommittedRevision), SnapshotError> {
    compare(
        root_path,
        session_id,
        Comparison::Committed(base),
        options.into(),
        allow_path,
        allow_ref,
        allow_command,
    )
}

/// Compare a checked branch base with the working tree, including local
/// edits and untracked files. The same ref, command and path requirements
/// as [`review_committed_changes_guarded`] apply. A missing or ambiguous
/// branch is unavailable, with no substitution of another ref or scope.
pub fn review_branch_changes_guarded<'a>(
    root_path: &Path,
    session_id: Uuid,
    base: Option<&str>,
    options: impl Into<GitReviewPage<'a>>,
    allow_path: impl Fn(&str) -> bool,
    allow_ref: impl Fn(&str) -> bool,
    allow_command: impl Fn(&str) -> bool,
) -> Result<(SessionReview, CommittedRevision), SnapshotError> {
    compare(
        root_path,
        session_id,
        Comparison::Branch(base),
        options.into(),
        allow_path,
        allow_ref,
        allow_command,
    )
}

impl GitReviewBase {
    /// Compare a pinned picker selection. Verify the original checkout,
    /// current HEAD and selected object before listing any changed files.
    pub fn comparison_guarded(
        &self,
        workspace_root: &Path,
        session_id: Uuid,
        source: ReviewSource,
        allow_ref: impl Fn(&str) -> bool,
        allow_path: impl Fn(&str) -> bool,
        allow_command: impl Fn(&str) -> bool,
    ) -> Result<(SessionReview, CommittedRevision), SnapshotError> {
        self.comparison_page_guarded(
            workspace_root,
            session_id,
            (source, GitReviewOptions::default().into()),
            allow_ref,
            allow_path,
            allow_command,
        )
    }

    /// Filter the authorized candidates of a pinned comparison. The
    /// selection does not alter the ref, command or rename policy.
    pub fn comparison_page_guarded(
        &self,
        workspace_root: &Path,
        session_id: Uuid,
        (source, page): (ReviewSource, GitReviewPage<'_>),
        allow_ref: impl Fn(&str) -> bool,
        allow_path: impl Fn(&str) -> bool,
        allow_command: impl Fn(&str) -> bool,
    ) -> Result<(SessionReview, CommittedRevision), SnapshotError> {
        compare(
            workspace_root,
            session_id,
            Comparison::Pinned(self, source),
            page,
            allow_path,
            allow_ref,
            allow_command,
        )
    }
}

enum Comparison<'a> {
    Committed(Option<&'a str>),
    Branch(Option<&'a str>),
    Pinned(&'a GitReviewBase, ReviewSource),
}

fn compare(
    root_path: &Path,
    session_id: Uuid,
    comparison: Comparison<'_>,
    options: GitReviewPage<'_>,
    allow_path: impl Fn(&str) -> bool,
    allow_ref: impl Fn(&str) -> bool,
    allow_command: impl Fn(&str) -> bool,
) -> Result<(SessionReview, CommittedRevision), SnapshotError> {
    let (source, base) = match comparison {
        Comparison::Committed(base) => (ReviewSource::Committed, base),
        Comparison::Branch(base) => (ReviewSource::Branch, base),
        Comparison::Pinned(pinned, source) => (source, Some(pinned.reference())),
    };
    let label = match source {
        ReviewSource::Committed => "Commits vs",
        ReviewSource::Branch => "vs",
        _ => return Err(unavailable()),
    };
    let policy: Policy<'_> = Some(&allow_path);
    root(policy)?;
    root(Some(&allow_ref))?;
    if !git_base_commands_allowed(None, &allow_command) {
        return Err(unavailable());
    }
    let fixed = |message: &str| {
        if source == ReviewSource::Branch {
            SnapshotError::Other(message.to_owned())
        } else {
            unavailable()
        }
    };
    let commands = Commands::new(&allow_command);
    let repo = detect_with_commands(
        root_path,
        Instant::now() + MAX_REVIEW_GIT_TIME,
        Some(&commands),
    )
    .map_err(|_| unavailable())?
    .ok_or_else(|| fixed("Not a git repository."))?;
    let before = select(&repo, base, source, &allow_ref, &allow_command)
        .map_err(|_| unavailable())?
        .ok_or_else(|| fixed("No commits yet — nothing to compare against a base branch."))?;
    root(policy)?;
    if matches!(comparison, Comparison::Pinned(pinned, _) if !before.revision.matches_base(pinned))
        || !before.revision.permitted(&allow_ref)
        || !before.revision.commands_permitted(&allow_command)
    {
        return Err(unavailable());
    }
    let raw = review_in_repo(
        &repo,
        session_id,
        source,
        Some(&before.revision.target.commit),
        options,
        policy,
    )
    .map_err(|_| unavailable())?;
    let mut review = finish(raw, policy)?;
    let mut after = select(&repo, base, source, &allow_ref, &allow_command)
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)?;
    root(policy)?;
    if before.revision != after.revision
        || before.label != after.label
        || !after.revision.permitted(&allow_ref)
        || !after.revision.commands_permitted(&allow_command)
    {
        return Err(unavailable());
    }
    after.revision.issued = commands.finish()?;
    review.label = Some(format!("{label} {}", after.label));
    review.base = Some(after.label);
    review.bases = after.choices;
    review.current_branch = after
        .revision
        .target
        .checkout
        .branch
        .as_deref()
        .and_then(short_name)
        .map(str::to_owned);
    Ok((review, after.revision))
}
