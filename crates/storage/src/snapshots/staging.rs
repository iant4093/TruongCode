//! Git for Windows expands junctions and resolves the physical root before
//! core.longpaths takes effect. For deep roots, give Git a short real directory
//! containing only the inputs to this operation. The persistent index and all
//! objects still belong to the hidden repository. No user file is hard-linked.
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tempfile::TempDir;

use super::{
    git_command, normalize_path, strip_verbatim_prefix, validate_relative_path, SnapshotError,
};

/// Keep room for Git's options and executable path below the Windows
/// CreateProcess ceiling. UTF-8 bytes bound UTF-16 units, and normalized
/// Windows paths need at most two wrapping quotes and a separator.
const PATH_ARG_BUDGET: usize = 16 * 1024;
// Git uses byte-exact index names even on case-insensitive desktops.
// Match candidates literally. No pathspec magic from the caller is parsed.
pub(super) const CHECK_CASE: bool = cfg!(any(windows, target_os = "macos"));
const INDEX_PREFIX: &str = if CHECK_CASE {
    ":(literal,icase)"
} else {
    ":(literal)"
};

pub(super) fn fits_argv(names: &[String]) -> bool {
    names.iter().map(|name| name.len() + 3).sum::<usize>() <= PATH_ARG_BUDGET
}

/// An exceptionally deep Windows name may exceed the entire argv budget.
/// Query its nearest representable parent and let the caller intersect the
/// result with the exact requested names. Never broaden an add this way.
pub(super) fn lookup_name(name: &str) -> Result<&str, SnapshotError> {
    if name.len() + 3 + INDEX_PREFIX.len() <= PATH_ARG_BUDGET {
        return Ok(name);
    }
    name.rmatch_indices('/')
        .find(|(offset, _)| *offset > 0 && offset + 3 + INDEX_PREFIX.len() <= PATH_ARG_BUDGET)
        .map(|(offset, _)| &name[..offset])
        .ok_or_else(|| SnapshotError::Other("snapshot file name is too long for Git".into()))
}

impl super::Inner {
    /// Query the hidden index only, in bounded batches. A missing directory
    /// can yield descendants. Only exact names or verified aliases are ever
    /// used in an add.
    pub(super) fn tracked_names<'a>(
        &self,
        names: impl Iterator<Item = &'a str>,
    ) -> Result<HashSet<String>, SnapshotError> {
        let key = |name: &str| {
            if CHECK_CASE {
                name.to_lowercase()
            } else {
                name.to_owned()
            }
        };
        let mut requested = HashSet::new();
        let mut queries = Vec::new();
        for name in names {
            requested.insert(key(name));
            queries.push(format!("{INDEX_PREFIX}{}", lookup_name(name)?));
            // Git's icase matching can be limited to ASCII. Include
            // literal upper and lower forms for non-ASCII names, still
            // requiring filesystem proof before accepting an alias.
            if CHECK_CASE && !name.is_ascii() {
                for other in [name.to_lowercase(), name.to_uppercase()] {
                    if !other.eq_ignore_ascii_case(name) {
                        queries.push(format!("{INDEX_PREFIX}{}", lookup_name(&other)?));
                    }
                }
            }
        }
        let refs = queries.iter().map(String::as_str).collect::<Vec<_>>();
        let mut tracked = HashSet::new();
        for batch in batches(&refs) {
            let mut args = vec!["ls-files", "-z", "--"];
            args.extend_from_slice(batch);
            let output = self.run_git(&args)?;
            for raw in output
                .split(|byte| *byte == 0)
                .filter(|raw| !raw.is_empty())
            {
                if let Ok(name) = std::str::from_utf8(raw) {
                    if requested.contains(&key(name)) {
                        tracked.insert(name.to_owned());
                    }
                }
            }
        }
        Ok(tracked)
    }
}

fn ambiguous_case(name: &str) -> SnapshotError {
    SnapshotError::Other(format!("ambiguous snapshot case for path {name}"))
}

