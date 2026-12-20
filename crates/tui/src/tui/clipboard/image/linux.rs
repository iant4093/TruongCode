//! Request PNG only from the active desktop's clipboard. Use fixed
//! system executables with no PATH, shell, project cwd or inherited secrets.
use super::{Result, EMPTY, TIMEOUT_MESSAGE, TOO_LARGE, UNAVAILABLE};
#[cfg(target_os = "linux")]
use super::{Source, MAX_MESSAGE_IMAGE_BYTES};
use std::{
    io::{self, Read},
    os::fd::AsRawFd,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

fn command(wayland: bool, x11: bool) -> Result<Command> {
    let (path, args, vars): (&str, &[&str], &[&str]) = if wayland {
        (
            "/usr/bin/wl-paste",
            &["--no-newline", "--type", "image/png"],
            &["WAYLAND_DISPLAY", "XDG_RUNTIME_DIR"],
        )
    } else if x11 {
        (
            "/usr/bin/xclip",
            &["-selection", "clipboard", "-target", "image/png", "-out"],
            &["DISPLAY", "XAUTHORITY", "HOME"],
        )
    } else {
        return Err(UNAVAILABLE);
    };
    let mut command = Command::new(path);
    command.current_dir("/").env_clear().args(args);
    for key in vars {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    Ok(command)
}

#[cfg(target_os = "linux")]
pub(super) fn read(deadline: Instant) -> Result<Source> {
    let present = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    let mut helper = command(present("WAYLAND_DISPLAY"), present("DISPLAY"))?;
    run(&mut helper, deadline, MAX_MESSAGE_IMAGE_BYTES).map(Source::Png)
}

/// The same deadline covers reading, EOF and process exit. Keep the
/// cleanup guard on the dedicated thread even when the TUI has moved on.
struct Helper(Child);

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run(command: &mut Command, deadline: Instant, limit: usize) -> Result<Vec<u8>> {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| UNAVAILABLE)?;
    collect(Helper(child), deadline, limit)
}

fn collect(mut child: Helper, deadline: Instant, limit: usize) -> Result<Vec<u8>> {
    let mut pipe = child.0.stdout.take().ok_or(UNAVAILABLE)?;
    let fd = pipe.as_raw_fd();
    // SAFETY: this thread exclusively owns the live stdout pipe. Both
    // fcntl operations take integer arguments only. Preserve existing flags.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(UNAVAILABLE);
        }
    }
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 16 * 1024];
    let mut eof = false;
    loop {
        if Instant::now() >= deadline {
            return Err(TIMEOUT_MESSAGE);
        }
        if !eof {
            let n = buffer.len().min(limit - bytes.len() + 1);
            match pipe.read(&mut buffer[..n]) {
                Ok(0) => eof = true,
                Ok(n) => {
                    if n > limit - bytes.len() {
                        return Err(TOO_LARGE);
                    }
                    bytes.extend_from_slice(&buffer[..n]);
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => return Err(UNAVAILABLE),
            }
        }
        if eof {
            if let Some(status) = child.0.try_wait().map_err(|_| UNAVAILABLE)? {
                return if status.success() && !bytes.is_empty() {
                    Ok(bytes)
                } else {
                    Err(EMPTY)
                };
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_commands_are_fixed_and_allowlist_the_environment() {
        assert!(command(false, false).is_err());
        for (wayland, binary, names) in [
            (
                true,
                "/usr/bin/wl-paste",
                &["WAYLAND_DISPLAY", "XDG_RUNTIME_DIR"][..],
            ),
            (
                false,
                "/usr/bin/xclip",
                &["DISPLAY", "XAUTHORITY", "HOME"][..],
            ),
        ] {
            let helper = command(wayland, true).unwrap();
            assert_eq!(helper.get_program(), binary);
            assert_eq!(helper.get_current_dir().unwrap(), std::path::Path::new("/"));
            assert!(helper.get_args().any(|arg| arg == "image/png"));
            assert!(helper
                .get_envs()
                .all(|(key, _)| names.iter().any(|name| key == *name)));
        }
    }

    #[test]
    fn mock_pipe_checks_exit_size_and_reaps_timed_out_children() {
        let fixture = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(fixture.path(), b"sample").unwrap();
        let deadline = || Instant::now() + Duration::from_secs(5);
        let cat = || {
            let mut command = Command::new("/bin/cat");
            command.env_clear().arg(fixture.path());
            command
        };
        assert_eq!(run(&mut cat(), deadline(), 6).unwrap(), b"sample");
        assert_eq!(run(&mut cat(), deadline(), 5), Err(TOO_LARGE));
        assert_eq!(
            run(cat().arg(fixture.path().join("missing")), deadline(), 32),
            Err(EMPTY)
        );
        let child = Command::new("/bin/sleep")
            .env_clear()
            .arg("10")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        assert_eq!(
            collect(Helper(child), Instant::now(), 5),
            Err(TIMEOUT_MESSAGE)
        );
        // SAFETY: query only our specific former child. This cannot
        // accidentally reap an unrelated process or block.
        assert_eq!(
            unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) },
            -1
        );
        assert_eq!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }
}
