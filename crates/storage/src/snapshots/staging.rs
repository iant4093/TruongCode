//! Git for Windows expands junctions and resolves the physical root before
//! core.longpaths takes effect. For deep roots, give Git a short real directory
//! containing only the inputs to this operation. The persistent index and all
//! objects still belong to the hidden repository. No user file is hard-linked.
use std::collections::{HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tempfile::TempDir;

use super::{
    git_command, normalize_path, strip_verbatim_prefix, validate_relative_path, SnapshotError,
};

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

fn link(metadata: &fs::Metadata) -> bool {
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
                        if fs::canonicalize(entry.path())? == hidden {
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
