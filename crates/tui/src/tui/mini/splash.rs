//! One explicit terminal launch owns this disclosure. Eligibility never follows
//! a tab, project or new replay after the first native frame. A saved
//! title must match at both ends. A first turn has no title to review
//! until the reply, and only qualifies on a private screen.
use super::{inline, AppState, Event, KeyCode, KeyEventKind, KeyModifiers, Size, Surface};
use crate::tui::{app::Guard, clipboard, saved_search, state::CopyTarget, tabs};
use opencode_core::{Message, MessagePart, Role};
use opencode_storage::repository::SessionRecord;
use ratatui::text::Span;
use std::io::{self, Write};
use uuid::Uuid;
use zeroize::Zeroizing;

const BRAND: &str = "TruongCode Mini";
pub(in crate::tui) type Review = (SessionRecord, Guard);

struct Owner {
    replay: Option<usize>,
    id: Uuid,
    created: i64,
    epoch: u64,
    title: Title,
}

enum Title {
    Saved(blake3::Hash),
    FirstTurn,
}

#[derive(Default)]
pub(in crate::tui) struct Splash {
    pending: bool,
    owner: Option<Owner>,
}

fn title_candidate(title: &str, messages: &[Message], limit: usize) -> bool {
    // A full tail may omit the original prompt. Never fetch hidden content
    // to decide whether a title is the runner's local prompt fallback.
    if messages.len() >= limit || messages.len() > 256 {
        return false;
    }
    let Some(first) = messages.first().filter(|m| m.role == Role::User) else {
        return false;
    };
    let [MessagePart::Text { text }] = first.parts.as_slice() else {
        return false;
    };
    safe_name(title, text)
        && messages.iter().any(|m| {
            m.role == Role::Assistant
                && m.parts
                    .iter()
                    .take(32)
                    .any(|p| matches!(p, MessagePart::Text { text } if !text.is_empty()))
        })
}

/// The same plain-text and fallback checks apply to other explicit
/// disclosures of a window title. The caller verifies the active owner,
/// visible replay and protected values separately.
pub(in crate::tui) fn safe_name(title: &str, text: &str) -> bool {
    if title.is_empty()
        || title.len() > 256
        || title.eq_ignore_ascii_case("untitled")
        || title != tabs::title_text(title)
        || !title
            .chars()
            .all(|c| c.is_alphanumeric() || " ._-".contains(c))
        || title
            .split_whitespace()
            .any(saved_search::scan::private_word)
    {
        return false;
    }
    if text.len() > 16 * 1024 || text.trim().is_empty() || text.contains("~~~") {
        return false;
    }
    // The fallback normalizes whitespace before truncating. Treat any
    // such prefix as private without allocating a second prompt.
    let prefix = text
        .split_whitespace()
        .flat_map(|word| word.chars().chain(std::iter::once(' ')))
        .take(title.chars().count());
    !prefix.eq(title.chars())
}

impl Splash {
    pub(in crate::tui) fn capture(
        state: &AppState,
        row: &SessionRecord,
        messages: &[Message],
    ) -> Self {
        let owner = Some(state.mini_replay.unwrap_or(usize::MAX))
            .filter(|&limit| {
                row.parent_id.is_none()
                    && state.session_id == Some(row.id)
                    && messages.iter().take(257).all(|m| m.session_id == row.id)
                    && title_candidate(&row.title, messages, limit)
            })
            .map(|_| Owner {
                replay: state.mini_replay,
                id: row.id,
                created: row.created_at,
                epoch: state.transcript_epoch,
                title: Title::Saved(blake3::hash(row.title.as_bytes())),
            });
        Self {
            pending: true,
            owner,
        }
    }

    pub(in crate::tui) fn starting_chat(state: &AppState, row: &SessionRecord) -> Self {
        let owner = (row.parent_id.is_none()
            && state.session_id == Some(row.id)
            && row.title.is_empty()
            && state.transcript.is_empty())
        .then_some(Owner {
            replay: state.mini_replay,
            id: row.id,
            created: row.created_at,
            epoch: state.transcript_epoch,
            title: Title::FirstTurn,
        });
        Self {
            pending: false,
            owner,
        }
    }

    fn command(&self, state: &AppState, (row, guard): &Review) -> Option<Zeroizing<String>> {
        let owner = self.owner.as_ref()?;
        if row.id != owner.id
            || state.session_id != Some(owner.id)
            || row.created_at != owner.created
            || row.parent_id.is_some()
            || state.transcript_epoch != owner.epoch
            || state.mini_replay != owner.replay
            || state.mini_replay == Some(0)
            || state.worker_parent.is_some()
            || row.title != state.session_title
            || row.title.len() > 256
            || matches!(&owner.title, Title::Saved(hash) if blake3::hash(row.title.as_bytes()) != *hash)
            || !guard.automatic(&row.title)
            || !guard.allows_attachment(&row.title)
        {
            return None;
        }
        clipboard::checked(state, CopyTarget::Resume, guard).ok()
    }

