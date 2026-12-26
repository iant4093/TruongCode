use std::fs::File;
use std::io::{self, IsTerminal};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};

pub(in crate::cli::interactive) struct Keyboard {
    saved: OwnedFd,
    flags: libc::c_int,
}

impl Keyboard {
    pub(super) fn open() -> io::Result<File> {
        // Prefer the terminal already passed by the parent. This works in
        // a detached PTY too and never reopens a path from the environment.
        let output = io::stdout();
        let fd = output.as_raw_fd();
        // SAFETY: These queries borrow a live standard descriptor.
        let foreground = unsafe { libc::tcgetpgrp(fd) };
        if foreground > 0 && foreground != unsafe { libc::getpgrp() } {
            return Err(io::Error::other("background terminal"));
        }
        // SAFETY: F_GETFL takes no extra argument and does not change flags.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags >= 0 && flags & libc::O_ACCMODE == libc::O_RDWR && output.is_terminal() {
            return output.as_fd().try_clone_to_owned().map(File::from);
        }
        // A write-only stdout cannot supply key input. Only use the
        // controlling terminal when stdout belongs to this foreground job.
        if foreground <= 0 {
            return Err(io::Error::other("no foreground terminal"));
        }
        let tty = File::open("/dev/tty")?;
        // SAFETY: tty stays open during the foreground group query.
        if !tty.is_terminal() || unsafe { libc::tcgetpgrp(tty.as_raw_fd()) } != foreground {
            return Err(io::Error::other("different terminal"));
        }
        Ok(tty)
    }

    pub(super) fn install(tty: File) -> io::Result<Self> {
        let saved = io::stdin().as_fd().try_clone_to_owned()?;
        // SAFETY: F_GETFD only queries the flags of the original stdin.
        let flags = unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_GETFD) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        replace(tty.as_raw_fd())?;
        Ok(Self { saved, flags })
    }
}

fn replace(source: libc::c_int) -> io::Result<()> {
    loop {
        // SAFETY: The caller owns source. Only the CLI startup path before
        // creating terminal readers, and its matching teardown, replace fd 0.
        if unsafe { libc::dup2(source, libc::STDIN_FILENO) } >= 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        if replace(self.saved.as_raw_fd()).is_ok() && self.flags != 0 {
            // SAFETY: The restored standard input is live. dup2 clears
            // FD_CLOEXEC, so reapply any original descriptor flags.
            unsafe {
                libc::fcntl(libc::STDIN_FILENO, libc::F_SETFD, self.flags);
            }
        }
    }
}

pub(super) fn private_input() -> io::Result<(File, File)> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    // The keyboard is borrowed from stdout and the password prompt goes to
    // stderr. Refuse to pair two different terminals, even if both are TTYs.
    let identity = |file: File| -> io::Result<_> {
        let meta = file.metadata()?;
        Ok((meta.dev(), meta.ino(), meta.rdev()))
    };
    let output = identity(io::stdout().as_fd().try_clone_to_owned()?.into())?;
    let prompt = identity(io::stderr().as_fd().try_clone_to_owned()?.into())?;
    if output != prompt {
        return Err(io::Error::other("different prompt terminal"));
    }
    let console = Keyboard::open()?;
    let source = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let kind = source.metadata()?.file_type();
    if !kind.is_fifo() && !kind.is_file() {
        return Err(io::Error::other("not a backup file or pipe"));
    }
    Ok((console, source))
}

pub(super) fn read_chunk(
    source: &mut File,
    bytes: &mut [u8],
    wait: std::time::Duration,
) -> io::Result<usize> {
    use std::io::Read;
    let mut descriptor = libc::pollfd {
        fd: source.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let timeout = wait.as_millis().clamp(1, i32::MAX as u128) as i32;
    // SAFETY: poll borrows one initialized entry while source owns its descriptor.
    let ready = unsafe { libc::poll(&mut descriptor, 1, timeout) };
    if ready < 0 {
        return Err(io::Error::last_os_error());
    }
    if ready == 0 {
        return Err(io::ErrorKind::TimedOut.into());
    }
    // POLLHUP can accompany the final buffered bytes. Read through EOF.
    source.read(bytes)
}