pub(super) enum DiskEntry {
    Missing,
    Link,
    Name(String),
}

/// Ask the filesystem for the spelling of an existing file. Never list a
/// parent directory or canonicalize through a link. An ordinary symlink can
/// still be snapshotted by exact name, but cannot prove an alias.
pub(super) fn disk_entry(root: &Path, name: &str) -> Result<DiskEntry, SnapshotError> {
    let relative = validate_relative_path(name)?;
    let mut path = root.to_path_buf();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let Some(meta) = metadata(&path)? else {
            return Ok(DiskEntry::Missing);
        };
        if link(&meta) {
            if parts.peek().is_none() {
                return Ok(DiskEntry::Link);
            }
            return Err(ambiguous_case(name));
        }
    }
    let physical = fs::canonicalize(path)
        .map_err(|error| SnapshotError::Io(format!("resolve snapshot path {name}: {error}")))?;
    let suffix = physical
        .strip_prefix(root)
        .map_err(|_| ambiguous_case(name))?;
    if suffix.to_str().is_none()
        || (!cfg!(windows) && suffix.as_os_str().as_encoded_bytes().contains(&b'\\'))
    {
        return Err(ambiguous_case(name));
    }
    let normalized = normalize_path(suffix);
    validate_relative_path(&normalized)?;
    Ok(DiskEntry::Name(normalized))
}

/// Case folding finds candidates, never proof of equivalence. A separately
/// named hard link on a case-sensitive volume must also stay independent.
pub(super) fn case_aliases<'a, 'b>(
    root: &Path,
    wanted: impl Iterator<Item = &'a str>,
    entries: impl Iterator<Item = &'b str>,
) -> Result<HashMap<String, String>, SnapshotError> {
    let mut aliases = HashMap::new();
    if !CHECK_CASE {
        return Ok(aliases);
    }
    let missing = wanted.collect::<Vec<_>>();
    if missing.is_empty() {
        return Ok(aliases);
    }
    let mut matches = missing
        .iter()
        .map(|name| (name.to_lowercase(), None))
        .collect::<HashMap<_, _>>();
    for candidate in entries {
        if let Some(entry) = matches.get_mut(&candidate.to_lowercase()) {
            if entry.replace(candidate).is_some() {
                return Err(ambiguous_case(candidate));
            }
        }
    }
    for name in missing {
        let Some(&Some(candidate)) = matches.get(&name.to_lowercase()) else {
            continue;
        };
        if same_case_target(root, name, candidate)? {
            aliases.insert(name.to_owned(), candidate.to_owned());
        }
    }
    Ok(aliases)
}

fn same_case_target(root: &Path, name: &str, candidate: &str) -> Result<bool, SnapshotError> {
    match (disk_entry(root, name)?, disk_entry(root, candidate)?) {
        (DiskEntry::Name(a), DiskEntry::Name(b)) => Ok(a == b),
        (DiskEntry::Missing, DiskEntry::Missing) => Err(ambiguous_case(name)),
        (DiskEntry::Missing, _) | (_, DiskEntry::Missing) => Ok(false),
        _ => Err(ambiguous_case(name)),
    }
}

/// A tree made on a case-sensitive volume can contain two different blobs
/// that would now overwrite one another. Resolve conflicts before any write.
pub(super) fn check_restore_case<'a>(
    root: &Path,
    targets: impl Iterator<Item = (&'a str, Option<&'a str>)>,
) -> Result<(), SnapshotError> {
    if CHECK_CASE {
        let mut seen = HashMap::new();
        for (name, oid) in targets {
            if let Some((previous, other)) = seen.insert(name.to_lowercase(), (name, oid)) {
                if oid != other && same_case_target(root, name, previous)? {
                    return Err(ambiguous_case(name));
                }
            }
        }
    }
    Ok(())
}

