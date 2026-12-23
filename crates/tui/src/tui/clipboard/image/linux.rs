//! Request only a selected clipboard format from the active desktop. Use fixed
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

// Return a literal target. Never pass clipboard-provided names to a child.
fn choose(types: &[u8]) -> Result<&'static str> {
    let offered = std::str::from_utf8(types).map_err(|_| super::NO_PASTE)?;
    if offered.lines().any(|line| {
        matches!(
            line,
            "text/uri-list" | "x-special/gnome-copied-files" | "application/x-kde-cutselection"
        )
    }) {
        return Err(super::FILES);
    }
    [
        "image/png",
        "text/plain;charset=utf-8",
        "text/plain;charset=UTF-8",
        "UTF8_STRING",
        "text/plain",
    ]
    .into_iter()
    .find(|&name| offered.lines().any(|line| line == name))
    .ok_or(super::NO_PASTE)
}

fn command(wayland: bool, x11: bool, target: Option<&'static str>) -> Result<Command> {
    let (path, vars): (&str, &[&str]) = if wayland {
        ("/usr/bin/wl-paste", &["WAYLAND_DISPLAY", "XDG_RUNTIME_DIR"])
    } else if x11 {
        ("/usr/bin/xclip", &["DISPLAY", "XAUTHORITY", "HOME"])
    } else {
        return Err(UNAVAILABLE);
    };
    let mut command = Command::new(path);
    command.current_dir("/").env_clear();
    if wayland {
        if let Some(target) = target {
            command.args(["--no-newline", "--type", target]);
        } else {
            command.arg("--list-types");
        }
    } else {
        command.args([
            "-selection",
            "clipboard",
            "-target",
            target.unwrap_or("TARGETS"),
            "-out",
        ]);
    }
    for key in vars {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    Ok(command)
}

#[cfg(target_os = "linux")]
pub(super) fn read(deadline: Instant, allow_text: bool) -> Result<Source> {
    let present = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    let request = |target| command(present("WAYLAND_DISPLAY"), present("DISPLAY"), target);
    let target = if allow_text {
        choose(&run(&mut request(None)?, deadline, 16 * 1024)?)?
    } else {
        "image/png"
    };
    let mut helper = request(Some(target))?;
    if target == "image/png" {
        run(&mut helper, deadline, MAX_MESSAGE_IMAGE_BYTES).map(Source::Png)
    } else {
        let bytes = run(&mut helper, deadline, super::MAX_PASTE_BYTES).map_err(|msg| {
            if msg == TOO_LARGE {
                super::LARGE_TEXT
            } else {
                msg
            }
        })?;
        super::utf8(bytes)
    }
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
    if Instant::now() >= deadline {
        return Err(TIMEOUT_MESSAGE);
    }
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
        assert!(command(false, false, Some("image/png")).is_err());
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
            let helper = command(wayland, true, Some("image/png")).unwrap();
            assert_eq!(helper.get_program(), binary);
            assert_eq!(helper.get_current_dir().unwrap(), std::path::Path::new("/"));
            assert!(helper.get_args().any(|arg| arg == "image/png"));
            assert!(helper
                .get_envs()
                .all(|(key, _)| names.iter().any(|name| key == *name)));
        }
    }

    #[test]
    fn native_paste_only_requests_a_fixed_offered_type_without_file_aliases() {
        assert_eq!(choose(b"text/plain\nimage/png\n"), Ok("image/png"));
        assert_eq!(choose(b"UTF8_STRING\nSTRING\n"), Ok("UTF8_STRING"));
        assert_eq!(
            choose(b"text/plain;charset=utf-8\ntext/html\n"),
            Ok("text/plain;charset=utf-8")
        );
        for types in [
            "text/html",
            "image/png --arg",
            "UTF8_STRING -o",
            "text/uri-list\ntext/plain",
            "x-special/gnome-copied-files\nimage/png",
            "application/x-kde-cutselection\nUTF8_STRING",
        ] {
            assert!(choose(types.as_bytes()).is_err());
        }
        for (wayland, target) in [(true, "--list-types"), (false, "TARGETS")] {
            let list = command(wayland, true, None).unwrap();
            assert!(list.get_args().any(|arg| arg == target));
            let plain = command(wayland, true, Some("text/plain")).unwrap();
            assert!(plain.get_args().any(|arg| arg == "text/plain"));
            assert_eq!(plain.get_current_dir(), Some(std::path::Path::new("/")));
            assert!(plain.get_envs().all(|(key, _)| !matches!(
                key.to_str(),
                Some("PATH" | "HOME_SECRET" | "OPENAI_API_KEY")
            )));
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
