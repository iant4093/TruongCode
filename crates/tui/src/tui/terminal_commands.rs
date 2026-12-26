//! Only a live, deliberate TUI action can request a local terminal. The
//! host rechecks the session and reviews launches and closes separately.
use super::{
    completions::{BuiltinCommand, SlashCommandKind},
    state::{AppState, Effect, NoticeKind},
};
use opencode_core::AgentMode;
use opencode_tools::terminal::ALLOWED_SHELL_IDS;

pub(super) const DIRECT: &str =
    "Type /terminal directly or open it from Ctrl+P to keep your draft.";
pub(super) const IDLE: &str = "Open the terminal from an idle Build chat.";

/// Palette and keymap commands cannot request termination. The upstream
/// terminal.close action only closes the pane, keeping the shell alive.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Control {
    List,
    Hide,
    New,
}

impl Control {
    pub(super) fn verb(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Hide => "hide",
            Self::New => "new",
        }
    }

    pub(super) fn id(self) -> &'static str {
        match self {
            Self::List => "terminal.select",
            Self::Hide => "terminal.close",
            Self::New => "session.terminal",
        }
    }
}

pub(super) enum Request {
    Typed,
    Toggle,
    Focus,
    Control(Control),
}

pub(super) fn command(text: &str) -> bool {
    text.split_whitespace()
        .next()
        .is_some_and(|verb| verb.eq_ignore_ascii_case("/terminal"))
}

fn action(text: &str) -> Result<String, &'static str> {
    // The slash command always requests a specific action. Only the toggle
    // shortcut or its palette row may reuse the current terminal implicitly.
    let (verb, arg) = text.split_once(' ').unwrap_or((text, "new"));
    if !verb.eq_ignore_ascii_case("/terminal") {
        return Err(DIRECT);
    }
    if matches!(
        arg,
        "new" | "list" | "hide" | "close" | "1" | "2" | "3" | "4"
    ) || ALLOWED_SHELL_IDS.contains(&arg)
    {
        Ok(arg.to_owned())
    } else {
        Err("Use /terminal with new, list, hide, close, 1-4 or a supported shell name.")
    }
}

impl AppState {
    pub(super) fn terminal_available(&self) -> bool {
        self.mode == AgentMode::Build
            && self.allow_approvals()
            && !self.picker_barrier
            && !self.clipboard_barrier
            && !self.context_paint_pending()
            && !self.composer.rejected_setup
    }

    pub(super) fn request_terminal(&mut self, request: Request) -> Vec<Effect> {
        if self.overlay.is_modal()
            || !matches!(request, Request::Typed)
                && (!self.overlay.is_none() || !self.terminal_command_present())
        {
            return Vec::new();
        }
        self.suppress_repeat = true;
        let Some(session) = self.session_id.filter(|_| self.terminal_available()) else {
            self.push_notice(NoticeKind::Warning, IDLE);
            return Vec::new();
        };
        let action = match request {
            Request::Typed => {
                if self.direct_command_id().is_none()
                    || self.composer.has_recall_draft()
                    || self.has_files()
                {
                    self.push_notice(NoticeKind::Warning, DIRECT);
                    return Vec::new();
                }
                let action = match action(&self.composer.text()) {
                    Ok(action) => action,
                    Err(reason) => {
                        self.push_notice(NoticeKind::Warning, reason);
                        return Vec::new();
                    }
                };
                self.composer.clear();
                Some(action)
            }
            Request::Toggle => None,
            Request::Focus => Some("focus".to_owned()),
            Request::Control(control) => Some(control.verb().to_owned()),
        };
        self.close_overlay();
        vec![Effect::OpenTerminal { session, action }]
    }

    pub(super) fn terminal_command_present(&self) -> bool {
        self.commands
            .iter()
            .any(|row| row.kind == SlashCommandKind::Builtin(BuiltinCommand::Terminal))
    }
}
