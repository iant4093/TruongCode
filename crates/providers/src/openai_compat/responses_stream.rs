//! Incremental, stateless Responses SSE decoding. Display text as it arrives,
//! but release tool calls only after validating the entire completed turn.
pub(super) mod replay;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

use super::responses_patch as patch;
use opencode_core::message::TokenUsage;
use opencode_core::provider::{ServiceTier, StreamChunk};
use serde_json::Value;

const CONFLICT: &str = "Conflicting output identities in Responses stream.";
const INCOMPLETE: &str = "Incomplete function call in Responses stream.";
const INVALID: &str = "Malformed Responses stream event.";

#[derive(Default)]
pub(super) struct Decoder {
    scope: Option<replay::Scope>,
    report_tier: bool,
    pub(super) billing_source: Option<super::charge::Source>,
    transcript: replay::Transcript,
    response_id: String,
    // Positions determine dispatch order. Item IDs route argument deltas,
    // while call IDs alone identify calls in the next model request.
    items: BTreeMap<u64, Item>,
    indices: HashMap<String, u64>,
    terminal: bool,
}

#[derive(Default)]
struct Output {
    chunks: Vec<StreamChunk>,
    transcript: replay::Transcript,
}

#[derive(Default)]
struct Item {
    id: String,
    kind: String,
    parts: BTreeMap<u64, Part>,
    name: String,
    call_id: String,
    args: Part,
    added: bool,
    finalized: bool,
    invalid_metadata: bool,
    encrypted: Option<String>,
    phase: Option<String>,
    incomplete: bool,
    refused: bool,
}

#[derive(Default)]
struct Part {
    ranges: Vec<Range<usize>>,
    value: String,
    done: bool,
}

impl Part {
    // Done events and terminal output contain snapshots, not more deltas.
    fn push<'a>(&mut self, text: &'a str, snapshot: bool) -> Result<&'a str, String> {
        let new = if self.done {
            if !snapshot || text != self.value {
                return Err(CONFLICT.into());
            }
            ""
        } else if snapshot {
            self.done = true;
            text.strip_prefix(&self.value).ok_or(CONFLICT)?
        } else {
            text
        };
        self.value.push_str(new);
        Ok(new)
    }
}

fn check_binding(slot: &str, field: &str) -> Result<(), &'static str> {
    if field.is_empty() || field.contains(char::is_whitespace) || field.contains(char::is_control) {
        return Err(INVALID);
    }
    if !slot.is_empty() && slot != field {
        return Err(CONFLICT);
    }
    Ok(())
}

fn bind(slot: &mut String, field: &str) -> Result<(), String> {
    check_binding(slot, field)?;
    if slot.is_empty() {
        slot.push_str(field);
    }
    Ok(())
}

impl Item {
    fn is_call(&self) -> bool {
        matches!(self.kind.as_str(), "function_call" | "custom_tool_call")
    }

    fn push_input(&mut self, input: &str, snapshot: bool) -> Result<(), String> {
        if self.kind == "custom_tool_call" {
            let prior = if snapshot { 0 } else { self.args.value.len() };
            if prior.saturating_add(input.len()) > patch::MAX_INPUT {
                return Err("Custom patch exceeded the input limit.".into());
            }
        }
        self.args.push(input, snapshot)?;
        Ok(())
    }

    fn bind_call(&mut self, value: &Value) -> Result<(), String> {
        // We advertise only flat tools. A namespace changes the identity
        // even if the name matches a local function or custom patch. Check
        // every argument update as well as item and terminal snapshots.
        if !value["namespace"].is_null() {
            return Err(INVALID.into());
        }
        for (key, slot) in [("name", &mut self.name), ("call_id", &mut self.call_id)] {
            if let Some(field) = value.get(key) {
                bind(slot, field.as_str().ok_or(INVALID)?)?;
            }
        }
        Ok(())
    }

    fn text(
        &mut self,
        channel: &str,
        index: u64,
        value: &str,
        snapshot: bool,
        out: &mut Output,
    ) -> Result<(), String> {
        let summary = channel == "summary_text";
        bind(
            &mut self.kind,
            if summary { "reasoning" } else { "message" },
        )?;
        self.refused |= channel == "refusal";
        let part = self.parts.entry(index).or_default();
        let delta = part.push(value, snapshot)?;
        if !delta.is_empty() {
            out.transcript.append(part, delta, summary);
            out.chunks.push(if summary {
                StreamChunk::ReasoningDelta(delta.to_owned())
            } else {
                StreamChunk::TextDelta(delta.to_owned())
            });
        }
        Ok(())
    }

    fn content(&mut self, part: &Value, index: u64, out: &mut Output) -> Result<(), String> {
        let channel = match part["type"].as_str() {
            Some(kind @ ("output_text" | "refusal" | "summary_text")) => kind,
            _ => return Ok(()),
        };
        let value = &part[if channel == "refusal" {
            "refusal"
        } else {
            "text"
        }];
        self.text(channel, index, value.as_str().ok_or(INVALID)?, true, out)
    }

    fn update(&mut self, item: &Value, added: bool, out: &mut Output) -> Result<(), String> {
        bind(&mut self.kind, item["type"].as_str().ok_or(INVALID)?)?;
        if !added
            && item
                .get("status")
                .is_some_and(|s| !s.is_null() && s != "completed")
        {
            self.incomplete = true;
        }
        if self.is_call() {
            if added && (self.added || self.finalized) {
                return Err(CONFLICT.into());
            }
            self.added |= added;
            self.bind_call(item)?;
            let key = if self.kind == "custom_tool_call" {
                "input"
            } else {
                "arguments"
            };
            if let Some(args) = item.get(key) {
                self.push_input(args.as_str().ok_or(INVALID)?, !added)?;
            }
        } else if matches!(self.kind.as_str(), "message" | "reasoning") {
            if self.kind == "reasoning" {
                if let Some(encrypted) =
                    item["encrypted_content"].as_str().filter(|s| !s.is_empty())
                {
                    if encrypted.len() > replay::MAX_ENCRYPTED_BYTES
                        || self.finalized
                            && self
                                .encrypted
                                .as_deref()
                                .is_some_and(|prior| prior != encrypted)
                    {
                        self.invalid_metadata = true;
                    } else {
                        self.encrypted = Some(encrypted.to_owned());
                    }
                }
            } else if let Some(phase @ ("commentary" | "final_answer")) = item["phase"].as_str() {
                self.phase = Some(phase.to_owned());
            }
            let key = if self.kind == "reasoning" {
                "summary"
            } else {
                "content"
            };
            if let Some(parts) = item[key].as_array() {
                for (index, part) in parts.iter().enumerate() {
                    if added {
                        self.refused |= part["type"] == "refusal";
                    } else {
                        self.content(part, index as u64, out)?;
                    }
                }
            }
        }
        self.finalized |= !added;
        Ok(())
    }
}

