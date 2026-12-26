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
