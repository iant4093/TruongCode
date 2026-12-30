//! Hints for explicitly chosen workers in a single submitted prompt.
use super::{AgentMode, AgentRunner, ToolDefinition, SUBAGENT_TOOL_NAME};
use std::{
    ops::Range,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

pub(super) struct Selection {
    prompt: Box<str>,
    names: Vec<String>,
    claimed: AtomicBool,
}

impl AgentRunner {
    /// Identify worker tokens explicitly selected in the composer, by UTF-8
    /// byte range. Apply to a per-turn clone. This only annotates an existing
    /// built-in tool. It never requests, grants or starts delegation.
    pub fn with_worker_mentions(mut self, prompt: &str, spans: Vec<Range<usize>>) -> Self {
        let mut names = Vec::new();
        for span in spans.into_iter().take(64) {
            let Some(name) = prompt.get(span.clone()).and_then(|s| s.strip_prefix('@')) else {
                continue;
            };
            if name.is_empty()
                || name.len() > 32
                || !name.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')
                })
                || !prompt[..span.start]
                    .chars()
                    .next_back()
                    .is_none_or(|c| c.is_whitespace() || c == '\u{feff}')
                || prompt[span.end..]
                    .starts_with(|ch: char| ch.is_alphanumeric() || matches!(ch, '-' | '_'))
                || names.iter().any(|prior| prior == name)
                || !self.can_mention_worker(name)
            {
                continue;
            }
            names.push(name.to_owned());
        }
        self.worker_mentions = (!names.is_empty()).then(|| {
            Arc::new(Selection {
                prompt: prompt.into(),
                names,
                claimed: AtomicBool::new(false),
            })
        });
        self
    }
}

impl Selection {
    // Shared by per-turn clones. Even identical text on a subsequent run has
    // no selection unless the composer explicitly hands it over again.
    pub(super) fn claim(&self, prompt: Option<&str>) -> bool {
        !self.claimed.swap(true, Ordering::Relaxed) && prompt == Some(self.prompt.as_ref())
    }

    pub(super) fn describe(
        &self,
        runner: &AgentRunner,
        mode: AgentMode,
        tools: &mut [ToolDefinition],
    ) {
        let Some(tool) = tools
            .iter_mut()
            .find(|tool| tool.name == SUBAGENT_TOOL_NAME)
        else {
            return;
        };
        let visible: Vec<_> = self
            .names
            .iter()
            .filter(|name| runner.worker_visible_in(name, mode))
            .map(String::as_str)
            .collect();
        if !visible.is_empty() {
            tool.description
                .push_str("\nWorker references in the initial prompt: @");
            tool.description.push_str(&visible.join(", @"));
            tool.description
                .push_str(". References do not grant permission to delegate.");
        }
    }
}
