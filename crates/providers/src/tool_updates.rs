//! Ephemeral hints for protocols that can add declarations in the input.
//! The current request is the only source of tool definitions. Do not cache
//! their bodies, old messages, credentials or a provider's authorization.
use futures::StreamExt;
use std::collections::{HashSet, VecDeque};
use std::io::{BufWriter, Write};
use std::sync::{Arc, Mutex};

use blake3::Hash;
use opencode_core::{CompletionRequest, MessagePart, ProviderStream, Role, StreamChunk};
use uuid::Uuid;

const MAX_SESSIONS: usize = 8;
const MAX_ADDITIONS: usize = 16;
const MAX_TOOLS: usize = 256;
const MAX_MESSAGES: usize = 2048;

/// Message offsets are in the unmodified wire input. Tool offsets refer
/// to declarations after grouping by the first turn that offered them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Addition {
    pub(crate) after: usize,
    pub(crate) start: usize,
}

pub(crate) struct Plan {
    owner: Uuid,
    scope: Hash,
    messages: usize,
    transcript: Hash,
    input: usize,
    tools: Vec<Hash>,
    // One per tool in local order. Zero means the leading declaration.
    groups: Vec<usize>,
    pub(crate) additions: Vec<Addition>,
}

fn digest<T: serde::Serialize + ?Sized>(value: &T) -> Option<Hash> {
    let mut hash = blake3::Hasher::new();
    serde_json::to_writer(&mut hash, value).ok()?;
    Some(hash.finalize())
}

impl Plan {
    fn review(
        req: &CompletionRequest,
        input: usize,
        scope: Hash,
        prior: Option<Self>,
    ) -> Option<Self> {
        let last = req.messages.last()?;
        let owner = last.session_id;
        if input == 0
            || owner.is_nil()
            || !matches!(last.role, Role::User | Role::Tool)
            || req.messages.len() > MAX_MESSAGES
            || req.tools.is_empty()
            || req.tools.len() > MAX_TOOLS
        {
            return None;
        }
        // Capture both digests in one pass. The newline separates complete
        // JSON records and cannot appear literally inside a JSON string.
        let mut transcript = BufWriter::new(blake3::Hasher::new());
        let mut prefix = None;
        let mut ids = HashSet::with_capacity(req.messages.len());
        for (index, m) in req.messages.iter().enumerate() {
            if m.session_id != owner
                || m.id.is_nil()
                || !ids.insert(m.id)
                || m.parts
                    .iter()
                    .any(|p| matches!(p, MessagePart::Compaction { .. }))
            {
                return None;
            }
            if prior.as_ref().is_some_and(|p| p.messages == index) {
                transcript.flush().ok()?;
                prefix = Some(transcript.get_ref().finalize());
            }
            serde_json::to_writer(&mut transcript, m).ok()?;
            transcript.write_all(b"\n").ok()?;
            // Live tool files have no saved representation. Bind their
            // positions and content to this prefix without serializing
            // their bytes or retaining an attachment.
            for (slot, part) in m.parts.iter().enumerate() {
                let MessagePart::ToolResult {
                    documents,
                    recordings,
                    ..
                } = part
                else {
                    continue;
                };
                let pdfs = documents
                    .iter()
                    .map(|d| ("pdf", &d.media_type, &d.name, &d.data));
                let clips = recordings
                    .iter()
                    .map(|r| ("clip", &r.media_type, &r.name, &r.data));
                for (kind, mime, name, data) in pdfs.chain(clips) {
                    let content = blake3::hash(data.as_bytes());
                    serde_json::to_writer(
                        &mut transcript,
                        &(slot, kind, mime, name, content.as_bytes()),
                    )
                    .ok()?;
                    transcript.write_all(b"\n").ok()?;
                }
            }
        }
        transcript.flush().ok()?;
        let mut names = HashSet::new();
        let tools = req
            .tools
            .iter()
            .map(|tool| {
                if tool.name.trim().is_empty() || !names.insert(tool.name.as_str()) {
                    return None;
                }
                digest(tool)
            })
            .collect::<Option<_>>()?;
        let mut next = Self {
            groups: vec![0; req.tools.len()],
            owner,
            input,
            tools,
            scope,
            messages: req.messages.len(),
            transcript: transcript.get_ref().finalize(),
            additions: Vec::new(),
        };
        if let Some(prior) = prior {
            next.extend(req, prior, prefix);
        }
        Some(next)
    }

