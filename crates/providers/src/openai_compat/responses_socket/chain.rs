//! Continue only an unchanged local tool loop, never a new user turn.
//! The idle socket keeps an opaque response ID and fingerprints. Neither
//! the provider's raw output nor the user's conversation is kept here.
use serde::Serialize;
use serde_json::{json, Value};

pub(super) struct Prefix {
    count: usize,
    hash: blake3::Hash,
}

pub(super) struct Previous {
    id: String,
    input: Prefix,
    output: Prefix,
}

fn digest(value: &(impl Serialize + ?Sized)) -> Option<blake3::Hash> {
    let mut hash = blake3::Hasher::new();
    serde_json::to_writer(&mut hash, value).ok()?;
    Some(hash.finalize())
}

fn input_prefix(body: &Value, count: usize) -> Option<blake3::Hash> {
    let fields = body
        .as_object()?
        .iter()
        .filter(|(key, _)| key.as_str() != "input")
        .collect::<Vec<_>>();
    digest(&(fields, body["input"].as_array()?.get(..count)?))
}

fn token(raw: &Value) -> Option<&str> {
    raw.as_str().filter(|v| {
        !v.is_empty()
            && v.len() <= 512
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    })
}

impl Prefix {
    pub(super) fn new(body: &Value) -> Option<Self> {
        let count = body["input"].as_array()?.len();
        if count == 0 || body["store"] != false || body["tools"].as_array()?.is_empty() {
            return None;
        }
        Some(Self {
            count,
            hash: input_prefix(body, count)?,
        })
    }

    pub(super) fn completed(self, event: &Value) -> Option<Previous> {
        let response = &event["response"];
        if event["type"] != "response.completed"
            || response["status"] != "completed"
            || !response["error"].is_null()
            || !response["incomplete_details"].is_null()
        {
            return None;
        }
        let id = token(&response["id"])?.to_owned();
        let output = response["output"].as_array()?;
        if id.strip_prefix("resp_")?.is_empty() || output.is_empty() || output.len() > 128 {
            return None;
        }
        let replay = output.iter().any(|item| item["type"] == "reasoning");
        let mut seen = std::collections::BTreeSet::new();
        let mut items = Vec::new();
        for item in output {
            if item
                .get("status")
                .is_some_and(|status| status != "completed")
            {
                return None;
            }
            let mut wire = match item["type"].as_str()? {
                "reasoning" => {
                    if item.as_object()?.keys().any(|k| {
                        !matches!(
                            k.as_str(),
                            "id" | "type" | "status" | "encrypted_content" | "summary"
                        )
                    }) {
                        return None;
                    }
                    let encrypted = item["encrypted_content"]
                        .as_str()
                        .filter(|s| !s.is_empty())?;
                    let summary = item["summary"].as_array()?;
                    json!({"type":"reasoning","encrypted_content":encrypted,"summary":summary})
                }
                "function_call" => {
                    let call = token(&item["call_id"])?;
                    if !seen.insert(call)
                        || item.as_object()?.keys().any(|name| {
                            !matches!(
                                name.as_str(),
                                "type" | "id" | "call_id" | "arguments" | "name" | "status"
                            )
                        })
                    {
                        return None;
                    }
                    let name = token(&item["name"])?;
                    let args: Value = serde_json::from_str(item["arguments"].as_str()?).ok()?;
                    if !args.is_object() {
                        return None;
                    }
                    let mut call = json!({"type":"function_call","call_id":call,"arguments":args.to_string(),"name":name});
                    if replay {
                        call["status"] = "completed".into();
                    }
                    call
                }
                // Hosted items, mixed assistant text and custom patch calls
                // retain their ordinary, fully verified replay path.
                _ => return None,
            };
            if replay {
                wire["id"] = token(&item["id"])?.into();
            }
            items.push(wire);
        }
        if seen.is_empty() {
            return None;
        }
        Some(Previous {
            id,
            input: self,
            output: Prefix {
                count: items.len(),
                hash: digest(&items)?,
            },
        })
    }
}

impl Previous {
    /// Compare the previous prompt and the assistant projection separately.
    /// Exact envelope equality includes instructions, tools, model and limits.
    /// Require one result in order for every call and nothing else.
    pub(super) fn shorten(self, body: &mut Value) -> Option<Value> {
        if input_prefix(body, self.input.count)? != self.input.hash {
            return None;
        }
        let chain = body["input"].as_array()?.get(self.input.count..)?;
        let calls = chain.get(..self.output.count)?;
        if digest(calls)? != self.output.hash {
            return None;
        }
        let results = chain.get(self.output.count..)?;
        let mut iter = results.iter();
        for call in calls.iter().filter(|v| v["type"] == "function_call") {
            let result = iter.next()?;
            if result["type"] != "function_call_output"
                || result["call_id"] != call["call_id"]
                || result.get("output").is_none()
            {
                return None;
            }
        }
        if iter.next().is_some() {
            return None;
        }
        let suffix = Value::Array(results.to_vec());
        let full_input = body["input"].take();
        let mut abbreviated = body.clone();
        abbreviated["input"] = suffix;
        abbreviated["previous_response_id"] = self.id.into();
        body["input"] = full_input;
        Some(std::mem::replace(body, abbreviated))
    }
}

pub(super) fn missing_parent(event: &Value) -> bool {
    let error = &event["error"];
    event["type"] == "error"
        && event["status"] == 400
        && error["type"] == "invalid_request_error"
        && error["code"] == "previous_response_not_found"
        && (error["param"].is_null() || error["param"] == "previous_response_id")
        && error.get("message").is_none_or(Value::is_string)
        && event.as_object().is_some_and(|m| {
            m.keys()
                .all(|k| matches!(k.as_str(), "type" | "status" | "stream_id" | "error"))
        })
        && error.as_object().is_some_and(|m| {
            m.keys()
                .all(|k| matches!(k.as_str(), "type" | "code" | "message" | "param"))
        })
}
