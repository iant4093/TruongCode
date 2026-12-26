//! Read only untracked files in one explicit, ordinary, project-relative
//! directory. The pathspec applies before both Git's output and review caps.
use super::{guarded::unavailable, *};

/// An exact directory selection for a guarded, direct checkout. This neither
/// authorizes the read nor conveys a save or staging capability. Pin the
/// directory while reading and recheck both the pin and caller identity.
pub struct UntrackedFolder {
    root: PathBuf,
    name: String,
}

fn safe_part(part: &str) -> bool {
    if part.is_empty()
        || part.len() > 255
        || part.starts_with('.')
        || part.ends_with(['.', ' '])
        || part.contains([':', '\\', '?', '*', '"', '<', '>', '|', '\u{fffd}'])
        || part.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return false;
    }
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "NUL" | "AUX" | "CONIN$" | "CONOUT$" | "GIT~1"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

// Walk each component before descending; never discover a parent checkout,
// enter a nested repository, or follow a symlink or Windows junction.
fn direct(root: &Path, relative: &str, directory: bool) -> bool {
    if relative.len() > 4096
        || relative.split('/').count() > 64
        || !relative.split('/').all(safe_part)
        || validate_relative_path(relative).is_err()
    {
        return false;
    }
    let mut path = root.to_path_buf();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        let is_dir = directory || parts.peek().is_some();
        path.push(part);
        if !files::direct(&path, is_dir) || (is_dir && !files::absent(&path.join(".git"))) {
            return false;
        }
    }
    path.canonicalize().is_ok_and(|real| real == path)
}

impl UntrackedFolder {
    /// Resolve an exact visible folder in an ordinary checkout, under the
    /// same read and discovery policy as the subsequent review.
    pub fn open(
        workspace: &Path,
        name: &str,
        allow: impl Fn(&str) -> bool,
    ) -> Result<Self, SnapshotError> {
        if name.len() > 1024
            || !name.split('/').all(safe_part)
            || !allow(".")
            || !allow(name)
            || !files::direct(workspace, true)
            || !files::local_metadata(workspace, &allow)
        {
            return Err(unavailable());
        }
        let root = workspace.canonicalize().map_err(|_| unavailable())?;
        if !direct(&root, name, true) {
            return Err(unavailable());
        }
        Ok(Self {
            root,
            name: name.to_owned(),
        })
    }

    /// Is the scope still an ordinary subdirectory without another
    /// checkout along the way? The caller also holds its directory pin.
    pub fn is_direct(&self) -> bool {
        direct(&self.root, &self.name, true)
    }

    /// Revalidate scope and return only eligible ?? rows. Neither a
    /// tracked change nor a clipped list is a claim about other paths.
    pub fn review(
        &self,
        session: Uuid,
        allow: impl Fn(&str) -> bool,
        shell: impl Fn(&str) -> bool,
    ) -> Result<SessionReview, SnapshotError> {
        self.read(session, allow, shell).map_err(|_| unavailable())
    }

    fn read(
        &self,
        session: Uuid,
        allow: impl Fn(&str) -> bool,
        shell: impl Fn(&str) -> bool,
    ) -> Result<SessionReview, SnapshotError> {
        let deadline = Instant::now() + MAX_REVIEW_GIT_TIME;
        let mut args = files::STATUS_ARGS.to_vec();
        args.push(&self.name);
        let verify = || {
            if Instant::now() >= deadline
                || !files::local_metadata(&self.root, &allow)
                || !allow(&self.name)
                || !self.is_direct()
            {
                return Err(unavailable());
            }
            Ok(())
        };
        if !files::status_allowed(&shell)
            || !shell(&format!("git status -- {}", self.name))
            || !shell(&format!("git {}", args.join(" ")))
        {
            return Err(unavailable());
        }
        verify()?;
        let repo = RepoContext {
            workspace: self.root.clone(),
            runner: GitRunner {
                commands: None,
                checkout: GitWorktreePath::new(&self.root)?,
                prefix: String::new(),
                deadline,
                metadata: Metadata::Direct,
                autocrlf: Default::default(),
            },
        };
        repo.runner.load_autocrlf()?;
        verify()?;
        repo.runner.check_config()?;
        verify()?;
        let output = repo.runner.run_command(&args, MAX_REVIEW_GIT_LIST_BYTES)?;
        if (!output.success && !output.truncated) || !output.stderr.is_empty() {
            return Err(unavailable());
        }
        verify()?;
        let mut records = GitRecords::new(&output.stdout, output.truncated);
        let mut names = Vec::new();
        let prefix = format!("{}/", self.name);
        while let Some(chunk) = records.next_token()? {
            if Instant::now() >= deadline {
                return Err(unavailable());
            }
            let (code, raw) = worktree_status(chunk)?;
            if code != b"??" {
                continue;
            }
            let Some(name) = records.path(raw) else {
                continue;
            };
            if !name.starts_with(&prefix) {
                return Err(unavailable());
            }
            if name.len() > 4096 || name.split('/').count() > 64 {
                records.omitted = true;
                continue;
            }
            if !allow(name) {
                continue;
            }
            if !direct(&self.root, name, false) {
                records.omitted = true;
                continue;
            }
            names.push(name.to_owned());
            if names.len() > MAX_REVIEW_FILES {
                break;
            }
        }
        verify()?;
        let current = |name: &str| {
            allow(name)
                && (name == "." || (name.starts_with(&prefix) && direct(&self.root, name, false)))
        };
        let mut review = SessionReview::empty(session, None);
        review.source = ReviewSource::Uncommitted;
        review.is_git = true;
        let (files, partial) = assemble_files(
            &repo.runner,
            &repo,
            None,
            unborn_pending(names),
            records.omitted,
            false,
            Some(&current),
        )?;
        verify()?;
        review.files = files;
        review.totals = review_totals(&review.files, partial);
        guarded::finish(review, Some(&current))
    }
}
