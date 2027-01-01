//! Workspace review for clients that must enforce per-file read policy.
//! Name discovery stays internal. No denied endpoint goes into a patch,
//! per-file stat, untracked read, public result or error.
use super::*;

#[path = "authorized.rs"]
mod authorized;
pub use authorized::{
    review_branch_changes_guarded, review_committed_changes_guarded, CommittedRevision,
};

pub(super) type Policy<'a> = Option<&'a dyn Fn(&str) -> bool>;

/// Bounded arguments for checking the current policy after dispatch.
/// Kept private to the native host. This does not grant authorization.
#[derive(Clone)]
pub struct GitReviewCommands(Arc<[String]>);

impl GitReviewCommands {
    /// Recheck all operation, pathspec and full invocation spellings.
    pub fn permitted(&self, allow: impl Fn(&str) -> bool) -> bool {
        self.0.iter().all(|cmd| allow(cmd))
    }
}

/// Authorize the command that is about to run, including the literal
/// checkout-relative pathspecs. Preserve the workspace-relative spelling
/// and broad operation checks as well. None of these strings are executed.
pub(super) struct Commands<'a> {
    allow: &'a dyn Fn(&str) -> bool,
    issued: std::cell::RefCell<std::collections::BTreeSet<String>>,
    remaining: std::cell::Cell<usize>,
    refused: std::cell::Cell<bool>,
    worktree: bool,
}

impl<'a> Commands<'a> {
    pub(super) fn new(allow: &'a dyn Fn(&str) -> bool) -> Self {
        Self {
            allow,
            issued: Default::default(),
            // Bound private receipts even for a deep workspace, with
            // multiple spellings of up to 200 two-ended rename pathspecs.
            remaining: std::cell::Cell::new(8 * 1024 * 1024),
            refused: std::cell::Cell::new(false),
            worktree: false,
        }
    }

    fn check(&self, text: String) -> Result<(), SnapshotError> {
        if text.len() > 64 * 1024 || text.chars().any(char::is_control) || !(self.allow)(&text) {
            return Err(unavailable());
        }
        let mut issued = self.issued.borrow_mut();
        if !issued.contains(&text) {
            let room = self
                .remaining
                .get()
                .checked_sub(text.len())
                .ok_or_else(unavailable)?;
            if issued.len() >= 4096 {
                return Err(unavailable());
            }
            self.remaining.set(room);
            issued.insert(text);
        }
        Ok(())
    }

    // Keep action and individual path rules effective inside a batched
    // invocation. Never interpret a pathspec as a review flag.
    fn subcommand(&self, args: &[&str]) -> Result<(), SnapshotError> {
        if let Some(end) = args.iter().position(|arg| *arg == "--") {
            let operation = args.first().ok_or_else(unavailable)?;
            let options = &args[..end];
            let aliases: &[&str] = match *operation {
                "diff" => &["--name-status", "--numstat"],
                "status" => &["--porcelain=v1"],
                _ => &[],
            };
            for alias in aliases {
                if options.contains(alias) {
                    self.check(format!("git {operation} {alias}"))?;
                }
            }
            if matches!(*operation, "diff" | "status") {
                for path in &args[end + 1..] {
                    self.check(format!("git {operation} -- {path}"))?;
                }
            }
        }
        self.check_spelling(&[], args)
    }

    fn check_spelling(&self, prefix: &[&str], args: &[&str]) -> Result<(), SnapshotError> {
        let mut full = prefix.to_vec();
        full.extend_from_slice(args);
        self.check(format!("git {}", full.join(" ")))?;
        // Pin the actual diff to an immutable object but keep the
        // former HEAD spelling for existing command rules.
        if self.worktree && args.first() == Some(&"diff") {
            let end = args
                .iter()
                .position(|arg| *arg == "--")
                .ok_or_else(unavailable)?;
            if args[..end].last().is_some_and(|oid| is_hex_oid(oid)) {
                full[prefix.len() + end - 1] = "HEAD";
                self.check(format!("git {}", full.join(" ")))?;
            }
        }
        Ok(())
    }

