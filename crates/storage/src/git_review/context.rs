//! Recover only the regular new-side blob of an approved committed diff.
//! There is no working-tree or index fallback, revision expression, or
//! external text conversion. All command spellings pass through GitRunner.
use super::*;

fn path_valid(path: &str) -> bool {
    path.len() <= 4096
        && !path.contains(['\\', ':', '\u{fffd}'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|p| !p.is_empty() && p.trim() == p && !p.starts_with('.') && !p.ends_with('.'))
}

fn path_command(path: &str) -> String {
    format!("git ls-tree -- {path}")
}

fn read(runner: &GitRunner, args: &[&str], cap: usize) -> Option<Vec<u8>> {
    let result = runner.run_output(args, cap).ok()?;
    (result.success && !result.truncated && result.stderr.is_empty() && result.stdout.len() <= cap)
        .then_some(result.stdout)
}

fn blob<'a>(listing: &'a [u8], path: &str, file: &ReviewFile) -> Option<(&'a str, usize)> {
    let text = std::str::from_utf8(listing).ok()?.strip_suffix('\0')?;
    let (fields, name) = text.split_once('\t')?;
    if name != path {
        return None;
    }
    let mut fields = fields.split_ascii_whitespace();
    let mode = fields.next()?;
    if !matches!(mode, "100644" | "100755") || fields.next()? != "blob" {
        return None;
    }
    let id = fields.next()?;
    let size = fields.next()?.parse::<usize>().ok()?;
    if !is_hex_oid(id) || size > MAX_REVIEW_FILE_DIFF_BYTES || fields.next().is_some() {
        return None;
    }
    let index = file.diff.lines().nth(1)?.strip_prefix("index ")?;
    let (oids, expected_mode) = index.split_once(' ')?;
    let (_, new) = oids.split_once("..")?;
    (mode == expected_mode && new.len() >= 4 && id.starts_with(new)).then_some((id, size))
}

impl CommittedRevision {
    /// Read unchanged context for one checked modified file. The caller
    /// must first match the entire review against the displayed document,
    /// including the file identity and all original hunk lines.
    pub fn committed_text(
        &self,
        root: &Path,
        file: &ReviewFile,
        allow_path: impl Fn(&str) -> bool,
        allow_ref: impl Fn(&str) -> bool,
        allow_command: impl Fn(&str) -> bool,
    ) -> Option<String> {
        let path = file.path.as_str();
        let target = &self.target.checkout;
        if self.source != ReviewSource::Committed
            || !path_valid(path)
            || file.status != ReviewFileStatus::Modified
            || file.old_path.is_some()
            || file.truncated
            || file.binary
            || (file.additions == 0 && file.deletions == 0)
            || !is_hex_oid(&target.head)
        {
            return None;
        }
        let scoped = format!("{}{path}", target.prefix);
        let permitted = || {
            allow_path(".")
                && allow_path(path)
                && allow_command("git ls-tree")
                && allow_command("git cat-file")
                && allow_command(&path_command(path))
                && (scoped == path || allow_command(&path_command(&scoped)))
        };
        if !permitted() || !self.permitted(&allow_ref) || !self.commands_permitted(&allow_command) {
            return None;
        }
        let commands = Commands::new(&allow_command);
        let repo =
            detect_with_commands(root, Instant::now() + MAX_REVIEW_GIT_TIME, Some(&commands))
                .ok()??;
        if checkout(&repo, &allow_ref).ok()? != **target || !permitted() {
            return None;
        }
        let listing = read(
            &repo.runner,
            &[
                "ls-tree",
                "-l",
                "-z",
                "--full-tree",
                &target.head,
                "--",
                &scoped,
            ],
            scoped.len() + 160,
        )?;
        let (id, size) = blob(&listing, &scoped, file)?;
        if !permitted() {
            return None;
        }
        let bytes = read(
            &repo.runner,
            &["cat-file", "blob", id],
            MAX_REVIEW_FILE_DIFF_BYTES + 1,
        )?;
        if bytes.len() != size || bytes.contains(&0) {
            return None;
        }
        let text = String::from_utf8(bytes).ok()?;
        if !permitted() || !self.current(root, &allow_ref, &allow_command) || !permitted() {
            return None;
        }
        commands.finish().ok()?;
        Some(text)
    }
}
