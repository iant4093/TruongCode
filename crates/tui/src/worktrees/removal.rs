//! Git's own removal check uses ordinary porcelain status. That can omit
//! ignored and untracked files, and some index flags suppress tracked edits.
//! Inspect the exact linked checkout before allowing the ordinary Git check.

use super::{canonical_path, git_command, WorktreeError, WorktreeInfo, WorktreeList};
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{ChildStdout, Command, Output, Stdio};

fn unverified() -> WorktreeError {
    WorktreeError::RemoveFailed("Could not verify the checkout and its local changes.".into())
}

fn command(root: &Path) -> Command {
    let mut cmd = git_command(root);
    // Do not inherit a caller's index, config overrides or executable paths.
    // Apply these constraints to Git's own status subprocess during removal too.
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            cmd.env_remove(name);
        }
    }
    harden(cmd)
}

pub(super) fn harden(mut cmd: Command) -> Command {
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_DIR", ".git")
        .env("GIT_WORK_TREE", ".")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.ignoreStat=false",
            "-c",
            "core.ignoreCase=false",
            "-c",
            "core.trustCtime=true",
            "-c",
            "core.checkStat=default",
            "-c",
            "status.showUntrackedFiles=all",
            "-c",
            "status.submoduleSummary=false",
            "-c",
            "status.verbose=false",
            "-c",
            "submodule.recurse=false",
        ]);
    #[cfg(unix)]
    cmd.args(["-c", "core.fileMode=true"]);
    cmd
}

// A native checkout may have inherited autocrlf from Git for Windows.
// Blindly disabling the global and system config during removal then makes
// an untouched CRLF file look modified when Git re-reads it. Read only these
// two data values with Git's normal precedence. Hooks, filters and executable
// paths stay isolated for both the status check and the actual removal.
#[derive(PartialEq, Eq)]
pub(super) struct TextSettings {
    autocrlf: &'static str,
    eol: &'static str,
}

impl TextSettings {
    fn read(root: &Path) -> Result<Self, WorktreeError> {
        Self::read_with(|| git_command(root))
    }

    fn read_with(mut git: impl FnMut() -> Command) -> Result<Self, WorktreeError> {
        let mut get = |name: &str, default: &str| {
            let mut cmd = git();
            cmd.args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
            ]);
            inspect_command(
                cmd,
                &["config", "-z", "--default", default, "--get", name],
                0,
                |out| {
                    let mut value = Vec::new();
                    out.take(32)
                        .read_to_end(&mut value)
                        .map_err(|_| unverified())?;
                    if value.len() >= 32 || value.pop() != Some(0) {
                        return Err(unverified());
                    }
                    value.make_ascii_lowercase();
                    Ok(value)
                },
            )
        };
        let autocrlf = match get("core.autocrlf", "false")?.as_slice() {
            b"true" | b"yes" | b"on" | b"1" => "true",
            b"false" | b"no" | b"off" | b"0" | b"" => "false",
            b"input" => "input",
            _ => return Err(unverified()),
        };
        let eol = match get("core.eol", "native")?.as_slice() {
            b"lf" => "lf",
            b"crlf" => "crlf",
            b"native" => "native",
            _ => return Err(unverified()),
        };
        Ok(Self { autocrlf, eol })
    }

    fn command(&self, root: &Path) -> Command {
        self.apply(command(root))
    }

    pub(super) fn apply(&self, mut cmd: Command) -> Command {
        cmd.arg("-c")
            .arg(format!("core.autocrlf={}", self.autocrlf))
            .arg("-c")
            .arg(format!("core.eol={}", self.eol));
        cmd
    }
}

// Stream both pipes. A warning (for instance an unreadable directory) makes
// even a successful empty status inconclusive. Never put paths in errors.
fn inspect<T>(
    root: &Path,
    args: &[&str],
    expected: i32,
    check: impl FnOnce(BufReader<ChildStdout>) -> Result<T, WorktreeError>,
) -> Result<T, WorktreeError> {
    inspect_command(command(root), args, expected, check)
}

pub(super) fn inspect_command<T>(
    mut command: Command,
    args: &[&str],
    expected: i32,
    check: impl FnOnce(BufReader<ChildStdout>) -> Result<T, WorktreeError>,
) -> Result<T, WorktreeError> {
    let mut child = command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| unverified())?;
    let stderr = child.stderr.take();
    let warning = std::thread::Builder::new().spawn(move || {
        stderr.is_some_and(|mut stream| matches!(io::copy(&mut stream, &mut io::sink()), Ok(0)))
    });
    let Ok(warning) = warning else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(unverified());
    };
    let result = child
        .stdout
        .take()
        .ok_or_else(unverified)
        .and_then(|pipe| check(BufReader::new(pipe)));
    let status = child.wait();
    let quiet = warning.join();
    let checked = result?;
    if status.ok().and_then(|s| s.code()) != Some(expected) || !matches!(quiet, Ok(true)) {
        return Err(unverified());
    }
    Ok(checked)
}