    pub(in crate::tui) fn exit_lines<'a>(
        &self,
        state: &AppState,
        size: Size,
        review: &Review,
        first_prompt: impl FnOnce() -> Option<&'a str>,
    ) -> Option<Zeroizing<String>> {
        let command = self.command(state, review)?;
        let label = match self.owner.as_ref()?.title {
            Title::Saved(_) => state.session_title.as_str(),
            Title::FirstTurn => {
                let prompt = first_prompt()?;
                if safe_name(&state.session_title, prompt) {
                    &state.session_title
                } else {
                    "New session"
                }
            }
        };
        let brand = if state.mini_replay.is_some() {
            BRAND
        } else {
            "TruongCode"
        };
        let title = format!("{brand} - {label}");
        if size.height < 3
            || !fits(&command, size)
            || !fits(&title, size)
            || !review.1.automatic(&title)
            || !review.1.automatic(&command)
        {
            return None;
        }
        Some(Zeroizing::new(format!("{title}\n{}\n", command.as_str())))
    }

    pub(super) fn entry(
        &mut self,
        state: &AppState,
        size: Size,
        review: impl FnOnce() -> Option<Review>,
    ) -> String {
        if !std::mem::take(&mut self.pending) {
            return String::new();
        }
        let (brand, separator) = if state.ascii_mini() {
            ("[T] TruongCode Mini", " - ")
        } else {
            (BRAND, " · ")
        };
        if self.owner.is_some() {
            if let Some(reviewed) = review() {
                if self.command(state, &reviewed).is_some() {
                    let header = format!("{brand}{separator}{}", state.session_title);
                    if fits(&header, size) && reviewed.1.automatic(&header) {
                        return format!("{header}\r\n");
                    }
                }
            }
            self.owner = None;
        }
        format!("{brand}\r\n")
    }
}

fn fits(text: &str, size: Size) -> bool {
    Span::raw(text).width() <= usize::from(size.width.saturating_sub(2))
}

#[cfg(test)]
#[test]
fn mini_splash_requires_complete_plain_replay_and_rejects_prompt_derived_titles() {
    let id = Uuid::new_v4();
    let prompt = format!("  Normalize\n  tabs\tbefore  {}", "private ".repeat(40));
    let messages = [
        Message::text(id, Role::User, &prompt, 1),
        Message::text(id, Role::Assistant, "visible", 2),
    ];
    assert!(title_candidate("Résumé 中文", &messages, 10));
    assert!(!title_candidate("Résumé 中文", &messages, 2));
    assert!(!title_candidate("Résumé 中文", &messages[..1], 10));
    assert!(!title_candidate("Résumé 中文", &messages[1..], 10));
    let fallback: String = prompt
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(60)
        .collect();
    for title in [
        fallback.trim(),
        "Normalize tabs",
        "untitled",
        "!!",
        "jobs\nready",
        "file/subdir",
        "a\u{2066}b",
        "a\u{1b}[C",
        "a  b",
    ] {
        assert!(!title_candidate(title, &messages, 10), "{title:?}");
    }
    let mut attached = messages;
    attached[0]
        .parts
        .push(MessagePart::image("image/png", "", None));
    assert!(!title_candidate("Résumé 中文", &attached, 10));
}

pub(in crate::tui) fn confirming_key(state: &AppState, event: &Event) -> bool {
    let Event::Key(key) = event else {
        return false;
    };
    state.quit_armed
        && key.kind == KeyEventKind::Press
        && ((key.code == KeyCode::Esc && key.modifiers.is_empty())
            || (matches!(key.code, KeyCode::Char('c' | 'C'))
                && key.modifiers == KeyModifiers::CONTROL))
}

impl Surface {
    fn showing_splash(&self, state: &AppState, size: Size) -> bool {
        !self.splash.pending
            && self.splash.owner.is_some()
            && self.primary
            && self.last.is_some()
            && self.size == Some(size)
            && self.eligible(state, size)
    }

    pub(in crate::tui) fn confirming_exit(&self, state: &AppState, event: &Event) -> bool {
        confirming_key(state, event)
            && self
                .size
                .is_some_and(|size| self.showing_splash(state, size))
    }

    pub(in crate::tui) fn finish_splash(
        &mut self,
        output: &mut impl Write,
        state: &AppState,
        size: Size,
        review: &Review,
    ) -> io::Result<()> {
        if !self.showing_splash(state, size) {
            return Ok(());
        }
        let Some(command) = std::mem::take(&mut self.splash).command(state, review) else {
            return Ok(());
        };
        if !fits(&command, size) {
            return Ok(());
        }
        let separator = if state.ascii_mini() { " - " } else { " · " };
        let titled = format!("{}{separator}{}", state.session_title, command.as_str());
        let line = if fits(&titled, size) && review.1.automatic(&titled) {
            titled.as_str()
        } else {
            command.as_str()
        };
        // The outer guard clears the next line when it retires the footer.
        output.write_all(format!("{}{line}\r\n", inline::ERASE).as_bytes())?;
        output.flush()
    }
}
