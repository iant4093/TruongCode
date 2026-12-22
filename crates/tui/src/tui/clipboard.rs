//! Explicit terminal copy commands. Only inspect the already displayed
//! transcript, never reload history omitted by Mini or copy tool payloads.
pub(super) mod image;
pub(super) mod selection;
#[cfg(any(windows, test))]
mod windows;

use std::io::{self, Write};

use super::{
    export::text_part,
    state::{AppState, CopyTarget, NoticeKind, TranscriptEntry},
};
use crate::runtime::aside::Guard;
use opencode_core::image::encode_base64;
use uuid::Uuid;
use zeroize::Zeroizing;

// Leave room for base64 expansion and the control sequence inside the
// 100 KiB limit used by a number of terminals.
const MAX_BYTES: usize = 72 * 1024;
const TOO_LONG: &str = "Text is too long to copy. Use export for longer conversations.";

pub(super) const DIRECT: &str = "Type /copy, /copy id or /copy chat in this terminal.";
pub(super) const PRIVATE: &str =
    "Copy blocked because the displayed text contains protected values or unsafe characters.";

pub(super) fn command(text: &str) -> bool {
    text.split_whitespace()
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case("/copy"))
}

fn target(line: &str) -> Option<CopyTarget> {
    if !line.is_ascii() || line.chars().any(char::is_control) {
        return None;
    }
    let (name, args) = line.split_once(' ').unwrap_or((line, ""));
    if !name.eq_ignore_ascii_case("/copy") {
        return None;
    }
    match args.trim() {
        "" => Some(CopyTarget::Reply),
        "id" => Some(CopyTarget::Id),
        "chat" => Some(CopyTarget::Chat),
        _ => None,
    }
}

/// Issued only for a physically entered command or a selected palette row.
/// Merely parsing a draft, including an identical replacement, grants nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Intent {
    session: Uuid,
    epoch: u64,
    target: CopyTarget,
    line: String,
}

impl Intent {
    pub(super) fn current(state: &AppState) -> Option<Box<Self>> {
        let chars = state.composer.chars();
        if chars.len() > 64 || chars.first() != Some(&'/') {
            return None;
        }
        let line = state.composer.text();
        Some(Box::new(Self {
            session: state.session_id?,
            epoch: state.transcript_epoch,
            target: target(&line)?,
            line,
        }))
    }

    pub(super) fn matches(&self, request: CopyTarget) -> bool {
        self.target == request
    }
}

impl AppState {
    pub(super) fn prepare_copy(&mut self) {
        self.composer.set_text("/copy");
        self.composer.copy_intent = Intent::current(self);
        self.suppress_repeat = true;
    }

    pub(super) fn copy_request(&mut self) -> Vec<super::state::Effect> {
        let Some(target) = target(&self.composer.text()) else {
            self.push_notice(NoticeKind::Warning, DIRECT);
            return Vec::new();
        };
        self.overlay = super::state::Overlay::None;
        vec![super::state::Effect::Copy(target)]
    }
}

#[derive(Default)]
struct Text {
    output: Zeroizing<String>,
    // Formatting must not let two pieces of a protected value slip past
    // the check merely because a heading or blank line separates them.
    unformatted: Zeroizing<String>,
    previous: Option<Uuid>,
}

impl Text {
    fn append(
        &mut self,
        prefix: &str,
        text: &str,
        group: Option<Uuid>,
    ) -> Result<(), &'static str> {
        if !super::aside::printable(text) {
            return Err(PRIVATE);
        }
        let text = if group.is_some() { text } else { text.trim() };
        if text.is_empty() {
            return Ok(());
        }
        let continued = group.is_some() && group == self.previous;
        self.previous = group;
        let sep = if self.output.is_empty() || continued {
            ""
        } else {
            "\n\n"
        };
        let prefix = if continued { "" } else { prefix };
        if self.output.len() + sep.len() + prefix.len() + text.len() > MAX_BYTES {
            return Err(TOO_LONG);
        }
        self.output.push_str(sep);
        self.output.push_str(prefix);
        self.output.push_str(text);
        self.unformatted.push_str(text);
        Ok(())
    }
}

fn collect(state: &AppState, target: CopyTarget) -> Result<Text, &'static str> {
    let mut out = Text::default();
    if target == CopyTarget::Id {
        let id = state.session_id.ok_or("No open session.")?;
        out.output.push_str(&id.to_string());
        return Ok(out);
    }
    let entries = &state.transcript;
    let hidden = if state.quiet_mini() {
        super::mini::quiet::hidden(state, 0, entries.len())
    } else {
        Default::default()
    };
    let visible = |entry: &TranscriptEntry| !matches!(entry, TranscriptEntry::Assistant {message_id,..} if hidden.contains(message_id));
    let group = |index, id| state.reply_groups.verified(index, id);
    match target {
        CopyTarget::Chat => {
            for (index, entry) in entries.iter().enumerate().filter(|(_, e)| visible(e)) {
                let Some((_, text)) = text_part(entry) else {
                    continue;
                };
                match entry {
                    TranscriptEntry::User { .. } => out.append("## You\n\n", text, None)?,
                    TranscriptEntry::Assistant { message_id, .. } => {
                        out.append("## Assistant\n\n", text, group(index, *message_id))?
                    }
                    _ => {}
                }
            }
        }
        CopyTarget::Reply => {
            for (index, entry) in entries.iter().enumerate().rev().filter(|(_, e)| visible(e)) {
                match entry {
                    TranscriptEntry::Compaction { summary } if !state.summary_folded(index) => {
                        out.append("", summary, None)?;
                        break;
                    }
                    TranscriptEntry::Assistant {
                        message_id: last,
                        text,
                    } if !text.trim().is_empty() => {
                        let answer = group(index, *last);
                        let first = entries[..index]
                            .iter()
                            .rposition(|e| {
                                matches!(
                                    e,
                                    TranscriptEntry::User { .. }
                                        | TranscriptEntry::Compaction { .. }
                                        | TranscriptEntry::TurnSummary(_)
                                )
                            })
                            .map_or(0, |i| i + 1);
                        for (n, part) in entries[first..=index].iter().enumerate() {
                            if let TranscriptEntry::Assistant { message_id, text } = part {
                                if visible(part)
                                    && (message_id == last
                                        || answer.is_some()
                                            && group(first + n, *message_id) == answer)
                                {
                                    out.append("", text, answer)?;
                                }
                            }
                        }
                        break;
                    }
                    _ => {}
                }
            }
        }
        CopyTarget::Id => {}
    }
    if out.output.trim().is_empty() {
        return Err("No visible text to copy.");
    }
    Ok(out)
}

pub(super) fn checked(
    state: &AppState,
    target: CopyTarget,
    guard: &Guard,
) -> Result<Zeroizing<String>, &'static str> {
    let text = collect(state, target)?;
    if !guard.safe(&text.output) || !guard.safe(&text.unformatted) {
        return Err(PRIVATE);
    }
    Ok(text.output)
}

#[cfg(test)]
fn payload(state: &AppState, target: CopyTarget) -> Result<String, &'static str> {
    collect(state, target).map(|text| text.output.to_string())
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
