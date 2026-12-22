//! One direct local command. A slash completion only prepares the verb.
//! The named path, including spaces, is never expanded or run as shell text.
use super::{valid_relative, AppState, NoticeKind, Overlay, Source};
use uuid::Uuid;

pub(in crate::tui) const USAGE: &str =
    "Preview /context file PATH or /context dir PATH. Use . for the project folder.";
pub(in crate::tui) const DIRECT: &str =
    "Type /context file PATH or /context dir PATH directly in an idle primary chat.";

pub(in crate::tui) fn command(text: &str) -> bool {
    text.split_whitespace()
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case("/context"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) struct Intent {
    id: Uuid,
    session: Uuid,
    epoch: u64,
}

impl Intent {
    pub(super) fn matches(self, state: &AppState) -> bool {
        state.composer.typed_context == Some(self)
            && state.session_id == Some(self.session)
            && state.transcript_epoch == self.epoch
            && state.composer.copy_origin()
    }
}

fn arguments(line: &str) -> Option<(bool, String)> {
    if line.chars().any(char::is_control) {
        return None;
    }
    let (verb, tail) = line.split_once(' ')?;
    if !verb.eq_ignore_ascii_case("/context") {
        return None;
    }
    let (kind, path) = tail.trim_start().split_once(' ')?;
    let directory = match kind {
        "file" => false,
        "dir" => true,
        _ => return None,
    };
    let path = path.trim_start();
    let path = if path.starts_with('"') || path.ends_with('"') {
        path.strip_prefix('"')?.strip_suffix('"')?
    } else {
        path
    };
    #[cfg(windows)]
    let path = &path.replace('\\', "/");
    if !(valid_relative(path) || directory && path == ".") {
        return None;
    }
    Some((directory, path.to_string()))
}

impl AppState {
    pub(in crate::tui) fn record_context_edit(&mut self, pressed: bool) {
        let prior = self.composer.typed_context.take();
        let chars = self.composer.chars();
        // A paste, history item or replacement from another action cannot
        // qualify just because its last character was edited manually.
        if !pressed
            || chars.first() != Some(&'/')
            || chars.len() > 2080
            || prior.is_none() && chars.len() > "/context ".len() + 1
        {
            return;
        }
        let Some(session) = self.session_id else {
            return;
        };
        if command(&self.composer.text()) {
            self.composer.typed_context = Some(Intent {
                id: Uuid::new_v4(),
                session,
                epoch: self.transcript_epoch,
            });
        }
    }

    pub(in crate::tui) fn request_context(&mut self) {
        self.suppress_repeat = true;
        let Some(intent) = self
            .composer
            .typed_context
            .filter(|intent| intent.matches(self) && self.workspace_idle(intent.session))
        else {
            self.push_notice(NoticeKind::Warning, DIRECT);
            return;
        };
        let draft = self.composer.text();
        self.overlay = Overlay::None;
        let Some((directory, path)) = arguments(&draft) else {
            if draft.eq_ignore_ascii_case("/context") {
                self.composer.set_text("/context ");
            }
            self.push_notice(NoticeKind::Info, USAGE);
            return;
        };
        self.show_excerpt(
            intent.session,
            &path,
            Source::Context { intent, directory },
            0,
            0,
            draft,
        );
    }
}
