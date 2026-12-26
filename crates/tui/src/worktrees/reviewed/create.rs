//! The desktop picker can choose a local branch and approve a project
//! startup command. The agent's HEAD-only create path has neither option.
use super::{
    check_link, checked_input, commit, line, missing, prepare_create, run, small_metadata,
    unsafe_review, Pin, Scope,
};
use crate::worktrees::{
    execute_startup_script, project_config_path, raw_worktree_startup, resolve_base,
    validate_worktree_name, validate_worktree_startup, worktree_branch_name, WorktreeCreateResult,
    WorktreeError, WorktreeInfo, WorktreeList, WorktreeStartupResult, WorktreeStartupStatus,
    WORKTREE_STARTUP_TIMEOUT,
};
use opencode_core::{background_shells::BackgroundShells, normalize_path};
use std::path::{Path, PathBuf};

/// A bounded, non-serializable list of possible checkouts. Holds the source
/// directory open even when the workspace is a subfolder of the checkout.
#[derive(PartialEq)]
pub struct CheckoutChoices {
    workspace: Pin,
    scope: Scope,
    names: Vec<String>,
    branches: Vec<(String, String)>,
    startup: String,
}

fn startup_script(main: &Path) -> Result<String, WorktreeError> {
    let file = project_config_path(main);
    if missing(&file)? {
        return Ok(String::new());
    }
    let config = small_metadata(&file, 1024 * 1024)?
        .parse::<toml::Table>()
        .map_err(|_| unsafe_review())?;
    let script = raw_worktree_startup(&config).unwrap_or_default();
    validate_worktree_startup(&script).map_err(WorktreeError::StartupScript)?;
    Ok(script)
}

/// Bind the visible inventory to exact object IDs. Never walk submodules,
/// run setup commands or resolve remote branches to populate the picker.
pub fn review_checkout_choices(
    workspace: &Path,
    data: &Path,
    list: &WorktreeList,
) -> Result<CheckoutChoices, WorktreeError> {
    let workspace = Pin::open(&checked_input(workspace)?)?;
    let mut active = list.worktrees.iter().filter(|row| row.is_current);
    let row = active.next().ok_or_else(unsafe_review)?;
    if active.next().is_some() || !workspace.path.starts_with(&row.path) || row.prunable {
        return Err(unsafe_review());
    }
    let scope = Scope::capture(Path::new(&row.path), data)?;
    if scope.main != list.repo_root
        || Some(&scope.head) != row.head.as_ref()
        || Path::new(&list.worktrees_dir) != scope.base
        || !scope.rows.iter().any(|item| {
            Path::new(&item.path) == scope.active
                && item.branch == row.branch
                && item.detached == row.detached
        })
    {
        return Err(unsafe_review());
    }
    // Refname:short disambiguates a branch sharing a name with a tag.
    // Strip only the known prefix and always look up the qualified name.
    let output = run(
        &scope.active,
        &[
            "for-each-ref",
            "--format=%(objectname)%09%(refname:strip=2)",
            "refs/heads/",
        ],
        0,
    )?;
    let mut branches = Vec::new();
    for entry in output.lines() {
        let (id, name) = entry.split_once('\t').ok_or_else(unsafe_review)?;
        if branches.len() >= 4096
            || name.is_empty()
            || name.chars().any(char::is_control)
            || id.len() != scope.head.len()
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(unsafe_review());
        }
        branches.push((name.to_owned(), id.to_owned()));
    }
    branches.sort_unstable();
    if branches.iter().map(|(name, _)| name).ne(&list.branches) {
        return Err(unsafe_review());
    }
    let startup = startup_script(Path::new(&scope.main))?;
    Ok(CheckoutChoices {
        workspace,
        scope,
        names: list.branches.clone(),
        branches,
        startup,
    })
}

impl CheckoutChoices {
    pub fn head(&self) -> &str {
        &self.scope.head
    }

    pub fn branches(&self) -> &[(String, String)] {
        &self.branches
    }

    pub fn startup(&self) -> &str {
        &self.startup
    }

    /// Consume the exact review. The caller owns window and session checks.
    /// An invalidation after Git succeeds skips setup and preserves the result.
    pub fn create(
        self,
        name: &str,
        base: Option<&str>,
        expected: &str,
        still_allowed: impl Fn() -> bool,
    ) -> Result<WorktreeCreateResult, WorktreeError> {
        let name = name.trim();
        validate_worktree_name(name)?;
        let branch = worktree_branch_name(name);
        if self.names.contains(&branch) {
            return Err(WorktreeError::BranchExists(branch));
        }
        let base = resolve_base(base, &self.names)?;
        let reference = if base == "HEAD" {
            if self.scope.head != expected {
                return Err(unsafe_review());
            }
            "HEAD".to_owned()
        } else {
            if !self
                .branches
                .iter()
                .any(|(key, id)| key == &base && id == expected)
            {
                return Err(unsafe_review());
            }
            format!("refs/heads/{base}")
        };
        let main = PathBuf::from(&self.scope.main);
        let source = self.scope.active.clone();
        let destination = self.scope.base.join(name);
        let source_admin = Pin::open(&main.join(".git"))?;
        let source_root = Pin::open(&source)?;
        let allowed = || {
            still_allowed()
                && self.workspace.is_current()
                && source_root.is_current()
                && source_admin.is_current()
                && startup_script(&main).is_ok_and(|script| script == self.startup)
                && line(
                    &source,
                    &["rev-parse", "--verify", &format!("{reference}^{{commit}}")],
                )
                .is_ok_and(|id| id == expected)
        };
        let _directory = BackgroundShells::global()
            .claim_workdir(&destination)
            .ok_or(WorktreeError::WorktreeInUse)?;
        let plan = prepare_create(self.scope, name)?;
        let (entry, checkout, admin) = plan.create_at(expected, allowed)?;
        let worktree = WorktreeInfo {
            name: entry.name,
            path: normalize_path(&destination),
            branch: Some(entry.branch),
            head: Some(entry.head),
            is_main: false,
            is_current: false,
            detached: false,
            locked: false,
            prunable: false,
        };
        let startup = if self.startup.trim().is_empty() {
            WorktreeStartupResult::skipped()
        } else if allowed()
            && admin.is_current()
            && check_link(&destination, &main.join(".git")).is_ok_and(|actual| actual == admin)
            && commit(&destination).is_ok_and(|id| id == expected)
            && checkout.is_current()
        {
            execute_startup_script(
                self.startup.trim(),
                &destination,
                &main,
                WORKTREE_STARTUP_TIMEOUT,
            )
        } else {
            WorktreeStartupResult {
                status: WorktreeStartupStatus::Failed,
                output: "The worktree was created. Setup was skipped because the checkout, settings or active chat changed. Review them before running setup.".into(),
                ..WorktreeStartupResult::skipped()
            }
        };
        Ok(WorktreeCreateResult { worktree, startup })
    }
}
