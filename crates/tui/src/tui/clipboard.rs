//! Explicit terminal copy commands. Only inspect the already displayed
//! transcript, never reload history omitted by Mini or copy tool payloads.
mod directory_pointer;
pub(super) use directory_pointer::{DirectoryPointer, DirectorySource};
pub(super) mod image;
pub(super) mod selection;
#[cfg(any(windows, test))]
mod windows;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::io::{self, Write};

use super::{
    export::VisibleText,
    state::{AppState, CopyTarget, NoticeKind, Overlay, TranscriptEntry},
};
use crate::runtime::aside::Guard;
use opencode_core::image::encode_base64;
use uuid::Uuid;
use zeroize::Zeroizing;

// Leave room for base64 expansion and the control sequence inside the
// 100 KiB limit used by a number of terminals.
pub(super) const MAX_BYTES: usize = 72 * 1024;
const TOO_LONG: &str = "Text is too long to copy. Use export for longer conversations.";

pub(super) const DIRECT: &str =
    "Type /copy, /copy id, /copy chat, /copy dir or /copy resume in this terminal.";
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
        "resume" => Some(CopyTarget::Resume),
        "chat" => Some(CopyTarget::Chat),
        "dir" => Some(CopyTarget::Directory),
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
    pub(super) fn copy_shortcut_ready(&self) -> bool {
        self.prompt_shortcut_ready()
            && !self.busy
            && !self.has_files()
            && self.composer.plain_queue_input()
            && self.can_edit_externally(false)
            && !matches!(
                self.composer.chars().iter().find(|c| !c.is_whitespace()),
                Some('/' | '!')
            )
            && self.transcript_width >= 16
            && self.viewport_rows > 0
    }

    pub(super) fn prepare_copy(&mut self) {
        self.prepare_copy_target(CopyTarget::Reply);
    }

    pub(super) fn prepare_copy_target(&mut self, target: CopyTarget) {
        let command = match target {
            CopyTarget::Reply => "/copy",
            CopyTarget::Id => "/copy id",
            CopyTarget::Chat => "/copy chat",
            _ => return,
        };
        self.composer.set_text(command);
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DirectoryChoice {
    Copy,
    Reveal,
    Workspaces,
}

/// A private path preview is never a clipboard payload on its own.
#[derive(Clone, PartialEq)]
pub struct DirectoryCopy {
    pub(super) path: Zeroizing<String>,
    pub(super) identity: super::workspace::DirectoryId,
    source: DirectorySource,
    workspace: std::path::PathBuf,
    mode: opencode_core::AgentMode,
    model: String,
    agent: Option<String>,
    entries: usize,
    pub(super) screen: Option<ratatui::layout::Size>,
    pub(super) ticket: Option<Uuid>,
    pub(super) paste_blocked: bool,
    pub(super) reveal_available: bool,
    pub(super) reviewing_reveal: bool,
    extras: bool,
    choice: Option<DirectoryChoice>,
}

impl std::fmt::Debug for DirectoryCopy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectoryCopy").finish_non_exhaustive()
    }
}

impl DirectoryCopy {
    pub(super) fn new(
        state: &AppState,
        source: DirectorySource,
        path: Zeroizing<String>,
        identity: super::workspace::DirectoryId,
    ) -> Self {
        Self {
            reveal_available: super::docs::can_reveal(&path),
            path,
            identity,
            source,
            workspace: state.workspace_root.clone(),
            mode: state.mode,
            model: state.displayed_model().to_owned(),
            agent: state.active_agent.clone(),
            entries: state.transcript.len(),
            screen: None,
            ticket: None,
            paste_blocked: false,
            reviewing_reveal: false,
            extras: false,
            choice: None,
        }
    }

    pub(super) fn disarm(&mut self) {
        self.screen = None;
        self.ticket = None;
        self.extras = false;
        self.choice = None;
        self.reviewing_reveal = false;
    }

    pub(super) fn painted(&mut self, size: ratatui::layout::Size, extras: bool) {
        let reviewing = self.reviewing_reveal;
        self.disarm();
        self.reviewing_reveal = reviewing;
        self.screen = Some(size);
        self.extras = extras;
    }

    pub(super) fn check_screen(&mut self, size: ratatui::layout::Size) {
        // Key releases can arrive between choosing Reveal and its first
        // paint. There is no old screen to invalidate in that interval.
        if self.ticket.is_some() || self.screen.is_some_and(|screen| screen != size) {
            self.disarm();
        }
    }

