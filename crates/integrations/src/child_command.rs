//! Shared launch policy for trusted stdio servers. No shell command strings.
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

#[cfg(windows)]
use opencode_core::background_shells::WindowsJob;

/// Retain the Windows job for as long as the stdio transport owns the
/// launcher. An npm shim may have a Node process behind cmd.exe.
pub(crate) struct ServerChild {
    pub(crate) process: tokio::process::Child,
    #[cfg(windows)]
    job: Option<WindowsJob>,
}

impl ServerChild {
    pub(crate) fn start_kill(&mut self) -> io::Result<()> {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.kill();
            return Ok(());
        }
        self.process.start_kill()
    }
}

pub(crate) fn spawn(
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    cwd: Option<&Path>,
) -> io::Result<ServerChild> {
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;

        let search = env
            .iter()
            .rev()
            .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
            .map(|(_, value)| std::ffi::OsString::from(value))
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default();
        let executable = windows::resolve(Path::new(program), &search, cwd)?;
        windows::validate_args(&executable, args)?;
        // The Rust standard library handles argv quoting for batch launchers.
        // Suppress extra console windows when started from the desktop.
        let mut command = Command::new(executable);
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
        command
    };
    #[cfg(not(windows))]
    let mut command = Command::new(program);

    // Scrub inherited secrets before applying any explicitly configured
    // variables. Windows environment names are case-insensitive.
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .ends_with("_API_KEY")
        {
            command.env_remove(key);
        }
    }
    command.envs(env).args(args);
    if let Some(path) = cwd {
        command.current_dir(path);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let process = tokio::process::Command::from(command)
        .kill_on_drop(true)
        .spawn()?;
    #[cfg(windows)]
    let job = process.raw_handle().and_then(|raw| {
        // SAFETY: process owns the live handle until it is waited on or
        // dropped. attach only borrows it for this synchronous call.
        WindowsJob::attach(unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(raw) })
    });
    Ok(ServerChild {
        process,
        #[cfg(windows)]
        job,
    })
}

#[cfg(any(windows, test))]
mod windows {
    use std::ffi::OsStr;
    use std::io;
    use std::path::{Component, Path, PathBuf};

    fn candidate(path: &Path) -> Option<PathBuf> {
        let extension = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        if matches!(extension.as_str(), "exe" | "com" | "cmd" | "bat") {
            return path.is_file().then(|| path.to_owned());
        }
        for extension in [".exe", ".com", ".cmd", ".bat"] {
            let mut name = path.as_os_str().to_owned();
            name.push(extension);
            let file = PathBuf::from(name);
            if file.is_file() {
                return Some(file);
            }
        }
        None
    }

    pub(super) fn resolve(program: &Path, path: &OsStr, cwd: Option<&Path>) -> io::Result<PathBuf> {
        let current = std::env::current_dir()?;
        let base = cwd.map_or_else(|| current.clone(), |dir| current.join(dir));
        let bare = matches!(program.components().next(), Some(Component::Normal(_)))
            && program.components().count() == 1;
        let selected = if bare {
            // Match common npm-generated .cmd shims without asking CreateProcess
            // to search the project or an implicit empty/relative PATH entry.
            let current = std::fs::canonicalize(&current)?;
            let base = std::fs::canonicalize(&base)?;
            std::env::split_paths(path)
                .filter(|dir| dir.is_absolute())
                .find_map(|dir| {
                    let found = candidate(&dir.join(program))?;
                    let parent = std::fs::canonicalize(dir).ok()?;
                    (parent != current && parent != base).then_some(found)
                })
        } else if program.is_absolute() {
            candidate(program)
        } else if !program.has_root()
            && !matches!(program.components().next(), Some(Component::Prefix(_)))
        {
            // Relative paths must be explicit (e.g. ./bin/server.cmd).
            candidate(&base.join(program))
        } else {
            None
        };
        selected.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "server executable not found on PATH",
            )
        })
    }

    pub(super) fn validate_args(program: &Path, args: &[String]) -> io::Result<()> {
        let ext = program.extension().unwrap_or_default();
        if !ext.eq_ignore_ascii_case("cmd") && !ext.eq_ignore_ascii_case("bat") {
            return Ok(());
        }
        // Batch shims may forward %* through a second cmd.exe parse. Support
        // spaces and regular paths, but require a native executable for shell
        // metacharacters or expansions.
        let unsafe_batch = |value: &str| {
            value.chars().any(|c| {
                c.is_control()
                    || matches!(c, '"' | '%' | '!' | '^' | '&' | '|' | '<' | '>' | '(' | ')')
            })
        };
        if unsafe_batch(&program.to_string_lossy()) || args.iter().any(|arg| unsafe_batch(arg)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe Windows batch launcher argument; configure a native executable instead",
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn npm_launchers_resolve_in_path_order_without_searching_the_workspace() {
            let temp = tempfile::tempdir().unwrap();
            let workspace = temp.path().join("untrusted");
            let bin = temp.path().join("tools with spaces");
            for dir in [&workspace, &bin] {
                std::fs::create_dir(dir).unwrap();
                std::fs::write(dir.join("test-server.cmd"), b"").unwrap();
            }
            let path = std::env::join_paths([Path::new("."), &workspace, &bin]).unwrap();
            let name = Path::new("test-server");
            assert_eq!(
                resolve(name, &path, Some(&workspace)).unwrap(),
                bin.join("test-server.cmd")
            );
            std::fs::write(bin.join("test-server.exe"), b"").unwrap();
            assert_eq!(
                resolve(name, &path, Some(&workspace)).unwrap(),
                bin.join("test-server.exe")
            );
            assert!(resolve(name, workspace.as_os_str(), Some(&workspace)).is_err());
        }

        #[test]
        fn batch_arguments_reject_expansions_and_operators_without_affecting_native_argv() {
            let shim = Path::new("test-server.CMD");
            validate_args(shim, &["--stdio".into(), r"C:\test dir\source.ts".into()]).unwrap();
            for argument in ["a & b", "%PATH%", "x^y", "a\nb", "x|y", "x\"y", "!name!"] {
                let args = [argument.to_owned()];
                assert_eq!(
                    validate_args(shim, &args).unwrap_err().kind(),
                    io::ErrorKind::InvalidInput
                );
                validate_args(Path::new("test-server.exe"), &args).unwrap();
            }
        }
    }
}
