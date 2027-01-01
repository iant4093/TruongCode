//! T28 — tests for the real PTY-backed terminal manager.
//!
//! The session-level tests spawn a real `/bin/sh` inside a real PTY (no mocks
//! of the terminal itself) and drive it exactly like the frontend does:
//! `open → write → output events → resize → close/exit`. A recording
//! [`TerminalEventSink`] captures the `tc://terminal-*` payloads; the final
//! test sends the same commands through the real Tauri IPC handler with the
//! mock runtime and listens for the real emitted events.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tempfile::TempDir;

use crate::terminal::{
    allowed_shell_ids, clamp_size, discover_terminal_shells, encode_base64, resolve_terminal_cwd,
    sanitize_shell_text, ShellEnvironment, TerminalEventSink, TerminalExitEvent, TerminalLimits,
    TerminalManager, TerminalOutputEvent,
};
#[cfg(unix)]
use crate::terminal::{ShellLaunch, TerminalOptions, READ_CHUNK_BYTES};
#[cfg(unix)]
use crate::{TERMINAL_EXIT_EVENT, TERMINAL_OUTPUT_EVENT};

const WAIT: Duration = Duration::from_secs(15);

// ---------------------------------------------------------------------------
// Recording sink + helpers
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RecordingSink {
    outputs: Mutex<Vec<TerminalOutputEvent>>,
    exits: Mutex<Vec<TerminalExitEvent>>,
}

impl TerminalEventSink for RecordingSink {
    fn output(&self, event: &TerminalOutputEvent) {
        match self.outputs.lock() {
            Ok(mut guard) => guard.push(event.clone()),
            Err(poisoned) => poisoned.into_inner().push(event.clone()),
        }
    }

    fn exit(&self, event: &TerminalExitEvent) {
        match self.exits.lock() {
            Ok(mut guard) => guard.push(event.clone()),
            Err(poisoned) => poisoned.into_inner().push(event.clone()),
        }
    }
}

