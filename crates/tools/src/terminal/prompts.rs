//! Optional child-local OSC 133 marks for the workbench. They carry no
//! commands, paths or identity. Navigation never grants shell permissions.
use std::ffi::{OsStr, OsString};

use portable_pty::CommandBuilder;
use serde::Deserialize;

use super::ShellLaunch;

/// Per-shell opt-in. A change applies only on the next launch.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct WindowsPromptMarks {
    pwsh: bool,
    powershell: bool,
    cmd: bool,
    gitbash: bool,
    wsl: bool,
}

const POWERSHELL_PROMPT: &str = include_str!("prompt.ps1");

impl WindowsPromptMarks {
    pub(super) fn configure(self, launch: &ShellLaunch, command: &mut CommandBuilder) {
        let Some(file) = launch.program.file_name().and_then(OsStr::to_str) else {
            return;
        };
        // The default can resolve via COMSPEC or to a pinned launch. Leave
        // wrappers, custom arguments and unrecognized executables alone.
        match launch.name.as_str() {
            "gitbash"
                if self.gitbash
                    && file.eq_ignore_ascii_case("bash.exe")
                    && launch.args == ["--login", "-i"]
                    && no_bash_hook(command) =>
            {
                install_bash_hook(command);
            }
            "wsl" if file.eq_ignore_ascii_case("wsl.exe") && launch.args == ["--cd"] => {
                configure_wsl(command, self.wsl);
            }
            "cmd" if self.cmd && file.eq_ignore_ascii_case("cmd.exe") && launch.args == ["/D"] => {
                // Keep inherited prompt data out of the command line. Even
                // %variables% and metacharacters remain ordinary prompt text.
                let current = command
                    .get_env("PROMPT")
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| OsStr::new("$P$G"));
                let text = current.to_string_lossy();
                if text.contains("]133;") || text.len() > 8000 {
                    return;
                }
                let mut prompt = OsString::from(r"$E]133;A$E\");
                prompt.push(current);
                prompt.push(r"$E]133;B$E\");
                command.env("PROMPT", prompt);
            }
            "pwsh" | "powershell"
                if launch.args == ["-NoLogo"]
                    && ((self.pwsh
                        && launch.name == "pwsh"
                        && file.eq_ignore_ascii_case("pwsh.exe"))
                        || (self.powershell
                            && launch.name == "powershell"
                            && file.eq_ignore_ascii_case("powershell.exe"))) =>
            {
                command.arg("-NoExit");
                command.arg("-Command");
                command.arg(POWERSHELL_PROMPT);
            }
            _ => {}
        }
    }
}

fn no_bash_hook(command: &CommandBuilder) -> bool {
    ["PROMPT_COMMAND", "PS0"]
        .iter()
        .all(|key| command.get_env(key).is_none_or(OsStr::is_empty))
}

fn install_bash_hook(command: &mut CommandBuilder) {
    // A profile can still override the hook during normal startup.
    // Git checkout on Windows can use CRLF, but bash parses LF.
    command.env(
        "PROMPT_COMMAND",
        include_str!("git_prompt.sh").replace("\r\n", "\n"),
    );
}

fn configure_wsl(command: &mut CommandBuilder, marks: bool) {
    // Forward only toward Linux (/u). Keep existing flags intact, including
    // a user's restriction on which way a variable is shared.
    let Some(inherited) = command.get_env("WSLENV").unwrap_or_default().to_str() else {
        return;
    };
    let present = |name: &str| {
        inherited.split(':').any(|item| {
            item.split_once('/')
                .map_or(item, |(key, _)| key)
                .eq_ignore_ascii_case(name)
        })
    };
    let add_hook = marks && no_bash_hook(command) && !present("PROMPT_COMMAND") && !present("PS0");
    let mut list = inherited.to_owned();
    for (enabled, item) in [
        (!present("COLORTERM"), "COLORTERM/u"),
        (add_hook, "PROMPT_COMMAND/u"),
    ] {
        if enabled {
            if !list.is_empty() && !list.ends_with(':') {
                list.push(':');
            }
            list.push_str(item);
        }
    }
    if list == inherited || list.len() > 32766 {
        return;
    }
    command.env("WSLENV", list);
    if add_hook {
        install_bash_hook(command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: WindowsPromptMarks = WindowsPromptMarks {
        pwsh: true,
        powershell: true,
        cmd: true,
        gitbash: true,
        wsl: true,
    };

    fn command(
        marks: WindowsPromptMarks,
        name: &str,
        file: &str,
        args: &[&str],
        prompt: &str,
    ) -> CommandBuilder {
        let launch = ShellLaunch::new(file, args, name);
        let mut command = CommandBuilder::new(file);
        command.env_clear();
        command.env("PROMPT", prompt);
        for arg in args {
            command.arg(arg);
        }
        marks.configure(&launch, &mut command);
        command
    }

    #[test]
    fn wsl_forwards_terminal_color_and_only_opted_in_bash_hooks_into_linux() {
        let args = ["--cd"];
        let unmarked = command(WindowsPromptMarks::default(), "wsl", "wsl.exe", &args, "");
        assert_eq!(unmarked.get_env("WSLENV"), Some(OsStr::new("COLORTERM/u")));
        assert_eq!(unmarked.get_env("PROMPT_COMMAND"), None);
        let shell = ShellLaunch::new("wsl.exe", &args, "wsl");
        for (existing, expected, enabled) in [
            ("", "COLORTERM/u:PROMPT_COMMAND/u", true),
            (
                "MYDIR/up:PATHS/l:",
                "MYDIR/up:PATHS/l:COLORTERM/u:PROMPT_COMMAND/u",
                true,
            ),
            ("COLORTERM/w", "COLORTERM/w:PROMPT_COMMAND/u", true),
            (
                "prompt_command/w:COLOR",
                "prompt_command/w:COLOR:COLORTERM/u",
                false,
            ),
            ("PS0:COLORTERM/u", "PS0:COLORTERM/u", false),
        ] {
            let mut cmd = CommandBuilder::new(&shell.program);
            cmd.env_clear();
            cmd.env("WSLENV", existing);
            ALL.configure(&shell, &mut cmd);
            assert_eq!(cmd.get_env("WSLENV"), Some(OsStr::new(expected)));
            assert_eq!(cmd.get_env("PROMPT_COMMAND").is_some(), enabled);
            assert_eq!(cmd.get_argv(), &["wsl.exe"]);
        }
        for (name, file, args) in [
            ("wsl", "custom.exe", vec!["--cd"]),
            ("wsl", "wsl.exe", vec!["--exec"]),
            ("custom", "wsl.exe", vec!["--cd"]),
        ] {
            let other = command(ALL, name, file, &args, "");
            assert_eq!(other.get_env("WSLENV"), None);
            assert_eq!(other.get_env("PROMPT_COMMAND"), None);
        }
    }

    #[test]
    fn git_bash_marks_use_a_child_only_hook_and_yield_to_existing_integrations() {
        let args = ["--login", "-i"];
        let marked = command(ALL, "gitbash", "bash.exe", &args, "original");
        let hook = marked.get_env("PROMPT_COMMAND").unwrap().to_str().unwrap();
        assert!(!hook.contains('\r'));
        for code in ["A", "B", "C", "D;"] {
            assert!(hook.contains(&format!("]133;{code}")));
        }
        assert!(hook.contains("export -n PROMPT_COMMAND"));
        assert_eq!(marked.get_argv(), &["bash.exe", "--login", "-i"]);
        for other in [
            command(
                WindowsPromptMarks::default(),
                "gitbash",
                "bash.exe",
                &args,
                "",
            ),
            command(ALL, "bash", "bash.exe", &args, ""),
            command(ALL, "gitbash", "git-bash.exe", &args, ""),
            command(ALL, "gitbash", "bash.exe", &["-c", "exit"], ""),
        ] {
            assert_eq!(other.get_env("PROMPT_COMMAND"), None);
        }
        for key in ["PROMPT_COMMAND", "PS0"] {
            let mut cmd = CommandBuilder::new("bash.exe");
            cmd.env_clear();
            cmd.env(key, "profile");
            ALL.configure(&ShellLaunch::new("bash.exe", &args, "gitbash"), &mut cmd);
            assert_eq!(cmd.get_env(key), Some(OsStr::new("profile")));
            if key == "PS0" {
                assert_eq!(cmd.get_env("PROMPT_COMMAND"), None);
            }
        }
    }

    #[test]
    fn cmd_prompt_wraps_data_without_shell_arguments_or_duplicate_marks() {
        for prompt in [
            "",
            "$P$G",
            "$P & (echo %X%) | $G",
            "カスタム$G",
            "$E]133;A$E\\$P$G",
            &"x".repeat(8001),
        ] {
            let cmd = command(ALL, "cmd", "CMD.EXE", &["/D"], prompt);
            assert_eq!(cmd.get_argv(), &["CMD.EXE", "/D"]);
            let current = if prompt.is_empty() { "$P$G" } else { prompt };
            let wrapped = if prompt.len() > 8000 || prompt.contains("]133;") {
                current.to_owned()
            } else {
                format!("$E]133;A$E\\{current}$E]133;B$E\\")
            };
            assert_eq!(cmd.get_env("PROMPT"), Some(OsStr::new(&wrapped)));
        }
    }

    #[test]
    fn only_a_matching_standard_windows_launch_opts_in() {
        for (name, file, arg) in [
            ("cmd", "cmd.exe", "/D"),
            ("powershell", "powershell.exe", "-NoLogo"),
            ("pwsh", "Pwsh.exe", "-NoLogo"),
        ] {
            for marks in [
                WindowsPromptMarks::default(),
                WindowsPromptMarks {
                    pwsh: name != "pwsh",
                    powershell: name != "powershell",
                    cmd: name != "cmd",
                    gitbash: name != "gitbash",
                    wsl: name != "wsl",
                },
            ] {
                let cmd = command(marks, name, file, &[arg], "original");
                assert_eq!(cmd.get_argv(), &[file, arg]);
                assert_eq!(cmd.get_env("PROMPT"), Some(OsStr::new("original")));
            }
            for (executable, args) in [("other.exe", vec![arg]), (file, vec![arg, "custom"])] {
                let cmd = command(ALL, name, executable, &args, "original");
                assert_eq!(cmd.get_argv().len(), args.len() + 1);
                assert_eq!(cmd.get_env("PROMPT"), Some(OsStr::new("original")));
            }
            if name != "cmd" {
                let cmd = command(ALL, name, file, &[arg], "original");
                assert_eq!(
                    cmd.get_argv(),
                    &[file, arg, "-NoExit", "-Command", POWERSHELL_PROMPT]
                );
                assert!(!POWERSHELL_PROMPT.contains('"'));
            }
        }
    }

    #[test]
    #[cfg(windows)]
    fn powershell_marks_preserve_a_profile_prompt_and_editor_and_emit_only_boundaries() {
        // Test both the inbox 5.1 shell and the PowerShell selected by CI.
        let windows = std::env::var_os("SystemRoot").unwrap();
        let mut shells = vec![std::path::PathBuf::from(windows)
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe")];
        if let Some(pwsh) =
            super::super::find_shell_program("pwsh", std::env::var_os("PATH").as_deref())
        {
            shells.push(pwsh);
        }
        let body = format!(
            r#"
function prompt {{ 'my prompt' }}
function PSConsoleHostReadLine {{ 'private-line' }}
{POWERSHELL_PROMPT}
[Console]::Write((prompt))
$accepted = PSConsoleHostReadLine
if ($accepted -ne 'private-line') {{exit 91}}
[Console]::Write((prompt))
$accepted = PSConsoleHostReadLine
Write-Error 'expected' -ErrorAction SilentlyContinue
[Console]::Write((prompt))
exit 0
"#
        );
        for program in shells {
            let mut command = std::process::Command::new(&program);
            command.env_clear();
            for name in [
                "SystemRoot",
                "WINDIR",
                "USERPROFILE",
                "TEMP",
                "TMP",
                "LOCALAPPDATA",
                "APPDATA",
                "ProgramFiles",
                "ProgramData",
                "SystemDrive",
            ] {
                if let Some(value) = std::env::var_os(name) {
                    command.env(name, value);
                }
            }
            let result = command
                .env("POWERSHELL_TELEMETRY_OPTOUT", "1")
                .env("POWERSHELL_UPDATECHECK", "Off")
                .args([
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    &body,
                ])
                .output()
                .unwrap();
            assert!(result.status.success(), "{program:?}: {result:?}");
            let prompt = "\x1b]133;A\x07my prompt\x1b]133;B\x07";
            let running = "\x1b]133;C\x07\x1b]133;D;";
            assert_eq!(
                String::from_utf8(result.stdout).unwrap(),
                format!("{prompt}{running}0\x07{prompt}{running}-1\x07{prompt}"),
                "{program:?}"
            );
        }
    }
}