pub(super) fn link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn admin_dir(root: &Path) -> Result<PathBuf, WorktreeError> {
    inspect(root, &["rev-parse", "--absolute-git-dir"], 0, |out| {
        let mut name = String::new();
        out.take(65537)
            .read_to_string(&mut name)
            .map_err(|_| unverified())?;
        if name.len() > 65536 || !name.ends_with('\n') {
            return Err(unverified());
        }
        canonical_path(name.trim_end_matches(['\r', '\n'])).map_err(|_| unverified())
    })
}

// Never run status inside a populated submodule. An empty, uninitialized
// gitlink is harmless. Do not follow an ancestor link while checking it.
fn empty_gitlink(root: &Path, name: &[u8]) -> Result<(), WorktreeError> {
    let name = std::str::from_utf8(name).map_err(|_| unverified())?;
    let mut path = root.to_owned();
    for component in Path::new(name).components() {
        let Component::Normal(part) = component else {
            return Err(unverified());
        };
        path.push(part);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Ok(meta) if !link(&meta) && meta.is_dir() => {}
            _ => return Err(unverified()),
        }
    }
    if fs::read_dir(path)
        .map_err(|_| unverified())?
        .next()
        .is_some()
    {
        return Err(WorktreeError::DirtyWorktree);
    }
    Ok(())
}

fn check_index(root: &Path, mut rows: impl BufRead) -> Result<(), WorktreeError> {
    let mut row = Vec::new();
    loop {
        row.clear();
        let size = rows
            .by_ref()
            .take(65537)
            .read_until(0, &mut row)
            .map_err(|_| unverified())?;
        if size == 0 {
            return Ok(());
        }
        if size > 65536 || row.pop() != Some(0) {
            return Err(unverified());
        }
        // Only H is a normal cached path. In particular, skip-worktree (S)
        // and assume-unchanged (lowercase) can hide modified files.
        if !row.starts_with(b"H ") {
            return Err(WorktreeError::DirtyWorktree);
        }
        let tab = row
            .iter()
            .position(|byte| *byte == b'\t')
            .ok_or_else(unverified)?;
        let name = &row[tab + 1..];
        let fields = &row[..tab];
        if name.is_empty() || !fields.ends_with(b" 0") {
            return Err(unverified());
        }
        if fields.starts_with(b"H 160000 ") {
            empty_gitlink(root, name)?;
        }
    }
}

// A valid .git file can still belong to a sibling checkout. Bind both
// directions of the link, including repositories using relative gitdirs.
pub(super) fn verify_links(root: &Path, admin: &Path) -> Result<(), WorktreeError> {
    let pointer = root.join(".git");
    let back = admin.join("gitdir");
    for file in [&pointer, &back, &admin.join("index")] {
        let meta = fs::symlink_metadata(file).map_err(|_| unverified())?;
        if link(&meta) || !meta.is_file() {
            return Err(unverified());
        }
    }
    let mut recorded = String::new();
    fs::File::open(back)
        .and_then(|file| file.take(65537).read_to_string(&mut recorded))
        .map_err(|_| unverified())?;
    let recorded = admin.join(recorded.trim_end_matches(['\r', '\n']));
    if canonical_path(recorded).map_err(|_| unverified())? != pointer {
        return Err(unverified());
    }
    Ok(())
}

fn linked_admin(owner: &Path, root: &Path) -> Result<PathBuf, WorktreeError> {
    let pointer = fs::symlink_metadata(root.join(".git")).map_err(|_| unverified())?;
    if link(&pointer) || !pointer.is_file() {
        return Err(unverified());
    }
    let admin = admin_dir(root)?;
    if admin.parent() != Some(owner.join("worktrees").as_path()) {
        return Err(unverified());
    }
    verify_links(root, &admin)?;
    Ok(admin)
}

// Preserve physical identities through host validation and Git inspection.
// Replacing a clean checkout at the same name, branch and HEAD must still
// require a fresh removal request.
pub(super) fn pin(
    main: &Path,
    entry: &WorktreeInfo,
) -> Result<Vec<super::reviewed::Pin>, WorktreeError> {
    let path = Path::new(&entry.path);
    let owner = admin_dir(main)?;
    let mut paths = vec![main.to_owned(), owner.clone()];
    match fs::symlink_metadata(path) {
        Ok(meta) if !link(&meta) && meta.is_dir() => {
            paths.push(path.to_owned());
            paths.push(linked_admin(&owner, path)?);
        }
        Err(error) if entry.prunable && error.kind() == io::ErrorKind::NotFound => {}
        _ => return Err(unverified()),
    }
    paths
        .iter()
        .map(|path| super::reviewed::Pin::open(path).map_err(|_| unverified()))
        .collect()
}

