use super::{malformed, Call, Mark, ProviderError, Queue, StreamChunk, Value, Visible};
use crate::openai_compat::interactions::identifier;
use serde_json::json;

enum Kind {
    Text,
    Thought,
    Function {
        id: String,
        name: String,
        initial: Option<Value>,
    },
}

pub(super) struct Step {
    pub index: u64,
    pub stopped: bool,
    kind: Kind,
    value: String,
    signature: Option<String>,
}

fn field<'a>(object: &'a Value, name: &str) -> Result<&'a str, ProviderError> {
    object[name].as_str().ok_or_else(malformed)
}

impl Step {
    pub fn start(index: u64, data: &Value, out: &mut Queue) -> Result<Self, ProviderError> {
        let (kind, parts) = match field(data, "type")? {
            "model_output" => (Kind::Text, data.get("content")),
            "thought" => (Kind::Thought, data.get("summary")),
            "function_call" => {
                let id = field(data, "id")?;
                let name = field(data, "name")?;
                if !identifier(id) || !identifier(name) {
                    return Err(malformed());
                }
                let initial = match data.get("arguments") {
                    Some(Value::Object(args)) if args.is_empty() => None,
                    Some(args) if args.is_object() => Some(args.clone()),
                    None => None,
                    _ => return Err(malformed()),
                };
                (
                    Kind::Function {
                        id: id.to_owned(),
                        name: name.to_owned(),
                        initial,
                    },
                    None,
                )
            }
            _ => return Err(malformed()),
        };
        let mut step = Self {
            index,
            stopped: false,
            kind,
            value: String::new(),
            signature: None,
        };
        if data.get("signature").is_some() {
            step.sign(field(data, "signature")?)?;
        }
        if let Some(parts) = parts {
            for part in parts.as_array().ok_or_else(malformed)? {
                step.content(part, out)?;
            }
        }
        Ok(step)
    }

    pub fn can_follow(&self, prior: &Step) -> bool {
        // Thought and model output are distinct streams in Visible. They
        // may share a terminal boundary in that order. Interleaving two
        // blocks of one kind could reorder their text during local replay.
        prior.stopped
            || matches!(
                (&prior.kind, &self.kind),
                (Kind::Function { .. }, _)
                    | (_, Kind::Function { .. })
                    | (Kind::Thought, Kind::Text)
            )
    }

    fn sign(&mut self, signature: &str) -> Result<(), ProviderError> {
        if signature.is_empty() && !matches!(self.kind, Kind::Text) {
            // An optional placeholder cannot erase a prior signature.
            return Ok(());
        }
        if signature.trim().is_empty()
            || signature.trim() == "skip_thought_signature_validator"
            || signature.chars().any(char::is_control)
            || self
                .signature
                .as_deref()
                .is_some_and(|prev| prev != signature)
            || matches!(self.kind, Kind::Text)
        {
            return Err(malformed());
        }
        self.signature = Some(signature.to_owned());
        Ok(())
    }

    fn content(&mut self, content: &Value, out: &mut Queue) -> Result<(), ProviderError> {
        if content["type"] != "text" {
            return Err(malformed());
        }
        let text = field(content, "text")?;
        if !text.is_empty() {
            self.value.push_str(text);
            out.push_back(Ok(match self.kind {
                Kind::Text => StreamChunk::TextDelta(text.into()),
                Kind::Thought => StreamChunk::ReasoningDelta(text.into()),
                Kind::Function { .. } => return Err(malformed()),
            }));
        }
        Ok(())
    }

    pub fn delta(&mut self, delta: &Value, out: &mut Queue) -> Result<(), ProviderError> {
        match (field(delta, "type")?, &self.kind) {
            ("text", Kind::Text) => self.content(delta, out),
            ("text_annotation_delta", Kind::Text) => Ok(()),
            ("thought_summary", Kind::Thought) => self.content(&delta["content"], out),
            ("thought_signature", _) => self.sign(field(delta, "signature")?),
            ("arguments_delta", Kind::Function { initial, .. }) => {
                let fragment = field(delta, "arguments")?;
                if initial.is_some() && !fragment.is_empty() {
                    return Err(malformed());
                }
                self.value.push_str(fragment);
                Ok(())
            }
            _ => Err(malformed()),
        }
    }

    pub fn finish(self, visible: &mut Visible) -> Result<Mark, ProviderError> {
        // A successful interaction terminates open output and reasoning
        // blocks. An executable call still needs its own explicit stop.
        if !self.stopped && matches!(self.kind, Kind::Function { .. }) {
            return Err(malformed());
        }
        Ok(match self.kind {
            Kind::Text => {
                visible.text.push_str(&self.value);
                Mark::Text(self.value.len())
            }
            Kind::Thought => {
                visible.reasoning.push_str(&self.value);
                Mark::Thought {
                    bytes: self.value.len(),
                    signature: self.signature,
                }
            }
            Kind::Function { id, name, initial } => {
                if visible.calls.iter().any(|call| call.id == id) {
                    return Err(malformed());
                }
                let arguments = match initial {
                    Some(value) => value,
                    None if self.value.is_empty() => json!({}),
                    None => serde_json::from_str(&self.value).map_err(|_| malformed())?,
                };
                visible
                    .calls
                    .push(Call::new(id, name, arguments).ok_or_else(malformed)?);
                Mark::Function {
                    signature: self.signature,
                }
            }
        })
    }
}
