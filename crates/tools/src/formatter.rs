//! Transform an edit in an isolated directory before the existing guarded
//! commit. No formatter receives an actual workspace path. A denial or bad
//! formatter leaves the proposed edit intact. Cancellation aborts the edit.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use opencode_core::{normalize_path, PermissionAction, ToolContext, ToolError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::path_guard::{DenyFilter, GuardedPath};

const MAX_BYTES: usize = 4 * 1024 * 1024;

#[cfg(test)]
#[tokio::test]
async fn history_selector_cannot_be_injected_into_a_formatter() {
    const STAGE: &str = "TRUONGCODE_FORMAT_HISTORY_TEST";
    if std::env::var_os(STAGE).is_some() {
        assert!(!std::env::vars_os().any(|(name, _)| name.eq_ignore_ascii_case("OPENCODE_RS_DB")));
        assert_eq!(std::env::var("OPENCODE_RS_DB_OTHER").unwrap(), "kept");
        return;
    }
    let formatter = Formatter {
        name: "synthetic".into(),
        command: vec![
            "fixture".into(),
            "--exact".into(),
            "formatter::history_selector_cannot_be_injected_into_a_formatter".into(),
        ],
        extensions: vec!["txt".into()],
        environment: BTreeMap::from([
            (STAGE.into(), "probe".into()),
            ("OPENCODE_RS_DB".into(), "history/rejected.db".into()),
            ("Opencode_rs_DB".into(), "history/rejected.db".into()),
            ("OPENCODE_RS_DB_OTHER".into(), "kept".into()),
        ]),
        timeout: Duration::from_secs(5),
    };
    let output = formatter
        .run(
            &std::env::current_exe().unwrap(),
            OsString::new(),
            "txt",
            "",
        )
        .await
        .unwrap();
    assert!(output.contains("1 passed"));
}

/// One global, trusted command in preference order, with no shell expansion.
/// If an argument contains `$FILE` the program rewrites a temporary copy.
/// Otherwise it receives the proposal on stdin and returns text on stdout.
#[derive(Clone)]
pub struct Formatter {
    pub name: String,
    pub command: Vec<String>,
    pub extensions: Vec<String>,
    pub environment: BTreeMap<String, String>,
    pub timeout: Duration,
}

#[derive(Clone, Default)]
pub struct Formatters(Arc<[Formatter]>);

impl fmt::Debug for Formatters {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|item| &item.name))
            .finish()
    }
}

// A report may be returned to the model. Do not include paths, commands,
// arguments, environment, child output or operating system errors here.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Skip {
    Unavailable,
    Input,
    Permission,
    Changed,
    TimedOut,
    Failed,
    InvalidOutput,
}

impl Skip {
    fn reason(self) -> &'static str {
        match self {
            Self::Unavailable => "No eligible formatter executable was found.",
            Self::Input => "The input was too large or contained binary data.",
            Self::Permission => "Formatting was not authorized.",
            Self::Changed => "The formatter changed after approval.",
            Self::TimedOut => "The formatter timed out.",
            Self::Failed => "The formatter failed.",
            Self::InvalidOutput => "The formatter returned unusable output.",
        }
    }
}

#[derive(Default)]
pub(crate) struct Report {
    successes: BTreeMap<String, usize>,
    unchanged: BTreeMap<String, usize>,
    skipped: BTreeMap<Skip, usize>,
}

impl Report {
    pub(crate) fn describe(&self, mut text: String) -> String {
        for (name, count) in &self.successes {
            let plural = if *count == 1 { "" } else { "s" };
            text.push_str(&format!("\nFormatted {count} file{plural} with {name}."));
        }
        for (name, count) in &self.unchanged {
            let plural = if *count == 1 { "" } else { "s" };
            text.push_str(&format!("\n{name} left {count} file{plural} unchanged."));
        }
        for (reason, count) in &self.skipped {
            let plural = if *count == 1 { "" } else { "s" };
            text.push_str(&format!(
                "\nFormatting skipped for {count} file{plural}. {} Kept the proposed changes.",
                reason.reason()
            ));
        }
        text
    }
}

impl Formatters {
    pub fn new(items: Vec<Formatter>) -> Self {
        Self(items.into())
    }

