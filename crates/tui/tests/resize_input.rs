//! Queue a resize and a key before the same terminal poll. Both must be
//! delivered without a second keystroke. Isolate the event reader (a
//! process singleton) from the test runner and the caller's terminal.
#![cfg(unix)]

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use std::{
    fs::File,
    io::{BufRead, BufReader, Write},
    os::{fd::FromRawFd, unix::process::CommandExt},
    process::{Command, Stdio},
    time::Duration,
};

const CHILD: &str = "TRUONGCODE_PRIVATE_RESIZE_INPUT_CHILD";
const READY: &str = "ready for Ctrl+F";

#[test]
fn resize_and_key_in_the_same_poll_both_reach_the_permission_view() {
    // SAFETY: getppid has no arguments or side effects.
    let parent = unsafe { libc::getppid() };
    if std::env::var(CHILD).ok() == Some(parent.to_string()) {
        exercise_reader();
        return;
    }
    let (mut master, mut slave) = (-1, -1);
    let size = libc::winsize {
        ws_row: 34,
        ws_col: 118,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: valid output slots, no name buffer, defaults for termios,
    // and a fixed size live until openpty returns.
    let status = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::addr_of!(size).cast_mut(),
        )
    };
    assert_eq!(status, 0);
    // SAFETY: take ownership of each new fd once.
    let (mut master, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "resize_and_key_in_the_same_poll_both_reach_the_permission_view",
            "--nocapture",
        ])
        .stdin(slave.try_clone().unwrap())
        .stdout(slave)
        .stderr(Stdio::piped())
        .env(CHILD, std::process::id().to_string());
    // SAFETY: setsid is async-signal-safe. Keep the shell's controlling
    // terminal out of size detection, even when launched interactively.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();
    let mut log = String::new();
    let mut sent = false;
    for line in BufReader::new(child.stderr.take().unwrap()).lines() {
        let line = line.unwrap();
        if line == READY {
            assert!(!sent);
            master.write_all(b"\x06").unwrap();
            sent = true;
        } else {
            log.push_str(&line);
            log.push('\n');
        }
    }
    assert!(child.wait().unwrap().success() && sent, "{log}");
}

fn exercise_reader() {
    crossterm::terminal::enable_raw_mode().unwrap();
    assert!(!event::poll(Duration::ZERO).unwrap());
    // SAFETY: the reader has installed its signal handler. Raise a resize
    // only in this isolated child before asking the parent to write.
    assert_eq!(unsafe { libc::raise(libc::SIGWINCH) }, 0);
    eprintln!("{READY}");
    let mut input = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: input is one initialized pollfd. This wait never consumes
    // the key and is independent of Crossterm's readiness registration.
    assert_eq!(unsafe { libc::poll(&mut input, 1, 5000) }, 1);
    assert_ne!(input.revents & libc::POLLIN, 0);
    let mut received = Vec::new();
    for _ in 0..2 {
        assert!(
            event::poll(Duration::from_secs(1)).unwrap(),
            "lost a simultaneous event after {received:?}"
        );
        received.push(event::read().unwrap());
    }
    crossterm::terminal::disable_raw_mode().unwrap();
    assert!(received.contains(&Event::Resize(118, 34)), "{received:?}");
    assert!(
        received.contains(&Event::Key(KeyEvent::new(
            KeyCode::Char('f'),
            KeyModifiers::CONTROL
        ))),
        "{received:?}"
    );
}
