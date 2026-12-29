//! A media rejection changes only the outgoing view. Reserve explicit
//! current user files first, then retain the most recent eligible items.
//! Publish a route hint only after a successful repair.
use super::Kinds;
use crate::{agent::InputLimit, Message, MessagePart, ModelSpec, Provider, ProviderError};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex, Weak},
};
use uuid::Uuid;

#[derive(Clone, Copy)]
enum Kind {
    Image,
    Pdf,
    Audio,
    Video,
}

impl Kind {
    fn recording(mime: &str) -> Self {
        if mime.starts_with("video/") {
            Self::Video
        } else {
            Self::Audio
        }
    }

    fn file(part: &MessagePart) -> Option<(Self, usize)> {
        match part {
            MessagePart::Image { data, .. } => Some((Self::Image, data.len())),
            MessagePart::Document { data, .. } => Some((Self::Pdf, data.len())),
            MessagePart::Recording {
                media_type, data, ..
            } => Some((Self::recording(media_type), data.len())),
            _ => None,
        }
    }

    fn omitted(self) -> &'static str {
        match self {
            Self::Image => "[Earlier image omitted after provider media limit]",
            Self::Pdf => "[Earlier PDF omitted after provider media limit]",
            Self::Audio => "[Earlier audio omitted after provider media limit]",
            Self::Video => "[Earlier video omitted after provider media limit]",
        }
    }
}

const UNBOUNDED: [usize; 4] = [usize::MAX; 4];
const ROUTES: usize = 128;
static CACHE: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

/// Provider instances already encapsulate endpoint, profile and transport.
/// A weak reference neither keeps a credential alive nor aliases a later
/// instance that happens to have the same model name.
struct Entry {
    provider: Weak<dyn Provider>,
    model: String,
    owner: String,
    scope: Option<Scope>,
    caps: Caps,
}