/// Index queries such as ls-files cannot read NUL-delimited pathspecs
/// from stdin. Bound each batch by the encoded length, not a file count.
pub(super) fn batches<'a>(mut names: &'a [&'a str]) -> impl Iterator<Item = &'a [&'a str]> {
    std::iter::from_fn(move || {
        if names.is_empty() {
            return None;
        }
        let mut remaining = PATH_ARG_BUDGET;
        let count = names
            .iter()
            .take_while(|name| {
                let Some(next) = remaining.checked_sub(name.len() + 3) else {
                    return false;
                };
                remaining = next;
                true
            })
            .count();
        let (batch, rest) = names.split_at(count.max(1));
        names = rest;
        Some(batch)
    })
}

pub(super) fn metadata(path: &Path) -> Result<Option<fs::Metadata>, SnapshotError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(SnapshotError::Io(format!(
            "inspect snapshot path {}: {error}",
            path.display()
        ))),
    }
}

// Never turn a nested checkout into ordinary files when staging a
// Windows short-path mirror. A submodule or linked worktree has a .git
// file instead of a directory. The marker itself need not be opened.
fn checkout(dir: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(dir.join(".git")) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

pub(super) fn check_parents(root: &Path, name: &str) -> Result<(), SnapshotError> {
    let Some((parents, _)) = name.rsplit_once('/') else {
        return Ok(());
    };
    let mut dir = root.to_path_buf();
    for part in parents.split('/') {
        dir.push(part);
        let Some(meta) = metadata(&dir)? else { break };
        if link(&meta) {
            return Err(SnapshotError::Other(format!(
                "refusing a linked snapshot parent for {name}"
            )));
        }
        if !meta.is_dir() {
            // The restore planner distinguishes an absent child from a
            // blocked write. Do not probe any deeper through this file.
            break;
        }
        if checkout(&dir)
            .map_err(|e| SnapshotError::Io(format!("inspect snapshot parent for {name}: {e}")))?
        {
            return Err(SnapshotError::Other(format!(
                "cannot snapshot a path inside a nested checkout: {name}"
            )));
        }
    }
    Ok(())
}

/// Anonymous stdin avoids both argv limits and blocked stdin/stdout pipes.
/// NUL separators preserve whitespace, quotes and embedded newlines.
pub(super) fn pathspec_file(names: &[String]) -> Result<File, SnapshotError> {
    let prepare = || -> io::Result<File> {
        let mut file = tempfile::tempfile()?;
        {
            let mut output = io::BufWriter::new(&mut file);
            for name in names {
                output.write_all(name.as_bytes())?;
                output.write_all(&[0])?;
            }
            output.flush()?;
        }
        file.rewind()?;
        Ok(file)
    };
    prepare().map_err(|error| SnapshotError::Io(format!("prepare snapshot path list: {error}")))
}

#[cfg(target_os = "macos")]
impl super::Inner {
    /// With core.precomposeUnicode, Git can store a different spelling
    /// from the one returned by the filesystem. check-attr echoes one
    /// path per argument, in order, even for a deleted or future file.
    /// Consult only the hidden index and ignore the attribute values.
    pub(super) fn git_spellings(
        &self,
        files: &[String],
    ) -> Result<std::collections::HashMap<String, String>, SnapshotError> {
        let unicode = files
            .iter()
            .filter(|name| !name.is_ascii())
            .map(String::as_str)
            .collect::<Vec<_>>();
        if unicode.iter().any(|name| name.len() + 3 > PATH_ARG_BUDGET) {
            return Err(SnapshotError::Other(
                "snapshot file name is too long for Git".into(),
            ));
        }
        let mut aliases = std::collections::HashMap::new();
        let malformed = || SnapshotError::Git("invalid path response from git check-attr".into());
        for batch in batches(&unicode) {
            let mut args = vec![
                "--literal-pathspecs",
                "check-attr",
                "--cached",
                "-z",
                "snapshot",
                "--",
            ];
            args.extend_from_slice(batch);
            let output = self.run_git(&args)?;
            let mut fields = output.split(|byte| *byte == 0);
            for &original in batch {
                let raw = fields.next().ok_or_else(malformed)?;
                if fields.next() != Some(b"snapshot".as_slice()) || fields.next().is_none() {
                    return Err(malformed());
                }
                if raw == original.as_bytes() {
                    continue;
                }
                let spelling = std::str::from_utf8(raw).map_err(|_| malformed())?;
                let path = validate_relative_path(spelling)?;
                verify_alias(&self.canonical_workspace_root, Path::new(original), &path)?;
                aliases.insert(original.to_owned(), spelling.to_owned());
            }
            if fields.next() != Some(b"".as_slice()) || fields.next().is_some() {
                return Err(malformed());
            }
        }
        Ok(aliases)
    }
}

/// A workspace on a different volume may distinguish two spellings which
/// the hidden Git repository combines. Check missing tails and parents too.
#[cfg(target_os = "macos")]
fn verify_alias(root: &Path, original: &Path, spelling: &Path) -> Result<(), SnapshotError> {
    use std::os::unix::fs::MetadataExt;
    let ambiguous = || {
        SnapshotError::Other(format!(
            "ambiguous Unicode spelling for snapshot path {}",
            original.display()
        ))
    };
    if original.components().count() != spelling.components().count() {
        return Err(ambiguous());
    }
    for (a, b) in original.ancestors().zip(spelling.ancestors()) {
        if a == b {
            break;
        }
        match (metadata(&root.join(a))?, metadata(&root.join(b))?) {
            (None, None) => {}
            (Some(left), Some(right)) if left.dev() == right.dev() && left.ino() == right.ino() => {
            }
            _ => return Err(ambiguous()),
        }
    }
    Ok(())
}

/// None requests an initial full seed. An empty list is an index-only operation.
/// Also exercise this code in unit tests on hosts without MAX_PATH.
pub(crate) fn prepare(
    root: &Path,
    git_dir: &Path,
    selected: Option<&[String]>,
) -> Result<Option<TempDir>, SnapshotError> {
    if !(cfg!(windows) || cfg!(test)) || root.as_os_str().len() < 240 {
        return Ok(None);
    }
    let stage = || -> io::Result<TempDir> {
        let source = fs::canonicalize(root)?;
        let base = strip_verbatim_prefix(&fs::canonicalize(std::env::temp_dir())?);
        if fs::canonicalize(&base)?.starts_with(&source) || base.as_os_str().len() >= 220 {
            return Err(io::Error::other(
                "a short temporary directory outside the workspace is required",
            ));
        }
        let staging = tempfile::Builder::new().prefix("tc-").tempdir_in(base)?;
        let tree = Tree {
            source: &source,
            target: staging.path(),
            git_dir,
        };
        match selected {
            None => tree.seed()?,
            Some(paths) => tree.selected(paths)?,
        }
        Ok(staging)
    };
    stage()
        .map(Some)
        .map_err(|error| SnapshotError::Io(format!("prepare deep Git workspace: {error}")))
}

struct Tree<'a> {
    source: &'a Path,
    target: &'a Path,
    git_dir: &'a Path,
}

