//! Trusted process preference shared by PTY, yielded and background launches.
//! Resolve once per tool. Neither the workspace nor the model supplies an
//! executable, and the command schema always describes the shell we will run.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub(crate) struct Shell {
    pub program: PathBuf,
    pub flags: &'static [&'static str],
    pub syntax: &'static str,
    #[cfg(windows)]
    pub cmd: bool,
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
        if name.is_some() && !shell.installed() {
            return Err(format!(
                "TRUONGCODE_SHELL selected an unavailable shell at {}. Install it there or unset TRUONGCODE_SHELL.",
                shell.program.display()
            ));
        }
        Ok(shell)
    }

    fn installed(&self) -> bool {
        let Ok(metadata) = self.program.metadata() else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return false;
            }
        }
        metadata.is_file()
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
        fn absolute_env(key: &str) -> Option<PathBuf> {
            std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        }

        let system = absolute_env("SystemRoot")
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join("System32");
        let (program, syntax, cmd) = match name {
            None => (
                absolute_env("COMSPEC").unwrap_or_else(|| system.join("cmd.exe")),
                "Windows cmd.exe",
                true,
            ),
            Some("cmd") => (system.join("cmd.exe"), "Windows cmd.exe", true),
            Some("powershell") => (
                system.join(r"WindowsPowerShell\v1.0\powershell.exe"),
                "Windows PowerShell 5.1 (powershell.exe)",
                false,
            ),
            Some("pwsh") => (
                absolute_env("ProgramW6432")
                    .or_else(|| absolute_env("ProgramFiles"))
                    .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
                    .join(r"PowerShell\7\pwsh.exe"),
                "PowerShell 7 (pwsh.exe)",
                false,
            ),
            _ => return Err("TRUONGCODE_SHELL must be cmd, powershell or pwsh.".into()),
        };
        Ok(Self {
            program,
            flags: if cmd {
                &["/D", "/S", "/C"]
            } else {
                &[
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-EncodedCommand",
                ]
            },
            syntax,
            cmd,
        })
    }

    pub fn command<'a>(&'a self, original: &'a str) -> ShellCommand<'a> {
        let argument = Cow::Borrowed(original);
        #[cfg(windows)]
        let argument = if self.cmd {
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
        assert!(default.cmd);
        assert_eq!(default.flags, ["/D", "/S", "/C"]);
        for name in ["powershell", "pwsh"] {
            let shell = Shell::platform(Some(name)).unwrap();
            assert!(shell.program.is_absolute());
            assert!(!shell.cmd);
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
