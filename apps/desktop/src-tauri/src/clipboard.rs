//! T27: read the system clipboard as text for the right-click **Paste** action.
//!
//! WKWebView rejects `navigator.clipboard.readText()` for frontend JS and
//! `document.execCommand('paste')` is a no-op, so the Tauri host reads the
//! clipboard through the operating system's own helper instead:
//!
//! * macOS — `/usr/bin/pbpaste`
//! * Windows — native `CF_UNICODETEXT`, without a child process or added newline
//! * Linux — `wl-paste --no-newline` (when a Wayland session is detected) or
//!   `xclip -selection clipboard -o`, trying both when one is unavailable
//! * anything else — a clean error string.
//!
//! No shell is involved (`std::process::Command` with argv only); stdout is
//! read incrementally and capped at [`MAX_CLIPBOARD_BYTES`] (1 MiB) so a huge
//! clipboard can never exhaust memory, the bytes are decoded lossily as UTF-8,
//! and the text is returned to the caller only — it is never logged. The
//! blocking work runs on `tauri::async_runtime::spawn_blocking` in the command
//! wrapper (`commands::read_clipboard_text`).

#[cfg(any(not(windows), test))]
use std::io::Read;
#[cfg(not(windows))]
use std::process::{Command, Stdio};

/// Maximum raw clipboard payload accepted (1 MiB).
pub const MAX_CLIPBOARD_BYTES: usize = 1024 * 1024;

/// One OS clipboard helper invocation (program + argv, never a shell string).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardCommand {
    pub program: &'static str,
    pub args: &'static [&'static str],
}

/// The platform family whose clipboard helper should be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardPlatform {
    MacOs,
    Windows,
    Linux,
    Unsupported,
}

/// Clipboard helper commands for a platform, in try order.
///
/// macOS has one helper. Windows reads Unicode text directly without a helper.
/// Linux prefers `wl-paste` in a Wayland session
/// and `xclip` otherwise, falling back to the other helper when the first one
/// is missing or fails (for example an XWayland-only display). Unsupported
/// platforms get no commands so the caller returns a clean error.
pub fn platform_commands(platform: ClipboardPlatform, wayland: bool) -> Vec<ClipboardCommand> {
    match platform {
        ClipboardPlatform::MacOs => vec![ClipboardCommand {
            program: "/usr/bin/pbpaste",
            args: &[],
        }],
        ClipboardPlatform::Windows => Vec::new(),
        ClipboardPlatform::Linux => {
            let wl = ClipboardCommand {
                program: "wl-paste",
                args: &["--no-newline"],
            };
            let xclip = ClipboardCommand {
                program: "xclip",
                args: &["-selection", "clipboard", "-o"],
            };
            if wayland {
                vec![wl, xclip]
            } else {
                vec![xclip, wl]
            }
        }
        ClipboardPlatform::Unsupported => Vec::new(),
    }
}

fn current_platform() -> ClipboardPlatform {
    if cfg!(target_os = "macos") {
        ClipboardPlatform::MacOs
    } else if cfg!(target_os = "windows") {
        ClipboardPlatform::Windows
    } else if cfg!(target_os = "linux") {
        ClipboardPlatform::Linux
    } else {
        ClipboardPlatform::Unsupported
    }
}

#[cfg(target_os = "linux")]
fn wayland_session() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty())
}

#[cfg(not(target_os = "linux"))]
fn wayland_session() -> bool {
    false
}

/// The clipboard helpers to try on this machine, in order.
pub fn clipboard_commands() -> Vec<ClipboardCommand> {
    platform_commands(current_platform(), wayland_session())
}

#[cfg(any(windows, test))]
fn decode_windows_clipboard(units: impl Iterator<Item = u16>) -> Result<String, String> {
    let mut text = Vec::new();
    for unit in units.take(MAX_CLIPBOARD_BYTES + 1) {
        if unit == 0 {
            let decoded = String::from_utf16(&text)
                .map_err(|_| "Clipboard text contains invalid Unicode.".to_owned())?;
            if decoded.len() > MAX_CLIPBOARD_BYTES {
                return Err(too_large());
            }
            return Ok(decoded);
        }
        if text.len() == MAX_CLIPBOARD_BYTES {
            return Err(too_large());
        }
        text.push(unit);
    }
    Err("Clipboard text is missing its terminator.".to_owned())
}

