//! Runs on the blocking pool. Scope is an explicit list of up to 500
//! unarchived primary chats, never a global database search.
use super::{Hit, Scope, DENIED, STALE};
use crate::tui::{
    app,
    editor::{sensitive_line, ProtectedValues},
    export, find, markdown, render,
    state::AppState,
};
use opencode_core::{
    permission::{PermissionAction, PermissionRequester},
    Message, Role,
};
use opencode_storage::repository::{SavedText, SearchBudget, SessionRecord, SqliteRepository};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use uuid::Uuid;
use zeroize::Zeroizing;

const MAX_HITS: usize = 48;
const MAX_CHAT_HITS: usize = 6;
const MAX_CHAT_BYTES: usize = 1 << 20;
const CHECK_FAILED: &str = "Could not check saved messages. Try again.";

pub(in crate::tui) struct Access {
    pub base: Arc<dyn PermissionRequester>,
    pub agent: Arc<dyn PermissionRequester>,
}

impl Access {
    pub fn permits(&self, id: Uuid) -> bool {
        let path = format!("history://{id}");
        [&self.base, &self.agent].iter().all(|policy| {
            !policy.is_explicitly_denied(PermissionAction::Read, "history://search")
                && !policy.is_explicitly_denied(PermissionAction::Read, &path)
        })
    }
}

pub(in crate::tui) struct Request {
    pub path: PathBuf,
    pub owner: SessionRecord,
    pub scope: Scope,
    pub width: usize,
    pub rows: Vec<SessionRecord>,
    pub query: Zeroizing<String>,
    pub selection: Option<Hit>,
    pub access: Access,
    pub cancelled: Arc<AtomicBool>,
    pub protected: ProtectedValues,
}

pub(in crate::tui) enum Answer {
    Matches { hits: Vec<Hit>, limited: bool },
    Checked { messages: Option<Vec<Message>> },
}

fn visible_text<'a>(
    view: &AppState,
    row: &SavedText<'a>,
    width: usize,
) -> Option<std::borrow::Cow<'a, str>> {
    if row
        .text
        .chars()
        .any(|c| !find::safe_character(c) && !matches!(c, '\t' | '\n' | '\r'))
        || row.text.lines().any(sensitive_line)
    {
        return None;
    }
    match row.role {
        Role::User
            if !(export::synthetic_prompt(row.text)
                || view.view.fold_prompts && AppState::would_fold(row.text)) =>
        {
            Some(markdown::search_text(row.text, true))
        }
        Role::Assistant => Some(render::search_body(view, row.text, width, None)),
        _ => None,
    }
}

// Inline Markdown deliberately displays link destinations in ordinary
// chats. A cross-chat snippet must not quote a URL, a path or a pasted
// credential. Clip either side of the match at the nearest such token.
pub(in crate::tui) fn private_word(word: &str) -> bool {
    let word = word.trim_start_matches(['(', '[', '<', '\'', '"', '`']);
    word.contains("://")
        || word.contains("](")
        || word.starts_with(['/', '\\'])
        || word.starts_with("~/")
        || word.starts_with("~\\")
        || word.split_once(':').is_some_and(|(scheme, rest)| {
            !scheme.is_empty()
                && !rest.is_empty()
                && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        })
}

fn excerpt(text: &str, mut matched: std::ops::Range<usize>) -> Option<Zeroizing<String>> {
    let (mut left, mut right, mut at) = (0, text.len(), 0);
    for token in text.split_inclusive(char::is_whitespace) {
        let start = at;
        at += token.len();
        if !private_word(token.trim_end()) {
            continue;
        }
        if at <= matched.start {
            left = at;
        } else if start >= matched.end {
            right = start;
            break;
        } else {
            return None;
        }
    }
    let shown = &text[left..right];
    matched = matched.start - left..matched.end - left;
    let start = shown[..matched.start]
        .char_indices()
        .rev()
        .nth(13)
        .map_or(0, |(offset, _)| offset);
    let end = shown[matched.end..]
        .char_indices()
        .nth(68)
        .map_or(shown.len(), |(offset, _)| matched.end + offset);
    let mut snippet = Zeroizing::new(String::new());
    if start > 0 {
        snippet.push('…');
    }
    for ch in shown[start..end].chars() {
        snippet.push(if ch.is_whitespace() { ' ' } else { ch });
    }
    if end < shown.len() {
        snippet.push('…');
    }
    Some(snippet)
}

fn budget() -> SearchBudget {
    SearchBudget::new(20_000, 8_000_000, 16_000)
}

impl Request {
    fn stopped(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn fresh(&self, owner: &SessionRecord) -> Result<Option<SqliteRepository>, &'static str> {
        if self.stopped() || !self.access.permits(owner.id) {
            return Ok(None);
        }
        SqliteRepository::reviewed_export(&self.path, &self.owner.workspace_path, owner)
            .map_err(|_| CHECK_FAILED)
    }