/// Return None only for a genuinely missing, prunable checkout.
pub(super) fn check(
    main: &Path,
    listed: &WorktreeList,
    entry: &WorktreeInfo,
    requested: &str,
) -> Result<Option<TextSettings>, WorktreeError> {
    let root = Path::new(&entry.path);
    if listed
        .worktrees
        .iter()
        .filter(|other| other.path == entry.path)
        .count()
        != 1
    {
        return Err(unverified());
    }
    match fs::symlink_metadata(root) {
        Err(error) if entry.prunable && error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Ok(meta) if meta.is_dir() && !link(&meta) && !entry.prunable => {}
        _ => return Err(unverified()),
    }
    let request = fs::symlink_metadata(requested.trim()).map_err(|_| unverified())?;
    if link(&request) {
        return Err(unverified());
    }
    verified_clean(main, root).map(Some)
}

pub(super) fn verified_clean(main: &Path, root: &Path) -> Result<TextSettings, WorktreeError> {
    checked_status(main, root, |settings| clean_status(root, settings))
        .map(|(settings, ())| settings)
}

// Only for a refusal in the local user interface. A list of examples (even
// an empty list) must never serve as proof that a checkout can be removed.
pub(super) fn change_examples(main: &Path, root: &Path) -> Result<Vec<String>, WorktreeError> {
    checked_status(main, root, |settings| {
        inspect_command(
            settings.command(root),
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--no-renames",
                "--untracked-files=all",
                "--ignore-submodules=none",
            ],
            0,
            |mut out| {
                let mut names = Vec::new();
                let mut row = Vec::new();
                let mut left = 64 * 1024;
                while left > 0 && names.len() < 32 {
                    row.clear();
                    let read = out
                        .by_ref()
                        .take(left)
                        .read_until(0, &mut row)
                        .map_err(|_| unverified())?;
                    if read == 0 || row.pop() != Some(0) {
                        break;
                    }
                    left -= read as u64;
                    if row.get(2) != Some(&b' ') || row.starts_with(b"!!") {
                        continue;
                    }
                    if let Ok(name) = std::str::from_utf8(&row[3..]) {
                        if name.len() <= 512
                            && !name.is_empty()
                            && !name.contains('\\')
                            && name
                                .split('/')
                                .all(|part| !matches!(part, "" | "." | ".." | ".git"))
                            && Path::new(name)
                                .components()
                                .all(|p| matches!(p, Component::Normal(_)))
                        {
                            names.push(name.to_owned());
                        }
                    }
                }
                // Read remaining output without allocating the full listing.
                io::copy(&mut out, &mut io::sink()).map_err(|_| unverified())?;
                Ok(names)
            },
        )
    })
    .map(|(_, names)| names)
}

fn checked_status<T>(
    main: &Path,
    root: &Path,
    inspect_status: impl FnOnce(&TextSettings) -> Result<T, WorktreeError>,
) -> Result<(TextSettings, T), WorktreeError> {
    let admin = linked_admin(&admin_dir(main)?, root)?;
    // Status itself can execute repository-defined conversion programs.
    // An absent key yields status 1. Treat lookup errors as unsafe too.
    inspect(
        root,
        &[
            "config",
            "--name-only",
            "--get-regexp",
            r"^filter\..*\.(process|clean)$",
        ],
        1,
        |mut out| {
            if !out.fill_buf().map_err(|_| unverified())?.is_empty() {
                return Err(WorktreeError::RemoveFailed(
                    "Local Git filters prevent a safe check.".into(),
                ));
            }
            Ok(())
        },
    )?;
    inspect(root, &["ls-files", "--stage", "-v", "-z"], 0, |rows| {
        check_index(root, rows)
    })?;
    let settings = TextSettings::read(root)?;
    let value = inspect_status(&settings)?;
    if canonical_path(root).map_err(|_| unverified())? != root || admin_dir(root)? != admin {
        return Err(unverified());
    }
    verify_links(root, &admin)?;
    Ok((settings, value))
}

fn clean_status(root: &Path, settings: &TextSettings) -> Result<(), WorktreeError> {
    inspect_command(
        settings.command(root),
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignored",
            "--ignore-submodules=none",
        ],
        0,
        |mut out| {
            if !out.fill_buf().map_err(|_| unverified())?.is_empty() {
                return Err(WorktreeError::DirtyWorktree);
            }
            Ok(())
        },
    )
}