    pub(super) fn current(&self, state: &AppState) -> bool {
        state.tab_idle()
            && !state.directory_blurred
            && !state.selection.active()
            && !state.clipboard_barrier
            && state.worker_parent.is_none()
            && !state.has_files()
            && state.tabs.running.is_empty()
            && state.workspace_root == self.workspace
            && state.mode == self.mode
            && state.displayed_model() == self.model
            && state.active_agent == self.agent
            && state.transcript.len() == self.entries
            && self.source.current(state)
    }

    pub(super) fn consumes_command(&self) -> bool {
        matches!(self.source, DirectorySource::Command(_))
    }

    pub(super) fn confirms(key: KeyEvent) -> bool {
        key.kind == KeyEventKind::Press
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('y' | 'Y'))
    }

    fn pick(&self, key: KeyEvent) -> Option<DirectoryChoice> {
        if self.reviewing_reveal
            || key.kind != KeyEventKind::Press
            || key.modifiers != KeyModifiers::CONTROL
        {
            return None;
        }
        match key.code {
            KeyCode::Char('y' | 'Y') => Some(DirectoryChoice::Copy),
            KeyCode::Char('r' | 'R') if self.extras && self.reveal_available => {
                Some(DirectoryChoice::Reveal)
            }
            KeyCode::Char('w' | 'W') if self.extras => Some(DirectoryChoice::Workspaces),
            _ => None,
        }
    }

    pub(super) fn selected(&self, key: KeyEvent) -> Option<DirectoryChoice> {
        self.choice.filter(|&choice| self.pick(key) == Some(choice))
    }

    pub(super) fn reveal_key(&self, key: KeyEvent) -> bool {
        self.reviewing_reveal
            && self.reveal_available
            && self.screen.is_some()
            && self.ticket.is_none()
            && key.kind == KeyEventKind::Press
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('o' | 'O'))
    }
}

impl AppState {
    pub(super) fn displayed_directory_copy(&self) -> Option<&DirectoryCopy> {
        let Overlay::DirectoryCopy(menu) = &self.overlay else {
            return None;
        };
        menu.current(self).then_some(menu)
    }

    pub(super) fn directory_copy_key(&mut self, key: KeyEvent) -> Vec<super::state::Effect> {
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }
        if self.displayed_directory_copy().is_none()
            || key.modifiers.is_empty() && key.code == KeyCode::Esc
            || key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            self.close_overlay();
            self.suppress_repeat = true;
            return Vec::new();
        }
        let Overlay::DirectoryCopy(menu) = &mut self.overlay else {
            return Vec::new();
        };
        if menu.ticket.is_some() {
            menu.disarm();
        } else if let Some(choice) = menu.screen.and_then(|_| menu.pick(key)) {
            let ticket = Uuid::new_v4();
            menu.screen = None;
            menu.ticket = Some(ticket);
            menu.choice = Some(choice);
            self.suppress_repeat = true;
            return vec![super::state::Effect::CopyDirectory(ticket)];
        }
        Vec::new()
    }
}

#[derive(Default)]
struct Text {
    output: Zeroizing<String>,
    // Formatting must not let two pieces of a protected value slip past
    // the check merely because a heading or blank line separates them.
    unformatted: Zeroizing<String>,
    // The same check for rows painted independently. An unclosed fence in
    // an earlier message must not hide a protected value in a later one.
    visible: Zeroizing<String>,
    previous: Option<Uuid>,
    messages: usize,
}

fn projection(raw: &str, literal: bool) -> Result<Zeroizing<String>, &'static str> {
    // The existing Markdown projection expands each tab into four spaces.
    // Limit that literal view before parsing, even in rendered mode.
    let tabs = raw.bytes().filter(|b| *b == b'\t').count();
    if raw.len().saturating_add(tabs.saturating_mul(3)) > MAX_BYTES {
        return Err(TOO_LONG);
    }
    let shown = Zeroizing::new(super::markdown::search_text(raw, literal).into_owned());
    if shown.len() > MAX_BYTES {
        return Err(TOO_LONG);
    }
    Ok(shown)
}

impl Text {
    fn contribute(
        &mut self,
        prefix: &str,
        text: &str,
        group: Option<Uuid>,
        literal: bool,
    ) -> Result<(), &'static str> {
        let start = self.unformatted.len();
        self.append(prefix, text, group)?;
        let body = &self.unformatted[start..];
        if !body.is_empty() {
            let shown = projection(body, literal)?;
            if self.visible.len() + shown.len() > MAX_BYTES {
                return Err(TOO_LONG);
            }
            self.visible.push_str(&shown);
        }
        Ok(())
    }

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
        self.messages += usize::from(!continued);
        self.output.push_str(sep);
        self.output.push_str(prefix);
        self.output.push_str(text);
        self.unformatted.push_str(text);
        Ok(())
    }
}

