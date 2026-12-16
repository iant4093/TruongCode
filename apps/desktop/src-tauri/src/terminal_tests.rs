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
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

use tempfile::TempDir;

use crate::terminal::{
    clamp_size, encode_base64, resolve_terminal_cwd, TerminalEventSink, TerminalExitEvent,
    TerminalLimits, TerminalManager, TerminalOutputEvent,
};
#[cfg(unix)]
use crate::terminal::{ShellLaunch, TerminalOptions, READ_CHUNK_BYTES};
#[cfg(unix)]
use crate::{TERMINAL_EXIT_EVENT, TERMINAL_OUTPUT_EVENT};

#[cfg(unix)]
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

#[cfg(unix)]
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

    /// Wait until the accumulated PTY output contains `needle`.
    fn wait_for_output(&self, needle: &str, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        loop {
            let text = self.output_text();
            if text.contains(needle) {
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
    let text = sink.wait_for_output("TC_TERM_ECHO_OK", WAIT);
    let deadline = Instant::now() + WAIT;
    let cwd_marker = format!("TC_CWD={}", workspace.to_string_lossy());
    while !text.contains(&cwd_marker) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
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
    let text = sink.wait_for_output("TC_TRUECOLOR", WAIT);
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
            "printf 'TC_ENV|TERM=%s|COLORTERM=%s|KEY=%s|NORMAL=%s\\n' \"$TERM\" \"$COLORTERM\" \"${TRUONGCODE_TERM_TEST_API_KEY:-absent}\" \"${TRUONGCODE_TERM_TEST_NORMAL:-absent}\"\n",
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
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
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

    // `terminal_open` (with explicit null cwd → active workspace root).
    let opened = invoke_ipc(
        &webview,
        "terminal_open",
        json!({"cwd": null, "cols": 80, "rows": 24}),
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
        json!({"cwd": "/", "cols": 80, "rows": 24}),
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

    // `terminal_close_all` clears everything that is left.
    invoke_ipc(
        &webview,
        "terminal_open",
        json!({"cwd": null, "cols": 80, "rows": 24}),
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
