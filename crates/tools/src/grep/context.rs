//! Nonmatching lines belong to a single visible hit. Keep each complete
//! group together when trimming a page. No content escapes the per-file
//! collector until the binary and source identity checks have succeeded.
use super::{GrepArgs, OutputMode, ToolError, LINE_ELLIPSIS};
use crate::truncate::MAX_TOOL_OUTPUT_BYTES;
use std::collections::VecDeque;

pub(super) const MAX_CONTEXT: usize = 10;

#[derive(Clone, Copy)]
pub(super) struct Surrounding {
    pub before: usize,
    pub after: usize,
}

impl Surrounding {
    pub(super) fn new(args: &GrepArgs) -> Result<Self, ToolError> {
        let context = args.context.unwrap_or_default();
        let before = args.before_context.unwrap_or(context);
        let after = args.after_context.unwrap_or(context);
        let max = before.max(after).max(context);
        if max > MAX_CONTEXT {
            return Err(ToolError::InvalidInput(format!(
                "context, before_context and after_context must be between 0 and {MAX_CONTEXT}"
            )));
        }
        if max > 0 && args.output_mode != OutputMode::Content {
            return Err(ToolError::InvalidInput(
                "Context lines require output_mode=content".into(),
            ));
        }
        Ok(Self { before, after })
    }
}

struct Line {
    number: u64,
    text: String,
}

impl Line {
    fn render(&self, path: &str) -> String {
        format!("{path}-{}- {}", self.number, self.text)
    }
}

struct Group {
    before: VecDeque<Line>,
    hit: Line,
    after: Vec<Line>,
}

impl Group {
    fn render(self, path: &str) -> String {
        let hit = format!("{path}:{}: {}", self.hit.number, self.hit.text);
        if self.before.is_empty() && self.after.is_empty() {
            return hit;
        }
        let mut before: VecDeque<_> = self.before.iter().map(|line| line.render(path)).collect();
        let mut after: Vec<_> = self.after.iter().map(|line| line.render(path)).collect();
        let mut bytes = hit.len()
            + before
                .iter()
                .chain(&after)
                .map(|line| line.len() + 1)
                .sum::<usize>();
        // Reserve a continuation and the omission marker. Prefer lines
        // closest to the hit, trimming both sides if a group alone is huge.
        const OMITTED: &str = "(Some context omitted to fit this match.)";
        let mut omitted = false;
        while bytes > MAX_TOOL_OUTPUT_BYTES - 80 - OMITTED.len() - 1 {
            let farthest = if before.len() > after.len() {
                before.pop_front()
            } else {
                after.pop()
            };
            let Some(line) = farthest else {
                break;
            };
            bytes -= line.len() + 1;
            omitted = true;
        }
        if omitted {
            after.push(OMITTED.to_owned());
        }
        before
            .into_iter()
            .chain(std::iter::once(hit))
            .chain(after)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub(super) struct Snippets {
    surrounding: Surrounding,
    pending: VecDeque<Line>,
    groups: Vec<Group>,
}

impl Snippets {
    pub(super) fn new(surrounding: Surrounding) -> Self {
        Self {
            surrounding,
            pending: VecDeque::new(),
            groups: Vec::new(),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.groups.len()
    }

    pub(super) fn context(&mut self, number: u64, bytes: &[u8], width: usize) {
        let raw = String::from_utf8_lossy(bytes);
        let text = raw.trim_end_matches(['\r', '\n']);
        let text = match text.char_indices().nth(width) {
            Some((end, _)) => format!("{}{LINE_ELLIPSIS}", &text[..end]),
            None => text.to_owned(),
        };
        let line = Line { number, text };
        // A line shared by two hits is emitted by the searcher only
        // once. Attach it to an earlier visible match when possible.
        // On another page that match is absent, so the same line may
        // serve as leading context for the next visible match.
        if let Some(group) = self.groups.last_mut() {
            if number > group.hit.number
                && number - group.hit.number <= self.surrounding.after as u64
            {
                group.after.push(line);
                return;
            }
        }
        if self.surrounding.before > 0 {
            if self.pending.len() == self.surrounding.before {
                self.pending.pop_front();
            }
            self.pending.push_back(line);
        }
    }

    pub(super) fn hit(&mut self, number: u64, text: String) {
        let mut before = std::mem::take(&mut self.pending);
        // A gap between context callbacks may be arbitrarily long.
        before.retain(|line| {
            line.number < number && number - line.number <= self.surrounding.before as u64
        });
        self.groups.push(Group {
            before,
            hit: Line { number, text },
            after: Vec::new(),
        });
    }

    pub(super) fn render(self, path: &str) -> impl Iterator<Item = String> + '_ {
        self.groups.into_iter().map(move |group| group.render(path))
    }
}