#[cfg(windows)]
fn read_windows_clipboard() -> Result<String, String> {
    use windows_sys::Win32::Foundation::HGLOBAL;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, OpenClipboard,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

    const CF_UNICODETEXT: u32 = 13;
    struct Clipboard;
    impl Drop for Clipboard {
        fn drop(&mut self) {
            // SAFETY: Constructed only after this thread opened the clipboard.
            unsafe { CloseClipboard() };
        }
    }
    struct LockedText(HGLOBAL);
    impl Drop for LockedText {
        fn drop(&mut self) {
            // SAFETY: This guard owns one successful lock and drops before Clipboard.
            unsafe { GlobalUnlock(self.0) };
        }
    }

    // Another process may briefly have exclusive access during a copy.
    let _clipboard = (0..6)
        .find_map(|attempt| {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            // SAFETY: A null owner is valid for read-only clipboard access.
            if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                Some(Clipboard)
            } else {
                None
            }
        })
        .ok_or_else(|| "Could not open the clipboard.".to_owned())?;

    // SAFETY: CF_UNICODETEXT returns a borrowed global memory handle while
    // the clipboard remains open. Never free it or keep it after closing.
    let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
    if handle.is_null() {
        return Err("The clipboard does not contain text.".to_owned());
    }
    // SAFETY: Non-null clipboard HGLOBAL, still held by the open clipboard.
    let units = unsafe { GlobalSize(handle) } / std::mem::size_of::<u16>();
    if units == 0 {
        return Err("The clipboard text is unavailable.".to_owned());
    }
    // SAFETY: Lock remains valid until the matching GlobalUnlock below.
    let data = unsafe { GlobalLock(handle) }.cast::<u16>();
    if data.is_null() {
        return Err("Could not read clipboard text.".to_owned());
    }
    let _lock = LockedText(handle);
    // SAFETY: Read only complete units inside the locked allocation. The
    // iterator stops at the first NUL, before any allocation padding.
    decode_windows_clipboard((0..units).map(|i| unsafe { data.add(i).read_unaligned() }))
}

fn too_large() -> String {
    format!(
        "The clipboard is larger than {} MiB and cannot be pasted; copy a smaller selection.",
        MAX_CLIPBOARD_BYTES / (1024 * 1024)
    )
}

/// Decode clipboard bytes (lossy UTF-8) while capping the raw payload.
#[cfg(any(not(windows), test))]
fn decode_capped(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > MAX_CLIPBOARD_BYTES {
        return Err(too_large());
    }
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

/// Read at most [`MAX_CLIPBOARD_BYTES`] from `reader` and decode it as text.
///
/// Reading stops (with a clean error) as soon as the payload exceeds the cap,
/// so oversized clipboards are never buffered in full.
#[cfg(any(not(windows), test))]
fn read_capped(mut reader: impl Read) -> Result<String, String> {
    let mut bytes: Vec<u8> = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| format!("Could not read the clipboard output: {error}"))?;
        if read == 0 {
            break;
        }
        if bytes.len().saturating_add(read) > MAX_CLIPBOARD_BYTES {
            return Err(too_large());
        }
        bytes.extend_from_slice(&buffer[..read]);
    }
    decode_capped(&bytes)
}