fn collect(state: &AppState, target: CopyTarget) -> Result<Text, &'static str> {
    let mut out = Text::default();
    if matches!(target, CopyTarget::Id | CopyTarget::Resume) {
        let id = state.session_id.ok_or("No open session.")?;
        if target == CopyTarget::Resume {
            // Supply only fixed tokens and the UUID. Run from the project
            // directory so no path or launch arguments enter the clipboard.
            out.output.push_str(crate::cli::BIN_NAME);
            out.output.push_str(if state.mini_replay.is_some() {
                " mini --session "
            } else {
                " tui --session "
            });
        }
        out.output.push_str(&id.to_string());
        return Ok(out);
    }
    let entries = &state.transcript;
    let visible = VisibleText::new(state);
    let group = |index, id| state.reply_groups.verified(index, id);
    match target {
        CopyTarget::Chat => {
            for (index, entry) in entries.iter().enumerate() {
                let Some((_, text)) = visible.part(index) else {
                    continue;
                };
                match entry {
                    TranscriptEntry::User { .. } => {
                        out.contribute("## You\n\n", text, None, true)?
                    }
                    TranscriptEntry::Assistant { message_id, .. } => {
                        out.contribute("## Assistant\n\n", text, group(index, *message_id), false)?
                    }
                    _ => {}
                }
            }
        }
        CopyTarget::Reply => {
            for (index, entry) in entries.iter().enumerate().rev() {
                match entry {
                    TranscriptEntry::Compaction { summary } if !state.summary_folded(index) => {
                        if summary.len() > MAX_BYTES {
                            return Err(TOO_LONG);
                        }
                        super::render::check_summary_copy(state, index, summary)?;
                        out.contribute("", summary, None, false)?;
                        break;
                    }
                    TranscriptEntry::Assistant {
                        message_id: last,
                        text,
                    } if !text.trim().is_empty() && visible.part(index).is_some() => {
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
                                if visible.part(first + n).is_some()
                                    && (message_id == last
                                        || answer.is_some()
                                            && group(first + n, *message_id) == answer)
                                {
                                    out.contribute("", text, answer, false)?;
                                }
                            }
                        }
                        break;
                    }
                    _ => {}
                }
            }
        }
        CopyTarget::Id | CopyTarget::Resume => {}
        CopyTarget::Directory => return Err(DIRECT),
    }
    if out.output.trim().is_empty() {
        return Err("No visible text to copy.");
    }
    Ok(out)
}

/// A leader can outlive a transcript update. Keep only the identity of
/// each eligible projection, never a retained copy of the clipboard text.
#[derive(PartialEq, Eq)]
pub(super) struct Stamp {
    digest: blake3::Hash,
    pub(super) messages: usize,
    pub(super) bytes: usize,
}

impl Stamp {
    pub(super) fn capture(state: &AppState, target: CopyTarget) -> Result<Self, &'static str> {
        let text = collect(state, target)?;
        Ok(Self {
            digest: blake3::hash(text.output.as_bytes()),
            messages: text.messages,
            bytes: text.output.len(),
        })
    }

    pub(super) fn matches(&self, text: &str) -> bool {
        self.digest == blake3::hash(text.as_bytes())
    }
}

/// The terminal can display only the scope and counts. The physical
/// reader retains the one-shot owner and validates the text again.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatCopy {
    pub(super) session: Uuid,
    pub(super) ticket: Uuid,
    pub(super) messages: usize,
    pub(super) bytes: usize,
    pub(super) screen: Option<ratatui::layout::Size>,
    pub(super) interrupted: bool,
}

impl ChatCopy {
    pub(super) fn block(&mut self) {
        self.screen = None;
        self.interrupted = true;
    }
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
    if matches!(target, CopyTarget::Reply | CopyTarget::Chat) {
        // Separate rows can also join into valid markup when concatenated.
        // Check both the joined fragments and the exact Markdown destination,
        // even in source view. Only the original bytes reach the clipboard.
        if !guard.safe(&text.visible) {
            return Err(PRIVATE);
        }
        let check = |raw: &str| -> Result<(), &'static str> {
            if !guard.safe(&projection(raw, false)?)
                || raw.contains('\t') && !guard.safe(&projection(raw, true)?)
            {
                return Err(PRIVATE);
            }
            Ok(())
        };
        check(&text.unformatted)?;
        if text.output != text.unformatted {
            check(&text.output)?;
        }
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

pub(super) fn reviewed_terminal(terminal: bool, term: Option<&std::ffi::OsStr>) -> bool {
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

pub(super) fn local_session(present: impl Fn(&str) -> bool) -> bool {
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
