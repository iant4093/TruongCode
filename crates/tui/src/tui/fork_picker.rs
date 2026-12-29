//! A local fork picker. The selected prompt is restored as an unsent draft,
//! never queued or replayed as a command. No media bytes live in the picker.
use std::{fmt, sync::Arc};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::{Message, MessagePart, Role};
use opencode_storage::history::{starts_turn, ForkReview};
use uuid::Uuid;

use super::{
    editor::ProtectedValues,
    find::timeline::Page,
    state::{AppState, Effect, NoticeKind, Overlay},
};

pub(super) const STALE: &str = "This chat changed. Reopen Fork to review the current prompts.";
pub(super) const BUSY: &str =
    "Finish the active turn and restore any queued prompts before forking.";
pub(super) const INVALID: &str = "This prompt cannot be safely restored. Choose another prompt.";
const LIMIT: usize = 200;
const FILTER: &str = "Use a single line of up to 128 characters.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Open { slash: bool },
    Preview(Uuid),
    Confirm(Uuid),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Row {
    pub(super) before: Option<Uuid>,
    pub(super) number: usize,
    pub(super) label: String,
    pub(super) files: usize,
    pub(super) available: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Preview {
    pub(super) before: Option<Uuid>,
    pub(super) number: usize,
    pub(super) text: Arc<str>,
    pub(super) files: Vec<String>,
}

/// Only the text and safe labels already displayed on this page.
/// Storage supplies and validates the actual files again on each gesture.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Reuse {
    shown: Preview,
    pub(super) page: Page,
    pub(super) confirming: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Picker {
    pub(super) session: Uuid,
    pub(super) review: ForkReview,
    pub(super) command: Option<String>,
    pub(super) query: String,
    pub(super) rows: Arc<[Row]>,
    pub(super) matches: Vec<usize>,
    pub(super) selected: usize,
    pub(super) limited: bool,
    pub(super) visible: bool,
    pub(super) page: usize,
    pub(super) offset: usize,
    pub(super) height: usize,
    pub(super) preview: Option<Preview>,
    // This ticket is useful only to the issuing host. It identifies a
    // cancelled, saved prompt whose other recovery option is still a fork.
    pub(super) interruption: Option<Uuid>,
    pub(super) undo: Option<Page>,
    pub(super) origin: Option<super::app::ReuseOrigin>,
    pub(super) reuse: Option<Reuse>,
    pub(super) armed: Option<Action>,
    pub(super) warning: Option<&'static str>,
}

impl fmt::Debug for Picker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ForkPicker")
            .field("rows", &self.rows.len())
            .finish_non_exhaustive()
    }
}

pub(super) fn unsafe_character(c: char) -> bool {
    c.is_control() && !matches!(c, '\n' | '\t')
        || matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}')
}

pub(super) fn editable_text(text: &str) -> bool {
    text.len() <= 64 * 1024
        && text.lines().count() <= 1000
        && !text.chars().any(unsafe_character)
        && !text.trim_start().starts_with(['/', '!'])
        && !opencode_core::agent::contains_background_result(text)
}

pub(super) fn prompt_text(
    message: &Message,
    protected: &ProtectedValues,
) -> Result<String, &'static str> {
    if !starts_turn(message) {
        return Err(INVALID);
    }
    let mut text = String::new();
    for part in &message.parts {
        match part {
            MessagePart::Text { text: part } => {
                if text.len() + part.len() > 64 * 1024 {
                    return Err(INVALID);
                }
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(part);
            }
            MessagePart::Image { .. }
            | MessagePart::Document { .. }
            | MessagePart::Recording { .. } => {}
            _ => return Err(INVALID),
        }
    }
    let text = text.replace("\r\n", "\n");
    if !editable_text(&text) || protected.contains(&text) {
        return Err(INVALID);
    }
    Ok(text)
}