    /// Filter by the real destination extension, including after a move.
    pub(crate) async fn apply(
        &self,
        ctx: &ToolContext,
        path: &GuardedPath,
        proposal: &mut String,
        report: &mut Report,
    ) -> Result<(), ToolError> {
        if self.0.is_empty() || proposal.is_empty() {
            return Ok(());
        }
        let Some(ext) = path.canonical.extension().and_then(|s| s.to_str()) else {
            return Ok(());
        };
        let ext = ext.to_ascii_lowercase();
        if !ext
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+-_".contains(&c))
        {
            return Ok(());
        }
        let candidates = self.0.iter().filter(|f| f.extensions.contains(&ext));
        // A missing fallback must not mask the last attempted formatter's
        // result. Publish one outcome per file, only after trying alternatives.
        let mut skipped = None;
        for item in candidates {
            ctx.ensure_writable()?;
            skipped.get_or_insert(Skip::Unavailable);
            if proposal.len() > MAX_BYTES || proposal.contains('\0') {
                skipped = Some(Skip::Input);
                break;
            }
            if DenyFilter::new(ctx, PermissionAction::Read)?.blocked(path) {
                skipped = Some(Skip::Permission);
                break;
            }
            let Some(program) = item.executable(&ctx.workspace_root) else {
                continue;
            };
            // Check denials against both spellings, but do not let a saved
            // formatter approval authorize an arbitrary shell invocation. The
            // proposal, environment and custom arguments stay off the bus.
            let mut resolved = item.command.clone();
            resolved[0] = normalize_path(&program.path);
            if [item.command.join(" "), resolved.join(" ")]
                .iter()
                .any(|target| {
                    ctx.permission_requester
                        .is_explicitly_denied(PermissionAction::Shell, target)
                })
            {
                skipped = Some(Skip::Permission);
                break;
            }
            let target = format!("{} [formatter {} on .{}]", resolved[0], item.name, ext);
            let decision = tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
                result = ctx.check_permission(PermissionAction::Shell, target) => result,
            };
            match decision {
                Ok(()) => {}
                Err(ToolError::Cancelled) => return Err(ToolError::Cancelled),
                Err(_) => {
                    skipped = Some(Skip::Permission);
                    break;
                }
            }
            // Never switch to a different executable after an approval.
            if item.executable(&ctx.workspace_root).as_ref() != Some(&program) {
                skipped = Some(Skip::Changed);
                break;
            }
            let body = proposal.strip_prefix('\u{feff}').unwrap_or(proposal);
            let operation = item.run(&program.path, program.search_path, &ext, body);
            let value = tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
                output = tokio::time::timeout(item.timeout, operation) => output,
            };
            let text = match value {
                Err(_) => {
                    skipped = Some(Skip::TimedOut);
                    continue;
                }
                Ok(Err(error)) => {
                    skipped = Some(if error.kind() == io::ErrorKind::InvalidData {
                        Skip::InvalidOutput
                    } else {
                        Skip::Failed
                    });
                    continue;
                }
                Ok(Ok(text)) => text,
            };
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
            if text.contains('\0') || (!body.trim().is_empty() && text.trim().is_empty()) {
                skipped = Some(Skip::InvalidOutput);
                continue;
            }
            if text == body {
                *report.unchanged.entry(item.name.clone()).or_default() += 1;
            } else {
                let mut formatted = text.to_owned();
                if proposal.starts_with('\u{feff}') {
                    formatted.insert(0, '\u{feff}');
                }
                *proposal = formatted;
                *report.successes.entry(item.name.clone()).or_default() += 1;
            }
            return Ok(());
        }
        if let Some(reason) = skipped {
            *report.skipped.entry(reason).or_default() += 1;
        }
        Ok(())
    }
}

#[derive(PartialEq)]
struct Program {
    path: PathBuf,
    physical: PathBuf,
    search_path: OsString,
}

/// A snapshot of eligible search directories for a single check. Looks up
/// executable files without spawning a child or invoking a shell.
pub struct FormatterSearch {
    root: PathBuf,
    dirs: Vec<PathBuf>,
    search_path: OsString,
}

impl FormatterSearch {
    pub fn new(workspace: &Path) -> Option<Self> {
        let root = workspace.canonicalize().ok()?;
        let path = std::env::var_os("PATH").unwrap_or_default();
        let search = std::env::split_paths(&path);
        // Finder-launched apps often have only the system PATH.
        #[cfg(target_os = "macos")]
        let search = search
            .chain(std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo/bin")))
            .chain([
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/local/bin"),
            ]);
        let dirs: Vec<_> = search
            .filter(|dir| dir.is_absolute())
            .filter_map(|dir| dir.canonicalize().ok())
            .filter(|dir| !dir.starts_with(&root))
            .collect();
        let search_path = std::env::join_paths(&dirs).ok()?;
        Some(Self {
            root,
            dirs,
            search_path,
        })
    }

    /// Presence only. Execution still needs a fresh lookup and shell permission.
    pub fn available(&self, command: &str) -> bool {
        self.resolve(command).is_some()
    }

    // Ignore relative PATH entries and executables from the workspace. Keep
    // the symlink name at launch (rustup selects its tool using argv[0]).
    fn resolve(&self, command: &str) -> Option<Program> {
        let program = PathBuf::from(command);
        let usable = |path: &Path| {
            let Ok(canonical) = path.canonicalize() else {
                return false;
            };
            if canonical.starts_with(&self.root) || !canonical.is_file() {
                return false;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if !canonical
                    .metadata()
                    .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
                {
                    return false;
                }
            }
            #[cfg(windows)]
            {
                if !canonical
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                {
                    return false;
                }
            }
            true
        };
        #[cfg(windows)]
        let program = if program.extension().is_none() {
            program.with_extension("exe")
        } else {
            program
        };
        let selected = if program.is_absolute() {
            usable(&program).then_some(program)?
        } else {
            if program.components().count() != 1 {
                return None;
            }
            self.dirs
                .iter()
                .map(|dir| dir.join(&program))
                .find(|p| usable(p))?
        };
        Some(Program {
            physical: selected.canonicalize().ok()?,
            path: selected,
            search_path: self.search_path.clone(),
        })
    }
}

impl Formatter {
    fn executable(&self, workspace: &Path) -> Option<Program> {
        // Never reuse a status snapshot for approval or launch.
        FormatterSearch::new(workspace)?.resolve(self.command.first()?)
    }

