//! One direct local command. A slash completion only prepares the verb.
//! The named path, including spaces, is never expanded or run as shell text.
use super::{valid_relative, Action, AppState, Effect, NoticeKind, Overlay, Phase, Source};
use std::fmt;
use uuid::Uuid;
use zeroize::Zeroizing;

pub(in crate::tui) const USAGE: &str =
    "Preview /context file PATH or /context dir PATH. Use . for the project folder.";
pub(in crate::tui) const REFERENCE_USAGE: &str =
    "Use /reference to list aliases or choose NAME/file, NAME/file#7-12 or NAME/dir/.";
pub(in crate::tui) const DIRECT: &str =
    "Type /context or /reference directly in an idle primary chat.";

const VERB: &str = "/reference";

pub(super) fn reference(text: &str) -> bool {
    text.split_whitespace()
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case(VERB))
}

pub(in crate::tui) fn command(text: &str) -> bool {
    text.split_whitespace().next().is_some_and(|name| {
        name.eq_ignore_ascii_case("/context") || name.eq_ignore_ascii_case(VERB)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) struct Intent {
    id: Uuid,
    session: Uuid,
    epoch: u64,
    inline: Option<Inline>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Inline {
    batch: Uuid,
    selection: Option<(usize, usize)>,
    popup: bool,
}

/// Keep a private copy of the typed command. A paste, history replacement
/// or restored edit must not inherit approval from a previous command.
#[derive(Clone)]
pub(in crate::tui) struct Typed {
    intent: Intent,
    text: Zeroizing<String>,
    picked_directory: bool,
}
impl fmt::Debug for Typed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalCommand").finish_non_exhaustive()
    }
}
impl Typed {
    fn continues(&self, state: &AppState) -> bool {
        if state.session_id != Some(self.intent.session)
            || state.transcript_epoch != self.intent.epoch
        {
            return false;
        }
        let text = state.composer.chars();
        let cursor = state.composer.cursor();
        let previous = self.text.chars().count();
        match text.len().cmp(&previous) {
            std::cmp::Ordering::Greater if cursor > 0 && cursor <= text.len() => text[..cursor - 1]
                .iter()
                .chain(&text[cursor..])
                .copied()
                .eq(self.text.chars()),
            std::cmp::Ordering::Less if cursor <= text.len() && previous == text.len() + 1 => self
                .text
                .chars()
                .take(cursor)
                .chain(self.text.chars().skip(cursor + 1))
                .eq(text.iter().copied()),
            _ => false,
        }
    }
}

impl Intent {
    pub(super) fn inline(self) -> bool {
        self.inline.is_some()
    }
    pub(super) fn restore_popup(self) -> bool {
        self.inline.is_none_or(|draft| draft.popup)
    }

    fn matches_text(self, state: &AppState) -> bool {
        state.composer.typed_context.as_ref().is_some_and(|typed| {
            typed.intent == self
                && typed
                    .text
                    .chars()
                    .eq(state.composer.chars().iter().copied())
        }) && state.session_id == Some(self.session)
            && state.transcript_epoch == self.epoch
    }

    pub(super) fn matches(self, state: &AppState) -> bool {
        self.matches_text(state)
            && match self.inline {
                None => state.composer.copy_origin(),
                Some(draft) => {
                    state.composer.reference_origin()
                        && state.pending_files.batch_id() == draft.batch
                        && state
                            .composer
                            .selection()
                            .map(|span| (span.start, span.end))
                            == draft.selection
                }
            }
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
    fn mark_local_command(&mut self, text: String) {
        if let Some(session) = self.session_id {
            self.composer.typed_context = Some(Box::new(Typed {
                text: Zeroizing::new(text),
                picked_directory: false,
                intent: Intent {
                    id: Uuid::new_v4(),
                    session,
                    epoch: self.transcript_epoch,
                    inline: None,
                },
            }));
        }
    }

    pub(in crate::tui) fn prepare_image_command(&mut self, palette: bool) {
        self.suppress_repeat = true;
        // Completion can continue a typed prefix. A pasted or restored
        // string can never acquire local clipboard authority via Tab.
        let draft = self.composer.text();
        if palette && draft.is_empty()
            || self.direct_command_id().is_some()
                && "/paste-image"
                    .get(..draft.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(&draft))
        {
            self.composer.set_text("/paste-image");
            self.mark_local_command(self.composer.text());
        } else {
            self.push_notice(
                NoticeKind::Warning,
                "Type /paste-image or use Ctrl+X Y to paste an image.",
            );
        }
    }

    pub(in crate::tui) fn prepare_direct_choice(
        &mut self,
        verb: &'static str,
        warning: &'static str,
    ) {
        self.suppress_repeat = true;
        let draft = self.composer.text();
        if self.direct_command_id().is_some()
            && verb
                .get(..draft.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(&draft))
        {
            self.composer.set_text(verb);
            self.mark_local_command(self.composer.text());
        } else {
            self.push_notice(NoticeKind::Warning, warning);
        }
    }

    /// A deliberate slash completion can prepare the verb. A verified
    /// picker choice binds just its displayed path until the next Enter.
    pub(in crate::tui) fn mark_directory_command(&mut self, picked: bool) {
        let text = self.composer.text();
        if text
            .split_whitespace()
            .next()
            .is_some_and(|v| v.eq_ignore_ascii_case("/cd"))
            && !text.contains(char::is_control)
            && text.chars().count() <= 32768
        {
            self.mark_local_command(text);
            if let Some(typed) = self.composer.typed_context.as_mut() {
                typed.picked_directory = picked;
            }
        }
    }

    pub(in crate::tui) fn accepts_directory_paste(&self) -> bool {
        self.composer.typed_context.as_ref().is_some_and(|typed| {
            !typed.picked_directory
                && !typed.intent.inline()
                && typed
                    .text
                    .split_whitespace()
                    .next()
                    .is_some_and(|v| v.eq_ignore_ascii_case("/cd"))
                && self
                    .composer
                    .selection()
                    .map_or(self.composer.cursor(), |span| span.start)
                    >= 3
                && typed.intent.matches(self)
        })
    }

    pub(in crate::tui) fn prepare_attachment(&mut self) {
        self.composer.set_text("/attach ");
        self.mark_local_command(self.composer.text());
        self.suppress_repeat = true;
    }

    pub(in crate::tui) fn prepare_reference(&mut self) {
        // An explicit completion can seed the literal verb, never an alias.
        self.composer.set_text("/reference ");
        self.mark_local_command(self.composer.text());
        self.suppress_repeat = true;
    }

    pub(in crate::tui) fn record_context_edit(&mut self, pressed: bool) {
        let prior = self.composer.typed_context.take();
        let chars = self.composer.chars();
        if chars.first() != Some(&'/') {
            return;
        }
        let directory = matches!(chars, ['/', 'c' | 'C', 'd' | 'D', ..])
            && chars.get(3).is_none_or(|c| c.is_whitespace());
        if directory {
            if chars.len() <= 32768
                && (pressed || self.composer.cursor() > 3)
                && prior.is_some_and(|prev| !prev.picked_directory && prev.continues(self))
            {
                self.mark_directory_command(false);
            }
            return;
        }
        if !pressed || chars.len() > 2080 {
            return;
        }
        let text = self.composer.text();
        // Prompt commands share the edit chain, never the consent
        // to read an excerpt or a reference.
        let prefix = [
            VERB,
            "/cd",
            "/init",
            "/review",
            "/attach",
            "/paste-image",
            "/approvals",
            "/update",
            "/undo turn",
            "/redo turn",
        ]
        .iter()
        .any(|verb| {
            verb.get(..text.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(&text))
        });
        if prefix
            || reference(&text)
            || self.native_prompt_command(&text).is_some()
            || text.split_whitespace().next() == Some("/attach")
        {
            if text != "/" && !prior.is_some_and(|prev| prev.continues(self)) {
                return;
            }
        } else if !command(&text) || prior.is_none() && chars.len() > "/context ".len() + 1 {
            return;
        }
        self.mark_local_command(text);
    }

    /// A quoted /cd drill leaves the insertion point just inside the closing
    /// quote. Keep only that exact, previously picked instruction eligible for
    /// another pointer gesture. This never authorizes command execution.
    pub(in crate::tui) fn path_command_id(&self) -> Option<Uuid> {
        if let Some(id) = self.direct_command_id() {
            return Some(id);
        }
        let picked = self.composer.typed_context.as_ref()?;
        let chars = self.composer.chars();
        (self.file_menu.directory
            && picked.picked_directory
            && !picked.intent.inline()
            && picked.intent.matches_text(self)
            && self.composer.cursor() + 1 == chars.len()
            && matches!(chars.last(), Some('\'' | '"'))
            && picked
                .text
                .split_whitespace()
                .next()
                .is_some_and(|verb| verb.eq_ignore_ascii_case("/cd")))
        .then_some(picked.intent.id)
    }

    pub(in crate::tui) fn direct_command_id(&self) -> Option<Uuid> {
        self.composer
            .typed_context
            .as_ref()
            .filter(|typed| !typed.intent.inline() && typed.intent.matches(self))
            .map(|typed| typed.intent.id)
    }

    pub(in crate::tui) fn choose_reference(&mut self) -> Vec<Effect> {
        self.suppress_repeat = true;
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        if !self.workspace_idle(session)
            || !self.composer.reference_origin()
            || self.composer.typed_context.is_some()
            || self.composer.chars().len() > super::DRAFT_LIMIT
        {
            self.push_notice(
                NoticeKind::Warning,
                "Choose a reference from an idle chat draft.",
            );
            return Vec::new();
        }
        let draft = self.composer.text();
        if draft.len() > super::DRAFT_LIMIT || draft.trim_start().starts_with(['/', '!']) {
            self.push_notice(
                NoticeKind::Warning,
                "Choose a reference in a normal draft below 64 KiB.",
            );
            return Vec::new();
        }
        let (popup, selected) = match self.overlay {
            Overlay::Files { selected, .. } => (true, selected),
            Overlay::None => (false, 0),
            _ => return Vec::new(),
        };
        let intent = Intent {
            id: Uuid::new_v4(),
            session,
            epoch: self.transcript_epoch,
            inline: Some(Inline {
                batch: self.pending_files.batch_id(),
                selection: self.composer.selection().map(|span| (span.start, span.end)),
                popup,
            }),
        };
        self.composer.typed_context = Some(Box::new(Typed {
            intent,
            text: Zeroizing::new(draft.clone()),
            picked_directory: false,
        }));
        self.show_excerpt(
            session,
            "",
            Source::Context {
                intent,
                directory: false,
            },
            self.composer.chars().len(),
            selected,
            draft,
        );
        self.resolve_reference()
    }

    pub(super) fn resolve_reference(&mut self) -> Vec<Effect> {
        let Overlay::Excerpt(review) = &mut self.overlay else {
            return Vec::new();
        };
        review.phase = Phase::Reading;
        review.visible = false;
        review.armed = Some(Action::Resolve);
        vec![Effect::Excerpt {
            request: review.ticket.id,
            action: Action::Resolve,
        }]
    }

    pub(super) fn release_reference(&mut self, intent: Intent) {
        if intent.inline()
            && self
                .composer
                .typed_context
                .as_ref()
                .is_some_and(|typed| typed.intent == intent)
        {
            self.composer.typed_context = None;
        }
    }

    pub(in crate::tui) fn request_context(&mut self) -> Vec<Effect> {
        self.suppress_repeat = true;
        let Some(intent) = self
            .composer
            .typed_context
            .as_ref()
            .map(|typed| typed.intent)
            .filter(|intent| intent.matches(self) && self.workspace_idle(intent.session))
        else {
            self.push_notice(NoticeKind::Warning, DIRECT);
            return Vec::new();
        };
        let draft = self.composer.text();
        self.overlay = Overlay::None;
        if reference(&draft) {
            let Some(spec) = reference_spec(&draft) else {
                self.push_notice(NoticeKind::Info, REFERENCE_USAGE);
                return Vec::new();
            };
            let directory = !spec.is_empty() && (!spec.contains('/') || spec.ends_with('/'));
            self.show_excerpt(
                intent.session,
                &spec,
                Source::Context { intent, directory },
                0,
                0,
                draft,
            );
            return self.resolve_reference();
        }
        let Some((directory, path)) = arguments(&draft) else {
            if draft.eq_ignore_ascii_case("/context") {
                self.composer.set_text("/context ");
            }
            self.push_notice(NoticeKind::Info, USAGE);
            return Vec::new();
        };
        self.show_excerpt(
            intent.session,
            &path,
            Source::Context { intent, directory },
            0,
            0,
            draft,
        );
        Vec::new()
    }
}

fn reference_spec(line: &str) -> Option<String> {
    if line.chars().any(char::is_control) {
        return None;
    }
    let (verb, spec) = line.split_once(' ').unwrap_or((line, ""));
    if !verb.eq_ignore_ascii_case(VERB) {
        return None;
    }
    let spec = spec.trim_start_matches(' ');
    if spec.is_empty() {
        return Some(String::new());
    }
    let spec = if spec.starts_with('"') || spec.ends_with('"') {
        spec.strip_prefix('"')?.strip_suffix('"')?
    } else {
        spec
    };
    #[cfg(windows)]
    let spec = &spec.replace('\\', "/");
    if spec.len() > 2048 || !valid_relative(spec.strip_suffix('/').unwrap_or(spec)) {
        return None;
    }
    Some(spec.to_owned())
}
