//! An old full-tree capture could name an ignored file but have no
//! corresponding blob. An apparent deletion is then ambiguous. Ask Git
//! about both sets of rules before installing *any* part of the restore.

use super::{git_command, staging, Inner, RestoreTarget, SnapshotError, TreeEntry};
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    io::{self, Write},
    path::Path,
    process::Stdio,
};

// A batch of captured ignore files must fit in a bounded private scratch
// directory. The actual deletion candidates are never copied or opened.
const MAX_RULE_BYTES: usize = 16 * 1024 * 1024;

fn io_error(error: io::Error) -> SnapshotError {
    SnapshotError::Io(format!("check snapshot ignore rules: {error}"))
}

fn invalid_rules() -> SnapshotError {
    SnapshotError::Git("cannot verify captured ignore rules for undo".into())
}

impl Inner {
    pub(super) fn check_deletions(
        &self,
        entries: &HashMap<Vec<u8>, TreeEntry>,
        targets: &[RestoreTarget],
    ) -> Result<(), SnapshotError> {
        let mut names = Vec::new();
        let mut paths = BTreeSet::new();
        for target in targets {
            if target.entry.is_some()
                || target.parent.blocked()
                || staging::metadata(&target.path)?.is_none()
            {
                continue;
            }
            // check-ignore rejects literal pathspec magic. Prefix even names
            // beginning with ':' and pass one NUL-delimited batch via stdin.
            names.push(format!("./{}", target.name));
            paths.insert(".gitignore".to_owned());
            for (i, _) in target.name.match_indices('/') {
                paths.insert(format!("{}/.gitignore", &target.name[..i]));
            }
        }
        if names.is_empty() {
            return Ok(());
        }
        let mut live = Vec::new();
        let mut stored = Vec::new();
        for path in &paths {
            if let Some(meta) = staging::metadata(&self.canonical_workspace_root.join(path))? {
                if !meta.is_file() || staging::link(&meta) {
                    return Err(invalid_rules());
                }
                live.push(path.clone());
            }
            if let Some(entry) = entries.get(path.as_bytes()) {
                if !entry.regular || entry.kind != "blob" {
                    return Err(invalid_rules());
                }
                stored.push((path.as_str(), entry.oid.clone()));
            }
        }
        if !live.is_empty() {
            // Long Windows paths use the same short-path workspace as
            // staging, limited here to rules, never a file to be removed.
            let stage = staging::prepare(&self.git_work_tree, &self.git_dir, Some(&live))?;
            self.reject_ignored(
                stage
                    .as_ref()
                    .map_or(self.git_work_tree.as_path(), tempfile::TempDir::path),
                &names,
            )?;
        }
        if !stored.is_empty() {
            let mut builder = tempfile::Builder::new();
            builder.prefix("tc-rules-");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                builder.permissions(fs::Permissions::from_mode(0o700));
            }
            let temp = builder.tempdir().map_err(io_error)?;
            if fs::canonicalize(temp.path())
                .map_err(io_error)?
                .starts_with(&self.canonical_workspace_root)
            {
                return Err(invalid_rules());
            }
            self.materialize_rules(temp.path(), &stored)?;
            self.reject_ignored(temp.path(), &names)?;
        }
        Ok(())
    }

    fn reject_ignored(&self, root: &Path, names: &[String]) -> Result<(), SnapshotError> {
        let status = git_command(&self.git_dir, Some(root))
            .args(["check-ignore", "--no-index", "--stdin", "-z"])
            .stdin(staging::pathspec_file(names)?)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(io_error)?;
        match status.code() {
            Some(1) => Ok(()),
            Some(0) => Err(SnapshotError::Other(
                "refusing to remove an ignored file with no saved copy".into(),
            )),
            _ => Err(invalid_rules()),
        }
    }

    // Batch by object ID and never check out a tree or run a worktree
    // filter. Only fixed .gitignore leaf names from validated parents occur.
    fn materialize_rules(
        &self,
        root: &Path,
        rules: &[(&str, String)],
    ) -> Result<(), SnapshotError> {
        let ids = rules.iter().map(|(_, oid)| oid.clone()).collect::<Vec<_>>();
        let batch = |mode| {
            self.git_output(
                &["cat-file", mode, "-z"],
                Some(&[]),
                None,
                Some(&staging::pathspec_file(&ids)?),
            )
        };
        let info = batch("--batch-check")?;
        let mut headers = info.split(|b| *b == b'\n').filter(|line| !line.is_empty());
        let mut sizes = Vec::with_capacity(rules.len());
        let mut budget = MAX_RULE_BYTES;
        for (_, oid) in rules {
            let header = headers.next().ok_or_else(invalid_rules)?;
            let size = std::str::from_utf8(header)
                .ok()
                .and_then(|line| line.strip_prefix(oid.as_str()))
                .and_then(|tail| tail.strip_prefix(" blob "))
                .and_then(|digits| digits.parse::<usize>().ok())
                .ok_or_else(invalid_rules)?;
            budget = budget.checked_sub(size).ok_or_else(invalid_rules)?;
            sizes.push((header, size));
        }
        if headers.next().is_some() {
            return Err(invalid_rules());
        }
        let bytes = batch("--batch")?;
        let mut rest = bytes.as_slice();
        for ((name, _), (header, size)) in rules.iter().zip(sizes) {
            rest = rest
                .strip_prefix(header)
                .and_then(|s| s.strip_prefix(b"\n"))
                .ok_or_else(invalid_rules)?;
            let (data, tail) = rest.split_at_checked(size).ok_or_else(invalid_rules)?;
            rest = tail.strip_prefix(b"\n").ok_or_else(invalid_rules)?;
            let path = root.join(name);
            fs::create_dir_all(path.parent().ok_or_else(invalid_rules)?).map_err(io_error)?;
            fs::File::create_new(path)
                .and_then(|mut file| file.write_all(data))
                .map_err(io_error)?;
        }
        if !rest.is_empty() {
            return Err(invalid_rules());
        }
        Ok(())
    }
}
