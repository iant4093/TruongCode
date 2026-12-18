//! Navigation is local to the displayed transcript. Never reload hidden mini
//! history, inspect prompt drafts, or forward search text to a provider.
use super::{
    sessions::validate_session_title,
    state::{AppState, Effect, NoticeKind, Overlay, TranscriptEntry},
};

const QUERY_LIMIT: usize = 256;

impl TranscriptEntry {
    pub(super) fn searchable_text(&self) -> (&'static str, &str) {
        match self {
            Self::User { text } => ("You", text),
            Self::Assistant { text, .. } => ("Reply", text),
            Self::Reasoning { text, .. } => ("Thought", text),
            Self::Compaction { summary } => ("Summary", summary),
            Self::Notice { text, .. } => ("Notice", text),
            // Never include raw arguments, binary attachments, or hidden output.
            Self::Tool(card) => ("Tool", &card.name),
        }
    }
}

impl AppState {
    pub(super) fn typed_navigation(&mut self) -> Option<Vec<Effect>> {
        let draft = self.composer.text();
        let (name, args) = draft.strip_prefix('/')?.split_once(char::is_whitespace)?;
        if !self
            .commands
            .iter()
            .any(|row| row.is_builtin() && row.name.eq_ignore_ascii_case(name))
        {
            return None;
        }
        match name.to_ascii_lowercase().as_str() {
            "find" | "timeline" => {
                self.composer.clear();
                self.open_navigation(name.eq_ignore_ascii_case("timeline"), args.trim());
            }
            "rename" => {
                if self.worker_parent.is_some() {
                    self.worker_notice();
                } else if let Some(id) = self.session_id {
                    match validate_session_title(args) {
                        Ok(title) if !title.chars().any(char::is_control) => {
                            self.composer.clear();
                            self.overlay = Overlay::None;
                            return Some(vec![Effect::RenameSession { id, title }]);
                        }
                        Ok(_) => self
                            .push_notice(NoticeKind::Warning, "Use a single line for the title."),
                        Err(e) => self.push_notice(NoticeKind::Warning, e.message()),
                    }
                } else {
                    self.push_notice(NoticeKind::Warning, "Open a chat before renaming it.");
                }
            }
            _ => return None,
        }
        Some(Vec::new())
    }

    pub(super) fn open_parent(&mut self) -> Vec<Effect> {
        if let Some(id) = self.worker_parent {
            if !self.busy && !self.cancelling {
                return vec![Effect::LoadSession(id)];
            }
            self.push_notice(NoticeKind::Warning, "Wait for the turn to finish first.");
        } else {
            self.push_notice(NoticeKind::Info, "This chat has no parent.");
        }
        Vec::new()
    }

    pub(super) fn open_navigation(&mut self, prompts_only: bool, query: &str) {
        let query: String = query
            .chars()
            .filter(|ch| !ch.is_control())
            .take(QUERY_LIMIT)
            .collect();
        let needle = query.to_lowercase();
        let matches = self
            .transcript
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(index, entry)| {
                if prompts_only && !matches!(entry, TranscriptEntry::User { .. }) {
                    return None;
                }
                (needle.is_empty() || entry.searchable_text().1.to_lowercase().contains(&needle))
                    .then_some(index)
            })
            .collect();
        self.overlay = Overlay::Navigation {
            prompts_only,
            query,
            matches,
            selected: 0,
        };
    }

    pub(super) fn edit_navigation(&mut self, input: Option<&str>) {
        let Overlay::Navigation {
            prompts_only,
            query,
            ..
        } = &self.overlay
        else {
            return;
        };
        let mut next = query.clone();
        if let Some(text) = input {
            next.extend(text.chars().filter(|ch| !ch.is_control()).take(QUERY_LIMIT));
        } else {
            next.pop();
        }
        self.open_navigation(*prompts_only, &next);
    }

    pub(super) fn jump_to_entry(&mut self, index: usize) {
        if index >= self.transcript.len() {
            return;
        }
        self.overlay = Overlay::None;
        self.selected_tool = None;
        self.follow_latest = false;
        self.navigation_cursor = Some(index);
        self.pending_jump = Some(index);
        self.scroll_back = 0;
    }

    pub(super) fn adjacent_prompt(&mut self, forward: bool) {
        let cursor = if self.follow_latest {
            None
        } else {
            self.navigation_cursor
        };
        let mut prompts =
            self.transcript.iter().enumerate().filter_map(|(i, entry)| {
                matches!(entry, TranscriptEntry::User { .. }).then_some(i)
            });
        if forward {
            if let Some(index) = cursor.and_then(|i| prompts.find(|&n| n > i)) {
                self.jump_to_entry(index);
            } else {
                self.follow_latest();
            }
        } else if let Some(index) = prompts.rfind(|&n| n < cursor.unwrap_or(usize::MAX)) {
            self.jump_to_entry(index);
        }
    }
}
