//! Trusted process preference shared by PTY, yielded and background launches.
//! Resolve once per tool. Neither the workspace nor the model supplies an
//! executable, and the command schema always describes the shell we will run.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[cfg(windows)]
#[path = "shell/windows.rs"]
mod windows;
#[cfg(windows)]
pub(crate) use windows::installed_wsl_launcher;
#[cfg(windows)]
use windows::Interpreter;

/// Locate the Git for Windows console shell in a trusted install root.
/// Do not use the separate mintty launcher or a PATH-selected bash.exe.
#[cfg(windows)]
pub(crate) fn installed_git_bash() -> Option<PathBuf> {
    let git = Interpreter::GitBash;
    git.program().ok().filter(|path| git.installed(path))
}

/// The only Windows execution alias accepted for a reviewed terminal.
/// The interpreter validates the exact known folder and reparse tag.
#[cfg(windows)]
pub(crate) fn trusted_pwsh_alias(path: &Path) -> bool {
    path.ends_with(r"Microsoft\WindowsApps\pwsh.exe") && Interpreter::PowerShell.installed(path)
}

#[derive(Debug, Clone)]
pub(crate) struct Shell {
    pub program: PathBuf,
    pub flags: &'static [&'static str],
    pub syntax: &'static str,
    #[cfg(windows)]
    kind: Interpreter,
}

/// Only the original text belongs in permission requests, job history and
/// logs. The transport argument can be encoded for a specific interpreter.
pub(crate) struct ShellCommand<'a> {
    pub shell: &'a Shell,
    pub original: &'a str,
    pub argument: Cow<'a, str>,
}

impl Shell {
    pub fn from_environment() -> Result<Self, String> {
        Self::select(std::env::var_os("TRUONGCODE_SHELL").as_deref())
    }

    fn select(preference: Option<&OsStr>) -> Result<Self, String> {
        let name = preference
            .map(|value| {
                value
                    .to_str()
                    .ok_or("TRUONGCODE_SHELL requires a shell name.")
            })
            .transpose()?;
        let shell = Self::platform(name)?;
        if !shell.installed() {
            return Err(format!(
                "TRUONGCODE_SHELL selected an unavailable interpreter ({}). Install it or unset TRUONGCODE_SHELL.",
                shell.syntax
            ));
        }
        Ok(shell)
    }

    /// Recheck the exact advertised interpreter before approval and again
    /// before spawn. Never switch syntax in response to a missing executable.
    pub(crate) fn check(&self, workspace: &Path) -> Result<(), opencode_core::tool::ToolError> {
        #[cfg(windows)]
        let outside = windows::outside_workspace(&self.program, workspace);
        #[cfg(unix)]
        let outside = {
            let _ = workspace;
            true
        };
        if outside && self.installed() {
            return Ok(());
        }
        Err(opencode_core::tool::ToolError::InvalidInput(format!(
            "The selected interpreter ({}) is unavailable or inside the workspace. Check TRUONGCODE_SHELL and reopen this workspace.",
            self.syntax
        )))
    }

    #[cfg(windows)]
    fn installed(&self) -> bool {
        self.kind.installed(&self.program)
    }

    #[cfg(unix)]
    fn installed(&self) -> bool {
        let Ok(metadata) = self.program.metadata() else {
            return false;
        };
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }

    #[cfg(unix)]
    fn platform(name: Option<&str>) -> Result<Self, String> {
        let (program, syntax) = match name {
            None | Some("sh") => ("/bin/sh", "POSIX /bin/sh"),
            Some("bash") => ("/bin/bash", "Bash (/bin/bash)"),
            Some("dash") => ("/bin/dash", "Dash (/bin/dash)"),
            Some("ksh") => ("/bin/ksh", "KornShell (/bin/ksh)"),
            Some("zsh") => ("/bin/zsh", "Zsh (/bin/zsh, unmatched globs remain literal)"),
            _ => return Err("TRUONGCODE_SHELL must be sh, bash, dash, ksh or zsh.".into()),
        };
        Ok(Self {
            program: program.into(),
            flags: match name {
                Some("zsh") => &["-f", "+o", "nomatch", "-c"],
                _ => &["-c"],
            },
            syntax,
        })
    }

    #[cfg(windows)]
    fn platform(name: Option<&str>) -> Result<Self, String> {
        let kind = Interpreter::parse(name)?;
        let program = kind.program()?;
        Ok(Self {
            program,
            syntax: kind.syntax(),
            flags: kind.flags(),
            kind,
        })
    }

    #[cfg(windows)]
    pub(crate) fn cmd(&self) -> bool {
        self.kind == Interpreter::Cmd
    }

    pub fn command<'a>(&'a self, original: &'a str) -> ShellCommand<'a> {
        let argument = Cow::Borrowed(original);
        #[cfg(windows)]
        let argument = if !self.kind.powershell() {
            argument
        } else {
            // Avoid both CRT quoting and an extra shell parse. PowerShell's
            // -EncodedCommand is UTF-16LE without a byte order mark.
            let bytes: Vec<_> = original.encode_utf16().flat_map(u16::to_le_bytes).collect();
            Cow::Owned(opencode_core::image::encode_base64(&bytes))
        };
        ShellCommand {
            shell: self,
            original,
            argument,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preference_rejects_paths_switches_and_unknown_shells() {
        for name in [
            "",
            "fish",
            "/bin/sh",
            "./bash",
            "bash -i",
            r"C:\tmp\cmd.exe",
            "pwsh.exe",
        ] {
            let error = Shell::select(Some(OsStr::new(name))).unwrap_err();
            assert!(error.contains("TRUONGCODE_SHELL"));
        }
    }

    #[test]
    fn a_missing_interpreter_is_not_silently_substituted_after_selection() {
        let root = tempfile::tempdir().unwrap();
        let mut shell = Shell::select(None).unwrap();
        shell.check(root.path()).expect("system interpreter");
        shell.program = root.path().join("gone");
        assert!(!shell.installed());
        assert!(shell.check(root.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn default_shell_is_sh_and_zsh_preserves_unmatched_globs() {
        let default = Shell::select(None).unwrap();
        assert_eq!(default.program, PathBuf::from("/bin/sh"));
        assert_eq!(default.flags, ["-c"]);
        let zsh = Shell::platform(Some("zsh")).unwrap();
        assert_eq!(zsh.flags, ["-f", "+o", "nomatch", "-c"]);
    }

    #[cfg(windows)]
    #[test]
    fn windows_interpreters_use_fixed_paths_and_encoded_powershell_text() {
        let default = Shell::select(None).unwrap();
        assert!(default.cmd());
        assert_eq!(default.flags, ["/D", "/S", "/C"]);
        for name in ["powershell", "pwsh"] {
            let shell = Shell::platform(Some(name)).unwrap();
            assert!(shell.program.is_absolute());
            assert!(!shell.cmd());
            assert_eq!(
                shell.flags,
                [
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-EncodedCommand"
                ]
            );
            assert_eq!(shell.command("AΩ").argument, "QQCpAw==");
        }
    }
}