impl Decoder {
    pub(super) fn new(scope: replay::Scope, report_tier: bool) -> Self {
        Self {
            scope: Some(scope),
            report_tier,
            ..Self::default()
        }
    }

    pub(super) fn patches_enabled(&self) -> bool {
        self.scope
            .as_ref()
            .is_some_and(|scope| scope.patch_session.is_some())
    }

    fn update_item(
        &mut self,
        index: Option<u64>,
        id: Option<&str>,
        item: &Value,
        added: bool,
        out: &mut Output,
    ) -> Result<(), String> {
        if !item["error"].is_null() {
            return Err("Responses output item failed.".into());
        }
        if item["type"] == "custom_tool_call" {
            let position = index.ok_or(INVALID)?;
            if !self.patches_enabled()
                || position >= super::routes::MAX_PARTS as u64
                || !patch::valid_item(item, added)
                || (!self.items.contains_key(&position)
                    && self
                        .items
                        .values()
                        .filter(|it| it.kind == "custom_tool_call")
                        .count()
                        >= patch::MAX_CALLS)
            {
                return Err(INVALID.into());
            }
        } else if self.patches_enabled() && item["type"] == "apply_patch_call" {
            // The built-in operation protocol is a different tool.
            return Err(INVALID.into());
        }
        self.item(index, item_id(item, id)?)?
            .update(item, added, out)
    }

    fn item(&mut self, index: Option<u64>, id: Option<&str>) -> Result<&mut Item, String> {
        let known = id.and_then(|id| self.indices.get(id)).copied();
        // Some relays send item IDs without indices. Preserve encounter
        // order and verify the positions against any terminal output.
        let index = index.or(known).unwrap_or_else(|| {
            if id.is_some() {
                self.items
                    .last_key_value()
                    .map_or(0, |(&i, _)| i.saturating_add(1))
            } else {
                0
            }
        });
        if known.is_some_and(|old| old != index) {
            return Err(CONFLICT.into());
        }
        let item = self.items.entry(index).or_default();
        if let Some(id) = id {
            bind(&mut item.id, id)?;
            if known.is_none() {
                self.indices.insert(id.to_owned(), index);
            }
        }
        Ok(item)
    }

    pub(super) fn event(&mut self, value: &Value) -> Result<Vec<StreamChunk>, String> {
        if self.terminal {
            return Err("Responses stream already ended.".into());
        }
        let mut out = Output {
            transcript: std::mem::take(&mut self.transcript),
            ..Output::default()
        };
        let result = self.decode(value, &mut out);
        self.transcript = out.transcript;
        self.terminal |= result.is_err();
        result.map(|()| out.chunks)
    }