/// Run one clipboard helper (argv only, no shell) and capture its stdout.
#[cfg(not(windows))]
fn read_from_command(command: &ClipboardCommand) -> Result<String, String> {
    let mut launch = Command::new(command.program);
    opencode_integrations::config::scrub_history_env(&mut launch);
    let mut child = launch
        .args(command.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Could not start `{}`: {error}", command.program))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("Could not capture the output of `{}`.", command.program))?;
    let result = read_capped(stdout);
    if result.is_err() {
        // Oversized or unreadable output: stop the helper so it cannot linger.
        let _ = child.kill();
        let _ = child.wait();
        return result;
    }
    let status = child
        .wait()
        .map_err(|error| format!("Could not finish `{}`: {error}", command.program))?;
    if !status.success() {
        return Err(format!(
            "`{}` could not read the clipboard (exit code {}).",
            command.program,
            status.code().unwrap_or(-1)
        ));
    }
    result
}

/// Try each command in order, returning the first successful clipboard read.
#[cfg(any(not(windows), test))]
fn read_first_success<F>(commands: &[ClipboardCommand], mut run: F) -> Result<String, String>
where
    F: FnMut(&ClipboardCommand) -> Result<String, String>,
{
    let mut last_error: Option<String> = None;
    for command in commands {
        match run(command) {
            Ok(text) => return Ok(text),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error
        .unwrap_or_else(|| "Reading the clipboard is not supported on this platform.".to_owned()))
}

/// Read the system clipboard as text using the platform's own helper.
pub fn read_system_clipboard() -> Result<String, String> {
    #[cfg(test)]
    if let Some(result) = test_support::override_result() {
        return result;
    }
    #[cfg(windows)]
    {
        read_windows_clipboard()
    }
    #[cfg(not(windows))]
    {
        read_first_success(&clipboard_commands(), read_from_command)
    }
}

/// Test-only override so the IPC command can be exercised without touching the
/// machine's real clipboard. Never compiled into the shipped application.
#[cfg(test)]
mod test_support {
    use std::sync::Mutex;

    static OVERRIDE: Mutex<Option<Result<String, String>>> = Mutex::new(None);

    pub fn set(result: Option<Result<String, String>>) {
        match OVERRIDE.lock() {
            Ok(mut guard) => *guard = result,
            Err(poisoned) => *poisoned.into_inner() = result,
        }
    }

    pub fn override_result() -> Option<Result<String, String>> {
        match OVERRIDE.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

/// Install or clear the test-only clipboard override (used by the IPC test).
#[cfg(test)]
pub fn set_test_clipboard(result: Option<Result<String, String>>) {
    test_support::set(result);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn spec(commands: &[ClipboardCommand]) -> Vec<(&str, Vec<&str>)> {
        commands
            .iter()
            .map(|command| (command.program, command.args.to_vec()))
            .collect()
    }

    #[test]
    fn platform_commands_match_the_host_helpers() {
        assert_eq!(
            spec(&platform_commands(ClipboardPlatform::MacOs, false)),
            vec![("/usr/bin/pbpaste", vec![])]
        );
        assert!(platform_commands(ClipboardPlatform::Windows, false).is_empty());
        assert_eq!(
            spec(&platform_commands(ClipboardPlatform::Linux, false)),
            vec![
                ("xclip", vec!["-selection", "clipboard", "-o"]),
                ("wl-paste", vec!["--no-newline"]),
            ]
        );
        assert_eq!(
            spec(&platform_commands(ClipboardPlatform::Linux, true)),
            vec![
                ("wl-paste", vec!["--no-newline"]),
                ("xclip", vec!["-selection", "clipboard", "-o"]),
            ]
        );
        assert!(platform_commands(ClipboardPlatform::Unsupported, false).is_empty());
    }

    #[test]
    fn read_capped_decodes_text_and_lossy_utf8() {
        assert_eq!(
            read_capped(Cursor::new(b"hello world\n")).unwrap_or_default(),
            "hello world\n"
        );
        // Invalid UTF-8 is decoded lossily rather than failing the paste.
        let decoded = read_capped(Cursor::new([b'a', 0xff, b'b'])).unwrap_or_default();
        assert!(
            decoded.starts_with('a') && decoded.ends_with('b'),
            "{decoded:?}"
        );
        assert!(decoded.contains('\u{fffd}'));
        // An empty clipboard is valid text.
        assert_eq!(read_capped(Cursor::new(b"")).unwrap_or_default(), "");
    }

    #[test]
    fn read_capped_accepts_exactly_the_limit_and_rejects_oversize() {
        let at_limit = vec![b'x'; MAX_CLIPBOARD_BYTES];
        let ok = read_capped(Cursor::new(&at_limit)).expect("exactly 1 MiB is accepted");
        assert_eq!(ok.len(), MAX_CLIPBOARD_BYTES);

        let over = vec![b'x'; MAX_CLIPBOARD_BYTES + 1];
        let error = read_capped(Cursor::new(&over)).expect_err("over 1 MiB is rejected");
        assert!(error.contains("larger than 1 MiB"), "{error}");
    }

    #[test]
    fn decode_capped_reports_oversize_without_allocating_text() {
        let error = decode_capped(&vec![b'x'; MAX_CLIPBOARD_BYTES + 1]).expect_err("oversize");
        assert!(error.contains("cannot be pasted"), "{error}");
    }

    #[test]
    fn read_first_success_falls_back_to_the_next_helper() {
        let commands = platform_commands(ClipboardPlatform::Linux, false);
        let mut tried: Vec<&str> = Vec::new();
        let value = read_first_success(&commands, |command| {
            tried.push(command.program);
            if command.program == "xclip" {
                Err("xclip unavailable".to_owned())
            } else {
                Ok("pasted text".to_owned())
            }
        })
        .expect("second helper succeeds");
        assert_eq!(value, "pasted text");
        assert_eq!(tried, vec!["xclip", "wl-paste"]);
    }

    #[test]
    fn windows_paste_preserves_unicode_and_only_explicit_line_breaks() {
        for source in ["", "git status", "你好 🦀", "abc\r\n", "first\nsecond"] {
            let units = source.encode_utf16().chain([0, 0xd800]);
            assert_eq!(decode_windows_clipboard(units).expect("valid text"), source);
        }
        assert!(decode_windows_clipboard(std::iter::empty()).is_err());
        assert!(decode_windows_clipboard("missing terminator".encode_utf16()).is_err());
        assert!(decode_windows_clipboard([0xd800, 0].into_iter()).is_err());
        let full = "é".repeat(MAX_CLIPBOARD_BYTES / 2);
        assert_eq!(
            decode_windows_clipboard(full.encode_utf16().chain([0])).unwrap(),
            full
        );
        assert!(decode_windows_clipboard(full.encode_utf16().chain([65, 0])).is_err());
        assert!(decode_windows_clipboard(std::iter::repeat(65)).is_err());
    }

    #[test]
    fn read_first_success_reports_clean_errors() {
        let commands = platform_commands(ClipboardPlatform::MacOs, false);
        let error = read_first_success(&commands, |_| Err("helper failed".to_owned()))
            .expect_err("all helpers failed");
        assert_eq!(error, "helper failed");

        let unsupported = read_first_success(&[], |_| Ok("never".to_owned()))
            .expect_err("no helper on this platform");
        assert!(
            unsupported.contains("not supported on this platform"),
            "{unsupported}"
        );
    }
}
