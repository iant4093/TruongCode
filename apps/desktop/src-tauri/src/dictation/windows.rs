//! The built-in Windows desktop speech engine runs in a short-lived private
//! process. Use the System32 executable, a constant script and an isolated
//! search path. Input is a single 'finish' line. Never evaluate speech as code.
use std::path::Path;
use std::process::Stdio;

use async_trait::async_trait;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Take};
use tokio::process::{Child, ChildStdout, Command};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use super::{Device, Signal, Target, MAX_TEXT_BYTES, UNAVAILABLE};
use crate::open_in::terminal::system_powershell;

pub(super) struct Recorder {
    child: Child,
    output: BufReader<Take<ChildStdout>>,
    pending: Vec<u8>,
}

fn command(workspace: &Path, probe: bool) -> Result<Command, &'static str> {
    let executable = system_powershell(workspace).ok_or(UNAVAILABLE)?;
    let home = executable.parent().ok_or(UNAVAILABLE)?;
    let system = home.ancestors().nth(2).ok_or(UNAVAILABLE)?;
    let windows = system.parent().ok_or(UNAVAILABLE)?;
    let mut command = Command::new(&executable);
    command
        .current_dir(system)
        .env_clear()
        .env("SystemRoot", windows)
        .env("WINDIR", windows)
        .env("ComSpec", system.join("cmd.exe"))
        .env("Path", system)
        .env("PSModulePath", home.join("Modules"));
    for name in [
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "TEMP",
        "TMP",
        "ProgramFiles",
        "CommonProgramFiles",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let flag = if probe {
        "$ProbeOnly = $true\n"
    } else {
        "$ProbeOnly = $false\n"
    };
    command
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!("{flag}{}", include_str!("windows.ps1")))
        .creation_flags(CREATE_NO_WINDOW)
        // Only a recording can ever accept a finish command. In particular
        // the capability check never waits for a parent-side input handle.
        .stdin(if probe { Stdio::null() } else { Stdio::piped() })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    Ok(command)
}

pub(super) fn open(target: &Target) -> Result<Recorder, &'static str> {
    let workspace = target.runtime.upgrade().ok_or(UNAVAILABLE)?;
    let mut child = command(&workspace.workspace_root, false)?
        .spawn()
        .map_err(|_| UNAVAILABLE)?;
    let stdout = child.stdout.take().ok_or(UNAVAILABLE)?;
    Ok(Recorder {
        child,
        output: BufReader::new(stdout.take(MAX_TEXT_BYTES as u64 + 128)),
        pending: Vec::new(),
    })
}

#[async_trait]
impl Device for Recorder {
    async fn read(&mut self) -> Signal {
        self.output
            .read_until(b'\n', &mut self.pending)
            .await
            .map_err(|_| UNAVAILABLE)?;
        let raw = std::mem::take(&mut self.pending);
        let line = std::str::from_utf8(&raw)
            .ok()
            .and_then(|s| s.strip_suffix('\n'))
            .ok_or(UNAVAILABLE)?
            .trim_end_matches('\r');
        match line {
            "ready" => Ok(None),
            "microphone" => {
                Err("Check the default microphone and Windows microphone privacy settings.")
            }
            "incomplete" => Err("Windows could not finish this recording. Try a shorter phrase."),
            other => other
                .strip_prefix("text:")
                .map(|s| Some(s.to_owned()))
                .ok_or(UNAVAILABLE),
        }
    }

    async fn finish(&mut self) -> Result<(), &'static str> {
        let mut input = self.child.stdin.take().ok_or(UNAVAILABLE)?;
        input.write_all(b"finish\n").await.map_err(|_| UNAVAILABLE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn system_speech_probe_checks_the_installed_host_without_opening_a_microphone() {
        let workspace = tempfile::tempdir().unwrap();
        let mut probe = command(workspace.path(), true).unwrap();
        let args = probe
            .as_std()
            .get_args()
            .map(|s| s.to_string_lossy())
            .collect::<Vec<_>>();
        assert!(args.iter().any(|arg| arg == "-NoProfile"));
        assert!(args.last().unwrap().starts_with("$ProbeOnly = $true"));
        assert!(probe
            .as_std()
            .get_program()
            .to_string_lossy()
            .to_ascii_lowercase()
            .ends_with(r"\system32\windowspowershell\v1.0\powershell.exe"));
        // Only the known no-audio probe can write to this anonymous file.
        // Read all its output after exit without depending on EOF on an
        // inherited pipe from a concurrent test process. A real recording
        // always uses the private in-memory pipe.
        use std::io::{Read, Seek};
        let mut output = tempfile::tempfile().unwrap();
        probe.stdout(Stdio::from(output.try_clone().unwrap()));
        let mut child = probe.spawn().unwrap();
        assert!(child.stdin.is_none() && child.stderr.is_none());
        let status = tokio::time::timeout(std::time::Duration::from_secs(25), child.wait())
            .await
            .expect("Windows PowerShell did not exit after the installed speech probe")
            .unwrap();
        assert!(status.success(), "{status}");
        output.rewind().unwrap();
        let mut response = String::new();
        let bytes = output.take(128).read_to_string(&mut response).unwrap();
        assert!((1..128).contains(&bytes) && response.ends_with('\n'));
        let status = response.trim();
        // Windows Server images may not include the desktop speech assembly.
        assert!(matches!(status, "probe" | "unavailable"), "{status:?}");
    }
}
