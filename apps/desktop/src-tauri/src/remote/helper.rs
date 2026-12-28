//! Fixed-argument local helpers. The CLI can block on its daemon or leave
//! descendants holding a pipe. Bound both streams and include EOF in the deadline.
use super::CommandOutput;
use std::{
    process::{Command, Stdio},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt};

const MAX_STDOUT: u64 = 2 * 1024 * 1024;
const MAX_STDERR: u64 = 64 * 1024;
const LIMIT: &str = "Local helper output exceeded its limit.";
const TIMEOUT: &str = "Local helper timed out.";
const FAILED: &str = "Local helper could not complete.";

fn command(program: &str, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    scrub(&mut command, std::env::vars_os().map(|(key, _)| key));
    opencode_integrations::config::scrub_history_env(&mut command);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn scrub(command: &mut Command, names: impl IntoIterator<Item = std::ffi::OsString>) {
    for name in names {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .ends_with("_API_KEY")
        {
            command.env_remove(name);
        }
    }
}

#[cfg(unix)]
struct Tree(Option<libc::pid_t>);

#[cfg(unix)]
impl Tree {
    fn attach(child: &tokio::process::Child) -> Self {
        Self(
            child
                .id()
                .and_then(|id| libc::pid_t::try_from(id).ok())
                .filter(|&id| id > 0),
        )
    }
    fn disarm(&mut self) {
        self.0 = None;
    }
}

#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        if let Some(group) = self.0 {
            // SAFETY: the unreaped child leads the private group created by
            // process_group(0). Do not signal a group after waiting on the PID.
            let _ = unsafe { libc::killpg(group, libc::SIGKILL) };
        }
    }
}

#[cfg(windows)]
struct Tree(Option<opencode_core::background_shells::WindowsJob>);

#[cfg(windows)]
impl Tree {
    fn attach(child: &tokio::process::Child) -> Self {
        Self(child.raw_handle().and_then(|raw| {
            // SAFETY: child owns this live process handle through attachment.
            let process = unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(raw) };
            opencode_core::background_shells::WindowsJob::attach(process)
        }))
    }
    fn disarm(&mut self) {
        // Closing a job also reaps any lingering child of the CLI shim.
        self.0.take();
    }
}

async fn read(stream: impl AsyncRead + Unpin, max: u64) -> Result<String, &'static str> {
    let mut bytes = Vec::new();
    stream
        .take(max + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| FAILED)?;
    if bytes.len() as u64 > max {
        return Err(LIMIT);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub(super) async fn run(
    program: &str,
    args: &[&str],
    deadline: Duration,
) -> Result<CommandOutput, String> {
    let mut child = tokio::process::Command::from(command(program, args))
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "Local helper could not start.")?;
    let mut tree = Tree::attach(&child);
    let stdout = child.stdout.take().ok_or(FAILED)?;
    let stderr = child.stderr.take().ok_or(FAILED)?;
    let operation = async {
        // Read concurrently, but keep the group leader unreaped until both
        // pipes close. Timeout and cancellation can then kill a pipe holder.
        let (stdout, stderr) =
            tokio::try_join!(read(stdout, MAX_STDOUT), read(stderr, MAX_STDERR))?;
        let status = child.wait().await;
        tree.disarm();
        let status = status.map_err(|_| FAILED)?;
        Ok::<_, &'static str>(CommandOutput {
            success: status.success(),
            stdout,
            stderr,
        })
    };
    match tokio::time::timeout(deadline, operation)
        .await
        .unwrap_or(Err(TIMEOUT))
    {
        Ok(output) => Ok(output),
        Err(message) => {
            drop(tree);
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
            Err(message.to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_removes_mixed_case_provider_keys_and_retains_search_path() {
        let mut cmd = command("tailscale", &["serve", "status", "--json"]);
        scrub(
            &mut cmd,
            ["USER_API_KEY".into(), "mixed_Api_Key".into(), "PATH".into()],
        );
        for key in ["USER_API_KEY", "mixed_Api_Key", "OPENCODE_RS_DB"] {
            assert!(cmd
                .get_envs()
                .any(|(name, value)| name == key && value.is_none()));
        }
        assert!(!cmd.get_envs().any(|(key, _)| key == "PATH"));
        assert!(cmd.get_args().eq(["serve", "status", "--json"]));
    }

    #[tokio::test]
    async fn both_streams_stop_at_the_limit_even_when_a_writer_keeps_the_pipe() {
        for size in [MAX_STDERR, MAX_STDOUT] {
            let bytes = vec![b'a'; size as usize];
            assert_eq!(
                read(bytes.as_slice(), size).await.unwrap().len(),
                size as usize
            );
            let (reader, mut writer) = tokio::io::duplex(size as usize + 1);
            use tokio::io::AsyncWriteExt;
            writer.write_all(&bytes).await.unwrap();
            writer.write_all(&[1]).await.unwrap();
            let failure = tokio::time::timeout(Duration::from_secs(1), read(reader, size))
                .await
                .unwrap()
                .unwrap_err();
            assert_eq!(failure, LIMIT);
        }
    }

    #[tokio::test]
    async fn cli_preserves_exit_status_drains_both_streams_and_times_out_without_blocking() {
        #[cfg(unix)]
        let (program, reply, wait) = (
            "/bin/sh",
            vec!["-c", "printf ready; printf failed >&2; exit 7"],
            vec!["-c", "exec sleep 20"],
        );
        #[cfg(windows)]
        let (program, reply, wait) = (
            "cmd.exe",
            vec![
                "/D",
                "/Q",
                "/C",
                "echo ready & echo failed 1>&2 & exit /b 7",
            ],
            vec![
                "/D",
                "/Q",
                "/C",
                "for /L %i in (1,1,2147483647) do @rem waiting",
            ],
        );
        let output = run(program, &reply, Duration::from_secs(5)).await.unwrap();
        assert!(!output.success);
        assert_eq!(output.stdout.trim(), "ready");
        assert_eq!(output.stderr.trim(), "failed");
        let start = std::time::Instant::now();
        let (result, tick) = tokio::join!(run(program, &wait, Duration::from_millis(450)), async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            start.elapsed()
        });
        assert_eq!(result.unwrap_err(), TIMEOUT);
        assert!(tick < start.elapsed());
        assert!(start.elapsed() < Duration::from_secs(6));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn inherited_pipes_do_not_keep_the_reader_alive_after_the_group_leader_exits() {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("descendant");
        let script = "sleep 20 & printf '%s' $! > \"$1\"; exit 0";
        let result = run(
            "/bin/sh",
            &["-c", script, "probe", marker.to_str().unwrap()],
            Duration::from_millis(600),
        )
        .await;
        assert_eq!(result.unwrap_err(), TIMEOUT);
        let pid: libc::pid_t = std::fs::read_to_string(marker).unwrap().parse().unwrap();
        assert!(pid > 0);
        for _ in 0..100 {
            // SAFETY: signal zero only queries the child PID in the fixture.
            if unsafe { libc::kill(pid, 0) } != 0
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("pipe-holding descendant survived");
    }
}