    fn chat(
        &self,
        repo: &SqliteRepository,
        owner: &SessionRecord,
        remaining: &mut SearchBudget,
        pattern: &find::Pattern,
        view: &AppState,
    ) -> Result<Vec<Hit>, &'static str> {
        let mut hits = Vec::new();
        let mut bodies = Vec::new();
        let mut bytes = 0;
        let complete = repo
            .visit_saved_text(
                owner,
                self.scope.replay,
                None,
                remaining,
                &self.cancelled,
                |row| {
                    bytes += row.text.len();
                    if bytes > MAX_CHAT_BYTES {
                        return false;
                    }
                    // Keep exact neighbors until we have checked credentials
                    // spanning a continuation. The visitor returns newest first.
                    bodies.push(Zeroizing::new(row.text.to_owned()));
                    if hits.len() == MAX_CHAT_HITS || self.protected.contains_diff_value(row.text) {
                        return true;
                    }
                    let Some(shown) = visible_text(view, &row, self.width) else {
                        return true;
                    };
                    let Some(range) = pattern.ranges(&shown).next() else {
                        return true;
                    };
                    let Some(snippet) = excerpt(&shown, range) else {
                        return true;
                    };
                    if !self.protected.contains_diff_value(&shown) {
                        hits.push(Hit {
                            owner: owner.clone(),
                            message: row.message_id,
                            part: row.part_id,
                            role: row.role,
                            created: row.created_at,
                            original: Zeroizing::new(row.text.to_owned()),
                            snippet,
                        });
                    }
                    true
                },
            )
            .map_err(|_| CHECK_FAILED)?;
        if !complete
            || bytes > MAX_CHAT_BYTES
            || remaining.exhausted()
            || hits.is_empty()
            || export::protected_fragments(&self.protected, bodies.iter().rev().map(|s| s.as_str()))
        {
            hits.clear();
        }
        Ok(hits)
    }

    // Use a fresh WAL snapshot for the last check. A row can be replaced
    // without changing the session title, total message count or timestamp.
    fn still_present(&self, repo: &SqliteRepository, hit: &Hit, budget: &mut SearchBudget) -> bool {
        let mut found = false;
        repo.visit_saved_text(
            &hit.owner,
            self.scope.replay,
            Some(hit.message),
            budget,
            &self.cancelled,
            |row| {
                found = row.message_id == hit.message
                    && row.part_id == hit.part
                    && row.created_at == hit.created
                    && row.role == hit.role
                    && row.text == hit.original.as_str();
                false
            },
        )
        .is_ok_and(|ok| ok && found)
    }

    pub fn run(&self) -> Result<Answer, &'static str> {
        if self.query.trim().chars().count() < 2
            || self.protected.contains_diff_value(&self.query)
            || sensitive_line(&self.query)
            || !self.access.permits(self.owner.id)
        {
            return Err(DENIED);
        }
        if self.fresh(&self.owner)?.is_none() {
            return Err(STALE);
        }
        let mut view = AppState::new(&self.scope.workspace);
        view.view = self.scope.view;
        view.mini_replay = self.scope.replay;
        view.mini_quiet = self.scope.quiet;
        let pattern = find::Pattern::new(&self.query);
        let mut remaining = budget();
        if let Some(hit) = &self.selection {
            let repo = self.fresh(&hit.owner)?.ok_or(STALE)?;
            if !self
                .chat(&repo, &hit.owner, &mut remaining, &pattern, &view)?
                .contains(hit)
                || self.stopped()
                || !self.access.permits(hit.owner.id)
            {
                return Err(STALE);
            }
            let messages = if hit.owner.id == self.owner.id
                || hit.owner.model_id != self.owner.model_id
                || repo
                    .get_session_agent(hit.owner.id)
                    .map_err(|_| STALE)?
                    .is_some()
                || !repo
                    .saved_replay_fits(hit.owner.id, self.scope.replay)
                    .map_err(|_| STALE)?
            {
                None
            } else {
                let messages = app::load_replay(&repo, &hit.owner, self.scope.replay)
                    .map_err(|_| CHECK_FAILED)?;
                // Resolve against the exact ordinary replay before leaving
                // the source. A bad projection cannot replace a live draft.
                view.begin_session(&hit.owner, &messages);
                view.transcript_width = self.width;
                if super::locate(&view, hit, &self.query).is_none() {
                    return Err(STALE);
                }
                Some(messages)
            };
            let current = self.fresh(&hit.owner)?.ok_or(STALE)?;
            if !self.still_present(&current, hit, &mut remaining) {
                return Err(STALE);
            }
            return Ok(Answer::Checked { messages });
        }
        let mut hits = Vec::new();
        let mut limited = self.rows.len() == 500;
        for owner in &self.rows {
            if self.stopped() {
                return Err(STALE);
            }
            if remaining.exhausted() || hits.len() >= MAX_HITS {
                limited = true;
                break;
            }
            let Some(repo) = self.fresh(owner)? else {
                continue;
            };
            let rows = self.chat(&repo, owner, &mut remaining, &pattern, &view)?;
            limited |= rows.len() == MAX_CHAT_HITS || remaining.exhausted();
            hits.extend(rows.into_iter().take(MAX_HITS - hits.len()));
        }
        let mut checking = budget();
        let mut verified = Vec::new();
        for hit in hits {
            if let Some(repo) = self.fresh(&hit.owner)? {
                if self.still_present(&repo, &hit, &mut checking) {
                    verified.push(hit);
                }
            }
        }
        Ok(Answer::Matches {
            hits: verified,
            limited,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_match_keeps_unicode_neighbors_and_clips_private_words_on_both_sides() {
        let part = format!(
            "{} https://example.invalid/path 前置 🧭keyword 結果 /private/location {}",
            "before ".repeat(1500),
            "after ".repeat(300)
        );
        let (at, matched) = part.match_indices("🧭keyword").next().unwrap();
        assert!(at > 400);
        let window = excerpt(&part, at..at + matched.len()).unwrap();
        assert_eq!(window.trim(), "前置 🧭keyword 結果");
        let at = part.find("example").unwrap();
        assert!(excerpt(&part, at..at + "example".len()).is_none());
    }
}