    pub(super) fn authorize(
        &self,
        logical: &[&str],
        command: &Command,
    ) -> Result<(), SnapshotError> {
        // A failed optional discovery command must not silently select
        // another branch. Leave a failed check latched for this review.
        if self.refused.replace(true) {
            return Err(unavailable());
        }
        let argv = command
            .get_args()
            .map(|arg| arg.to_str())
            .collect::<Option<Vec<_>>>()
            .ok_or_else(unavailable)?;
        // command() maps each logical argument to exactly one argument,
        // even when rewriting --relative or a pathspec for a nested root.
        let offset = argv
            .len()
            .checked_sub(logical.len())
            .ok_or_else(unavailable)?;
        let scoped = &argv[offset..];
        let operation = logical.first().ok_or_else(unavailable)?;
        self.check("git".into())?;
        self.check(format!("git {operation}"))?;
        self.subcommand(logical)?;
        if scoped != logical {
            self.subcommand(scoped)?;
        }
        let prefix = &argv[..offset];
        if *operation == "diff" {
            // The read-only override must not invalidate an existing
            // permission rule expressed against the previous full argv.
            let old = prefix
                .strip_suffix(&NO_DIFF_REFRESH)
                .ok_or_else(unavailable)?;
            self.check_spelling(old, scoped)?;
        }
        self.check_spelling(prefix, scoped)?;
        self.refused.set(false);
        Ok(())
    }

    fn finish(self) -> Result<GitReviewCommands, SnapshotError> {
        let issued = self.issued.into_inner();
        if self.refused.get() || !issued.iter().all(|command| (self.allow)(command)) {
            return Err(unavailable());
        }
        Ok(GitReviewCommands(issued.into_iter().collect()))
    }
}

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
    read_checkout(repo, allow)?.ok_or_else(unavailable)
}

fn read_checkout(
    repo: &RepoContext,
    allow: &dyn Fn(&str) -> bool,
) -> Result<Option<Checkout>, SnapshotError> {
    root(Some(allow))?;
    let head = head_commit(&repo.runner)?;
    let branch = symbolic_branch(repo, allow)?;
    let Some(head) = head else {
        return if branch.is_some() {
            Ok(None)
        } else {
            Err(unavailable())
        };
    };
    Ok(Some(Checkout {
        workspace: repo.workspace.clone(),
        prefix: repo.runner.prefix.clone(),
        head,
        branch,
    }))
}

fn symbolic_branch(
    repo: &RepoContext,
    allow: &dyn Fn(&str) -> bool,
) -> Result<Option<String>, SnapshotError> {
    let symbolic = repo
        .runner
        .run_output(&["symbolic-ref", "--quiet", "HEAD"], 4096)?;
    if symbolic.truncated {
        return Err(unavailable());
    }
    if symbolic.success {
        let name = std::str::from_utf8(&symbolic.stdout)
            .map_err(|_| unavailable())?
            .trim_end_matches(['\n', '\r']);
        if !name.starts_with(LOCAL) || !permitted_ref(name, allow) {
            return Err(unavailable());
        }
        Ok(Some(name.to_owned()))
    } else if symbolic.stderr.is_empty() {
        Ok(None)
    } else {
        Err(unavailable())
    }
}

/// Identity and command checks for one working-tree read. This is kept
/// in the native host. A complete, fresh patch comparison is still needed
/// before export because the working files themselves are mutable.
#[derive(Clone)]
pub struct WorktreeRevision {
    state: WorktreeState,
    commands: GitReviewCommands,
}

// Command strings can include temporary Windows checkout aliases. Recheck
// them independently of the stable checkout identity.
impl PartialEq for WorktreeRevision {
    fn eq(&self, other: &Self) -> bool {
        self.state == other.state
    }
}

impl Eq for WorktreeRevision {}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct WorktreeState {
    workspace: PathBuf,
    prefix: String,
    pub(super) head: Option<String>,
    branch: Option<String>,
}