impl Entry {
    fn matches(&self, provider: &Weak<dyn Provider>, model: &ModelSpec) -> bool {
        self.provider.ptr_eq(provider) && self.owner == model.provider && self.model == model.id
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Scope {
    session: Uuid,
    checkpoint: Option<Uuid>,
}

impl Scope {
    fn new(session: Uuid, history: &[Message]) -> Self {
        let checkpoint = crate::agent::view::latest_compaction(history).map(|(i, _)| history[i].id);
        Self {
            session,
            checkpoint,
        }
    }
}

#[derive(Clone, Copy)]
struct Caps {
    counts: [usize; 4],
    byte_trigger: usize,
    byte_target: usize,
}

impl Caps {
    const NONE: Self = Self {
        counts: UNBOUNDED,
        byte_trigger: usize::MAX,
        byte_target: usize::MAX,
    };

    fn tighten(&mut self, other: Self) {
        for (cap, hint) in self.counts.iter_mut().zip(other.counts) {
            *cap = (*cap).min(hint);
        }
        self.byte_trigger = self.byte_trigger.min(other.byte_trigger);
        self.byte_target = self.byte_target.min(other.byte_target);
    }
}

#[derive(Default, Clone, Copy)]
struct Count {
    total: usize,
    reserved: usize,
}

impl Count {
    fn eligible(self) -> bool {
        self.total > self.reserved
    }
}

#[derive(Default)]
struct Sample {
    counts: [Count; 4],
    bytes: usize,
    current_tool_media: bool,
}

impl Sample {
    fn measure(messages: &[Message], previous: &HashSet<Uuid>) -> Self {
        let mut counts = [Count::default(); 4];
        let mut bytes = 0usize;
        let mut current_tool_media = false;
        for row in messages {
            let current = !previous.contains(&row.id);
            for part in &row.parts {
                if let Some((kind, size)) = Kind::file(part) {
                    bytes = bytes.saturating_add(size);
                    let count = &mut counts[kind as usize];
                    count.total += 1;
                    count.reserved += usize::from(current);
                } else if let MessagePart::ToolResult {
                    images,
                    documents,
                    recordings,
                    ..
                } = part
                {
                    current_tool_media |= current
                        && (!images.is_empty() || !documents.is_empty() || !recordings.is_empty());
                    counts[Kind::Image as usize].total += images.len();
                    counts[Kind::Pdf as usize].total += documents.len();
                    for data in images
                        .iter()
                        .map(|it| &it.data)
                        .chain(documents.iter().map(|it| &it.data))
                    {
                        bytes = bytes.saturating_add(data.len());
                    }
                    for clip in recordings {
                        bytes = bytes.saturating_add(clip.data.len());
                        counts[Kind::recording(&clip.media_type) as usize].total += 1;
                    }
                }
            }
        }
        Self {
            counts,
            bytes,
            current_tool_media,
        }
    }

    fn visible(&self) -> Kinds {
        Kinds {
            images: self.counts[Kind::Image as usize].eligible(),
            documents: self.counts[Kind::Pdf as usize].eligible(),
            audio: self.counts[Kind::Audio as usize].eligible(),
            video: self.counts[Kind::Video as usize].eligible(),
        }
    }
}

pub(super) struct Limits {
    caps: Caps,
    scope: Scope,
    sent: Sample,
    retried: bool,
    pending: Option<(Option<Scope>, Caps)>,
}

impl Limits {
    pub(super) fn new(config: &crate::agent::AgentRunnerConfig, history: &[Message]) -> Self {
        let scope = Scope::new(config.session_id, history);
        let weak = Arc::downgrade(&config.provider);
        let mut caps = Caps::NONE;
        if let Ok(mut entries) = CACHE.lock() {
            entries.retain(|e| {
                e.scope
                    .is_none_or(|key| key.session != scope.session || key == scope)
            });
            for entry in entries.iter().filter(|e| {
                e.matches(&weak, &config.model) && e.scope.is_none_or(|key| key == scope)
            }) {
                caps.tighten(entry.caps);
            }
        }
        Self {
            caps,
            scope,
            sent: Sample::default(),
            retried: false,
            pending: None,
        }
    }

    /// A new summary can replace most of a conversation. Preserve only
    /// provider-wide counts, and never replenish this turn's retry budget.
    pub(super) fn refresh(
        &mut self,
        config: &crate::agent::AgentRunnerConfig,
        history: &[Message],
    ) {
        if self.scope != Scope::new(config.session_id, history) {
            let retried = self.retried;
            *self = Self::new(config, history);
            self.retried = retried;
        }
    }

    pub(super) fn retried(&self) -> bool {
        self.retried
    }

    /// Current uploads are reserved and remain in the count. A current
    /// tool attachment may itself have been omitted, so check its origin too.
    pub(super) fn removed_only_history(&self) -> bool {
        !self.sent.current_tool_media && self.sent.counts.iter().all(|count| count.total == 0)
    }

    /// Ignore weaker concurrent observations. Never retain history or raw
    /// provider text, and bound even unusual catalog identifiers.
    pub(super) fn accepted(&mut self, provider: &Arc<dyn Provider>, model: &ModelSpec) {
        let Some((scope, caps)) = self.pending.take() else {
            return;
        };
        if model.id.len() > 512 || model.provider.len() > 512 {
            return;
        }
        let Ok(mut entries) = CACHE.lock() else {
            return;
        };
        entries.retain(|entry| entry.provider.strong_count() > 0);
        let weak = Arc::downgrade(provider);
        let mut entry = if let Some(index) = entries
            .iter()
            .position(|entry| entry.scope == scope && entry.matches(&weak, model))
        {
            entries.remove(index)
        } else {
            if entries.len() >= ROUTES {
                entries.remove(0);
            }
            Entry {
                provider: weak,
                model: model.id.clone(),
                owner: model.provider.clone(),
                scope,
                caps: Caps::NONE,
            }
        };
        entry.caps.tighten(caps);
        entries.push(entry);
    }

    pub(super) fn recover(&mut self, visible: Kinds, error: &ProviderError) -> bool {
        if self.retried {
            return false;
        }
        let Some(affected) = visible.retry(error) else {
            return false;
        };
        let Some(reason) = InputLimit::from_error(error) else {
            return false;
        };
        let mut hint = Caps::NONE;
        if reason == InputLimit::Payload && self.sent.bytes > 0 {
            // Retain the newest suffix within half the rejected encoded
            // attachment bytes. The original upload always takes priority.
            hint.byte_trigger = self.sent.bytes - 1;
            hint.byte_target = self.sent.bytes / 2;
            self.caps.tighten(hint);
            self.pending = Some((Some(self.scope), hint));
            self.retried = true;
            return true;
        }
        let bound = match (reason, error) {
            (limit, ProviderError::Http { message, .. }) => limit.count_bound(message),
            _ => None,
        };
        for (kind, affected) in [
            (Kind::Image, affected.images),
            (Kind::Pdf, affected.documents),
            (Kind::Audio, affected.audio),
            (Kind::Video, affected.video),
        ] {
            if !affected {
                continue;
            }
            let index = kind as usize;
            let sent = self.sent.counts[index];
            if let Some(cap) = bound {
                // An explicit upload that already exceeds the limit cannot
                // be fixed by changing history. Do not bill another attempt.
                if cap.maximum < sent.reserved || cap.maximum >= sent.total {
                    return false;
                }
                hint.counts[index] = cap.maximum;
            } else {
                // A single bad item is not evidence that this type is
                // permanently unsupported, even in the same session.
                hint.counts[index] = sent.total / 2;
            }
        }
        self.caps.tighten(hint);
        if bound.is_none() {
            for n in &mut hint.counts {
                if *n == 0 {
                    *n = usize::MAX;
                }
            }
        }
        if hint.counts != UNBOUNDED {
            let scope = bound.is_none_or(|b| b.scoped).then_some(self.scope);
            self.pending = Some((scope, hint));
        }
        self.retried = true;
        true
    }

    pub(super) fn project(
        &mut self,
        messages: &mut [Message],
        previous: &HashSet<Uuid>,
    ) -> (Kinds, bool) {
        self.sent = Sample::measure(messages, previous);
        let mut remove = [0; 4];
        for (i, count) in self.sent.counts.iter().enumerate() {
            remove[i] = count
                .total
                .saturating_sub(self.caps.counts[i].max(count.reserved));
        }
        let mut to_free = if self.sent.bytes > self.caps.byte_trigger {
            self.sent.bytes.saturating_sub(self.caps.byte_target)
        } else {
            0
        };
        if remove == [0; 4] && to_free == 0 {
            return (self.sent.visible(), false);
        }
        let mut changed = false;
        let mut keep = |kind: Kind, size: usize| {
            let n = &mut remove[kind as usize];
            if *n == 0 && to_free == 0 {
                return true;
            }
            *n = n.saturating_sub(1);
            to_free = to_free.saturating_sub(size);
            self.sent.counts[kind as usize].total -= 1;
            self.sent.bytes = self.sent.bytes.saturating_sub(size);
            changed = true;
            false
        };
        for row in messages {
            let earlier = previous.contains(&row.id);
            for part in &mut row.parts {
                if let Some((kind, size)) = Kind::file(part) {
                    if earlier && !keep(kind, size) {
                        *part = MessagePart::text(kind.omitted());
                    }
                } else if let MessagePart::ToolResult {
                    images,
                    documents,
                    recordings,
                    output,
                    ..
                } = part
                {
                    let before = (images.len(), documents.len(), recordings.len());
                    images.retain(|im| keep(Kind::Image, im.data.len()));
                    documents.retain(|doc| keep(Kind::Pdf, doc.data.len()));
                    recordings
                        .retain(|clip| keep(Kind::recording(&clip.media_type), clip.data.len()));
                    if images.len() < before.0 {
                        output.push_str(if earlier {
                            "\n[Earlier tool images omitted after provider media limit]"
                        } else {
                            "\n[Tool images omitted after provider media limit]"
                        });
                    }
                    if documents.len() < before.1 {
                        output.push_str("\n[Tool PDF omitted after provider media limit]");
                    }
                    if recordings.len() < before.2 {
                        output.push_str("\n[Tool recording omitted after provider media limit]");
                    }
                }
            }
        }
        (self.sent.visible(), changed)
    }
}