/// Keep just enough of a Git failure to recognize its typed error.
pub(super) fn run(
    main: &Path,
    settings: Option<&TextSettings>,
    args: &[&str],
) -> Result<Output, WorktreeError> {
    let mut cmd = settings.map_or_else(|| command(main), |s| s.command(main));
    let mut child = cmd
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| unverified())?;
    let mut stderr = Vec::new();
    let read = child
        .stderr
        .take()
        .ok_or_else(unverified)
        .and_then(|mut pipe| {
            pipe.by_ref()
                .take(4096)
                .read_to_end(&mut stderr)
                .map_err(|_| unverified())?;
            io::copy(&mut pipe, &mut io::sink()).map_err(|_| unverified())
        });
    let status = child.wait().map_err(|_| unverified())?;
    read?;
    Ok(Output {
        status,
        stderr,
        stdout: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherited_crlf_is_clean_but_real_edits_still_block_removal() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("checkout");
        let global = dir.path().join("global.config");
        fs::create_dir(&root).unwrap();
        fs::write(&global, "[core]\n  autocrlf = true\n  eol = native\n[filter \"example\"]\n  clean = never-run\n").unwrap();
        let git = || {
            let mut cmd = git_command(&root);
            cmd.env("GIT_CONFIG_GLOBAL", &global)
                .env("GIT_CONFIG_NOSYSTEM", "1");
            cmd
        };
        let file = root.join("config.toml");
        fs::write(&file, b"key = 10\n").unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["-c", "core.autocrlf=false", "add", "config.toml"],
            &[
                "-c",
                "user.name=Dev",
                "-c",
                "user.email=dev@example.test",
                "commit",
                "-qm",
                "Start",
            ],
        ] {
            let output = git().args(args).output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        // Use Git's real checkout path so the index records the physical
        // CRLF length. Move mtime back to force an actual content check.
        fs::remove_file(&file).unwrap();
        let checkout = git()
            .args(["checkout-index", "-u", "--", "config.toml"])
            .output()
            .unwrap();
        assert!(checkout.status.success());
        assert_eq!(fs::read(&file).unwrap(), b"key = 10\r\n");
        fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
            .unwrap();
        let plain = TextSettings {
            autocrlf: "false",
            eol: "native",
        };
        assert_eq!(
            clean_status(&root, &plain),
            Err(WorktreeError::DirtyWorktree)
        );
        let text = TextSettings::read_with(git).unwrap();
        assert_eq!(text.autocrlf, "true");
        clean_status(&root, &text).unwrap();
        let config = text
            .command(&root)
            .args(["config", "--get", "filter.example.clean"])
            .output()
            .unwrap();
        assert_eq!(config.status.code(), Some(1));
        fs::write(&file, b"key = 1000\r\n").unwrap();
        assert_eq!(
            clean_status(&root, &text),
            Err(WorktreeError::DirtyWorktree)
        );
        assert_eq!(fs::read(&file).unwrap(), b"key = 1000\r\n");
        fs::write(&global, "[core]\n  autocrlf = unsafe\n").unwrap();
        assert!(TextSettings::read_with(git).is_err());
    }

    #[test]
    fn local_index_records_are_bounded_and_truncation_fails_closed() {
        let root = tempfile::tempdir().unwrap();
        for row in [
            &b"H 100644 abc 0\tREADME"[..],
            &b"H \0"[..],
            &[b'x'; 65537][..],
        ] {
            assert!(check_index(root.path(), row).is_err());
        }
    }

    #[test]
    fn removal_commands_clear_git_overrides_disable_hooks_and_keep_status_local() {
        let cmd = command(Path::new("checkout"));
        let env: std::collections::HashMap<_, _> = cmd
            .get_envs()
            .map(|(key, val)| (key.to_string_lossy(), val.and_then(|v| v.to_str())))
            .collect();
        for key in [
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_PARAMETERS",
            "GIT_INDEX_FILE",
            "GIT_EXEC_PATH",
        ] {
            assert_eq!(env.get(key), Some(&None), "{key}");
        }
        assert_eq!(env.get("GIT_DIR"), Some(&Some(".git")));
        assert_eq!(env.get("GIT_WORK_TREE"), Some(&Some(".")));
        assert_eq!(env.get("GIT_NO_LAZY_FETCH"), Some(&Some("1")));
        for setting in [
            "core.hooksPath=/dev/null",
            "core.fsmonitor=false",
            "status.showUntrackedFiles=all",
        ] {
            assert!(cmd.get_args().any(|arg| arg == setting), "{setting}");
        }
    }
}