impl WorktreeState {
    fn capture(repo: &RepoContext, allow: &dyn Fn(&str) -> bool) -> Result<Self, SnapshotError> {
        root(Some(allow))?;
        let head = head_commit(&repo.runner)?;
        let branch = symbolic_branch(repo, allow)?;
        if head.is_none() {
            // Only a genuine unborn branch can use the empty baseline.
            // A broken HEAD or an unreadable ref must not turn a status
            // scan into an enumeration of every file in the workspace.
            let name = branch.as_deref().ok_or_else(unavailable)?;
            let output = repo.runner.run_output(&ref_args(name, "--count=1"), 4096)?;
            if !output.success
                || output.truncated
                || !output.stdout.is_empty()
                || !output.stderr.is_empty()
            {
                return Err(unavailable());
            }
        }
        Ok(Self {
            workspace: repo.workspace.clone(),
            prefix: repo.runner.prefix.clone(),
            head,
            branch,
        })
    }
}

impl WorktreeRevision {
    /// Recheck operation and full argument rules at a display boundary.
    pub fn commands_permitted(&self, allow: impl Fn(&str) -> bool) -> bool {
        self.commands.permitted(allow)
    }

    /// Recheck the same checkout and displayed branch without re-reading
    /// the working files, including any temporary export destination.
    pub fn current(
        &self,
        root: &Path,
        allow_ref: impl Fn(&str) -> bool,
        allow_command: impl Fn(&str) -> bool,
    ) -> bool {
        if !allow_ref(".")
            || !self.commands.permitted(&allow_command)
            || !root
                .canonicalize()
                .is_ok_and(|path| path == self.state.workspace)
        {
            return false;
        }
        let commands = Commands::new(&allow_command);
        let Ok(Some(repo)) =
            detect_with_commands(root, Instant::now() + MAX_REVIEW_GIT_TIME, Some(&commands))
        else {
            return false;
        };
        WorktreeState::capture(&repo, &allow_ref).is_ok_and(|state| state == self.state)
            && commands.finish().is_ok()
            && self.commands.permitted(allow_command)
            && allow_ref(".")
    }
}

fn visible_bases(repo: &RepoContext, allow: &dyn Fn(&str) -> bool) -> Vec<String> {
    // Legacy CLI and desktop results include a short list for the base
    // picker. A denied alias is never resolved or included as a fallback.
    let visible = |name: &str| {
        permitted_ref(&format!("{LOCAL}{name}"), allow)
            && permitted_ref(&format!("{REMOTE}{name}"), allow)
    };
    let mut info = inspect_with(&mut |args, cap| {
        let permitted = match args {
            ["symbolic-ref", "--quiet", name] => permitted_ref(name, allow),
            ["rev-parse", .., spec] => spec.strip_suffix("^{commit}").is_some_and(visible),
            _ => true,
        };
        if !permitted {
            return Err(unavailable());
        }
        repo.runner.run_output(args, cap)
    });
    info.bases.retain(|name| visible(name));
    info.bases
}

/// Compare the current working files with the pinned HEAD, or with the
/// empty tree on an unborn branch. The callbacks have the same meanings as
/// in [review_branch_changes_guarded]. Omit display metadata for clients
/// that do not need to enumerate any other branches or remotes.
pub fn review_worktree_changes_guarded<'a>(
    root_path: &Path,
    session_id: Uuid,
    options: impl Into<GitReviewPage<'a>>,
    display_metadata: bool,
    allow_path: impl Fn(&str) -> bool,
    allow_ref: impl Fn(&str) -> bool,
    allow_command: impl Fn(&str) -> bool,
) -> Result<(SessionReview, WorktreeRevision), SnapshotError> {
    let policy: Policy<'_> = Some(&allow_path);
    root(policy)?;
    root(Some(&allow_ref))?;
    let mut commands = Commands::new(&allow_command);
    commands.worktree = true;
    let repo = detect_with_commands(
        root_path,
        Instant::now() + MAX_REVIEW_GIT_TIME,
        Some(&commands),
    )
    .map_err(|_| unavailable())?
    .ok_or_else(|| SnapshotError::Other("Not a git repository.".into()))?;
    let state = WorktreeState::capture(&repo, &allow_ref).map_err(|_| unavailable())?;
    let raw = review_at_head(
        &repo,
        session_id,
        ReviewSource::Uncommitted,
        None,
        options.into(),
        policy,
        Some(&state),
    )
    .map_err(|_| unavailable())?;
    let mut review = finish(raw, policy)?;
    if display_metadata {
        review.label = Some("Working tree".to_owned());
        review.current_branch = state
            .branch
            .as_deref()
            .and_then(|branch| branch.strip_prefix(LOCAL))
            .map(str::to_owned);
        review.bases = visible_bases(&repo, &allow_ref);
    }
    root(policy)?;
    if WorktreeState::capture(&repo, &allow_ref).map_err(|_| unavailable())? != state {
        return Err(unavailable());
    }
    let revision = WorktreeRevision {
        state,
        commands: commands.finish()?,
    };
    Ok((review, revision))
}

