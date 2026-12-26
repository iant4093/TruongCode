//! Only stdout is a terminal. The binary must measure it, never probe stdin,
//! and preserve exactly the unstyled calendar at the same visible width.
use super::*;
use ratatui::text::Span;
use std::{
    fs::File,
    io::Read,
    os::fd::{AsRawFd, FromRawFd},
    process::Stdio,
    time::{Duration, Instant},
};

fn terminal(command: &mut Command, width: u16) -> String {
    let mut size = libc::winsize {
        ws_col: width,
        ws_row: 30,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: valid outputs and window size, no name buffer, default modes.
    // Each fresh descriptor is transferred to one File after success.
    let (mut master, slave) = unsafe {
        assert_eq!(
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::from_mut(&mut size)
            ),
            0
        );
        (File::from_raw_fd(master), File::from_raw_fd(slave))
    };
    for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
        // SAFETY: the two descriptors remain owned by these Files.
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(slave)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Keep the parent's slave open to avoid an EIO race at exit. Drain the
    // master while the child runs, since styled output may exceed a PTY buffer.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut bytes = Vec::new();
    let mut fd = libc::pollfd {
        fd: master.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        if Instant::now() >= deadline || bytes.len() > 64 * 1024 {
            let _ = child.kill();
            let _ = child.wait();
            panic!("stats exceeded bounded terminal capture");
        }
        let done = child.try_wait().unwrap().is_some();
        // SAFETY: poll one live master descriptor for a bounded period.
        let ready = unsafe { libc::poll(&mut fd, 1, 25) };
        if ready < 0 {
            assert_eq!(
                std::io::Error::last_os_error().kind(),
                std::io::ErrorKind::Interrupted
            );
        } else if ready > 0 {
            let mut buffer = [0; 4096];
            let n = master.read(&mut buffer).unwrap();
            bytes.extend_from_slice(&buffer[..n]);
        } else if done {
            break;
        }
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    String::from_utf8(bytes).unwrap().replace("\r\n", "\n")
}

fn seeded() -> Lab {
    let lab = Lab::new();
    let repo = SqliteRepository::open(database_path(&lab.paths)).unwrap();
    let root = repo
        .create_session(&NewSession::new(
            normalize_path(&lab.paths.workspace_root),
            "base",
        ))
        .unwrap();
    // January is clipped in the 50-column view. December includes all levels.
    for (day, count) in [(0, 1), (341, 1), (342, 2), (343, 3), (344, 4)] {
        for _ in 0..count {
            repo.append_message(&Message::text(
                root.id,
                Role::Assistant,
                "PRIVATE_REPLY",
                1_577_836_800_000 + day * 86_400_000,
            ))
            .unwrap();
        }
    }
    lab
}

fn command(lab: &Lab, args: &[&str]) -> Command {
    let mut cmd = lab.command(args, Some("UTC"));
    cmd.env_remove("NO_COLOR")
        .env_remove("COLORFGBG")
        .env("TERM", "xterm-256color");
    cmd
}

#[test]
fn activity_calendar_uses_the_reported_background_without_changing_the_50_column_grid() {
    let lab = seeded();
    let args = ["--year", "2020"];
    let plain = terminal(&mut command(&lab, &args), 50);
    assert!(!plain.contains('\x1b') && !plain.contains("PRIVATE"));
    assert!(plain.contains("Replies by day · last 46 weeks"), "{plain}");
    let words = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    for expected in [
        "Reply days 5",
        "Best streak 4 days",
        "Assistant messages 11",
    ] {
        assert!(words.contains(expected), "{plain}");
    }
    assert!(plain.lines().all(|line| Span::raw(line).width() <= 50));
    for weekday in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"] {
        let row = plain
            .lines()
            .find(|line| line.starts_with(weekday))
            .unwrap();
        assert_eq!(Span::raw(row).width(), 50);
    }
    for (hint, palette) in [
        (
            "15;0",
            ["117;99;87", "161;125;102", "206;152;116", "250;178;131"],
        ),
        (
            "0;default;15",
            ["153;169;192", "122;155;200", "90;140;208", "59;125;216"],
        ),
    ] {
        let text = terminal(command(&lab, &args).env("COLORFGBG", hint), 50);
        let mut decoded = text.replace("\x1b[2m·\x1b[22m", "·");
        assert_ne!(decoded, text);
        for ((day, glyph), rgb) in [("Mon", '░'), ("Tue", '▒'), ("Wed", '▓'), ("Thu", '█')]
            .into_iter()
            .zip(palette)
        {
            let cell = format!("\x1b[38;2;{rgb}m{glyph}\x1b[39m");
            assert_eq!(
                text.matches(&cell).count(),
                2,
                "one day and one legend entry"
            );
            assert!(text
                .lines()
                .find(|line| line.starts_with(day))
                .unwrap()
                .contains(&cell));
            decoded = decoded.replace(&cell, &glyph.to_string());
        }
        assert_eq!(decoded, plain);
    }
}

#[test]
fn stats_background_color_never_changes_plain_modes_pipes_or_json() {
    let lab = seeded();
    let args = ["--year", "2020"];
    let plain = terminal(&mut command(&lab, &args), 50);
    for (key, value) in [
        ("NO_COLOR", "1"),
        ("TERM", "dumb"),
        ("COLORFGBG", "15;default"),
        ("COLORFGBG", "15;\x1b]PRIVATE\x07"),
    ] {
        let mut cmd = command(&lab, &args);
        cmd.env("COLORFGBG", "15;0").env(key, value);
        assert_eq!(terminal(&mut cmd, 50), plain);
    }
    let small = terminal(command(&lab, &args).env("COLORFGBG", "0;15"), 19);
    assert!(!small.contains("Replies by day") && !small.contains('\x1b'));
    assert!(small.lines().all(|line| Span::raw(line).width() <= 19));
    let pipe = command(&lab, &args)
        .env("COLORFGBG", "15;0")
        .output()
        .unwrap();
    assert!(pipe.status.success() && pipe.stderr.is_empty());
    assert_eq!(pipe.stdout, lab.run(&args).stdout);
    assert!(!pipe.stdout.contains(&0x1b));
    let json = ["--year", "2020", "--json"];
    let tty = terminal(command(&lab, &json).env("COLORFGBG", "0;15"), 50);
    assert_eq!(tty.as_bytes(), lab.run(&json).stdout);
    assert_eq!(
        serde_json::from_str::<Value>(&tty).unwrap()["activity"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
}

#[test]
fn fifty_column_stats_keep_empty_and_limited_model_reports_compact_and_uncolored() {
    let lab = Lab::new();
    let run = |args: &[&str]| {
        let report = terminal(command(&lab, args).env("COLORFGBG", "15;0"), 50);
        assert!(!report.contains('\x1b') && !report.contains("private-"));
        assert!(report.lines().all(|line| Span::raw(line).width() <= 50));
        report
    };
    let empty = run(&["--all"]);
    assert!(empty.contains("No activity in this range.") && empty.contains("No replies recorded."));
    assert!(empty.lines().count() <= 6 && !empty.contains("Replies by day"));
    lab.seed();
    let displayed = run(&["--days", "2", "--models", "--cost", "--limit", "1"]);
    assert!(
        displayed.contains("Models · showing 1 of 2") && displayed.contains("  +1 more model\n")
    );
    assert!(displayed.contains("Tool calls 3") && !displayed.contains("Tools ·"));
    assert!(!displayed.contains("Tool outcomes") && !displayed.contains("Replies by day"));
}