    async fn run(
        &self,
        program: &Path,
        search_path: OsString,
        ext: &str,
        input: &str,
    ) -> io::Result<String> {
        let mut builder = tempfile::Builder::new();
        builder.prefix("truongcode-format-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let temp = builder.tempdir()?;
        let name = format!("draft.{ext}");
        let file = temp.path().join(&name);
        let in_place = self.command[1..].iter().any(|arg| arg.contains("$FILE"));
        if in_place {
            tokio::fs::write(&file, input).await?;
        }
        let mut command = Command::new(program);
        command
            .args(
                self.command[1..]
                    .iter()
                    .map(|arg| arg.replace("$FILE", &name)),
            )
            .current_dir(temp.path())
            .env_clear()
            .env("PATH", search_path)
            .stdin(if in_place {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .stdout(if in_place {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for key in [
            "HOME",
            "USERPROFILE",
            "RUSTUP_HOME",
            "CARGO_HOME",
            "LANG",
            "LC_ALL",
            "SystemRoot",
            "WINDIR",
            "TEMP",
            "TMP",
            "TMPDIR",
            "LOCALAPPDATA",
            "APPDATA",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        for (key, value) in &self.environment {
            if !key.to_ascii_uppercase().ends_with("_API_KEY")
                && !key.eq_ignore_ascii_case("PATH")
                && !crate::bash::is_history_selector(key)
            {
                command.env(key, value);
            }
        }
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(windows)]
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        let mut child = command.spawn()?;
        #[cfg(unix)]
        let _group = Group(child.id().and_then(|id| i32::try_from(id).ok()));
        #[cfg(windows)]
        let _job = {
            let job = child
                .raw_handle()
                .and_then(crate::bash::ProcessTree::from_handle);
            if job.is_none() && child.try_wait()?.is_none() {
                return Err(io::Error::other("formatter job unavailable"));
            }
            job
        };
        let mut bytes = Vec::new();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let write = async {
            if let Some(mut pipe) = stdin {
                pipe.write_all(input.as_bytes()).await?;
            }
            Ok::<_, io::Error>(())
        };
        let read = async {
            if let Some(pipe) = stdout {
                pipe.take(MAX_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)
                    .await?;
                if bytes.len() > MAX_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "formatter output too large",
                    ));
                }
            }
            Ok::<_, io::Error>(())
        };
        let ((), (), status) = tokio::try_join!(write, read, child.wait())?;
        if !status.success() {
            return Err(io::Error::other("formatter failed"));
        }
        if in_place {
            let meta = std::fs::symlink_metadata(&file)?;
            if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid formatter output",
                ));
            }
            let mut options = tokio::fs::OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            options
                .open(file)
                .await?
                .take(MAX_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .await?;
        }
        if bytes.len() > MAX_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "formatter output too large",
            ));
        }
        String::from_utf8(bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid formatter output"))
    }
}

#[cfg(unix)]
struct Group(Option<i32>);

#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        if let Some(id) = self.0.filter(|id| *id > 0) {
            // SAFETY: the child started a new group with its own positive
            // process ID. Terminate descendants even if the future is dropped.
            unsafe {
                libc::killpg(id, libc::SIGKILL);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn formatter_presence_uses_the_execution_filters_and_ignores_the_workspace() {
    let root = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let search = FormatterSearch::new(root.path()).unwrap();
    assert!(search.available(exe.to_str().unwrap()));
    assert!(!search.available("./formatter"));
    assert!(!search.available(""));
    assert!(!search.available(root.path().to_str().unwrap()));
    assert!(!FormatterSearch::new(exe.parent().unwrap())
        .unwrap()
        .available(exe.to_str().unwrap()));
    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        let local = root.path().join("local-formatter");
        let alias = outside.path().join("outside");
        std::fs::write(&local, "tool").unwrap();
        std::os::unix::fs::symlink(&local, &alias).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&local, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!search.available(alias.to_str().unwrap()));
        let plain = outside.path().join("not-executable");
        std::fs::write(&plain, "tool").unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!search.available(plain.to_str().unwrap()));
    }
    #[cfg(windows)]
    {
        assert!(search.available(exe.with_extension("").to_str().unwrap()));
        let outside = tempfile::tempdir().unwrap();
        let script = outside.path().join("formatter.cmd");
        std::fs::write(&script, "@echo off").unwrap();
        assert!(!search.available(script.to_str().unwrap()));
    }
}