    // Response ownership can arrive before the created event. Event IDs,
    // item IDs and tool call IDs are independent. Check both response fields
    // without mutating state so an error event can use the same billing guard.
    fn checked_response_id<'a>(&self, event: &'a Value) -> Result<Option<&'a str>, &'static str> {
        let outer = event.get("response_id");
        let nested = event["response"].get("id");
        if outer.zip(nested).is_some_and(|(left, right)| left != right) {
            return Err(CONFLICT);
        }
        let Some(value) = outer.or(nested) else {
            return Ok(None);
        };
        let id = value.as_str().ok_or(INVALID)?;
        check_binding(&self.response_id, id)?;
        Ok(Some(id))
    }

    fn decode(&mut self, value: &Value, out: &mut Output) -> Result<(), String> {
        // Gateways can insert a bare null or an object without a type as
        // a keepalive. Other JSON primitives cannot identify an event.
        if value.is_null() {
            return Ok(());
        }
        let fields = value.as_object().ok_or(INVALID)?;
        if let Some(id) = self.checked_response_id(value)? {
            if self.response_id.is_empty() {
                self.response_id.push_str(id);
            }
        }
        if !value["error"].is_null() || !value["response"]["error"].is_null() {
            let envelope = if value["error"].is_null() {
                &value["response"]
            } else {
                value
            };
            return Err(crate::response_error::quota_message(envelope)
                .unwrap_or("Responses request failed.")
                .into());
        }
        let Some(kind) = fields.get("type") else {
            return Ok(());
        };
        let kind = kind.as_str().ok_or(INVALID)?;
        check_binding("", kind)?;
        let done = kind.ends_with(".done");
        let route = || {
            let index = value
                .get("output_index")
                .map(|v| v.as_u64().ok_or(INVALID))
                .transpose()?;
            let id = value
                .get("item_id")
                .map(|v| v.as_str().ok_or(INVALID))
                .transpose()?;
            Ok::<_, &str>((index, id))
        };
        // Missing or null part indices identify the first part. A damaged
        // index must never merge an update into that part by default.
        let part_index = |key: &str| match fields.get(key) {
            None | Some(Value::Null) => Ok(0),
            Some(index) => index.as_u64().ok_or(INVALID),
        };
        let content = part_index("content_index")?;
        let summary = part_index("summary_index")?;
        match kind {
            "error" | "response.error" | "response.failed" | "response.cancelled" => {
                return Err("Responses request failed or was cancelled.".into());
            }
            "response.completed" | "response.incomplete" => {
                self.terminal = true;
                self.finish(value, kind == "response.incomplete", out)?;
            }
            "response.output_item.added" | "response.output_item.done" => {
                let (index, id) = route()?;
                self.update_item(index, id, &value["item"], !done, out)?;
            }
            "response.function_call_arguments.delta"
            | "response.function_call_arguments.done"
            | "response.custom_tool_call_input.delta"
            | "response.custom_tool_call_input.done" => {
                let (index, id) = route()?;
                let custom = kind.starts_with("response.custom_tool_call_input.");
                if custom
                    && (index.is_none()
                        || !id.is_some_and(patch::valid_id)
                        || !self.patches_enabled())
                {
                    return Err(INVALID.into());
                }
                let slot = index.or_else(|| id.and_then(|id| self.indices.get(id).copied()));
                if !slot.is_some_and(|i| self.items.get(&i).is_some_and(|it| it.added)) {
                    return Err(INCOMPLETE.into());
                }
                let item = self.item(index, id)?;
                bind(
                    &mut item.kind,
                    if custom {
                        "custom_tool_call"
                    } else {
                        "function_call"
                    },
                )?;
                item.bind_call(value)?;
                let field = match (done, custom) {
                    (false, _) => "delta",
                    (true, false) => "arguments",
                    (true, true) => "input",
                };
                item.push_input(value[field].as_str().ok_or(INCOMPLETE)?, done)?;
            }
            "response.output_text.delta"
            | "response.output_text.done"
            | "response.refusal.delta"
            | "response.refusal.done"
            | "response.reasoning_summary_text.delta"
            | "response.reasoning_summary_text.done" => {
                let (index, id) = route()?;
                let (channel, part, field) = if kind.starts_with("response.reasoning") {
                    ("summary_text", summary, "text")
                } else if kind.starts_with("response.refusal") {
                    ("refusal", content, "refusal")
                } else {
                    ("output_text", content, "text")
                };
                let text = value[if done { field } else { "delta" }]
                    .as_str()
                    .ok_or(INVALID)?;
                self.item(index, id)?.text(channel, part, text, done, out)?;
            }
            "response.content_part.added" if value["part"]["type"] == "refusal" => {
                let (index, id) = route()?;
                self.item(index, id)?.refused = true;
            }
            "response.content_part.done" | "response.reasoning_summary_part.done" => {
                let (index, id) = route()?;
                let part = if kind == "response.content_part.done" {
                    content
                } else {
                    summary
                };
                self.item(index, id)?.content(&value["part"], part, out)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn finish(&mut self, event: &Value, incomplete: bool, out: &mut Output) -> Result<(), String> {
        let response = &event["response"];
        let expected = if incomplete {
            "incomplete"
        } else {
            "completed"
        };
        if !response.is_object() || response.get("status").is_some_and(|s| s != expected) {
            return Err("Invalid terminal status in Responses stream.".into());
        }
        let mut stop = terminal_reason(&response["incomplete_details"], incomplete)?;
        // Some relays also carry Chat-style finish markers. No completed
        // envelope can override a failure, truncation or safety decision.
        let mut native = super::NativeFinish::default();
        native.observe(&event["native_finish_reason"])?;
        native.observe(&response["native_finish_reason"])?;
        let mut paused = super::is_pause(&event["native_finish_reason"])
            || super::is_pause(&response["native_finish_reason"]);
        for reason in [
            &event["finish_reason"],
            &event["stop_reason"],
            &response["finish_reason"],
            &response["stop_reason"],
        ]
        .into_iter()
        .filter(|value| !value.is_null())
        {
            paused |= super::is_pause(reason);
            if let Some(marker) = crate::interruption(reason.as_str().ok_or(INVALID)?)? {
                if stop != "stop" && stop != marker {
                    return Err(CONFLICT.into());
                }
                stop = marker;
            }
        }
        // Check both envelopes before merging completion-only output. A
        // contradictory native limit must not initiate a new request.
        if native.conflicts(stop) {
            return Err("Inconsistent Responses finish reasons.".into());
        }
        if let Some(items) = response.get("output") {
            let items = items.as_array().ok_or(INVALID)?;
            for (index, item) in items.iter().enumerate() {
                if stop != "stop"
                    && matches!(
                        item["type"].as_str(),
                        Some("function_call" | "custom_tool_call")
                    )
                {
                    continue;
                }
                self.update_item(Some(index as u64), None, item, false, out)?;
            }
            if stop == "stop"
                && self
                    .items
                    .iter()
                    .any(|(&i, item)| item.is_call() && i >= items.len() as u64)
            {
                return Err(INCOMPLETE.into());
            }
        }
        if self.items.values().any(|item| item.refused) {
            stop = "refusal";
        }
        if stop == "stop" {
            let mut ids = HashSet::new();
            let mut has_patch = false;
            for item in self.items.values() {
                if item.incomplete {
                    return Err("Unfinished output item in completed response.".into());
                }
                if !item.is_call() {
                    continue;
                }
                if paused
                    || item.name.is_empty()
                    || item.call_id.is_empty()
                    || !item.args.done
                    || !ids.insert(&item.call_id)
                {
                    return Err(INCOMPLETE.into());
                }
                let delta = if item.kind == "custom_tool_call" {
                    if !item.finalized
                        || !response["id"].as_str().is_some_and(patch::valid_id)
                        || !patch::valid_input(&item.args.value)
                    {
                        return Err("Incomplete custom patch in Responses stream.".into());
                    }
                    has_patch = true;
                    serde_json::json!({"patch": item.args.value}).to_string()
                } else {
                    if (self.patches_enabled() && item.name == patch::NAME)
                        || !serde_json::from_str::<Value>(&item.args.value)
                            .is_ok_and(|v| v.is_object())
                    {
                        return Err(INCOMPLETE.into());
                    }
                    item.args.value.clone()
                };
                stop = "tool_calls";
                out.chunks.push(StreamChunk::ToolCallStart {
                    call_id: item.call_id.clone(),
                    name: item.name.clone(),
                });
                out.chunks.push(StreamChunk::ToolCallArgsDelta {
                    call_id: item.call_id.clone(),
                    delta,
                });
            }
            if let Some(replay) = self
                .scope
                .as_ref()
                .filter(|_| !paused)
                .and_then(|scope| scope.save(self, &out.transcript))
            {
                out.chunks.push(replay);
            } else if has_patch {
                return Err("Incomplete custom patch history in Responses stream.".into());
            }
        }
        self.billing(response, &mut out.chunks);
        out.chunks.push(StreamChunk::Done {
            stop_reason: stop.into(),
        });
        Ok(())
    }

    /// A rejected terminal event can still report billed tokens. Extract
    /// accounting only, never staged calls or reasoning from the failed turn.
    pub(super) fn error_usage(&self, event: &Value) -> Vec<StreamChunk> {
        // Some error events carry a bare response without the envelope.
        // Its ID must still match before billing the active request.
        let bare = event.get("response").is_none() && event.get("response_id").is_none();
        if self.checked_response_id(event).is_err()
            || (bare
                && !self.response_id.is_empty()
                && event
                    .get("id")
                    .is_some_and(|id| id.as_str() != Some(self.response_id.as_str())))
        {
            return Vec::new();
        }
        let response = event.get("response").unwrap_or(event);
        let mut chunks = Vec::new();
        self.billing(response, &mut chunks);
        chunks
    }

    fn billing(&self, response: &Value, chunks: &mut Vec<StreamChunk>) {
        // The terminal response identifies the billed tier. A created
        // event may still reflect the request before a provider downgrade.
        if self.report_tier {
            let tier = match response["service_tier"].as_str() {
                Some("fast" | "priority") => Some(ServiceTier::Fast),
                Some("default") => Some(ServiceTier::Standard),
                _ => None,
            };
            if let Some(tier) = tier {
                chunks.push(StreamChunk::ServiceTier(tier));
            }
        }
        if let Some(charge) = self
            .billing_source
            .and_then(|source| source.reported(&response["usage"]))
        {
            chunks.push(charge);
        }
        if let Some(usage) = response_usage(response) {
            chunks.push(usage);
        }
    }
}

pub(super) fn response_usage(response: &Value) -> Option<StreamChunk> {
    let usage = response["usage"].as_object()?;
    let count = |n: Option<&Value>| n.and_then(super::value_as_u32).unwrap_or_default();
    let details = usage.get("input_tokens_details");
    Some(StreamChunk::Usage(TokenUsage {
        input_tokens: count(usage.get("input_tokens")),
        output_tokens: count(usage.get("output_tokens")),
        cache_read_tokens: count(details.and_then(|d| d.get("cached_tokens"))),
        cache_write_tokens: count(details.and_then(|d| d.get("cache_write_tokens"))),
    }))
}

// A completed event may still describe an interrupted generation. Decide
// before reconciling output so no pending calls or replay can escape.
fn terminal_reason(details: &Value, incomplete: bool) -> Result<&'static str, &'static str> {
    const UNKNOWN: &str = "Unrecognized incomplete Responses result.";
    if !incomplete && details.is_null() {
        return Ok("stop");
    }
    let fields = details.as_object().ok_or(UNKNOWN)?;
    if !incomplete && fields.keys().any(|key| key != "reason") {
        return Err(UNKNOWN);
    }
    match fields.get("reason") {
        None | Some(Value::Null) if !incomplete => Ok("stop"),
        Some(Value::String(reason)) => crate::interruption(reason)?.ok_or(UNKNOWN),
        _ => Err(UNKNOWN),
    }
}

fn item_id<'a>(item: &'a Value, mut id: Option<&'a str>) -> Result<Option<&'a str>, String> {
    for key in ["id", "item_id"] {
        if let Some(value) = item.get(key) {
            let current = value.as_str().ok_or(INVALID)?;
            if id.is_some_and(|prior| prior != current) {
                return Err(CONFLICT.into());
            }
            id = Some(current);
        }
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use StreamChunk::*;

    fn call(id: &str, call: &str, args: &str) -> Value {
        json!({"type":"function_call", "id":id, "call_id":call, "name":"read", "arguments":args})
    }

    fn done(reason: &str) -> StreamChunk {
        Done {
            stop_reason: reason.to_owned(),
        }
    }

    fn completed(output: Value) -> Value {
        json!({"type":"response.completed","response":{"status":"completed","output":output}})
    }

    #[test]
    fn completed_details_with_no_reason_reconcile_whole_and_streamed_calls_once() {
        for details in [Value::Null, json!({}), json!({"reason":null})] {
            for streamed in [false, true] {
                let mut decoder = Decoder::default();
                let item = call("fc", "c", "{}");
                if streamed {
                    for event in [
                        json!({"type":"response.output_item.added","output_index":0,"item":call("fc","c","")}),
                        json!({"type":"response.function_call_arguments.delta","item_id":"fc","delta":"{"}),
                        json!({"type":"response.output_item.done","output_index":0,"item":item}),
                    ] {
                        assert!(decoder.event(&event).unwrap().is_empty());
                    }
                }
                let mut event = completed(json!([item]));
                event["response"]["incomplete_details"] = details.clone();
                assert_eq!(
                    decoder.event(&event).unwrap(),
                    [
                        ToolCallStart {
                            call_id: "c".into(),
                            name: "read".into()
                        },
                        ToolCallArgsDelta {
                            call_id: "c".into(),
                            delta: "{}".into()
                        },
                        done("tool_calls")
                    ]
                );
                assert!(decoder.event(&event).is_err());
            }
        }
    }

    #[test]
    fn completed_details_interruption_preserves_text_and_usage_without_calls_or_replay() {
        for (reason, stop) in [
            ("max_output_tokens", "length"),
            ("content_filter", "content_filter"),
        ] {
            let mut decoder = Decoder::new(
                replay::Scope::new("provider", "endpoint", "model", "test-key"),
                false,
            );
            let message = json!({"type":"message","id":"msg","content":[{"type":"output_text","text":"partial"}]});
            let reasoning = json!({"type":"reasoning","id":"rs","encrypted_content":"opaque"});
            let item = call("fc", "c", "{}");
            let mut chunks = Vec::new();
            for event in [
                json!({"type":"response.output_item.done","output_index":0,"item":reasoning}),
                json!({"type":"response.output_text.delta","output_index":1,"item_id":"msg","delta":"part"}),
                json!({"type":"response.output_item.done","output_index":2,"item":item}),
                json!({"type":"response.output_item.added","output_index":3,"item":call("fc2","d","{")}),
                json!({"type":"response.completed","response":{
                    "status":"completed","id":"resp_1","incomplete_details":{"reason":reason},
                    "usage":{"input_tokens":5,"output_tokens":8},
                    "output":[reasoning,message,item,call("fc2","d","{"),call("fc3","e","{}")]
                }}),
            ] {
                chunks.extend(decoder.event(&event).unwrap());
            }
            assert_eq!(
                chunks,
                [
                    TextDelta("part".into()),
                    TextDelta("ial".into()),
                    Usage(TokenUsage {
                        input_tokens: 5,
                        output_tokens: 8,
                        cache_read_tokens: 0,
                        cache_write_tokens: 0
                    }),
                    done(stop),
                ]
            );
        }
    }

    #[test]
    fn completed_details_require_consistent_status_and_unambiguous_reasons() {
        for details in [
            json!([]),
            json!(true),
            json!("max_output_tokens"),
            json!({"unknown":"private"}),
            json!({"reason":null,"error":true}),
            json!({"reason":false}),
            json!({"reason":[]}),
            json!({"reason":"private"}),
            json!({"reason":"reasoning_deadline_exceeded"}),
            json!({"reason":"tool_calls"}),
            json!({"reason":"stop"}),
        ] {
            let mut event = completed(json!([call("fc", "c", "{}")]));
            event["response"]["incomplete_details"] = details;
            let error = Decoder::default().event(&event).unwrap_err();
            assert!(!error.contains("private"));
        }
        for status in ["incomplete", "cancelled", "failed"] {
            let mut event = completed(json!([call("fc", "c", "{}")]));
            event["response"]["status"] = json!(status);
            event["response"]["incomplete_details"] = json!({"reason":null});
            assert!(Decoder::default().event(&event).is_err());
        }
        for details in [Value::Null, json!({}), json!({"reason":null})] {
            let event = json!({"type":"response.incomplete","response":{"status":"incomplete",
                "incomplete_details":details,"output":[call("fc","c","{}")]}});
            assert!(Decoder::default().event(&event).is_err());
        }
        let mut event = completed(json!([call("fc", "c", "{}")]));
        event["response"]["incomplete_details"] = json!({"reason":"max_output_tokens"});
        event["finish_reason"] = json!("content_filter");
        assert!(Decoder::default().event(&event).is_err());
        event["finish_reason"] = Value::Null;
        event["response"]["native_finish_reason"] = json!("stop");
        assert!(Decoder::default().event(&event).is_err());
    }

    #[test]
    fn text_and_summary_snapshots_emit_only_missing_suffixes_and_no_encrypted_fields() {
        let mut decoder = Decoder::default();
        let mut chunks = Vec::new();
        for event in [
            json!({"type":"response.created","response":{"id":"resp"}}),
            json!({"type":"response.reasoning_summary_text.delta","item_id":"r","output_index":0,"delta":"Plan"}),
            json!({"type":"response.reasoning_summary_text.done","item_id":"r","output_index":0,"text":"Plan."}),
            json!({"type":"response.output_text.delta","item_id":"m","output_index":1,"delta":"Hel"}),
            json!({"type":"response.output_text.done","item_id":"m","output_index":1,"text":"Hello"}),
            json!({"type":"response.completed","response":{"id":"resp","usage":{"input_tokens":19,"output_tokens":4,"input_tokens_details":{"cached_tokens":7}},
            "output":[
                {"type":"reasoning","id":"r","encrypted_content":"never emit","summary":[{"type":"summary_text","text":"Plan."}]},
                {"type":"message","id":"m","content":[{"type":"output_text","text":"Hello"},{"type":"output_text","text":"!"}]}
            ]}}),
        ] {
            chunks.extend(decoder.event(&event).unwrap());
        }
        assert_eq!(
            chunks,
            vec![
                ReasoningDelta("Plan".into()),
                ReasoningDelta(".".into()),
                TextDelta("Hel".into()),
                TextDelta("lo".into()),
                TextDelta("!".into()),
                Usage(TokenUsage {
                    input_tokens: 19,
                    output_tokens: 4,
                    cache_read_tokens: 7,
                    cache_write_tokens: 0
                }),
                done("stop")
            ]
        );
        assert!(decoder.event(&completed(json!([]))).is_err());
    }

    #[test]
    fn interrupted_refused_or_conflicting_metadata_cannot_create_replay_state() {
        let reasoning = json!({"type":"reasoning","id":"rs_1","encrypted_content":"opaque"});
        let message = json!({"type":"message","id":"msg_1","content":[{"type":"output_text","text":"visible"}]});
        let refusal =
            json!({"type":"message","id":"msg_1","content":[{"type":"refusal","refusal":"no"}]});
        let mut conflict = reasoning.clone();
        conflict["encrypted_content"] = json!("changed");
        for event in [
            completed(json!([reasoning])),
            completed(json!([reasoning, refusal])),
            completed(json!([conflict, message])),
            json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"},"output":[reasoning,message]}}),
        ] {
            let mut decoder = Decoder::new(
                replay::Scope::new("provider", "endpoint", "model", "test-key"),
                false,
            );
            let start = decoder
                .event(
                    &json!({"type":"response.output_item.done","output_index":0,"item":reasoning}),
                )
                .unwrap();
            assert!(start.is_empty());
            let chunks = decoder.event(&event).unwrap();
            assert!(!chunks.iter().any(|item| matches!(item, ProviderReplay(_))));
        }
    }

    #[test]
    fn interleaved_arguments_stay_buffered_and_release_once_in_output_order() {
        let mut decoder = Decoder::default();
        let args = r#"{"path":"a"}"#;
        let a = call("fc_a", "call_a", args);
        let b = call("fc_b", "call_b", "{}");
        for event in [
            json!({"type":"response.output_item.added","output_index":1,"item":call("fc_b","call_b","")}),
            json!({"type":"response.output_item.added","output_index":0,"item":call("fc_a","call_a","")}),
            json!({"type":"response.function_call_arguments.delta","item_id":"fc_a","output_index":0,"delta":"{"}),
            json!({"type":"response.function_call_arguments.delta","item_id":"fc_b","delta":"{}"}),
            json!({"type":"response.function_call_arguments.delta","item_id":"fc_a","delta":&args[1..]}),
            json!({"type":"response.function_call_arguments.done","item_id":"fc_b","arguments":"{}"}),
            json!({"type":"response.output_item.done","output_index":1,"item":b}),
        ] {
            assert!(decoder.event(&event).unwrap().is_empty());
        }
        assert_eq!(
            decoder.event(&completed(json!([a, b]))).unwrap(),
            vec![
                ToolCallStart {
                    call_id: "call_a".into(),
                    name: "read".into()
                },
                ToolCallArgsDelta {
                    call_id: "call_a".into(),
                    delta: args.into()
                },
                ToolCallStart {
                    call_id: "call_b".into(),
                    name: "read".into()
                },
                ToolCallArgsDelta {
                    call_id: "call_b".into(),
                    delta: "{}".into()
                },
                done("tool_calls")
            ]
        );
    }

    #[test]
    fn terminal_only_and_finalized_stream_only_calls_are_equivalent() {
        let output = call("fc", "call", "{}");
        let mut decoder = Decoder::default();
        let expected = decoder.event(&completed(json!([output]))).unwrap();
        assert!(matches!(&expected[0], ToolCallStart {call_id,..} if call_id == "call"));
        let mut decoder = Decoder::default();
        assert!(decoder
            .event(&json!({"type":"response.output_item.done","output_index":0,"item":output}))
            .unwrap()
            .is_empty());
        assert_eq!(
            decoder
                .event(&json!({"type":"response.completed","response":{"status":"completed"}}))
                .unwrap(),
            expected
        );
    }

    #[test]
    fn incomplete_failed_and_refused_responses_never_release_buffered_calls() {
        for (reason, expected) in [
            ("max_output_tokens", "length"),
            ("content_filter", "content_filter"),
        ] {
            let mut decoder = Decoder::default();
            decoder.event(&json!({"type":"response.output_item.added","output_index":0,"item":call("fc","call","{")})).unwrap();
            assert_eq!(decoder.event(&json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":reason}}})).unwrap(), vec![done(expected)]);
        }
        let mut decoder = Decoder::default();
        assert_eq!(
            decoder
                .event(&json!({"type":"response.refusal.delta","output_index":1,"delta":"No."}))
                .unwrap(),
            vec![TextDelta("No.".into())]
        );
        let refusal = json!({"type":"message","content":[{"type":"refusal","refusal":"No."}]});
        assert_eq!(
            decoder
                .event(&completed(json!([call("fc", "call", "{}"), refusal])))
                .unwrap(),
            vec![done("refusal")]
        );
        for kind in ["error", "response.failed", "response.cancelled"] {
            let mut decoder = Decoder::default();
            assert!(decoder.event(&json!({"type":"response.output_item.done","output_index":0,"item":call("fc","call","{}")})).unwrap().is_empty());
            let error = decoder
                .event(&json!({"type":kind,"message":"SENSITIVE"}))
                .unwrap_err();
            assert!(!error.contains("SENSITIVE"));
        }
    }

    #[test]
    fn refusal_header_blocks_tools_even_if_refusal_text_is_missing() {
        let mut decoder = Decoder::default();
        decoder.event(&json!({"type":"response.content_part.added","output_index":1,"part":{"type":"refusal"}})).unwrap();
        let output = json!([call("fc","c","{}"),{"type":"message","content":[]}]);
        assert_eq!(
            decoder.event(&completed(output)).unwrap(),
            vec![done("refusal")]
        );
    }

    #[test]
    fn id_only_relay_routes_parallel_arguments_and_rejects_changed_final_bytes() {
        let mut decoder = Decoder::default();
        for (id, call_id) in [("first", "a"), ("second", "b")] {
            decoder
                .event(&json!({"type":"response.output_item.added","item":call(id,call_id,"")}))
                .unwrap();
        }
        for id in ["second", "first"] {
            decoder.event(&json!({"type":"response.function_call_arguments.done","item_id":id,"arguments":"{}"})).unwrap();
        }
        let output = json!([
            call("first", "a", "{}"),
            call("second", "b", r#"{"extra":1}"#)
        ]);
        assert!(decoder.event(&completed(output)).is_err());
    }

    #[test]
    fn responses_bind_explicit_ids_without_conflating_items_calls_and_events() {
        let function = call("fc", "call", "{}");
        for with_id in [false, true] {
            let mut decoder = Decoder::default();
            assert!(decoder
                .event(&json!({"type":"response.output_item.done",
                    "id":"event-1","item_id":"fc","response_id":"resp","item":function
                }))
                .unwrap()
                .is_empty());
            let mut terminal = completed(json!([function]));
            terminal["id"] = json!("event-2");
            assert!(decoder
                .error_usage(&json!({"id":"foreign","usage":{"output_tokens":8}}))
                .is_empty());
            assert!(
                matches!(decoder.error_usage(&json!({"id":"event-2","response_id":"resp","usage":{"output_tokens":8}})).as_slice(),
                [Usage(u)] if u.output_tokens == 8)
            );
            if with_id {
                terminal["response_id"] = json!("resp");
                terminal["response"]["id"] = json!("resp");
            }
            assert!(matches!(decoder.event(&terminal).unwrap().as_slice(),
                [ToolCallStart { call_id, .. }, ToolCallArgsDelta { .. }, Done { .. }] if call_id == "call"));
        }
    }

    #[test]
    fn responses_malformed_or_conflicting_ids_cannot_release_calls_or_bill_a_different_lane() {
        let function = call("fc", "call", "{}");
        for bad in [
            json!("foreign"),
            json!(""),
            json!("PRIVATE id"),
            json!(3),
            json!({}),
            Value::Null,
        ] {
            for outer in [false, true] {
                let mut decoder = Decoder::default();
                assert!(decoder
                    .event(&json!({"type":"response.output_item.done",
                        "response_id":"resp","item":function
                    }))
                    .unwrap()
                    .is_empty());
                let mut terminal = completed(json!([function]));
                terminal["response"]["usage"] = json!({"input_tokens":123,"output_tokens":45});
                if outer {
                    terminal["response_id"] = bad.clone();
                } else {
                    terminal["response"]["id"] = bad.clone();
                }
                // A mismatched SSE name can enter the accounting path
                // without first invoking the JSON decoder.
                assert!(decoder.error_usage(&terminal).is_empty(), "{terminal}");
                let error = decoder.event(&terminal).unwrap_err();
                assert!(!error.contains("PRIVATE"));
                assert!(decoder.error_usage(&terminal).is_empty());
            }
        }
        let mut decoder = Decoder::default();
        decoder
            .event(&json!({"type":"response.created","response":{"id":"resp"}}))
            .unwrap();
        assert!(decoder
            .event(
                &json!({"type":"response.output_item.done","response_id":"foreign","item":function})
            )
            .is_err());

        let mut decoder = Decoder::default();
        let mut mixed = completed(json!([function]));
        mixed["response_id"] = json!("one");
        mixed["response"]["id"] = json!("two");
        mixed["response"]["usage"] = json!({"output_tokens":5});
        assert!(decoder.event(&mixed).is_err());
        assert!(decoder.error_usage(&mixed).is_empty());
    }

    #[test]
    fn flat_function_identity_cannot_acquire_a_namespace_mid_stream() {
        let opened = json!({"type":"response.output_item.added","output_index":0,
            "item":call("fc","call","")});
        let output = call("fc", "call", "{}");
        let done = completed(json!([output]));
        for namespace in [
            Value::Null,
            json!(""),
            json!("private-group"),
            json!(false),
            json!({"name":"private-group"}),
        ] {
            for mut event in [
                opened.clone(),
                json!({"type":"response.function_call_arguments.delta","item_id":"fc","delta":"{}"}),
                json!({"type":"response.function_call_arguments.done","item_id":"fc","arguments":"{}"}),
                json!({"type":"response.output_item.done","item":output}),
                done.clone(),
            ] {
                let mut decoder = Decoder::default();
                if event != opened {
                    assert!(decoder.event(&opened).unwrap().is_empty());
                }
                if event.get("item").is_some() {
                    event["item"]["namespace"] = namespace.clone();
                } else if event == done {
                    event["response"]["output"][0]["namespace"] = namespace.clone();
                } else {
                    event["namespace"] = namespace.clone();
                }
                let result = decoder.event(&event);
                if namespace.is_null() {
                    let mut chunks = result.unwrap();
                    if chunks.is_empty() {
                        chunks = decoder.event(&done).unwrap();
                    }
                    assert!(matches!(&chunks[..], [
                        ToolCallStart { call_id, .. }, ToolCallArgsDelta { .. }, Done { .. }
                    ] if call_id=="call"));
                } else {
                    assert!(!result.unwrap_err().contains("private-group"));
                    assert!(decoder.event(&done).is_err());
                }
            }
        }
    }

    #[test]
    fn damaged_responses_events_after_a_staged_call_cannot_authorize_or_reopen_it() {
        let first = call("fc", "call", "{}");
        for bad in [
            json!(["PRIVATE"]),
            json!(42),
            json!(false),
            json!("PRIVATE"),
            json!({"type":null}),
            json!({"type":true}),
            json!({"type":7}),
            json!({"type":{"error":"PRIVATE"}}),
            json!({"type":["response.completed"]}),
            json!({"type":""}),
            json!({"type":" "}),
            json!({"type":"response.failed\n"}),
            json!({"error":{"message":"PRIVATE"}}),
            json!({"response":{"error":"PRIVATE"}}),
            json!({"type":"response.output_text.delta","output_index":1,"content_index":"0","delta":"PRIVATE"}),
            json!({"type":"response.refusal.done","output_index":1,"content_index":-1,"refusal":"PRIVATE"}),
            json!({"type":"response.reasoning_summary_text.done","output_index":1,"summary_index":1.25,"text":"PRIVATE"}),
            json!({"type":"response.content_part.added","output_index":1,"content_index":{},"part":{"type":"output_text"}}),
            json!({"type":"response.reasoning_summary_part.done","output_index":1,"summary_index":[],"part":{"type":"summary_text","text":"PRIVATE"}}),
        ] {
            let mut decoder = Decoder::default();
            let staged = json!({"type":"response.output_item.done","output_index":0,"item":first});
            assert!(decoder.event(&staged).unwrap().is_empty());
            let error = decoder.event(&bad).unwrap_err();
            assert!(!error.contains("PRIVATE"));
            assert!(decoder.event(&completed(json!([first]))).is_err());
        }
    }

    #[test]
    fn responses_keepalives_future_events_and_null_part_positions_stay_compatible() {
        let mut decoder = Decoder::default();
        for frame in [
            Value::Null,
            json!({}),
            json!({"keepalive":true,"error":null}),
            json!({"type":"response.future_event","data":{"type":false}}),
        ] {
            assert!(decoder.event(&frame).unwrap().is_empty());
        }
        for (kind, index, text, chunk) in [
            (
                "response.output_text.delta",
                0,
                "text",
                TextDelta("text".into()),
            ),
            (
                "response.reasoning_summary_text.delta",
                1,
                "summary",
                ReasoningDelta("summary".into()),
            ),
        ] {
            let delta = json!({"type":kind,"output_index":index,"delta":text,
                "content_index":null,"summary_index":null});
            assert_eq!(decoder.event(&delta).unwrap(), [chunk]);
        }
        let terminal = completed(json!([
            {"type":"message","content":[{"type":"output_text","text":"text"}]},
            {"type":"reasoning","summary":[{"type":"summary_text","text":"summary"}]}
        ]));
        assert_eq!(decoder.event(&terminal).unwrap(), [done("stop")]);
    }

    #[test]
    fn responses_item_errors_never_release_staged_or_sibling_calls() {
        let first = call("first", "one", "{}");
        let mut failed = call("second", "two", "{}");
        failed["error"] = json!({"message":"PRIVATE"});
        for terminal in [
            completed(json!([first, failed])),
            json!({"type":"response.output_item.added","output_index":1,"item":failed}),
            json!({"type":"response.output_item.done","output_index":1,"item":failed}),
        ] {
            let mut decoder = Decoder::default();
            assert!(decoder
                .event(&json!({"type":"response.output_item.done","output_index":0,"item":first}))
                .unwrap()
                .is_empty());
            let error = decoder.event(&terminal).unwrap_err();
            assert!(!error.contains("PRIVATE"));
            assert!(decoder.event(&completed(json!([first]))).is_err());
        }
    }

    #[test]
    fn interrupted_native_responses_cannot_commit_staged_calls_or_siblings() {
        let output = json!([call("fc_a", "a", "{}"), call("fc_b", "b", "{}")]);
        let last = completed(output.clone());
        for (outer, nested) in [
            (json!("MAX_TOKENS"), Value::Null),
            (json!("SAFETY"), Value::Null),
            (json!("refusal"), Value::Null),
            (json!("network_error"), Value::Null),
            (json!("MALFORMED_FUNCTION_CALL"), Value::Null),
            (json!("private"), Value::Null),
            (json!(""), Value::Null),
            (json!({"private":true}), Value::Null),
            (json!(false), Value::Null),
            (json!("STOP"), json!("tool_use")),
            (json!("tool_calls"), json!("max_tokens")),
        ] {
            for (a, b) in [(&outer, &nested), (&nested, &outer)] {
                for staged in [false, true] {
                    let mut decoder = Decoder::default();
                    if staged {
                        assert!(decoder
                            .event(&json!({"type":"response.output_item.done",
                            "output_index":0,"item":output[0]}))
                            .unwrap()
                            .is_empty());
                    }
                    let mut event = last.clone();
                    event["native_finish_reason"] = a.clone();
                    event["response"]["native_finish_reason"] = b.clone();
                    event["response"]["finish_reason"] = json!("tool_calls");
                    event["response"]["usage"] = json!({"input_tokens":3,"output_tokens":2});
                    assert!(!decoder.event(&event).unwrap_err().contains("private"));
                    assert!(matches!(decoder.error_usage(&event).as_slice(), [Usage(u)]
                        if u.input_tokens == 3 && u.output_tokens == 2));
                    assert!(decoder.event(&last).is_err());
                }
            }
        }
    }

    #[test]
    fn responses_native_finish_agrees_with_normalized_stops_and_incomplete_details() {
        for label in ["tool_use", "tool_calls", "STOP", "end_turn"] {
            let mut event = completed(json!([call("fc", "a", "{}")]));
            event["native_finish_reason"] = json!(label);
            event["response"]["native_finish_reason"] = json!(label.to_ascii_lowercase());
            event["finish_reason"] = json!("tool_calls");
            let chunks = Decoder::default().event(&event).unwrap();
            assert!(
                matches!(&chunks[..], [ToolCallStart {..}, ToolCallArgsDelta {..}, Done {stop_reason}] if stop_reason == "tool_calls")
            );
        }
        for (reason, native, stop) in [
            ("max_output_tokens", "MAX_TOKENS", "length"),
            ("content_filter", "SAFETY", "content_filter"),
            ("refusal", "REFUSAL", "refusal"),
        ] {
            let mut event = json!({"type":"response.incomplete","response":{
                "status":"incomplete","incomplete_details":{"reason":reason},
                "native_finish_reason":native,"output":[call("fc","a","{}")]
            }});
            assert_eq!(Decoder::default().event(&event).unwrap(), [done(stop)]);
            event["response"]["native_finish_reason"] = json!("STOP");
            assert!(Decoder::default().event(&event).is_err());
        }
    }

    #[test]
    fn responses_pauses_block_tools_on_both_envelopes_and_keep_usage() {
        for key in ["finish_reason", "stop_reason", "native_finish_reason"] {
            for outer in [false, true] {
                let mut decoder = Decoder::default();
                let mut terminal = completed(json!([call("first", "one", "{}")]));
                terminal["response"]["usage"] = json!({"input_tokens":3,"output_tokens":2});
                terminal["response"]["finish_reason"] = json!("tool_calls");
                if outer {
                    terminal[key] = json!(" PAUSE_TURN ");
                } else {
                    terminal["response"][key] = json!("pause_turn");
                }
                assert!(decoder.event(&terminal).is_err(), "{terminal}");
                assert!(
                    matches!(decoder.error_usage(&terminal).as_slice(), [Usage(u)] if u.input_tokens == 3 && u.output_tokens == 2)
                );
            }
        }
    }

    #[test]
    fn rejects_unfinished_or_conflicting_calls_without_argument_disclosure() {
        for event in [
            json!({"type":"response.completed","response":{}}),
            json!({"error":{"message":"SENSITIVE"}}),
            json!({"type":"response.completed","response":{"error":{"message":"SENSITIVE"}}}),
            json!({"type":"response.completed","response":{"status":"failed"}}),
            completed(json!([])),
            completed(json!([call("fc", "other", "{}")])),
            completed(json!([call("changed", "call", "{}")])),
            completed(json!([call("fc", "call", "{}"), call("fc2", "call", "{}")])),
            completed(json!([call("fc", "call", "SENSITIVE")])),
            completed(json!([call("fc", "call", "[]")])),
            json!({"type":"response.output_item.done","item":{"id":"fc","type":"function_call","name":"write"}}),
            json!({"type":"response.output_item.done","output_index":0,"item_id":"other","item":call("fc","call","{}")}),
            json!({"type":"response.function_call_arguments.delta","output_index":-1,"item_id":"fc","delta":"{}"}),
            json!({"type":"response.function_call_arguments.done","output_index":0,"call_id":"other","arguments":"{}"}),
            json!({"type":"response.function_call_arguments.delta","output_index":1,"item_id":"fc","delta":"SENSITIVE"}),
        ] {
            let mut decoder = Decoder::default();
            assert!(decoder.event(&json!({"type":"response.output_item.added","output_index":0,"item":call("fc","call","")})).unwrap().is_empty());
            let error = decoder.event(&event).unwrap_err();
            assert!(!error.contains("SENSITIVE"));
            assert!(decoder
                .event(&completed(json!([call("fc", "call", "{}")])))
                .is_err());
        }
    }
}