const REF_LIMIT: usize = 256;

fn ref_args<'a>(scope: &'a str, count: &'a str) -> [&'a str; 5] {
    [
        "for-each-ref",
        "--sort=refname",
        count,
        "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(symref)",
        scope,
    ]
}

fn ref_command(scope: &str) -> String {
    let count = format!("--count={REF_LIMIT}");
    format!("git {}", ref_args(scope, &count).join(" "))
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
            .all(|scope| allow(&ref_command(scope)))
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
    Ok(list_references(repo, scope, owner, allow, false, |_| {})?.items)
}

struct RefListing {
    items: Vec<GitReviewBase>,
    complete: bool,
}

fn list_references(
    repo: &RepoContext,
    scope: &str,
    owner: Arc<Checkout>,
    allow: &dyn Fn(&str) -> bool,
    include_current: bool,
    observe: impl Fn(&str),
) -> Result<RefListing, SnapshotError> {
    root(Some(allow))?;
    let count = format!("--count={REF_LIMIT}");
    let output = repo
        .runner
        .run_output(&ref_args(scope, &count), 256 * 1024)?;
    if !output.success || output.truncated {
        return Err(unavailable());
    }
    let mut items = Vec::new();
    let mut seen = 0;
    for line in output
        .stdout
        .split(|ch| *ch == b'\n')
        .filter(|line| !line.is_empty())
    {
        seen += 1;
        let mut fields = line
            .strip_suffix(b"\r")
            .unwrap_or(line)
            .split(|ch| *ch == 0);
        let Some(name) = fields
            .next()
            .and_then(|field| std::str::from_utf8(field).ok())
        else {
            continue;
        };
        // Count ambiguous names before dropping aliases or denied entries.
        // The observer is internal and never stores or displays the name.
        observe(name);
        let (Some(oid), Some(b"commit"), Some(b""), None) = (
            fields
                .next()
                .and_then(|field| std::str::from_utf8(field).ok()),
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
    Ok(RefListing {
        items,
        complete: include_current && seen < REF_LIMIT,
    })
}

/// List up to 50 local and 50 remote-tracking branches from existing local
/// metadata. The policy must approve "." before discovery and the full
/// reference name before it is retained. No file diffs or network requests.
pub fn review_git_bases_guarded(
    workspace_root: &Path,
    allow: impl Fn(&str) -> bool,
) -> Result<Vec<GitReviewBase>, SnapshotError> {
    review_git_bases_with_commands(workspace_root, allow, |_| true).map(|(bases, _)| bases)
}

/// List selectable bases, checking every Git invocation with the caller's
/// command policy. A denial prevents publishing any portion of the list.
pub fn review_git_bases_with_commands(
    workspace_root: &Path,
    allow: impl Fn(&str) -> bool,
    allow_command: impl Fn(&str) -> bool,
) -> Result<(Vec<GitReviewBase>, GitReviewCommands), SnapshotError> {
    root(Some(&allow))?;
    let commands = Commands::new(&allow_command);
    let repo = detect_with_commands(
        workspace_root,
        Instant::now() + MAX_REVIEW_GIT_TIME,
        Some(&commands),
    )
    .map_err(|_| unavailable())?
    .ok_or_else(unavailable)?;
    let owner = Arc::new(checkout(&repo, &allow).map_err(|_| unavailable())?);
    let mut bases = candidates(&repo, LOCAL, owner.clone(), &allow).map_err(|_| unavailable())?;
    bases.extend(candidates(&repo, REMOTE, owner.clone(), &allow).map_err(|_| unavailable())?);
    if checkout(&repo, &allow).map_err(|_| unavailable())? != *owner {
        return Err(unavailable());
    }
    Ok((bases, commands.finish()?))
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