pub(super) fn link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

impl Tree<'_> {
    /// Preserve nested ignore and attribute rules even during a one-file add.
    fn rules(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(self.target.join(dir))?;
        for name in [".gitignore", ".gitattributes"] {
            self.copy(&dir.join(name))?;
        }
        Ok(())
    }

    fn copy(&self, relative: &Path) -> io::Result<()> {
        let path = self.source.join(relative);
        let target = self.target.join(relative);
        if target.exists() {
            return Ok(());
        }
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        if link(&meta) || !meta.is_file() || !fs::canonicalize(&path)?.starts_with(self.source) {
            return Err(io::Error::other(
                "refusing a linked or non-file snapshot input",
            ));
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(
                windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
            );
        }
        let mut input = options.open(path)?;
        let opened = input.metadata()?;
        if link(&opened) || !opened.is_file() {
            return Err(io::Error::other("snapshot input changed during open"));
        }
        let mut output = File::create_new(target)?;
        io::copy(&mut input, &mut output)?;
        Ok(())
    }

    fn selected(&self, paths: &[String]) -> io::Result<()> {
        let mut checked = HashSet::new();
        for relative in paths {
            let file = validate_relative_path(relative).map_err(io::Error::other)?;
            let mut dirs: Vec<_> = file.ancestors().skip(1).collect();
            dirs.reverse();
            for dir in dirs {
                if checked.contains(dir) {
                    continue;
                }
                let path = self.source.join(dir);
                let meta = match fs::symlink_metadata(&path) {
                    Ok(meta) => meta,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                    Err(e) => return Err(e),
                };
                if link(&meta)
                    || !meta.is_dir()
                    || (!dir.as_os_str().is_empty() && checkout(&path)?)
                    || !fs::canonicalize(path)?.starts_with(self.source)
                {
                    return Err(io::Error::other("refusing linked snapshot parent"));
                }
                self.rules(dir)?;
                checked.insert(dir.to_owned());
            }
            self.copy(&file)?;
        }
        Ok(())
    }

    /// Ask Git for ignore decisions in batches *before* copying bytes or
    /// descending into build directories. The short tree contains the same
    /// ignore files and directory structure, including nested negations.
    fn seed(&self) -> io::Result<()> {
        let hidden = fs::canonicalize(self.git_dir)?;
        let mut dirs = VecDeque::from([PathBuf::new()]);
        while !dirs.is_empty() {
            let mut candidates = Vec::new();
            for _ in 0..dirs.len() {
                let Some(dir) = dirs.pop_front() else { break };
                self.rules(&dir)?;
                for entry in fs::read_dir(self.source.join(&dir))? {
                    let entry = entry?;
                    let name = entry.file_name();
                    if name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case("git~1") {
                        continue;
                    }
                    let meta = fs::symlink_metadata(entry.path())?;
                    if link(&meta) || (!meta.is_file() && !meta.is_dir()) {
                        continue;
                    }
                    let relative = dir.join(name);
                    if meta.is_dir() {
                        if fs::canonicalize(entry.path())? == hidden || checkout(&entry.path())? {
                            continue;
                        }
                        fs::create_dir_all(self.target.join(&relative))?;
                    }
                    candidates.push((relative, meta.is_dir()));
                }
            }
            if candidates.is_empty() {
                continue;
            }
            let ignored = self.ignored(&candidates)?;
            for (relative, directory) in candidates {
                if ignored.contains(&normalize_path(&relative)) {
                    continue;
                }
                if directory {
                    dirs.push_back(relative);
                } else {
                    self.copy(&relative)?;
                }
            }
        }
        Ok(())
    }

    fn ignored(&self, paths: &[(PathBuf, bool)]) -> io::Result<HashSet<String>> {
        // Avoid both command-line limits and pipe deadlocks for large seeds.
        let mut input = tempfile::tempfile()?;
        for (path, _) in paths {
            input.write_all(normalize_path(path).as_bytes())?;
            input.write_all(&[0])?;
        }
        input.rewind()?;
        let result = git_command(self.git_dir, Some(self.target))
            .args(["check-ignore", "--stdin", "-z"])
            .stdin(Stdio::from(input))
            .output()?;
        if !matches!(result.status.code(), Some(0 | 1)) {
            return Err(io::Error::other(format!(
                "Git ignore check: {}",
                String::from_utf8_lossy(&result.stderr)
            )));
        }
        Ok(String::from_utf8_lossy(&result.stdout)
            .split_terminator('\0')
            .map(str::to_owned)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_path_lists_bound_queries_and_keep_raw_nul_delimiters() {
        use std::io::Read;
        let names: Vec<_> = (0..620)
            .map(|i| format!("folder/[{i}] café 東京 🦀\n\".txt"))
            .collect();
        assert!(!fits_argv(&names));
        let refs: Vec<_> = names.iter().map(String::as_str).collect();
        let mut seen = Vec::new();
        for batch in batches(&refs) {
            assert!(!batch.is_empty());
            assert!(batch.iter().map(|name| name.len() + 3).sum::<usize>() <= PATH_ARG_BUDGET);
            seen.extend_from_slice(batch);
        }
        assert_eq!(seen, refs);
        let mut bytes = Vec::new();
        pathspec_file(&names)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(bytes, format!("{}\0", names.join("\0")).as_bytes());
        let deep = format!("{}file", "目录/".repeat(3500));
        let parent = lookup_name(&deep).unwrap();
        assert!(parent.len() + 3 <= PATH_ARG_BUDGET);
        assert!(deep.starts_with(&format!("{parent}/")));
    }

    #[test]
    fn deep_staging_keeps_rules_and_excludes_unrelated_bytes_and_links() {
        let lab = tempfile::tempdir().unwrap();
        let root = lab.path().join("long directory/".repeat(20));
        let git = lab.path().join("state.git");
        fs::create_dir_all(root.join("src/build")).unwrap();
        fs::create_dir(root.join(".git")).unwrap();
        fs::write(root.join(".git/config"), "private").unwrap();
        fs::write(root.join("src/.gitignore"), "build/\n*.bin\n!keep.bin\n").unwrap();
        fs::write(root.join(".gitattributes"), "*.bin binary\n").unwrap();
        fs::write(root.join("src/build/tmp"), "generated").unwrap();
        fs::write(root.join("src/skip.bin"), "ignored").unwrap();
        fs::write(root.join("src/keep.bin"), "content").unwrap();
        fs::write(root.join("extra"), "unrelated").unwrap();
        fs::create_dir_all(root.join("other/.git")).unwrap();
        fs::write(root.join("other/local"), "unrelated changes").unwrap();
        fs::create_dir(root.join("linked")).unwrap();
        fs::write(root.join("linked/.git"), "gitdir: ../another").unwrap();
        fs::write(root.join("linked/local"), "unrelated changes").unwrap();
        let external = lab.path().join("outside");
        fs::create_dir(&external).unwrap();
        fs::write(external.join("key"), "secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&external, root.join("escape")).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&external, root.join("escape")).unwrap();

        assert!(git_command(&git, None)
            .args(["init", "--bare", "--quiet"])
            .arg(&git)
            .status()
            .unwrap()
            .success());
        let full = prepare(&root, &git, None).unwrap().unwrap();
        for absent in ["src/build/tmp", "src/skip.bin", "escape/key", ".git/config"] {
            assert!(!full.path().join(absent).exists(), "{absent}");
        }
        for present in ["extra", "src/keep.bin", ".gitattributes", "src/.gitignore"] {
            assert!(full.path().join(present).is_file(), "{present}");
        }
        for name in ["other", "linked"] {
            assert!(!full.path().join(name).exists());
            assert!(prepare(&root, &git, Some(&[format!("{name}/local")])).is_err());
        }
        let stage_path = full.path().to_owned();
        drop(full);
        assert!(!stage_path.exists());

        let delta = prepare(
            &root,
            &git,
            Some(&["src/keep.bin".into(), "src/deleted".into()]),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            fs::read(delta.path().join("src/keep.bin")).unwrap(),
            b"content"
        );
        assert!(delta.path().join(".gitattributes").is_file());
        assert!(delta.path().join("src/.gitignore").is_file());
        assert!(!delta.path().join("extra").exists());
        assert!(!delta.path().join("src/deleted").exists());
        for bad in ["escape/key", "../outside/key", ".git/config"] {
            assert!(prepare(&root, &git, Some(&[bad.into()])).is_err(), "{bad}");
        }
        assert_eq!(fs::read(external.join("key")).unwrap(), b"secret");
    }
}