impl Picker {
    pub(super) fn new(
        session: Uuid,
        review: ForkReview,
        messages: &[Message],
        command: Option<String>,
        mini: Option<usize>,
        protected: &ProtectedValues,
    ) -> Self {
        let mut rows = vec![Row {
            before: None,
            number: 0,
            label: "Full session".into(),
            files: 0,
            available: true,
        }];
        let mut number = messages.iter().filter(|m| starts_turn(m)).count();
        let mut remaining = mini.unwrap_or(usize::MAX);
        for message in messages.iter().rev() {
            if matches!(message.role, Role::User | Role::Assistant) {
                if remaining == 0 {
                    break;
                }
                remaining -= 1;
            }
            if !starts_turn(message) {
                continue;
            }
            if rows.len() > LIMIT {
                break;
            }
            let prompt = prompt_text(message, protected);
            let available = prompt.is_ok();
            let label = match prompt {
                Err(_) => "Unavailable prompt".to_owned(),
                Ok(text) if text.trim().is_empty() => "Attachments only".to_owned(),
                Ok(text) => text
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(240)
                    .collect(),
            };
            let files = message
                .parts
                .iter()
                .filter(|part| {
                    matches!(
                        part,
                        MessagePart::Image { .. }
                            | MessagePart::Document { .. }
                            | MessagePart::Recording { .. }
                    )
                })
                .count();
            rows.push(Row {
                before: Some(message.id),
                number,
                label,
                files,
                available,
            });
            number = number.saturating_sub(1);
        }
        Self {
            session,
            review,
            command,
            query: String::new(),
            matches: (0..rows.len()).collect(),
            rows: rows.into(),
            selected: 0,
            limited: number > 0,
            visible: false,
            page: 1,
            offset: 0,
            height: 0,
            preview: None,
            interruption: None,
            undo: None,
            origin: None,
            reuse: None,
            armed: None,
            warning: None,
        }
    }

    pub(super) fn current(&self) -> Option<&Row> {
        self.matches
            .get(self.selected)
            .and_then(|&index| self.rows.get(index))
    }

    pub(super) fn offer_reuse(&mut self, preview: &Preview) {
        self.reuse = Some(Reuse {
            shown: preview.clone(),
            page: Page::default(),
            confirming: false,
        });
    }

    pub(super) fn confirming_reuse(&self) -> bool {
        self.reuse.as_ref().is_some_and(|offer| offer.confirming)
    }

    pub(super) fn reuse_ready(&self) -> bool {
        self.visible
            && self.armed.is_none()
            && self.interruption.is_none()
            && self.undo.is_none()
            && self.warning.is_none()
            && self.origin.is_some()
            && self.reuse.as_ref().is_some_and(|offer| {
                offer.page.complete()
                    && offer.page.top == self.offset
                    && self.preview.as_ref() == Some(&offer.shown)
                    && self
                        .current()
                        .is_some_and(|row| row.available && row.before == offer.shown.before)
            })
    }

    pub(super) fn reset(&mut self, warning: Option<&'static str>) {
        if warning == Some(INVALID) {
            // A credential may have been saved since the list was opened.
            if let Some(&index) = self.matches.get(self.selected) {
                if let Some(row) = Arc::make_mut(&mut self.rows).get_mut(index) {
                    row.available = false;
                    row.label = "Unavailable prompt".into();
                }
            }
        }
        self.visible = false;
        self.armed = None;
        self.warning = warning;
        self.preview = None;
        self.reuse = None;
        self.interruption = None;
        self.undo = None;
        self.offset = 0;
    }

    pub(super) fn edit(&mut self, paste: Option<&str>) {
        if self.preview.is_some() {
            self.reset(Some("Paste ignored. Review the prompt again."));
            return;
        }
        self.reset(None);
        if let Some(text) = paste {
            if text.len() > 512
                || self.query.chars().count() + text.chars().count() > 128
                || text.chars().any(|c| c.is_control() || unsafe_character(c))
            {
                self.warning = Some(FILTER);
                return;
            }
            self.query.push_str(text);
        } else {
            self.query.pop();
        }
        self.selected = 0;
        let query = self.query.trim().to_lowercase();
        let number = query
            .strip_prefix('#')
            .and_then(|s| s.parse::<usize>().ok());
        self.matches = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                let matched = match number {
                    Some(n) => row.before.is_some() && row.number == n,
                    None => row.label.to_lowercase().contains(&query),
                };
                matched.then_some(index)
            })
            .collect();
    }

    pub(super) fn navigate(&mut self, key: KeyCode) {
        self.armed = None;
        self.visible = false;
        let (cursor, max) = if self.preview.is_some() {
            (&mut self.offset, self.height.saturating_sub(self.page))
        } else {
            (&mut self.selected, self.matches.len().saturating_sub(1))
        };
        *cursor = match key {
            KeyCode::Up | KeyCode::BackTab => cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Tab => cursor.saturating_add(1).min(max),
            KeyCode::PageUp => cursor.saturating_sub(self.page),
            KeyCode::PageDown => cursor.saturating_add(self.page).min(max),
            KeyCode::Home => 0,
            KeyCode::End => max,
            _ => *cursor,
        };
    }
}

