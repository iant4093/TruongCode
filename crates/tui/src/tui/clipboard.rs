//! Explicit terminal copy commands. Only inspect the already displayed
//! transcript, never reload history omitted by Mini or copy tool payloads.
pub(super) mod image;
#[cfg(any(windows, test))]
mod windows;

use std::io::{self, Write};

use super::state::{AppState, CopyTarget, NoticeKind, TranscriptEntry};
use opencode_core::image::encode_base64;

// Leave room for base64 expansion and the control sequence inside the
// 100 KiB limit used by a number of terminals.
const MAX_BYTES: usize = 72 * 1024;
const TOO_LONG: &str = "Text is too long to copy. Use export for longer conversations.";

fn append(out: &mut String, prefix: &str, text: &str) -> Result<(), &'static str> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(());
    }
    let sep = if out.is_empty() { "" } else { "\n\n" };
    if out.len() + sep.len() + prefix.len() + text.len() > MAX_BYTES {
        return Err(TOO_LONG);
    }
    out.push_str(sep);
    out.push_str(prefix);
    out.extend(
        text.chars()
            .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t')),
    );
    Ok(())
}

fn payload(state: &AppState, target: CopyTarget) -> Result<String, &'static str> {
    let mut out = String::new();
    let entries = &state.transcript;
    match target {
        CopyTarget::Id => {
            return state
                .session_id
                .map(|id| id.to_string())
                .ok_or("No open session.")
        }
        CopyTarget::Chat => {
            for entry in entries {
                match entry {
                    TranscriptEntry::User { text } => append(&mut out, "## You\n\n", text)?,
                    TranscriptEntry::Assistant { text, .. } => {
                        append(&mut out, "## Assistant\n\n", text)?
                    }
                    _ => {}
                }
            }
        }
        CopyTarget::Reply => {
            for (index, entry) in entries.iter().enumerate().rev() {
                match entry {
                    TranscriptEntry::Compaction { summary } if !state.summary_folded(index) => {
                        append(&mut out, "", summary)?;
                        break;
                    }
                    TranscriptEntry::Assistant {
                        message_id: last, ..
                    } => {
                        for part in entries {
                            if let TranscriptEntry::Assistant { message_id, text } = part {
                                if message_id == last {
                                    append(&mut out, "", text)?;
                                }
                            }
                        }
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
    if out.trim().is_empty() {
        return Err("No visible text to copy.");
    }
    Ok(out)
}

fn osc52(mut writer: impl Write, text: &str) -> io::Result<()> {
    write!(writer, "\x1b]52;c;{}\x07", encode_base64(text.as_bytes()))?;
    writer.flush()
}

#[cfg(target_os = "macos")]
async fn local_pasteboard(text: &str) -> io::Result<()> {
    use std::{process::Stdio, time::Duration};
    use tokio::{io::AsyncWriteExt, process::Command};
    let mut child = Command::new("/usr/bin/pbcopy")
        .env_clear()
        .env("LANG", "en_US.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    tokio::time::timeout(Duration::from_secs(2), async {
        let mut input = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("No clipboard input"))?;
        input.write_all(text.as_bytes()).await?;
        drop(input);
        if child.wait().await?.success() {
            Ok(())
        } else {
            Err(io::Error::other("Clipboard unavailable"))
        }
    })
    .await
    .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

fn reviewed_terminal(terminal: bool, term: Option<&std::ffi::OsStr>) -> bool {
    terminal && term.is_none_or(|name| !name.is_empty() && !name.eq_ignore_ascii_case("dumb"))
}

/// Sensitive shell output must never fall back to writing a clipboard
/// control sequence into a redirected stream, file or dumb terminal.
pub(super) async fn send_reviewed(text: &str) -> io::Result<&'static str> {
    use std::io::IsTerminal;
    if !reviewed_terminal(
        io::stdout().is_terminal(),
        std::env::var_os("TERM").as_deref(),
    ) {
        return Err(io::Error::other("Clipboard unavailable"));
    }
    send(text).await
}

#[cfg(any(windows, target_os = "macos", test))]
fn local_session(present: impl Fn(&str) -> bool) -> bool {
    !["SSH_CONNECTION", "SSH_TTY", "SSH_CLIENT"]
        .into_iter()
        .any(present)
}

pub(super) async fn send(text: &str) -> io::Result<&'static str> {
    #[cfg(any(windows, target_os = "macos"))]
    if local_session(|key| std::env::var_os(key).is_some()) {
        #[cfg(target_os = "macos")]
        {
            local_pasteboard(text).await?;
            return Ok("Copied to clipboard.");
        }
        #[cfg(windows)]
        if windows::copy(text).await? {
            return Ok("Copied to clipboard.");
        }
    }
    // A remote or non-console terminal can still handle OSC 52. Never
    // print that encoded payload into a pipe or redirected file.
    use std::io::IsTerminal;
    if !reviewed_terminal(
        io::stdout().is_terminal(),
        std::env::var_os("TERM").as_deref(),
    ) {
        return Err(io::Error::other("Clipboard unavailable"));
    }
    osc52(io::stdout().lock(), text)?;
    Ok("Copy sent to terminal. Requires OSC 52 clipboard support.")
}

pub(super) async fn copy(state: &mut AppState, target: CopyTarget) {
    match payload(state, target) {
        Err(message) => state.push_notice(NoticeKind::Warning, message),
        Ok(text) => match send(&text).await {
            Ok(message) => state.push_notice(NoticeKind::Info, message),
            Err(_) => state.push_notice(NoticeKind::Error, "Clipboard unavailable."),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::state::Effect;
    use uuid::Uuid;

    #[test]
    fn ssh_sessions_never_write_to_the_host_pasteboard() {
        for indicator in ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"] {
            assert!(!local_session(|key| key == indicator));
        }
        assert!(local_session(|_| false));
    }

    #[test]
    fn reviewed_output_refuses_pipes_and_dumb_terminals_before_dispatch() {
        use std::ffi::OsStr;
        assert!(!reviewed_terminal(
            false,
            Some(OsStr::new("xterm-256color"))
        ));
        assert!(!reviewed_terminal(true, Some(OsStr::new("DUMB"))));
        assert!(!reviewed_terminal(true, Some(OsStr::new(""))));
        assert!(reviewed_terminal(true, Some(OsStr::new("xterm-256color"))));
        assert!(reviewed_terminal(true, None));
    }

    #[test]
    fn clipboard_actions_only_copy_visible_conversation_text() {
        let mut state = AppState::new(".");
        let id = Uuid::new_v4();
        state.session_id = Some(id);
        state.composer.set_text("/copy id");
        assert_eq!(
            state.typed_navigation(),
            Some(vec![Effect::Copy(CopyTarget::Id)])
        );
        assert_eq!(payload(&state, CopyTarget::Id).unwrap(), id.to_string());
        assert!(payload(&state, CopyTarget::Reply).is_err());
        state.transcript.push(TranscriptEntry::User {
            text: "question".into(),
        });
        state.transcript.push(TranscriptEntry::Assistant {
            message_id: id,
            text: "one".into(),
        });
        state.transcript.push(TranscriptEntry::Reasoning {
            message_id: id,
            text: "private".into(),
        });
        state.transcript.push(TranscriptEntry::Assistant {
            message_id: id,
            text: "two".into(),
        });
        state.push_notice(NoticeKind::Info, "shell notice");
        assert_eq!(payload(&state, CopyTarget::Reply).unwrap(), "one\n\ntwo");
        let chat = payload(&state, CopyTarget::Chat).unwrap();
        assert!(chat.contains("question") && chat.contains("two"));
        assert!(!chat.contains("private") && !chat.contains("shell notice"));
        state.transcript.push(TranscriptEntry::Compaction {
            summary: "latest".into(),
        });
        assert_eq!(payload(&state, CopyTarget::Reply).unwrap(), "latest");
        state.toggle_summary();
        assert_eq!(payload(&state, CopyTarget::Reply).unwrap(), "latest");
        state.toggle_summary();
        assert_eq!(payload(&state, CopyTarget::Reply).unwrap(), "one\n\ntwo");
        state.transcript.push(TranscriptEntry::User {
            text: "界".repeat(MAX_BYTES),
        });
        assert_eq!(payload(&state, CopyTarget::Chat), Err(TOO_LONG));
        state.composer.set_text("/copy invalid");
        assert_eq!(state.typed_navigation(), Some(Vec::new()));
        assert_eq!(state.composer.text(), "/copy invalid");
    }

    #[test]
    fn terminal_clipboard_request_never_writes_untrusted_control_sequences() {
        let mut request = Vec::new();
        osc52(&mut request, "ok\x1b\x07").unwrap();
        assert_eq!(request, b"\x1b]52;c;b2sbBw==\x07");
    }
}