impl RecordingSink {
    fn output_events(&self) -> Vec<TerminalOutputEvent> {
        match self.outputs.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn raw_bytes(&self) -> Vec<u8> {
        self.output_events()
            .iter()
            .flat_map(|event| decode_base64(&event.data_base64))
            .collect()
    }

    fn output_text(&self) -> String {
        String::from_utf8_lossy(&self.raw_bytes()).into_owned()
    }

    /// Unix queries print a line. A PTY read may stop partway through the
    /// value after its marker. ConPTY can position the cursor without LF.
    fn wait_for_output(&self, needle: &str, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        loop {
            let text = self.output_text();
            if text
                .split_once(needle)
                .is_some_and(|(_, tail)| cfg!(windows) || tail.contains('\n'))
            {
                return text;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for terminal output `{needle}`; got: {:?}",
                text.chars()
                    .rev()
                    .take(600)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect::<String>()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn exit_events(&self) -> Vec<TerminalExitEvent> {
        match self.exits.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn wait_for_exit(&self, id: &str, timeout: Duration) -> TerminalExitEvent {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(event) = self.exit_events().into_iter().find(|event| event.id == id) {
                return event;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for the exit event of terminal `{id}`"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Standard base64 decoder (test-only; production only needs encoding).
fn decode_base64(input: &str) -> Vec<u8> {
    let mut decoded = Vec::with_capacity(input.len() / 4 * 3);
    let mut accumulator: u32 = 0;
    let mut bits = 0_u32;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => continue,
        };
        accumulator = (accumulator << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            decoded.push(((accumulator >> bits) & 0xff) as u8);
        }
    }
    decoded
}

#[cfg(unix)]
fn test_manager(sink: Arc<RecordingSink>) -> TerminalManager {
    test_manager_with_limits(sink, TerminalLimits::default())
}

#[cfg(unix)]
fn test_manager_with_limits(sink: Arc<RecordingSink>, limits: TerminalLimits) -> TerminalManager {
    TerminalManager::new_with_options(
        sink,
        TerminalOptions {
            limits,
            shell: Some(ShellLaunch::new("/bin/sh", &[], "sh")),
        },
    )
}

fn temp_workspace() -> (TempDir, PathBuf) {
    let dir = TempDir::new().expect("create temp workspace");
    let canonical = std::fs::canonicalize(dir.path()).expect("canonicalize temp workspace");
    (dir, canonical)
}

/// Extract the value following `marker` up to whitespace/CR/LF.
#[cfg(unix)]
fn marker_value(text: &str, marker: &str) -> Option<String> {
    let start = text.find(marker)? + marker.len();
    let rest = &text[start..];
    let end = rest
        .find(|character: char| character.is_whitespace())
        .unwrap_or(rest.len());
    Some(rest[..end].to_owned())
}

#[cfg(unix)]
fn wait_until(predicate: impl Fn() -> bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if predicate() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    let Ok(raw) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 performs only an existence/permission check.
    let result = unsafe { libc::kill(raw, 0) };
    if result == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

// ---------------------------------------------------------------------------
// Pure helpers (all platforms)
// ---------------------------------------------------------------------------

#[test]
fn base64_encoding_matches_rfc4648_vectors() {
    let cases: [(&[u8], &str); 8] = [
        (b"", ""),
        (b"f", "Zg=="),
        (b"fo", "Zm8="),
        (b"foo", "Zm9v"),
        (b"foob", "Zm9vYg=="),
        (b"fooba", "Zm9vYmE="),
        (b"foobar", "Zm9vYmFy"),
        (&[0x00, 0xff, 0x01, 0x80], "AP8BgA=="),
    ];
    for (bytes, expected) in cases {
        assert_eq!(encode_base64(bytes), expected, "encode {bytes:?}");
        assert_eq!(decode_base64(expected), bytes, "decode {expected}");
    }
    // Every byte value survives a round trip (binary-safe for xterm).
    let all: Vec<u8> = (0..=255_u8).collect();
    assert_eq!(decode_base64(&encode_base64(&all)), all);
}

#[test]
fn clamp_size_enforces_pty_bounds() {
    let limits = TerminalLimits::default();
    assert_eq!(clamp_size(80, 24, &limits), (80, 24));
    assert_eq!(clamp_size(0, 0, &limits), (2, 1));
    assert_eq!(clamp_size(1, 0, &limits), (2, 1));
    assert_eq!(clamp_size(u16::MAX, u16::MAX, &limits), (500, 300));
    assert_eq!(clamp_size(500, 300, &limits), (500, 300));
    assert_eq!(clamp_size(2, 1, &limits), (2, 1));

    let tiny = TerminalLimits {
        max_sessions: 2,
        min_cols: 10,
        max_cols: 20,
        min_rows: 5,
        max_rows: 8,
    };
    assert_eq!(clamp_size(3, 1, &tiny), (10, 5));
    assert_eq!(clamp_size(99, 99, &tiny), (20, 8));
}

#[test]
fn resolve_terminal_cwd_confines_to_workspace() {
    let (_root, workspace) = temp_workspace();
    let sub = workspace.join("sub");
    std::fs::create_dir_all(&sub).expect("create subdir");
    let outside = TempDir::new().expect("create outside dir");

    // No request: canonical workspace root.
    assert_eq!(
        resolve_terminal_cwd(&workspace, None).expect("default cwd"),
        workspace
    );
    assert_eq!(
        resolve_terminal_cwd(&workspace, Some("  ")).expect("blank cwd"),
        workspace
    );
    // Relative path inside the workspace.
    assert_eq!(
        resolve_terminal_cwd(&workspace, Some("sub")).expect("relative cwd"),
        std::fs::canonicalize(&sub).expect("canonical sub")
    );
    // Absolute path inside the workspace.
    assert_eq!(
        resolve_terminal_cwd(&workspace, Some(&sub.to_string_lossy())).expect("absolute cwd"),
        std::fs::canonicalize(&sub).expect("canonical sub")
    );
    // Traversal and absolute escapes are rejected.
    let traversal = resolve_terminal_cwd(&workspace, Some("../")).expect_err("traversal rejected");
    assert!(
        traversal.contains("inside the active workspace"),
        "{traversal}"
    );
    let escape = resolve_terminal_cwd(&workspace, Some(&outside.path().to_string_lossy()))
        .expect_err("outside rejected");
    assert!(escape.contains("inside the active workspace"), "{escape}");
    // Missing directory and files are rejected.
    assert!(resolve_terminal_cwd(&workspace, Some("missing")).is_err());
    let file = workspace.join("file.txt");
    std::fs::write(&file, "x").expect("write file");
    let file_error = resolve_terminal_cwd(&workspace, Some("file.txt")).expect_err("file rejected");
    assert!(file_error.contains("inside the active workspace") || file_error.contains("directory"));
}

#[test]
fn unknown_terminals_return_clean_errors() {
    let sink = Arc::new(RecordingSink::default());
    let manager = TerminalManager::new(sink);
    assert!(manager.list().is_empty());
    let write_error = manager.write("missing", "hi").expect_err("write error");
    assert!(write_error.contains("not running"), "{write_error}");
    let resize_error = manager.resize("missing", 80, 24).expect_err("resize error");
    assert!(resize_error.contains("not running"), "{resize_error}");
    assert!(!manager.close("missing"));
    assert_eq!(manager.close_all(), 0);
    assert!(manager.wait_until_idle(Duration::from_millis(100)));
    // Oversized writes are rejected before touching a PTY.
    let large = "x".repeat(1024 * 1024 + 1);
    let large_error = manager.write("missing", &large).expect_err("large write");
    assert!(large_error.contains("too large"), "{large_error}");
}

#[cfg(windows)]
#[test]
fn windows_cmd_prompt_marks_cross_the_reviewed_conpty_event_stream() {
    let sink = Arc::new(RecordingSink::default());
    let manager = TerminalManager::new(sink.clone());
    let (_root, workspace) = temp_workspace();
    let cwd = workspace.join("marked shell");
    std::fs::create_dir(&cwd).unwrap();
    let marks = serde_json::from_value(serde_json::json!({"cmd":true})).unwrap();
    let launch = manager
        .prepare_reviewed(&workspace, &cwd, Some("cmd"))
        .unwrap()
        .with_prompt_marks(marks);
    let terminal = manager
        .open_reviewed(&launch, 120, 30, "owner", || true, || {})
        .unwrap();
    manager.attach(&terminal.id, "owner").unwrap();
    let first = sink.wait_for_output("\x1b]133;B", WAIT);
    assert!(first.contains("\x1b]133;A"));
    manager.write(&terminal.id, "set /a 6042+7000\r").unwrap();
    sink.wait_for_output("13042", WAIT);
    manager.write(&terminal.id, "exit 0\r").unwrap();
    assert_eq!(sink.wait_for_exit(&terminal.id, WAIT).code, Some(0));
    assert!(manager.wait_until_idle(WAIT));
    let output = sink.output_text();
    let (before, after) = output.split_once("13042").unwrap();
    for part in [before, after] {
        let (_, prompt) = part.split_once("\x1b]133;A").unwrap();
        assert!(prompt.contains("\x1b]133;B"));
    }
    assert!(manager.list().is_empty());
}

#[cfg(windows)]
#[test]
fn windows_cmd_conpty_starts_resizes_exits_and_drains_without_a_webview() {
    let sink = Arc::new(RecordingSink::default());
    let manager = TerminalManager::new(sink.clone());
    let (_root, workspace) = temp_workspace();
    let cwd = workspace.join("shell with spaces");
    std::fs::create_dir(&cwd).unwrap();
    let env = ShellEnvironment::from_process();
    let shells = discover_terminal_shells(&env);
    assert!(shells
        .iter()
        .any(|shell| shell.id == "cmd" && shell.available));
    let info = manager
        .open_with_shell_in(&cwd, 100, 24, Some("cmd"), &env)
        .unwrap();
    assert_eq!(info.shell, "cmd");
    manager.resize(&info.id, 90, 24).unwrap();
    // Only the computed result demonstrates that cmd processed the input;
    // echoing the literal keystrokes cannot satisfy this assertion.
    manager.write(&info.id, "set /a 7123+17\r").unwrap();
    sink.wait_for_output("7140", WAIT);
    manager
        .write(&info.id, "echo ready>proof.txt\rexit 7\r")
        .unwrap();
    let exit = sink.wait_for_exit(&info.id, WAIT);
    assert_eq!(exit.code, Some(7));
    assert_eq!(
        std::fs::read_to_string(cwd.join("proof.txt"))
            .unwrap()
            .trim(),
        "ready"
    );
    assert!(manager.wait_until_idle(WAIT));
    assert!(manager.list().is_empty());
    assert_eq!(sink.exit_events().len(), 1);
}

// ---------------------------------------------------------------------------
// Real PTY sessions (Unix: real /bin/sh in a real PTY)
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn echo_round_trip_reports_cwd_title_and_shell() {
    let sink = Arc::new(RecordingSink::default());
    let manager = test_manager(Arc::clone(&sink));
    let (_root, workspace) = temp_workspace();

    let info = manager.open(&workspace, 80, 24).expect("open terminal");
    assert_eq!(info.title, "Terminal 1");
    assert_eq!(info.shell, "sh");
    assert_eq!(info.cwd, workspace.to_string_lossy());
    assert_eq!(manager.list(), vec![info.clone()]);

    // A marker assembled at run time cannot be confused with the PTY's echo of
    // the typed command line.
    manager
        .write(
            &info.id,
            "printf 'TC_%s\\n' TERM_ECHO_OK; printf 'TC_CWD=%s\\n' \"$(pwd)\"\n",
        )
        .expect("write command");
    sink.wait_for_output("TC_TERM_ECHO_OK", WAIT);
    let cwd_marker = format!("TC_CWD={}", workspace.to_string_lossy());
    sink.wait_for_output(&cwd_marker, WAIT);
    assert!(
        sink.output_text().contains(&cwd_marker),
        "pwd should be the canonical workspace: {:?}",
        sink.output_text()
    );

    let second = manager
        .open(&workspace, 80, 24)
        .expect("open second terminal");
    assert_eq!(second.title, "Terminal 2");
    assert_ne!(second.id, info.id);
    assert_eq!(manager.list().len(), 2);

    manager.close_all();
    assert!(manager.wait_until_idle(Duration::from_secs(5)));
    assert!(manager.list().is_empty());
}

#[cfg(unix)]
#[test]
fn ansi_and_truecolor_bytes_are_forwarded_unchanged() {
    let sink = Arc::new(RecordingSink::default());
    let manager = test_manager(Arc::clone(&sink));
    let (_root, workspace) = temp_workspace();
    let info = manager.open(&workspace, 80, 24).expect("open terminal");

    manager
        .write(
            &info.id,
            "printf '\\033[31mTC_RED\\033[0m \\033[38;2;12;34;56mTC_TRUECOLOR\\033[0m \\033[1;32mTC_BOLD\\033[0m\\n'\n",
        )
        .expect("write ansi command");
    // The terminal echoes the literal printf command before the shell runs.
    // Only the final real SGR reset proves the entire result was delivered.
    let text = sink.wait_for_output("TC_BOLD\u{1b}[0m", WAIT);
    assert!(
        text.contains("\u{1b}[31mTC_RED\u{1b}[0m"),
        "ANSI red foreground must reach xterm verbatim"
    );
    assert!(
        text.contains("\u{1b}[38;2;12;34;56mTC_TRUECOLOR\u{1b}[0m"),
        "24-bit truecolor SGR must reach xterm verbatim"
    );
    assert!(text.contains("\u{1b}[1;32mTC_BOLD\u{1b}[0m"));
    // Bytes are forwarded as UTF-8 inside base64 with no lossy decode.
    let raw = sink.raw_bytes();
    assert!(raw.windows(5).any(|window| window == b"\x1b[31m"));

    manager.close(&info.id);
    assert!(manager.wait_until_idle(Duration::from_secs(5)));
}

#[cfg(unix)]
#[test]
fn resize_updates_the_pty_window_size() {
    let sink = Arc::new(RecordingSink::default());
    let manager = test_manager(Arc::clone(&sink));
    let (_root, workspace) = temp_workspace();
    let info = manager.open(&workspace, 80, 24).expect("open terminal");

    manager.write(&info.id, "stty size\n").expect("write stty");
    sink.wait_for_output("24 80", WAIT);

    manager.resize(&info.id, 101, 33).expect("resize terminal");
    // Give the kernel a moment to deliver SIGWINCH and update the TTY size,
    // then ask the shell to report it again.
    std::thread::sleep(Duration::from_millis(120));
    manager
        .write(&info.id, "stty size\n")
        .expect("write stty again");
    sink.wait_for_output("33 101", WAIT);

    // Out-of-range sizes are clamped instead of failing.
    manager.resize(&info.id, 0, 0).expect("clamp tiny size");
    std::thread::sleep(Duration::from_millis(120));
    manager
        .write(&info.id, "stty size\n")
        .expect("write stty clamped");
    sink.wait_for_output("1 2", WAIT);

    manager.close(&info.id);
    assert!(manager.wait_until_idle(Duration::from_secs(5)));
}

#[cfg(unix)]
#[test]
fn exit_event_reports_the_shell_exit_code_and_removes_session() {
    let sink = Arc::new(RecordingSink::default());
    let manager = test_manager(Arc::clone(&sink));
    let (_root, workspace) = temp_workspace();
    let info = manager.open(&workspace, 80, 24).expect("open terminal");

    manager.write(&info.id, "exit 7\n").expect("write exit");
    let exit = sink.wait_for_exit(&info.id, WAIT);
    assert_eq!(exit.id, info.id);
    assert_eq!(exit.code, Some(7));
    assert_eq!(exit.signal, None);

    assert!(wait_until(|| manager.list().is_empty(), WAIT));
    assert!(manager.wait_until_idle(WAIT));
    assert!(!manager.close(&info.id), "already exited");

    // Closing an exited terminal is a no-op and no duplicate exit is emitted.
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(
        sink.exit_events()
            .into_iter()
            .filter(|event| event.id == info.id)
            .count(),
        1
    );
}

#[cfg(unix)]
#[test]
fn exit_zero_is_reported_and_a_new_terminal_gets_the_next_title() {
    let sink = Arc::new(RecordingSink::default());
    let manager = test_manager(Arc::clone(&sink));
    let (_root, workspace) = temp_workspace();
    let first = manager.open(&workspace, 80, 24).expect("open first");
    manager.write(&first.id, "exit 0\n").expect("write exit");

    let exit = sink.wait_for_exit(&first.id, WAIT);
    assert_eq!(exit.code, Some(0));
    assert_eq!(exit.signal, None);

    let second = manager.open(&workspace, 80, 24).expect("open second");
    assert_eq!(second.title, "Terminal 2");
    assert_ne!(second.id, first.id);
    manager.close_all();
    assert!(manager.wait_until_idle(Duration::from_secs(5)));
}

#[cfg(unix)]
#[test]
fn close_reaps_shell_and_background_child_without_orphans() {
    let sink = Arc::new(RecordingSink::default());
    let manager = test_manager(Arc::clone(&sink));
    let (_root, workspace) = temp_workspace();
    let info = manager.open(&workspace, 80, 24).expect("open terminal");

    manager
        .write(
            &info.id,
            "printf 'SHELL_%s=%s\\n' PID \"$$\"; sleep 60 & printf 'SLEEP_%s=%s\\n' PID $!\n",
        )
        .expect("write pid command");
    let text = sink.wait_for_output("SLEEP_PID=", WAIT);
    let shell_pid: u32 = marker_value(&text, "SHELL_PID=")
        .and_then(|value| value.parse().ok())
        .expect("parse shell pid");
    let sleep_pid: u32 = marker_value(&text, "SLEEP_PID=")
        .and_then(|value| value.parse().ok())
        .expect("parse sleep pid");
    assert!(process_alive(shell_pid), "shell should be running");
    assert!(
        process_alive(sleep_pid),
        "background sleep should be running"
    );

    let started = Instant::now();
    assert!(manager.close(&info.id), "terminal was live");
    let exit = sink.wait_for_exit(&info.id, WAIT);
    assert!(
        exit.code.is_none(),
        "closed shell should report a signal: {exit:?}"
    );
    assert!(
        exit.signal.is_some(),
        "closed shell should report a signal: {exit:?}"
    );
    assert!(
        wait_until(|| !process_alive(shell_pid), Duration::from_secs(8)),
        "shell process {shell_pid} survived terminal close"
    );
    assert!(
        wait_until(|| !process_alive(sleep_pid), Duration::from_secs(8)),
        "background child {sleep_pid} survived terminal close"
    );
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "close reaping took too long: {:?}",
        started.elapsed()
    );
    assert!(manager.list().is_empty());
    assert!(manager.wait_until_idle(Duration::from_secs(5)));
}

#[cfg(unix)]
#[test]
fn close_kills_a_foreground_job_and_reports_the_signal() {
    let sink = Arc::new(RecordingSink::default());
    let manager = test_manager(Arc::clone(&sink));
    let (_root, workspace) = temp_workspace();
    let info = manager.open(&workspace, 80, 24).expect("open terminal");
    let pid_file = workspace.join("sleep.pid");
    manager
        .write(
            &info.id,
            &format!(
                "echo $$ > '{}'; exec sleep 60\n",
                pid_file.to_string_lossy()
            ),
        )
        .expect("write exec sleep");

    let pid = {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Ok(text) = std::fs::read_to_string(&pid_file) {
                if let Ok(pid) = text.trim().parse::<u32>() {
                    break pid;
                }
            }
            assert!(Instant::now() < deadline, "sleep pid file was not written");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    assert!(process_alive(pid), "exec'd sleep should be running");

    assert!(manager.close(&info.id));
    let exit = sink.wait_for_exit(&info.id, WAIT);
    assert!(
        exit.code.is_none(),
        "killed foreground job is signalled: {exit:?}"
    );
    assert!(
        exit.signal.is_some(),
        "signal name should be reported: {exit:?}"
    );
    assert!(
        wait_until(|| !process_alive(pid), Duration::from_secs(8)),
        "foreground process {pid} survived terminal close"
    );
    assert!(manager.wait_until_idle(Duration::from_secs(5)));
}

#[cfg(unix)]
#[test]
fn env_scrub_removes_provider_keys_and_sets_term() {
    const KEY_NAME: &str = "TRUONGCODE_TERM_TEST_API_KEY";
    const NORMAL_NAME: &str = "TRUONGCODE_TERM_TEST_NORMAL";
    std::env::set_var(KEY_NAME, "tc-terminal-secret-value");
    std::env::set_var(NORMAL_NAME, "tc-terminal-visible-value");

    let sink = Arc::new(RecordingSink::default());
    let manager = test_manager(Arc::clone(&sink));
    let (_root, workspace) = temp_workspace();
    let info = manager.open(&workspace, 80, 24).expect("open terminal");

    manager
        .write(
            &info.id,
            "printf 'TC_%s|TERM=%s|COLORTERM=%s|KEY=%s|NORMAL=%s\\n' ENV \"$TERM\" \"$COLORTERM\" \"${TRUONGCODE_TERM_TEST_API_KEY:-absent}\" \"${TRUONGCODE_TERM_TEST_NORMAL:-absent}\"\n",
        )
        .expect("write env query");
    let text = sink.wait_for_output("TC_ENV|", WAIT);
    let line = text
        .lines()
        .find(|line| line.starts_with("TC_ENV|"))
        .unwrap_or_default()
        .to_owned();
    assert!(line.contains("TERM=xterm-256color"), "{line}");
    assert!(line.contains("COLORTERM=truecolor"), "{line}");
    assert!(
        line.contains("KEY=absent"),
        "provider key must be scrubbed: {line}"
    );
    assert!(
        line.contains("NORMAL=tc-terminal-visible-value"),
        "ordinary env must be inherited: {line}"
    );
    assert!(
        !text.contains("tc-terminal-secret-value"),
        "secret leaked into PTY output"
    );

    // No inherited `*_API_KEY` variable survives into the shell at all.
    manager
        .write(
            &info.id,
            "printf 'TC_KEY_%s=%s\\n' COUNT \"$(env | grep '_API_KEY=' | wc -l | tr -d ' ')\"\n",
        )
        .expect("write env count query");
    let count_text = sink.wait_for_output("TC_KEY_COUNT=", WAIT);
    let count = marker_value(&count_text, "TC_KEY_COUNT=").unwrap_or_default();
    assert_eq!(
        count, "0",
        "no *_API_KEY variables should reach the terminal shell"
    );

    manager.close(&info.id);
    assert!(manager.wait_until_idle(Duration::from_secs(5)));
    std::env::remove_var(KEY_NAME);
    std::env::remove_var(NORMAL_NAME);
}

#[cfg(unix)]
#[test]
fn output_is_chunked_and_complete_for_large_writes() {
    let sink = Arc::new(RecordingSink::default());
    let manager = test_manager(Arc::clone(&sink));
    let (_root, workspace) = temp_workspace();
    let info = manager.open(&workspace, 80, 24).expect("open terminal");

    manager
        .write(
            &info.id,
            "head -c 20000 /dev/zero | tr '\\0' 'x'; printf '\\nTC_%s\\n' BULK_DONE\n",
        )
        .expect("write bulk command");
    let text = sink.wait_for_output("TC_BULK_DONE", WAIT);
    let x_count = text.bytes().filter(|byte| *byte == b'x').count();
    assert!(
        x_count >= 20_000,
        "expected the full 20 kB of output, counted {x_count} x bytes"
    );
    let events = sink.output_events();
    assert!(events.len() > 2, "20 kB should arrive in several chunks");
    for event in &events {
        let decoded_len = decode_base64(&event.data_base64).len();
        assert!(
            decoded_len <= READ_CHUNK_BYTES,
            "output chunk {decoded_len} exceeds the {READ_CHUNK_BYTES}-byte cap"
        );
        assert_eq!(event.id, info.id);
    }

    manager.close(&info.id);
    assert!(manager.wait_until_idle(Duration::from_secs(5)));
}

#[cfg(unix)]
#[test]
fn session_limit_and_close_all_work() {
    let sink = Arc::new(RecordingSink::default());
    let limits = TerminalLimits {
        max_sessions: 2,
        ..TerminalLimits::default()
    };
    let manager = test_manager_with_limits(Arc::clone(&sink), limits);
    let (_root, workspace) = temp_workspace();

    let first = manager.open(&workspace, 80, 24).expect("open first");
    let second = manager.open(&workspace, 80, 24).expect("open second");
    let limit_error = manager
        .open(&workspace, 80, 24)
        .expect_err("third rejected");
    assert!(
        limit_error.contains("Terminal limit reached (2 sessions)"),
        "{limit_error}"
    );
    assert_eq!(manager.list().len(), 2);

    assert_eq!(manager.close_all(), 2);
    assert!(manager.list().is_empty());
    for id in [&first.id, &second.id] {
        let exit = sink.wait_for_exit(id, WAIT);
        assert!(exit.signal.is_some(), "close_all should hang up: {exit:?}");
    }
    assert!(manager.wait_until_idle(Duration::from_secs(5)));

    // The slot is reusable after close_all, and titles keep incrementing.
    let third = manager
        .open(&workspace, 80, 24)
        .expect("open after close_all");
    assert_eq!(third.title, "Terminal 3");
    manager.close(&third.id);
    assert!(manager.wait_until_idle(Duration::from_secs(5)));
}

// ---------------------------------------------------------------------------
// T96 — curated shell discovery, validation and selection
// ---------------------------------------------------------------------------

#[test]
fn allowed_shell_ids_are_a_fixed_curated_allowlist() {
    #[cfg(unix)]
    assert_eq!(allowed_shell_ids(), ["default", "zsh", "bash", "sh"]);
    #[cfg(windows)]
    assert_eq!(
        allowed_shell_ids(),
        ["default", "pwsh", "powershell", "cmd", "gitbash", "wsl"]
    );
    assert!(allowed_shell_ids().contains(&"default"));
    // Plain lowercase names only: no separators, flags, whitespace or control
    // characters can ever be accepted as a shell id.
    for id in allowed_shell_ids() {
        assert!(
            !id.is_empty() && id.chars().all(|ch| ch.is_ascii_lowercase()),
            "unexpected shell id: {id:?}"
        );
    }
    let mut unique = allowed_shell_ids().to_vec();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), allowed_shell_ids().len());
}

#[test]
fn shell_display_text_is_sanitized_and_bounded() {
    assert_eq!(sanitize_shell_text("a\nb\tc", 80), "a b c");
    assert_eq!(sanitize_shell_text("evil\u{1b}[31mred", 80), "evil[31mred");
    assert_eq!(sanitize_shell_text("a\u{202e}b", 80), "ab");
    let long = "x".repeat(400);
    let cleaned = sanitize_shell_text(&long, 50);
    assert!(cleaned.chars().count() <= 50, "{}", cleaned.chars().count());
    assert!(cleaned.ends_with('…'));
}

#[cfg(unix)]
fn write_executable(path: &std::path::Path, contents: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, contents).expect("write fake shell");
    let mut permissions = std::fs::metadata(path)
        .expect("fake shell metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).expect("chmod fake shell");
}

#[cfg(unix)]
#[test]
fn shell_discovery_lists_only_curated_ids_with_resolved_availability() {
    let dir = TempDir::new().expect("temp shell dir");
    let zsh = dir.path().join("zsh");
    let sh = dir.path().join("sh");
    write_executable(&zsh, "#!/bin/sh\nexit 0\n");
    write_executable(&sh, "#!/bin/sh\nexit 0\n");
    // A non-executable `bash` and an unrelated executable `evil` must never be
    // reported as selectable shells.
    std::fs::write(dir.path().join("bash"), "#!/bin/sh\n").expect("write non-executable bash");
    write_executable(&dir.path().join("evil"), "#!/bin/sh\n");

    let path_env = dir.path().to_string_lossy().into_owned();
    let env = ShellEnvironment::new(Some(&zsh.to_string_lossy()), Some(&path_env));
    let shells = discover_terminal_shells(&env);

    let ids: Vec<&str> = shells.iter().map(|shell| shell.id.as_str()).collect();
    assert_eq!(ids.as_slice(), allowed_shell_ids());
    assert_eq!(ids, ["default", "zsh", "bash", "sh"]);
    assert!(shells.iter().all(|shell| shell.id != "evil"));

    let default = &shells[0];
    assert_eq!(default.id, "default");
    assert!(default.available, "an executable $SHELL is available");
    assert_eq!(
        default.label,
        format!("Default ($SHELL: {})", zsh.display())
    );
    assert_eq!(
        default.path.as_deref(),
        Some(zsh.to_string_lossy().as_ref())
    );

    let by_id = |id: &str| {
        shells
            .iter()
            .find(|shell| shell.id == id)
            .expect("shell row")
    };
    let zsh_row = by_id("zsh");
    assert!(zsh_row.available);
    assert_eq!(zsh_row.label, "zsh");
    assert_eq!(
        zsh_row.path.as_deref(),
        Some(zsh.to_string_lossy().as_ref())
    );
    let bash_row = by_id("bash");
    assert!(!bash_row.available, "non-executable bash is not offered");
    assert_eq!(bash_row.path, None);
    let sh_row = by_id("sh");
    assert!(sh_row.available);
    assert_eq!(sh_row.path.as_deref(), Some(sh.to_string_lossy().as_ref()));
}

#[cfg(unix)]
#[test]
fn shell_discovery_falls_back_to_system_shell_and_sanitizes_labels() {
    let dir = TempDir::new().expect("temp shell dir");
    let not_executable = dir.path().join("not-a-shell");
    std::fs::write(&not_executable, "text").expect("write non-executable file");
    let fake_sh = dir.path().join("sh");
    write_executable(&fake_sh, "#!/bin/sh\nexit 0\n");
    let env = ShellEnvironment::new(
        Some(&not_executable.to_string_lossy()),
        Some(&dir.path().to_string_lossy()),
    );
    let shells = discover_terminal_shells(&env);
    let default = &shells[0];
    assert!(
        default.available,
        "system fallback shell should be available"
    );
    assert!(!default.label.contains("$SHELL"), "{}", default.label);
    assert!(default.label.starts_with("Default ("), "{}", default.label);
    assert!(
        default
            .path
            .as_deref()
            .is_some_and(|path| std::path::Path::new(path).is_absolute()),
        "{:?}",
        default.path
    );
    // Only the fake `sh` is on PATH: zsh/bash are unavailable and expose no path.
    assert!(!shells[1].available);
    assert!(!shells[2].available);
    assert!(shells[3].available);
    assert_eq!(
        shells[3].path.as_deref(),
        Some(fake_sh.to_string_lossy().as_ref())
    );

    // Control characters in $SHELL-derived labels/paths are stripped and bounded.
    let weird = dir.path().join("weird\nname\u{1b}");
    write_executable(&weird, "#!/bin/sh\nexit 0\n");
    let weird_env = ShellEnvironment::new(
        Some(&weird.to_string_lossy()),
        Some(&dir.path().to_string_lossy()),
    );
    let weird_shells = discover_terminal_shells(&weird_env);
    let weird_default = &weird_shells[0];
    assert!(weird_default.available);
    assert!(
        weird_default.label.contains("Default ($SHELL:"),
        "{}",
        weird_default.label
    );
    assert!(
        !weird_default.label.chars().any(char::is_control),
        "{}",
        weird_default.label
    );
    assert!(
        weird_default.label.chars().count() <= 260,
        "{}",
        weird_default.label.chars().count()
    );
    let weird_path = weird_default.path.as_deref().unwrap_or_default();
    assert!(!weird_path.chars().any(char::is_control), "{weird_path}");
}

#[cfg(unix)]
#[test]
fn invalid_shell_ids_are_rejected_before_any_pty_is_created() {
    let sink = Arc::new(RecordingSink::default());
    let manager = test_manager(Arc::clone(&sink));
    let (_root, workspace) = temp_workspace();
    for bad in [
        "sh -c evil",
        "bash; rm -rf /",
        "/bin/bash",
        "../sh",
        "zsh -l",
        "ZSH",
        "",
        " zsh",
        "zsh ",
        "powershell",
        "pwsh",
        "cmd",
    ] {
        let error = manager
            .open_with_shell(&workspace, 80, 24, Some(bad))
            .expect_err("non-allowlisted shell must be rejected");
        assert!(error.starts_with("invalid shell:"), "{bad:?} → {error}");
        assert!(error.contains("default, zsh, bash, sh"), "{error}");
        assert!(
            !error.contains("rm -rf") && !error.contains("-c evil"),
            "untrusted input must not be echoed: {error}"
        );
        assert!(error.chars().count() < 120, "{error}");
    }
    assert!(manager.list().is_empty(), "no PTY/session was created");
    assert!(sink.output_events().is_empty());
    assert!(sink.exit_events().is_empty());
    assert!(manager.wait_until_idle(Duration::from_millis(100)));
}

#[cfg(unix)]
#[test]
fn unavailable_curated_shell_fails_cleanly_without_spawning() {
    let sink = Arc::new(RecordingSink::default());
    let manager = test_manager(Arc::clone(&sink));
    let (_root, workspace) = temp_workspace();
    let empty = TempDir::new().expect("empty path dir");
    let env = ShellEnvironment::new(Some("/bin/sh"), Some(&empty.path().to_string_lossy()));
    let error = manager
        .open_with_shell_in(&workspace, 80, 24, Some("bash"), &env)
        .expect_err("bash is not on the empty PATH");
    assert!(
        error.contains("terminal shell `bash` is not available"),
        "{error}"
    );
    assert!(manager.list().is_empty(), "no session or PTY was created");
    assert!(sink.output_events().is_empty());
    assert!(sink.exit_events().is_empty());
    assert!(manager.wait_until_idle(Duration::from_millis(100)));
}

#[cfg(unix)]
#[test]
fn chosen_shell_is_resolved_from_path_with_login_args() {
    let sink = Arc::new(RecordingSink::default());
    let manager = test_manager(Arc::clone(&sink));
    let (_root, workspace) = temp_workspace();
    let dir = TempDir::new().expect("fake shell dir");
    let fake_bash = dir.path().join("bash");
    write_executable(
        &fake_bash,
        "#!/bin/sh\nprintf 'T96_CHOSEN=%s|%s\\n' \"$(basename \"$0\")\" \"$1\"\n",
    );
    let env = ShellEnvironment::new(Some("/bin/sh"), Some(&dir.path().to_string_lossy()));
    let info = manager
        .open_with_shell_in(&workspace, 80, 24, Some("bash"), &env)
        .expect("spawn chosen shell");
    assert_eq!(info.shell, "bash");
    assert_eq!(info.cwd, workspace.to_string_lossy());
    let text = sink.wait_for_output("T96_CHOSEN=", WAIT);
    assert!(
        text.contains("T96_CHOSEN=bash|-l"),
        "chosen binary must be the PATH `bash` with the login arg: {text:?}"
    );
    assert!(wait_until(|| manager.list().is_empty(), WAIT));
    assert!(manager.wait_until_idle(Duration::from_secs(5)));
}

#[cfg(unix)]
#[test]
fn immediate_close_reaps_each_new_shell_even_before_the_first_prompt() {
    let sink = Arc::new(RecordingSink::default());
    let manager = test_manager(Arc::clone(&sink));
    let (_root, workspace) = temp_workspace();
    for _ in 0..6 {
        let info = manager.open(&workspace, 80, 24).expect("open");
        assert!(manager.close(&info.id));
        assert!(manager.wait_until_idle(Duration::from_secs(5)));
        let exit = sink.wait_for_exit(&info.id, Duration::ZERO);
        assert!(exit.code.is_some() || exit.signal.is_some());
        assert_eq!(
            sink.exit_events()
                .iter()
                .filter(|e| e.id == info.id)
                .count(),
            1
        );
    }
}

#[cfg(unix)]
#[test]
fn close_does_not_enter_an_unsubmitted_command_for_a_shell_ignoring_hangup() {
    let sink = Arc::new(RecordingSink::default());
    let manager = TerminalManager::new_with_options(
        sink.clone(),
        TerminalOptions {
            shell: Some(ShellLaunch::new(
                "/bin/sh",
                &[
                    "-c",
                    r#"trap '' HUP; printf 'INPUT_READY\n'; if IFS= read -r data; then printf '%s' "$data" > entered; fi"#,
                ],
                "sh",
            )),
            ..Default::default()
        },
    );
    let (_root, workspace) = temp_workspace();
    let info = manager.open(&workspace, 80, 24).expect("open");
    sink.wait_for_output("INPUT_READY", WAIT);
    manager
        .write(&info.id, "unsubmitted")
        .expect("type without Enter");
    assert!(wait_until(
        || sink.output_text().contains("unsubmitted"),
        WAIT
    ));
    assert!(manager.close(&info.id));
    assert!(manager.wait_until_idle(Duration::from_secs(5)));
    assert!(!workspace.join("entered").exists());
    let exit = sink.wait_for_exit(&info.id, Duration::ZERO);
    assert!(
        exit.signal.is_some(),
        "shell should be terminated rather than receiving Enter: {exit:?}"
    );
}

#[cfg(unix)]
#[test]
fn real_bash_and_sh_can_be_selected_and_run_interactive_commands() {
    let shells = discover_terminal_shells(&ShellEnvironment::from_process());
    let available = |id: &str| shells.iter().any(|shell| shell.id == id && shell.available);
    assert!(available("sh"), "a POSIX sh must be on PATH for T96 tests");

    let sink = Arc::new(RecordingSink::default());
    let manager = test_manager(Arc::clone(&sink));
    let (_root, workspace) = temp_workspace();

    // `sh`: the chosen shell is reported and `$0` is not bash.
    let sh_info = manager
        .open_with_shell(&workspace, 100, 34, Some("sh"))
        .expect("open sh");
    assert_eq!(sh_info.shell, "sh");
    manager
        .write(&sh_info.id, "printf 'T96_%s=%s\\n' REAL_SH \"$0\"\n")
        .expect("write sh marker");
    let sh_text = sink.wait_for_output("T96_REAL_SH=", WAIT);
    let sh_line = sh_text
        .lines()
        .find(|line| line.starts_with("T96_REAL_SH="))
        .unwrap_or_default()
        .to_owned();
    assert!(sh_line.to_ascii_lowercase().contains("sh"), "{sh_line:?}");
    assert!(
        !sh_line.to_ascii_lowercase().contains("bash"),
        "`sh` must not resolve to bash: {sh_line:?}"
    );
    manager.close(&sh_info.id);
    assert!(manager.wait_until_idle(Duration::from_secs(5)));

    if available("bash") {
        let bash_info = manager
            .open_with_shell(&workspace, 100, 34, Some("bash"))
            .expect("open bash");
        assert_eq!(bash_info.shell, "bash");
        manager
            .write(
                &bash_info.id,
                "printf 'T96_%s=%s|%s|%s\\n' REAL_BASH \"$0\" \"${BASH_VERSION:-none}\" \"$(shopt -q login_shell && echo login || echo nologin)\"\n",
            )
            .expect("write bash marker");
        let bash_text = sink.wait_for_output("T96_REAL_BASH=", WAIT);
        let bash_line = bash_text
            .lines()
            .find(|line| line.starts_with("T96_REAL_BASH="))
            .unwrap_or_default()
            .to_owned();
        assert!(bash_line.contains("bash"), "{bash_line:?}");
        assert!(!bash_line.contains("BASH=none"), "{bash_line:?}");
        assert!(
            bash_line.contains("|login"),
            "chosen bash keeps login semantics: {bash_line:?}"
        );
        manager.close(&bash_info.id);
        assert!(manager.wait_until_idle(Duration::from_secs(5)));
    }

    // The default (omitted shell) is still the pinned legacy test shell.
    let default_info = manager.open(&workspace, 80, 24).expect("open default");
    assert_eq!(default_info.shell, "sh");
    manager.close(&default_info.id);
    assert!(manager.wait_until_idle(Duration::from_secs(5)));
}

// ---------------------------------------------------------------------------
// Tauri IPC + real event channel (mock runtime, real PTY shell)
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_ipc_commands_and_events_work_end_to_end() {
    use serde_json::{json, Value};
    use tauri::test::{mock_builder, MockRuntime};
    use tauri::{Listener, Manager, WebviewWindowBuilder};

    use crate::app::AppRuntime;
    use crate::bridge::{EventSink, TauriEventSink};
    use crate::terminal::TauriTerminalSink;
    use crate::tests::{
        invoke_ipc, mock_context_with_updater_plugin, wait_for_captured_event, MockProvider,
        WorkspaceFixture,
    };

    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let expected_workspace = opencode_core::normalize_path(
        &std::fs::canonicalize(fixture.options().workspace_root.unwrap()).unwrap(),
    );

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");

    let captured_output: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_exit: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let captured = Arc::clone(&captured_output);
        app.listen(TERMINAL_OUTPUT_EVENT, move |event| {
            if let Ok(value) = serde_json::from_str::<Value>(event.payload()) {
                match captured.lock() {
                    Ok(mut guard) => guard.push(value),
                    Err(poisoned) => poisoned.into_inner().push(value),
                }
            }
        });
    }
    {
        let captured = Arc::clone(&captured_exit);
        app.listen(TERMINAL_EXIT_EVENT, move |event| {
            if let Ok(value) = serde_json::from_str::<Value>(event.payload()) {
                match captured.lock() {
                    Ok(mut guard) => guard.push(value),
                    Err(poisoned) => poisoned.into_inner().push(value),
                }
            }
        });
    }

    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    app.manage(Arc::clone(&runtime));

    let terminal_sink: Arc<dyn TerminalEventSink> =
        Arc::new(TauriTerminalSink::new(app.handle().clone()));
    let terminals = Arc::new(TerminalManager::new_with_options(
        terminal_sink,
        TerminalOptions {
            limits: TerminalLimits::default(),
            shell: Some(ShellLaunch::new("/bin/sh", &[], "sh")),
        },
    ));
    app.manage(Arc::clone(&terminals));

    let webview: tauri::WebviewWindow<MockRuntime> =
        WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("create mock webview");

    let stale = invoke_ipc(
        &webview,
        "terminal_open",
        json!({"expectedWorkspace": "stale-project","cwd": null,"cols":80,"rows":24}),
    )
    .expect_err("refuse a stale workspace before creating the first shell");
    assert!(stale.to_string().contains("active project changed"));
    assert!(terminals.list().is_empty());
    invoke_ipc(
        &webview,
        "terminal_open",
        json!({"cwd": null, "cols":80, "rows":24}),
    )
    .expect_err("workspace owner is required");
    assert!(terminals.list().is_empty());

    // `terminal_open` (with explicit null cwd → active workspace root).
    let opened = invoke_ipc(
        &webview,
        "terminal_open",
        json!({"expectedWorkspace":expected_workspace,"cwd": null, "cols": 80, "rows": 24}),
    )
    .expect("terminal_open IPC ok");
    let id = opened["id"].as_str().expect("terminal id").to_owned();
    assert_eq!(opened["title"], "Terminal 1");
    assert_eq!(opened["shell"], "sh");
    let expected_cwd = std::fs::canonicalize(fixture.options().workspace_root.expect("workspace"))
        .expect("canonical workspace");
    assert_eq!(opened["cwd"], expected_cwd.to_string_lossy().as_ref());

    // Opening with a cwd outside the workspace is rejected cleanly over IPC.
    let outside = invoke_ipc(
        &webview,
        "terminal_open",
        json!({"expectedWorkspace":expected_workspace,"cwd": "/", "cols": 80, "rows": 24}),
    )
    .expect_err("outside cwd must be rejected");
    let outside_message = outside.to_string();
    assert!(
        outside_message.contains("inside the active workspace"),
        "{outside_message}"
    );

    // `terminal_write` → real shell → `tc://terminal-output` event (base64).
    invoke_ipc(
        &webview,
        "terminal_write",
        json!({"id": id, "data": "printf 'TC_IPC_%s\\n' TERM_OK\n"}),
    )
    .expect("terminal_write IPC ok");
    let output_event = wait_for_captured_event(
        &captured_output,
        |event| {
            event["id"] == id.as_str()
                && event["data_base64"]
                    .as_str()
                    .map(|encoded| {
                        String::from_utf8_lossy(&decode_base64(encoded)).contains("TC_IPC_TERM_OK")
                    })
                    .unwrap_or(false)
        },
        WAIT,
    )
    .await;
    assert!(
        output_event["data_base64"]
            .as_str()
            .map(|encoded| !decode_base64(encoded).is_empty())
            .unwrap_or(false),
        "output payload carries raw base64 bytes"
    );

    // `terminal_resize` and `terminal_list` round-trip.
    invoke_ipc(
        &webview,
        "terminal_resize",
        json!({"id": id, "cols": 101, "rows": 33}),
    )
    .expect("terminal_resize IPC ok");
    let listed = invoke_ipc(&webview, "terminal_list", json!({})).expect("terminal_list IPC ok");
    let rows = listed.as_array().expect("terminal list array");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], id.as_str());
    assert_eq!(rows[0]["title"], "Terminal 1");

    // `terminal_close` → exit event → idempotent second close.
    let closed =
        invoke_ipc(&webview, "terminal_close", json!({"id": id})).expect("terminal_close IPC ok");
    assert_eq!(closed, json!(true));
    let exit_event =
        wait_for_captured_event(&captured_exit, |event| event["id"] == id.as_str(), WAIT).await;
    assert!(
        exit_event.get("code").is_some() && exit_event.get("signal").is_some(),
        "exit payload exposes `code` and `signal`: {exit_event}"
    );
    assert!(exit_event["signal"].is_string(), "{exit_event}");
    let closed_again = invoke_ipc(&webview, "terminal_close", json!({"id": id}))
        .expect("second terminal_close IPC ok");
    assert_eq!(closed_again, json!(false));

    // A deferred shell accepts neither input nor an attach from the wrong
    // workspace, and a correct attach consumes exactly one pending id.
    let deferred = invoke_ipc(
        &webview,
        "terminal_open",
        json!({"expectedWorkspace":expected_workspace,"deferOutput":true,"cols":80,"rows":24}),
    )
    .unwrap();
    let held = deferred["id"].as_str().unwrap();
    invoke_ipc(
        &webview,
        "terminal_attach",
        json!({"expectedWorkspace":"stale","id":held}),
    )
    .expect_err("wrong project cannot attach");
    invoke_ipc(
        &webview,
        "terminal_write",
        json!({"id":held,"data":"exit 4"}),
    )
    .expect_err("input cannot race attach");
    let request = json!({"expectedWorkspace":expected_workspace,"id":held});
    invoke_ipc(&webview, "terminal_attach", request.clone()).unwrap();
    invoke_ipc(&webview, "terminal_attach", request).expect_err("single use");
    assert!(terminals.close(held));

    // `terminal_close_all` clears everything that is left.
    invoke_ipc(
        &webview,
        "terminal_open",
        json!({"expectedWorkspace":expected_workspace,"cwd": null, "cols": 80, "rows": 24}),
    )
    .expect("second terminal_open IPC ok");
    let closed_all =
        invoke_ipc(&webview, "terminal_close_all", json!({})).expect("terminal_close_all IPC ok");
    assert_eq!(closed_all, json!(1));
    assert!(terminals.wait_until_idle(Duration::from_secs(5)));
    let listed = invoke_ipc(&webview, "terminal_list", json!({})).expect("final list");
    assert_eq!(listed, json!([]));

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_shell_ipc_lists_selects_and_validates_curated_shells() {
    use serde_json::{json, Value};
    use tauri::test::{mock_builder, MockRuntime};
    use tauri::{Listener, Manager, WebviewWindowBuilder};

    use crate::app::AppRuntime;
    use crate::bridge::{EventSink, TauriEventSink};
    use crate::terminal::TauriTerminalSink;
    use crate::tests::{
        invoke_ipc, mock_context_with_updater_plugin, wait_for_captured_event, MockProvider,
        WorkspaceFixture,
    };

    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let expected_workspace = opencode_core::normalize_path(
        &std::fs::canonicalize(fixture.options().workspace_root.unwrap()).unwrap(),
    );

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");

    let captured_output: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let captured = Arc::clone(&captured_output);
        app.listen(TERMINAL_OUTPUT_EVENT, move |event| {
            if let Ok(value) = serde_json::from_str::<Value>(event.payload()) {
                match captured.lock() {
                    Ok(mut guard) => guard.push(value),
                    Err(poisoned) => poisoned.into_inner().push(value),
                }
            }
        });
    }

    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    app.manage(Arc::clone(&runtime));

    let terminal_sink: Arc<dyn TerminalEventSink> =
        Arc::new(TauriTerminalSink::new(app.handle().clone()));
    let terminals = Arc::new(TerminalManager::new_with_options(
        terminal_sink,
        TerminalOptions {
            limits: TerminalLimits::default(),
            shell: Some(ShellLaunch::new("/bin/sh", &[], "sh")),
        },
    ));
    app.manage(Arc::clone(&terminals));

    let webview: tauri::WebviewWindow<MockRuntime> =
        WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("create mock webview");

    // `list_terminal_shells` returns only the curated allowlist with labels and
    // availability resolved from the real process environment.
    let listed = invoke_ipc(&webview, "list_terminal_shells", json!({}))
        .expect("list_terminal_shells IPC ok");
    let shells = listed.as_array().expect("shell list array");
    let ids: Vec<&str> = shells
        .iter()
        .map(|shell| shell["id"].as_str().expect("shell id"))
        .collect();
    assert_eq!(ids.as_slice(), allowed_shell_ids());
    let default = &shells[0];
    assert_eq!(default["id"], "default");
    assert_eq!(default["available"], true);
    let default_label = default["label"].as_str().expect("default label");
    assert!(default_label.starts_with("Default ("), "{default_label}");
    assert!(
        default["path"].is_string(),
        "resolved default path: {default}"
    );
    for shell in shells {
        assert!(shell["label"].is_string(), "{shell}");
        assert!(shell["available"].is_boolean(), "{shell}");
        assert!(
            shell.get("path").is_some(),
            "path field is always present: {shell}"
        );
    }
    let bash_available = shells
        .iter()
        .any(|shell| shell["id"] == "bash" && shell["available"] == true);
    let sh_available = shells
        .iter()
        .any(|shell| shell["id"] == "sh" && shell["available"] == true);
    assert!(sh_available, "`sh` must be on PATH for the IPC shell test");

    // An arbitrary command string is rejected with a clean `invalid shell`
    // error before any PTY or session exists.
    let invalid = invoke_ipc(
        &webview,
        "terminal_open",
        json!({"expectedWorkspace":expected_workspace,"cwd": null, "cols": 80, "rows": 24, "shell": "sh -c evil"}),
    )
    .expect_err("shell command strings must be rejected");
    let invalid_message = invalid.to_string();
    assert!(
        invalid_message.contains("invalid shell"),
        "{invalid_message}"
    );
    assert!(!invalid_message.contains("-c evil"), "{invalid_message}");
    let empty = invoke_ipc(&webview, "terminal_list", json!({})).expect("empty list");
    assert_eq!(empty, json!([]));

    // Omitting `shell` keeps the legacy default (the pinned `/bin/sh` here).
    let legacy = invoke_ipc(
        &webview,
        "terminal_open",
        json!({"expectedWorkspace":expected_workspace,"cwd": null, "cols": 80, "rows": 24}),
    )
    .expect("legacy terminal_open without shell");
    assert_eq!(legacy["shell"], "sh");
    let legacy_id = legacy["id"].as_str().expect("legacy id").to_owned();
    invoke_ipc(&webview, "terminal_close", json!({"id": legacy_id}))
        .expect("close legacy terminal");
    assert!(terminals.wait_until_idle(Duration::from_secs(5)));

    // Explicit `shell: "sh"` spawns a real sh PTY and reports the chosen name.
    let chosen = invoke_ipc(
        &webview,
        "terminal_open",
        json!({"expectedWorkspace":expected_workspace,"cwd": null, "cols": 100, "rows": 34, "shell": "sh"}),
    )
    .expect("terminal_open with sh");
    assert_eq!(chosen["shell"], "sh");
    let chosen_id = chosen["id"].as_str().expect("chosen id").to_owned();
    invoke_ipc(
        &webview,
        "terminal_write",
        json!({"id": chosen_id, "data": "printf 'T96_%s=%s\\n' IPC_SHELL \"$0\"\n"}),
    )
    .expect("write sh marker");
    wait_for_captured_event(
        &captured_output,
        |event| {
            event["id"] == chosen_id.as_str()
                && event["data_base64"]
                    .as_str()
                    .map(|encoded| {
                        String::from_utf8_lossy(&decode_base64(encoded)).contains("T96_IPC_SHELL=")
                    })
                    .unwrap_or(false)
        },
        WAIT,
    )
    .await;
    let sh_output: String = {
        let guard = match captured_output.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard
            .iter()
            .filter(|event| event["id"] == chosen_id.as_str())
            .filter_map(|event| event["data_base64"].as_str())
            .flat_map(decode_base64)
            .map(|byte| byte as char)
            .collect()
    };
    let sh_line = sh_output
        .lines()
        .find(|line| line.starts_with("T96_IPC_SHELL="))
        .unwrap_or_default()
        .to_owned();
    assert!(sh_line.contains("sh"), "{sh_line:?}");
    assert!(!sh_line.contains("bash"), "{sh_line:?}");
    invoke_ipc(&webview, "terminal_close", json!({"id": chosen_id}))
        .expect("close chosen sh terminal");
    assert!(terminals.wait_until_idle(Duration::from_secs(5)));

    // Explicit `shell: "bash"` when installed spawns bash from PATH.
    if bash_available {
        let bash = invoke_ipc(
            &webview,
            "terminal_open",
            json!({"expectedWorkspace":expected_workspace,"cwd": null, "cols": 100, "rows": 34, "shell": "bash"}),
        )
        .expect("terminal_open with bash");
        assert_eq!(bash["shell"], "bash");
        let bash_id = bash["id"].as_str().expect("bash id").to_owned();
        invoke_ipc(
            &webview,
            "terminal_write",
            json!({"id": bash_id, "data": "printf 'T96_%s=%s|%s\\n' IPC_BASH \"$0\" \"${BASH_VERSION:-none}\"\n"}),
        )
        .expect("write bash marker");
        wait_for_captured_event(
            &captured_output,
            |event| {
                event["id"] == bash_id.as_str()
                    && event["data_base64"]
                        .as_str()
                        .map(|encoded| {
                            String::from_utf8_lossy(&decode_base64(encoded))
                                .contains("T96_IPC_BASH=")
                        })
                        .unwrap_or(false)
            },
            WAIT,
        )
        .await;
        let bash_output: String = {
            let guard = match captured_output.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard
                .iter()
                .filter(|event| event["id"] == bash_id.as_str())
                .filter_map(|event| event["data_base64"].as_str())
                .flat_map(decode_base64)
                .map(|byte| byte as char)
                .collect()
        };
        let bash_line = bash_output
            .lines()
            .find(|line| line.starts_with("T96_IPC_BASH="))
            .unwrap_or_default()
            .to_owned();
        assert!(bash_line.contains("bash"), "{bash_line:?}");
        assert!(!bash_line.contains("BASH=none"), "{bash_line:?}");
        invoke_ipc(&webview, "terminal_close", json!({"id": bash_id}))
            .expect("close chosen bash terminal");
        assert!(terminals.wait_until_idle(Duration::from_secs(5)));
    }

    let listed = invoke_ipc(&webview, "terminal_list", json!({})).expect("final list");
    assert_eq!(listed, json!([]));

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[test]
fn terminal_requires_the_exact_active_workspace_even_for_a_nested_checkout() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let child = root.join("child");
    std::fs::create_dir(&child).unwrap();
    let key = opencode_core::normalize_path(&root);
    let child_key = opencode_core::normalize_path(&child);
    assert!(crate::terminal::checked_terminal_cwd(&root, &child_key, Some("child")).is_err());
    assert!(crate::terminal::checked_terminal_cwd(&root, "", None).is_err());
    assert_eq!(
        crate::terminal::checked_terminal_cwd(&root, &key, Some("child")).unwrap(),
        child.canonicalize().unwrap()
    );
}

#[cfg(unix)]
#[test]
fn delayed_attach_preserves_first_bytes_and_fast_exit_under_one_identity() {
    let sink = Arc::new(RecordingSink::default());
    let manager = TerminalManager::new_with_options(
        sink.clone(),
        TerminalOptions {
            limits: TerminalLimits::default(),
            shell: Some(ShellLaunch::new(
                "/bin/sh",
                &["-c", "printf 'TC_FIRST_🌊'; echo ready > marker; exit 7"],
                "sh",
            )),
        },
    );
    let (_dir, workspace) = temp_workspace();
    let info = manager
        .open_deferred(&workspace, 90, 24, None, "owner", WAIT)
        .unwrap();
    assert!(wait_until(|| workspace.join("marker").is_file(), WAIT));
    assert!(sink.output_events().is_empty());
    assert!(sink.exit_events().is_empty());
    assert!(manager.attach("wrong", "owner").is_err());
    assert!(manager.attach(&info.id, "foreign").is_err());
    assert!(manager.resize(&info.id, 85, 23).is_err());
    assert!(manager.write(&info.id, "unexpected").is_err());
    manager.attach(&info.id, "owner").unwrap();
    assert!(manager.attach(&info.id, "owner").is_err());
    assert_eq!(sink.wait_for_exit(&info.id, WAIT).code, Some(7));
    assert_eq!(sink.output_text(), "TC_FIRST_🌊");
    assert!(sink.output_events().iter().all(|event| event.id == info.id));
    assert!(manager.wait_until_idle(WAIT));
    assert_eq!(sink.exit_events().len(), 1);
}

#[cfg(windows)]
#[test]
fn delayed_attach_preserves_conpty_output_and_exit() {
    let sink = Arc::new(RecordingSink::default());
    let manager = TerminalManager::new(sink.clone());
    let (_dir, workspace) = temp_workspace();
    let info = manager
        .open_deferred(&workspace, 90, 24, Some("cmd"), "owner", WAIT)
        .unwrap();
    assert!(manager.attach(&info.id, "foreign").is_err());
    assert!(manager.write(&info.id, "exit\r").is_err());
    assert!(sink.output_events().is_empty());
    manager.attach(&info.id, "owner").unwrap();
    assert!(manager.attach(&info.id, "owner").is_err());
    manager.write(&info.id, "set /a 44109+17\r").unwrap();
    sink.wait_for_output("44126", WAIT);
    manager.write(&info.id, "exit 7\r").unwrap();
    assert_eq!(sink.wait_for_exit(&info.id, WAIT).code, Some(7));
    assert!(manager.wait_until_idle(WAIT));
    assert_eq!(sink.exit_events().len(), 1);
}

#[test]
fn terminal_scope_requires_the_original_live_project_and_an_attached_session() {
    let sink = Arc::new(RecordingSink::default());
    #[cfg(unix)]
    let manager = test_manager(sink);
    #[cfg(windows)]
    let manager = TerminalManager::new(sink);
    let (_dir, workspace) = temp_workspace();
    #[cfg(unix)]
    let shell = None;
    #[cfg(windows)]
    let shell = Some("cmd");
    let owner = Arc::new(workspace.clone());
    let replacement = Arc::new(workspace.clone());
    let info = manager
        .open_deferred(&workspace, 90, 24, shell, "session", WAIT)
        .unwrap();
    manager.bind_scope(&info.id, &owner, &workspace);
    assert_eq!(manager.scope_directory(&info.id, &owner), None);
    assert!(manager.attach(&info.id, "other").is_err());
    assert_eq!(manager.scope_directory(&info.id, &owner), None);
    manager.attach(&info.id, "session").unwrap();
    assert_eq!(
        manager.scope_directory(&info.id, &owner.clone()),
        Some(workspace.clone())
    );
    assert_eq!(manager.scope_directory(&info.id, &replacement), None);
    manager.bind_scope(&info.id, &replacement, &workspace);
    assert_eq!(manager.scope_directory(&info.id, &replacement), None);
    assert_eq!(
        manager.scope_directory(&info.id, &owner),
        Some(workspace.clone())
    );
    let weak = Arc::downgrade(&owner);
    drop(owner);
    assert!(weak.upgrade().is_none());
    manager.bind_scope(&info.id, &replacement, &workspace);
    assert_eq!(manager.scope_directory(&info.id, &replacement), None);
    assert!(manager.close(&info.id));
    assert!(manager.wait_until_idle(WAIT));
    manager.bind_scope(&info.id, &replacement, &workspace);
    assert_eq!(manager.scope_directory(&info.id, &replacement), None);
}

#[test]
fn deferred_reader_does_not_block_close_or_leave_an_unclaimed_shell() {
    #[cfg(unix)]
    let shell = "sh";
    #[cfg(windows)]
    let shell = "cmd";
    let sink = Arc::new(RecordingSink::default());
    let manager = TerminalManager::new(sink.clone());
    let (_dir, workspace) = temp_workspace();
    let info = manager
        .open_deferred(
            &workspace,
            80,
            24,
            Some(shell),
            "owner",
            Duration::from_secs(60),
        )
        .unwrap();
    assert!(manager.close(&info.id));
    assert!(manager.wait_until_idle(WAIT));
    assert!(manager.attach(&info.id, "owner").is_err());
    let abandoned = manager
        .open_deferred(
            &workspace,
            80,
            24,
            Some(shell),
            "owner",
            Duration::from_millis(20),
        )
        .unwrap();
    assert!(manager.wait_until_idle(WAIT));
    assert!(manager.list().is_empty());
    assert!(manager.attach(&abandoned.id, "owner").is_err());
    assert!(sink.output_events().is_empty());
    assert_eq!(sink.exit_events().len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_launch_and_attach_require_the_displayed_chat_and_its_exact_saved_directory() {
    use crate::app::AppRuntime;
    use crate::bridge::TauriEventSink;
    use crate::tests::{
        invoke_ipc, mock_context_with_updater_plugin, MockProvider, WorkspaceFixture,
    };
    use serde_json::{json, Value};
    use tauri::{test::mock_builder, Manager, WebviewWindowBuilder};

    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    // cmd.exe and the runtime both use a local drive path without the
    // Windows verbatim prefix. The IPC workspace key also normalizes slashes.
    let root =
        opencode_tui::runtime::canonicalize_workspace(&fixture.options().workspace_root.unwrap())
            .unwrap();
    let workspace = opencode_core::normalize_path(&root);
    for name in ["one", "two"] {
        std::fs::create_dir(root.join(name)).unwrap();
    }
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let runtime = AppRuntime::start(
        fixture.options(),
        Arc::new(TauriEventSink::new(app.handle().clone())),
    )
    .await;
    let terminals = Arc::new(TerminalManager::new(Arc::new(RecordingSink::default())));
    app.manage(runtime.clone());
    app.manage(terminals.clone());
    let browser = Arc::new(crate::browser::BrowserManager::detached());
    app.manage(browser.clone());
    let db = runtime.window_repository().unwrap();
    let chat = runtime.new_session().await.unwrap().session;
    let owner = json!({"sessionId": chat.id,"createdAt":chat.created_at,"parentId":null});
    let open = |target: Value| {
        invoke_ipc(
            &webview,
            "terminal_open",
            json!({"cwd":target,"expectedWorkspace":workspace,"cols":80,"rows":24,
            "deferOutput":true,"shell":if cfg!(windows) {"cmd"} else {"sh"}}),
        )
    };
    let attach = |id: &str, target: Value| {
        invoke_ipc(
            &webview,
            "terminal_attach",
            json!({"id":id, "expectedWorkspace":workspace,"cwd":target}),
        )
    };
    assert!(db.set_manual_directory(chat.id, &workspace, "one").unwrap());
    for invalid in [
        Value::Null,
        json!(root.join("one")),
        json!("one"),
        json!({"sessionId":chat.id}),
        json!({"sessionId":chat.id,"createdAt":chat.created_at+1}),
        json!({"sessionId":chat.id,"createdAt":chat.created_at,"parentId":chat.id}),
        json!({"sessionId":chat.id,"createdAt":chat.created_at,"path":"two"}),
    ] {
        assert!(open(invalid).is_err());
        assert!(terminals.list().is_empty());
    }
    let started = open(owner.clone()).unwrap();
    let id = started["id"].as_str().unwrap();
    assert_eq!(started["cwd"], root.join("one").to_string_lossy().as_ref());
    assert!(attach(id, Value::Null).is_err());
    assert!(db.set_manual_directory(chat.id, &workspace, "two").unwrap());
    assert!(attach(id, owner.clone()).is_err());
    assert!(terminals.write(id, "stale").is_err());
    assert!(terminals.close(id));

    let running = open(owner.clone()).unwrap();
    let current = running["id"].as_str().unwrap();
    assert_eq!(running["cwd"], root.join("two").to_string_lossy().as_ref());
    let origin = json!({"id": current, "workspace": workspace});
    let open_link = |id: &str, workspace: &str, chat: &Value, url: &str| {
        invoke_ipc(
            &webview,
            "browser_open_terminal_link",
            json!({"id":id,"workspace":workspace,"chat":chat,"url":url}),
        )
        .expect_err("a detached manager cannot create a webview")
    };
    let docs = "https://docs.example.com/guide";
    let detached = json!(crate::browser::NO_WINDOW_ERROR);
    assert_ne!(open_link(current, &workspace, &owner, docs), detached);
    let preview = |path: &str, terminal: &Value| {
        invoke_ipc(
            &webview,
            "read_workspace_file",
            json!({"terminal":terminal, "path":path}),
        )
    };
    std::fs::write(root.join("example.rs"), "root").unwrap();
    std::fs::write(root.join("two/example.rs"), "shell").unwrap();
    std::fs::write(root.join("one/example.rs"), "other").unwrap();
    // A pending reader has no authority to navigate. Ordinary previews
    // still use the workspace and reject absolute paths.
    assert!(preview("example.rs", &origin).is_err());
    let absolute = root.join("one/example.rs").to_str().unwrap().to_owned();
    assert_eq!(
        preview("example.rs", &Value::Null).unwrap()["content"],
        "root"
    );
    assert!(preview(&absolute, &Value::Null).is_err());
    attach(current, owner.clone()).unwrap();
    assert_ne!(open_link(id, &workspace, &owner, docs), detached);
    assert_ne!(open_link(current, "stale", &owner, docs), detached);
    assert_ne!(open_link(current, &workspace, &Value::Null, docs), detached);
    let replaced = json!({"sessionId":chat.id,"createdAt":chat.created_at+1});
    assert_ne!(open_link(current, &workspace, &replaced, docs), detached);
    assert_ne!(
        open_link(current, &workspace, &owner, "https://localhost/"),
        detached
    );
    assert_eq!(open_link(current, &workspace, &owner, docs), detached);
    assert!(browser.state().tabs.is_empty());
    let linked = preview("example.rs", &origin).unwrap();
    assert_eq!(linked["path"], "two/example.rs");
    assert_eq!(linked["content"], "shell");
    assert_eq!(preview(&absolute, &origin).unwrap()["content"], "other");
    let report = |folder: &str| {
        let slash = if cfg!(windows) { "/" } else { "" };
        json!({"workspace":workspace, "id":current,
            "directoryHint":format!("file://localhost{slash}{workspace}/{folder}")})
    };
    let one = report("one");
    let from_report = preview("example.rs", &one).unwrap();
    assert_eq!(from_report["path"], "one/example.rs");
    assert_eq!(from_report["content"], "other");
    assert_eq!(preview("example.rs", &origin).unwrap()["content"], "shell");
    assert!(preview(&absolute, &one).is_err());
    for bad in [
        "..",
        "%2e%2e",
        "one/../two",
        "one%2ftwo",
        "missing",
        "one/example.rs",
    ] {
        assert!(preview("example.rs", &report(bad)).is_err(), "{bad}");
    }
    let stale = json!({"workspace":workspace, "id": id, "directoryHint": one["directoryHint"]});
    assert!(preview("example.rs", &stale).is_err());
    let remote = one["directoryHint"]
        .as_str()
        .unwrap()
        .replacen("localhost", "foreign.invalid", 1);
    assert!(preview(
        "example.rs",
        &json!({"workspace":workspace, "id":current, "directoryHint":remote})
    )
    .is_err());
    for stale in [
        json!({"workspace":workspace, "id": id}),
        json!({"workspace":absolute, "id": current}),
        json!({"workspace":workspace, "id": current, "cwd":absolute}),
        json!({"workspace":workspace, "id": current, "directoryHint":null}),
        json!({"workspace":workspace, "id": current, "directoryHint":""}),
        json!({}),
    ] {
        assert!(preview("example.rs", &stale).is_err());
    }
    let outside = tempfile::tempdir().unwrap();
    let foreign = outside.path().join("example.rs");
    std::fs::write(&foreign, "outside").unwrap();
    assert!(preview(foreign.to_str().unwrap(), &origin).is_err());
    let outside_root = opencode_tui::runtime::canonicalize_workspace(outside.path()).unwrap();
    let slash = if cfg!(windows) { "/" } else { "" };
    let out = format!(
        "file://{slash}{}",
        opencode_core::normalize_path(&outside_root)
    );
    assert!(preview(
        "example.rs",
        &json!({"workspace":workspace, "id":current, "directoryHint":out})
    )
    .is_err());
    assert!(preview("../example.rs", &origin).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path(), root.join("foreign")).unwrap();
        assert!(preview("example.rs", &report("foreign")).is_err());
        std::os::unix::fs::symlink(root.join("two"), root.join("inside")).unwrap();
        assert!(preview("example.rs", &report("inside")).is_err());
        std::os::unix::fs::symlink(&foreign, root.join("one/escape.rs")).unwrap();
        assert!(preview("escape.rs", &one).is_err());
        std::os::unix::fs::symlink(foreign, root.join("two/escape.rs")).unwrap();
        assert!(preview("escape.rs", &origin).is_err());
    }
    for bad in ["../one", "missing", ""] {
        assert!(db.set_manual_directory(chat.id, &workspace, bad).unwrap());
        assert!(open(owner.clone()).is_err());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("one"), root.join("alias")).unwrap();
        assert!(db
            .set_manual_directory(chat.id, &workspace, "alias")
            .unwrap());
        assert!(open(owner.clone()).is_err());
    }
    assert!(db.set_manual_directory(chat.id, &workspace, ".").unwrap());
    let root_shell = open(owner.clone()).unwrap();
    assert_eq!(root_shell["cwd"], root.to_string_lossy().as_ref());
    let waiting = root_shell["id"].as_str().unwrap();
    let second = runtime.new_session().await.unwrap().session;
    assert!(open(owner.clone()).is_err());
    assert_ne!(open_link(current, &workspace, &owner, docs), detached);
    assert!(attach(waiting, owner).is_err());
    let replacement = json!({"sessionId": second.id,"createdAt":second.created_at});
    assert!(attach(waiting, replacement.clone()).is_err());
    assert!(terminals.close(waiting));
    assert!(db.delete_session(second.id).unwrap());
    assert!(open(replacement).is_err());
    let live = terminals.list();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].id, current);
    assert_eq!(live[0].cwd, running["cwd"]);
    // Changing chats and the old chat's /cd cannot retarget a live shell.
    assert_eq!(
        preview("./example.rs", &origin).unwrap()["content"],
        "shell"
    );
    assert_eq!(preview("example.rs", &one).unwrap()["content"], "other");
    assert!(terminals.close(current));
    assert!(preview("example.rs", &origin).is_err());
    assert!(preview("example.rs", &one).is_err());
    assert!(terminals.wait_until_idle(WAIT));
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn terminal_shutdown_reaps_pending_reader_and_refuses_reopening() {
    let sink = Arc::new(RecordingSink::default());
    let manager = Arc::new(TerminalManager::new(sink.clone()));
    let shell = if cfg!(windows) { "cmd" } else { "sh" };
    let (_root, workspace) = temp_workspace();
    let id = manager
        .open_deferred(
            &workspace,
            80,
            24,
            Some(shell),
            "current",
            Duration::from_secs(15),
        )
        .unwrap()
        .id;
    let drained = manager.begin_shutdown(WAIT);
    assert_eq!(
        manager.open(&workspace, 80, 24).unwrap_err(),
        "The terminal manager is shutting down."
    );
    assert!(drained.await.unwrap());
    assert!(manager.list().is_empty());
    assert!(manager.attach(&id, "current").is_err());
    sink.wait_for_exit(&id, WAIT);
    assert!(manager.begin_shutdown(WAIT).await.unwrap());
    assert!(manager
        .open_deferred(&workspace, 80, 24, Some(shell), "current", WAIT)
        .is_err());
}

mod resume;