    fn extend(&mut self, req: &CompletionRequest, prior: Self, prefix: Option<Hash>) {
        // A removal, replacement or reordering resets to today's exact
        // declarations. Even a retry may not introduce a new declaration
        // at a boundary already consumed by a different request.
        if self.scope != prior.scope || self.tools.len() < prior.tools.len() {
            return;
        }
        if prior.messages == self.messages {
            if self.input == prior.input
                && self.transcript == prior.transcript
                && self.tools == prior.tools
            {
                self.groups = prior.groups;
                self.additions = prior.additions;
            }
            return;
        }
        if self.input <= prior.input
            || !req
                .messages
                .get(prior.messages)
                .is_some_and(|m| m.role == Role::Assistant)
            || prefix != Some(prior.transcript)
        {
            return;
        }
        if self.tools == prior.tools {
            self.additions = prior.additions;
            self.groups = prior.groups;
            return;
        }
        if self.tools.len() == prior.tools.len() || prior.additions.len() >= MAX_ADDITIONS {
            return;
        }
        // MCP places its resource helpers after dynamic tool names. New
        // functions can appear in the middle. All existing definitions
        // must remain an exact ordered subsequence of the current list.
        let mut seen = 0;
        for (slot, tool) in self.groups.iter_mut().zip(&self.tools) {
            if prior.tools.get(seen) == Some(tool) {
                *slot = prior.groups[seen];
                seen += 1;
            } else {
                *slot = prior.additions.len() + 1;
            }
        }
        if seen != prior.tools.len() {
            self.groups.fill(0);
            return;
        }
        self.additions = prior.additions;
        self.additions.push(Addition {
            after: self.input,
            start: prior.tools.len(),
        });
    }

    pub(crate) fn inline(&self, index: usize) -> bool {
        self.groups.get(index).is_some_and(|group| *group != 0)
    }

    /// Move, never clone, the current definitions into wire order. Keep
    /// relative order within each group, even on retry or later expansion.
    pub(crate) fn arrange<T>(&self, tools: &mut Vec<T>) -> Option<()> {
        if tools.len() != self.groups.len() {
            return None;
        }
        if !self.groups.is_sorted() {
            let mut ordered = self
                .groups
                .iter()
                .copied()
                .zip(tools.drain(..))
                .collect::<Vec<_>>();
            ordered.sort_by_key(|(group, _)| *group);
            tools.extend(ordered.into_iter().map(|(_, definition)| definition));
        }
        Some(())
    }
}

#[derive(Clone, Default)]
pub(crate) struct History(Arc<Mutex<VecDeque<Plan>>>);

impl History {
    /// Take a candidate out of circulation before I/O. Cancelled or
    /// rejected requests fall back to a regular next request. A concurrent
    /// send never borrows an unconfirmed prefix.
    pub(crate) fn prepare(&self, req: &CompletionRequest, input: usize) -> Option<Plan> {
        let owner = req.messages.last()?.session_id;
        let scope = digest(&(&req.model_id, &req.system_prompt))?;
        let prior = {
            let mut recent = self.0.lock().ok()?;
            recent
                .iter()
                // A title, summary or goal check runs under its own
                // instructions with no tools. Leave the interactive
                // prefix in place. Withdrawing all tools under the same
                // instructions still retires that prefix.
                .position(|item| {
                    item.owner == owner && (!req.tools.is_empty() || item.scope == scope)
                })
                .and_then(|index| recent.remove(index))
        };
        Plan::review(req, input, scope, prior)
    }

    /// The network may reject a request after returning HTTP 200. Only a
    /// completed turn seeds the next one. No reads are driven by the hint.
    pub(crate) fn watch(
        &self,
        stream: ProviderStream,
        mut pending: Option<Box<Plan>>,
    ) -> ProviderStream {
        if pending.is_none() {
            return stream;
        }
        let history = self.clone();
        Box::pin(stream.inspect(move |item| match item {
            Ok(StreamChunk::Done { .. }) => {
                if let Some(plan) = pending.take() {
                    history.accepted(*plan);
                }
            }
            Err(_) => pending = None,
            _ => {}
        }))
    }

    /// A server has accepted this exact request. Ordering is a cache
    /// preference only. Every candidate is rechecked against the new input.
    pub(crate) fn accepted(&self, plan: Plan) {
        if let Ok(mut recent) = self.0.lock() {
            recent.retain(|p| p.owner != plan.owner);
            recent.truncate(MAX_SESSIONS - 1);
            recent.push_front(plan);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
