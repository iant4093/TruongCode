//! Persist boundaries and signatures only. Text, reasoning and executable
//! calls are taken from the actual assistant message, never the replay blob.

use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum Mark {
    Text(usize),
    Thought {
        bytes: usize,
        signature: Option<String>,
    },
    Function {
        signature: Option<String>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Replay {
    marks: Vec<Mark>,
    tag: String,
}

/// Adjacent deltas may be coalesced by the runner. Keep the logical text and
/// summary streams separate and sign both, including every ordered call.
#[derive(Default, Serialize)]
pub(super) struct Visible {
    pub text: String,
    pub reasoning: String,
    pub calls: Vec<Call>,
}

impl Visible {
    fn extract(message: &Message) -> Option<(&ProviderReplay, Self)> {
        let mut visible = Self::default();
        let mut replay = None;
        for part in &message.parts {
            match part {
                MessagePart::Text { text } => visible.text.push_str(text),
                MessagePart::Reasoning {
                    text,
                    signature: None,
                } => visible.reasoning.push_str(text),
                MessagePart::ToolCall {
                    call_id,
                    name,
                    arguments,
                } => {
                    visible.calls.push(Call::new(
                        call_id.clone(),
                        name.clone(),
                        arguments.clone(),
                    )?);
                }
                MessagePart::StepMeta { .. } => {}
                MessagePart::ProviderReplay(record)
                    if record.provider == PROVIDER && replay.is_none() =>
                {
                    replay = Some(record)
                }
                _ => return None,
            }
        }
        Some((replay?, visible))
    }

    fn project(&self, marks: Vec<Mark>) -> Option<Vec<Value>> {
        let mut text = self.text.as_str();
        let mut reasoning = self.reasoning.as_str();
        let mut calls = self.calls.iter();
        let mut steps = Vec::new();
        for mark in marks {
            let (mut step, signature) = match mark {
                Mark::Text(bytes) => {
                    let (part, rest) = text.split_at_checked(bytes)?;
                    text = rest;
                    if part.is_empty() {
                        continue;
                    }
                    (
                        json!({"type":"model_output","content":[{"type":"text","text":part}]}),
                        None,
                    )
                }
                Mark::Thought { bytes, signature } => {
                    let (part, rest) = reasoning.split_at_checked(bytes)?;
                    reasoning = rest;
                    let mut thought = json!({"type":"thought"});
                    if !part.is_empty() {
                        thought["summary"] = json!([{"type":"text","text":part}]);
                    } else if signature.is_none() {
                        continue;
                    }
                    (thought, signature)
                }
                Mark::Function { signature } => (calls.next()?.step(), signature),
            };
            if let Some(value) = signature {
                step["signature"] = Value::String(value);
            }
            steps.push(step);
        }
        (text.is_empty() && reasoning.is_empty() && calls.next().is_none()).then_some(steps)
    }
}

impl Scope {
    fn tag(anchor: [u8; 32], marks: &[Mark], visible: &Visible) -> Option<blake3::Hash> {
        let mut hash = blake3::Hasher::new_keyed(&anchor);
        serde_json::to_writer(&mut hash, &(marks, visible)).ok()?;
        Some(hash.finalize())
    }

    pub(super) fn capture(&self, marks: Vec<Mark>, visible: &Visible) -> Option<StreamChunk> {
        // A visible summary is ordinary reasoning, not evidence of a
        // provider signature. Only signed turns need private replay state.
        if !marks.iter().any(|mark| {
            matches!(
                mark,
                Mark::Function { signature: Some(_) }
                    | Mark::Thought {
                        signature: Some(_),
                        ..
                    }
            )
        }) {
            return None;
        }
        let tag = Self::tag(self.binding.request_anchor()?, &marks, visible)?
            .to_hex()
            .to_string();
        let data = serde_json::to_value(Replay { marks, tag }).ok()?;
        Some(StreamChunk::ProviderReplay(ProviderReplay {
            provider: PROVIDER.into(),
            data,
        }))
    }

    pub(super) fn restore(
        &self,
        previous: Option<&Message>,
        message: &Message,
    ) -> Option<Vec<Value>> {
        let (record, visible) = Visible::extract(message)?;
        // The previous user input or tool result includes its media bytes.
        // A replacement with the same name cannot authorize an old thought.
        let anchor = self.binding.replay_anchor(previous?, message)?;
        let replay: Replay = serde_json::from_value(record.data.clone()).ok()?;
        if replay.marks.len() > MAX_STEP_COUNT
            || blake3::Hash::from_hex(&replay.tag).ok()?
                != Self::tag(anchor, &replay.marks, &visible)?
        {
            return None;
        }
        visible.project(replay.marks)
    }
}