impl AppState {
    pub(super) fn fork_picker(&mut self, slash: bool) -> Vec<Effect> {
        self.suppress_repeat = true;
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        if !self.workspace_idle(session) || self.queued().is_some() {
            self.push_notice(NoticeKind::Warning, BUSY);
            return Vec::new();
        }
        if slash
            && (self.has_files()
                || self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
                || self.composer.chars().iter().any(|c| c.is_control()))
        {
            self.push_notice(
                NoticeKind::Warning,
                "Use Ctrl+X B to keep this draft and its files in the source chat.",
            );
            return Vec::new();
        }
        vec![Effect::ForkPicker {
            session,
            action: Action::Open { slash },
        }]
    }

    pub(super) fn fork_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Overlay::Fork(menu) = &mut self.overlay else {
            return Vec::new();
        };
        let plain = key.modifiers.is_empty();
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let press = key.kind == KeyEventKind::Press;
        if plain && key.code == KeyCode::Esc || ctrl && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            self.close_overlay();
            self.refresh_completion_overlay();
            self.suppress_repeat = true;
            return Vec::new();
        }
        if plain
            && matches!(
                key.code,
                KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::PageUp
                    | KeyCode::PageDown
                    | KeyCode::Home
                    | KeyCode::End
                    | KeyCode::Tab
            )
        {
            menu.navigate(key.code);
        } else if key.code == KeyCode::BackTab {
            menu.navigate(KeyCode::BackTab);
        } else if plain && key.code == KeyCode::Backspace {
            if let Some(offer) = menu.reuse.as_mut().filter(|offer| offer.confirming) {
                offer.confirming = false;
                menu.visible = false;
            } else if menu.undo.take().is_some() {
                menu.visible = false;
                menu.armed = None;
                menu.offset = 0;
            } else if menu.preview.is_some() {
                menu.reset(None);
            } else {
                menu.edit(None);
            }
        } else if menu.preview.is_none() && ctrl && matches!(key.code, KeyCode::Char('u' | 'U')) {
            menu.query.clear();
            menu.edit(None);
        } else if menu.preview.is_none()
            && (plain || key.modifiers == KeyModifiers::SHIFT)
            && matches!(key.code, KeyCode::Char(_))
        {
            if let KeyCode::Char(ch) = key.code {
                menu.edit(Some(&ch.to_string()));
            }
        } else if press
            && menu.visible
            && menu.warning != Some(FILTER)
            && menu.undo.is_none()
            && !menu.confirming_reuse()
        {
            if menu.interruption.is_some()
                && menu.preview.is_some()
                && ctrl
                && matches!(key.code, KeyCode::Char('u' | 'U'))
            {
                menu.undo = Some(Page::default());
                menu.offset = 0;
                menu.visible = false;
                menu.armed = None;
                self.suppress_repeat = true;
                return Vec::new();
            }
            let action =
                if menu.preview.is_some() && ctrl && matches!(key.code, KeyCode::Char('y' | 'Y')) {
                    Action::Confirm(Uuid::new_v4())
                } else if menu.preview.is_none() && plain && key.code == KeyCode::Enter {
                    let Some(row) = menu.current() else {
                        return Vec::new();
                    };
                    if !row.available {
                        menu.reset(Some(INVALID));
                        return Vec::new();
                    }
                    Action::Preview(Uuid::new_v4())
                } else {
                    return Vec::new();
                };
            menu.visible = false;
            menu.armed = Some(action);
            self.suppress_repeat = true;
            return vec![Effect::ForkPicker {
                session: menu.session,
                action,
            }];
        }
        Vec::new()
    }
}
