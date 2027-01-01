//! Runs on the blocking pool. Scope is an explicit list of up to 500
//! unarchived primary chats, never a global database search.
use super::{Cursor, Hit, Scope, Window, DENIED, STALE};
use crate::tui::{
    app,
    editor::{sensitive_line, ProtectedValues},
    export, find, markdown, render,
    state::AppState,
};
use opencode_core::{
    permission::{PermissionAction, PermissionRequester, PermissionRule},
    Message, Role,
};
use opencode_storage::repository::{
    ApprovalReview, SavedText, SearchBudget, SessionRecord, SqliteRepository,
};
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

/// A page belongs to one live history, query and permission context.
/// The private panel drops this on any edit, dismissal or layout reset.
pub(in crate::tui) struct Review {
    pub watch: SqliteRepository,
    pub revision: (i64, u64),
    pub approvals: ApprovalReview,
    pub rules: Vec<PermissionRule>,
    pub live: Vec<Uuid>,
    pub path: PathBuf,
    pub owner: SessionRecord,
    pub scope: Scope,
    pub width: usize,
    pub query: Zeroizing<String>,
    pub access: Access,
    pub protected: ProtectedValues,
}

pub(in crate::tui) struct Request {
    pub review: Review,
    pub rows: Vec<(usize, SessionRecord)>,
    pub window: Window,
    pub current: Cursor,
    pub selection: Option<Hit>,
    pub cancelled: Arc<AtomicBool>,
}

pub(in crate::tui) enum Answer {
    Matches {
        hits: Vec<Hit>,
        limited: bool,
        older: Option<Cursor>,
    },
    Checked {
        messages: Option<Vec<Message>>,
    },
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
        if self.stopped() || !self.review.access.permits(owner.id) {
            return Ok(None);
        }
        SqliteRepository::reviewed_export(
            &self.review.path,
            &self.review.owner.workspace_path,
            owner,
        )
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
                self.review.scope.replay,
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
                    if hits.len() == MAX_CHAT_HITS
                        || self.review.protected.contains_diff_value(row.text)
                    {
                        return true;
                    }
                    let Some(shown) = visible_text(view, &row, self.review.width) else {
                        return true;
                    };
                    let Some(range) = pattern.ranges(&shown).next() else {
                        return true;
                    };
                    let Some(snippet) = excerpt(&shown, range) else {
                        return true;
                    };
                    if !self.review.protected.contains_diff_value(&shown) {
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
            || export::protected_fragments(
                &self.review.protected,
                bodies.iter().rev().map(|s| s.as_str()),
            )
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
            self.review.scope.replay,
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
        if self.review.query.trim().chars().count() < 2
            || self
                .review
                .protected
                .contains_diff_value(&self.review.query)
            || sensitive_line(&self.review.query)
            || !self.review.access.permits(self.review.owner.id)
        {
            return Err(DENIED);
        }
        if self.review.watch.saved_search_revision().ok() != Some(self.review.revision)
            || self.fresh(&self.review.owner)?.is_none()
        {
            return Err(STALE);
        }
        let mut view = AppState::new(&self.review.scope.workspace);
        view.view = self.review.scope.view;
        view.mini_replay = self.review.scope.replay;
        view.mini_quiet = self.review.scope.quiet;
        let pattern = find::Pattern::new(&self.review.query);
        let mut remaining = budget();
        if let Some(hit) = &self.selection {
            let repo = self.fresh(&hit.owner)?.ok_or(STALE)?;
            if !self
                .chat(&repo, &hit.owner, &mut remaining, &pattern, &view)?
                .contains(hit)
                || self.stopped()
                || !self.review.access.permits(hit.owner.id)
            {
                return Err(STALE);
            }
            let messages = if hit.owner.id == self.review.owner.id
                || hit.owner.model_id != self.review.owner.model_id
                || repo
                    .get_session_agent(hit.owner.id)
                    .map_err(|_| STALE)?
                    .is_some()
                || !repo
                    .saved_replay_fits(hit.owner.id, self.review.scope.replay)
                    .map_err(|_| STALE)?
            {
                None
            } else {
                let messages = app::load_replay(&repo, &hit.owner, self.review.scope.replay)
                    .map_err(|_| CHECK_FAILED)?;
                // Resolve against the exact ordinary replay before leaving
                // the source. A bad projection cannot replace a live draft.
                view.begin_session(&hit.owner, &messages);
                view.transcript_width = self.review.width;
                if super::locate(&view, hit, &self.review.query).is_none() {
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
        let mut older = self.window.cursor(self.window.roots.len(), None);
        let mut limited = false;
        let mut scanned = false;
        for &(slot, ref owner) in &self.rows {
            if self.stopped() {
                return Err(STALE);
            }
            let after = self.current.after.filter(|_| slot == self.current.slot);
            let Some(repo) = self.fresh(owner)? else {
                if after.is_some() {
                    return Err(STALE);
                }
                continue;
            };
            let rows = self.chat(&repo, owner, &mut remaining, &pattern, &view)?;
            if remaining.exhausted() {
                // An incomplete chat never yields hits. Retry it on a fresh
                // budget unless it already consumed an entire page alone.
                older = self
                    .window
                    .cursor(if scanned { slot } else { slot + 1 }, None);
                limited = true;
                break;
            }
            scanned = true;
            // Compute the same six candidates before resuming a split chat.
            // An aggregate limit must neither lose hit 49 nor expose hit 7
            // in a single chat. Recheck all the usual privacy filters first.
            let start = match after {
                Some(boundary) => {
                    rows.iter()
                        .position(|hit| (hit.message, hit.part) == boundary)
                        .ok_or(STALE)?
                        + 1
                }
                None => 0,
            };
            let room = MAX_HITS - hits.len();
            let split = rows.len() - start > room;
            limited |= rows.len() == MAX_CHAT_HITS;
            hits.extend(rows.into_iter().skip(start).take(room));
            if hits.len() == MAX_HITS {
                // Advance by the raw slot, before visibility filtering. Hidden
                // roots count exactly like ordinary roots with no matches.
                older = if split {
                    self.window
                        .cursor(slot, hits.last().map(|hit| (hit.message, hit.part)))
                } else {
                    self.window.cursor(slot + 1, None)
                };
                break;
            }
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
        if let Some(boundary) = older.and_then(|cursor| cursor.after) {
            if verified.last().map(|hit| (hit.message, hit.part)) != Some(boundary) {
                return Err(STALE);
            }
        }
        Ok(Answer::Matches {
            hits: verified,
            limited: limited || older.is_some(),
            older,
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
