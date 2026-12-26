//! Validate event declarations before exposing them to the assistant.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::limits::{bound_optional, valid_identifier, MAX_METADATA_CHARS, MAX_NAME_CHARS};
use super::{modern, protocol, McpError};

pub(super) const MAX_TYPES: usize = 128;
const MAX_BYTES: usize = 64 * 1024;

/// Discovery is push-only by default for existing callers. An explicit
/// "all" also describes webhook types, without creating a delivery endpoint.
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(try_from = "String")]
pub(super) enum Delivery {
    #[default]
    Push,
    Poll,
    All,
}

impl TryFrom<String> for Delivery {
    type Error = &'static str;

    fn try_from(mode: String) -> Result<Self, Self::Error> {
        match mode.as_str() {
            "push" => Ok(Self::Push),
            "poll" => Ok(Self::Poll),
            "all" => Ok(Self::All),
            _ => Err("delivery must be push, poll or all"),
        }
    }
}

#[derive(PartialEq, Serialize)]
pub(super) struct EventDescriptor {
    server: String,
    pub(super) event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    delivery: Vec<&'static str>,
    pub(super) args: Value,
    pub(super) data: Value,
}

pub(super) struct EventCatalog {
    pub(super) events: Vec<EventDescriptor>,
    pub(super) truncated: bool,
}

impl EventCatalog {
    pub(super) fn parse(
        server: &str,
        types: &[Value],
        filter: Delivery,
        incomplete: bool,
    ) -> Result<Self, McpError> {
        let mut events = Vec::new();
        let mut bytes = 0;
        let mut truncated = incomplete || types.len() > MAX_TYPES;
        // A duplicate is ambiguous even across delivery modes or if the
        // second declaration is hidden, malformed or beyond the output cap.
        let mut names = BTreeMap::new();
        for name in types.iter().filter_map(|item| item["name"].as_str()) {
            *names.entry(name).or_insert(0usize) += 1;
        }
        for item in types.iter().take(MAX_TYPES) {
            let Some(name) = item["name"].as_str() else {
                continue;
            };
            if names.get(name) != Some(&1) {
                continue;
            }
            let Some(entry) = EventDescriptor::parse(server, name, item, filter) else {
                continue;
            };
            let size = serde_json::to_vec(&entry)
                .map_err(|_| McpError::Protocol("Invalid MCP event descriptor".into()))?
                .len()
                + 1;
            if bytes + size > MAX_BYTES {
                truncated = true;
                continue;
            }
            bytes += size;
            events.push(entry);
        }
        Ok(Self { events, truncated })
    }
}

impl EventDescriptor {
    fn parse(server: &str, name: &str, item: &Value, filter: Delivery) -> Option<Self> {
        if valid_identifier(name, MAX_NAME_CHARS) != Some(name)
            || !protocol::assistant_content(item)
            || ["title", "description"]
                .iter()
                .any(|field| item.get(*field).is_some_and(|text| !text.is_string()))
        {
            return None;
        }

        let mut delivery = Vec::new();
        for mode in item["delivery"].as_array()? {
            // The extension allows new strings. Only expose understood modes,
            // preserving their order without echoing untrusted extra values.
            let mode = match mode.as_str()? {
                "push" => "push",
                "poll" => "poll",
                "webhook" => "webhook",
                _ => continue,
            };
            if !delivery.contains(&mode) {
                delivery.push(mode);
            }
        }
        let matches = match filter {
            Delivery::Push => delivery.contains(&"push"),
            Delivery::Poll => delivery.contains(&"poll"),
            Delivery::All => !delivery.is_empty(),
        };
        if !matches || !modern::valid_schema(&item["inputSchema"]) {
            return None;
        }
        protocol::tool_schema(Some(&item["inputSchema"]))?;
        protocol::tool_schema(Some(&item["payloadSchema"]))?;
        Some(Self {
            server: server.to_owned(),
            event: name.to_owned(),
            title: bound_optional(item["title"].as_str(), MAX_METADATA_CHARS),
            description: bound_optional(item["description"].as_str(), MAX_METADATA_CHARS),
            delivery,
            args: item["inputSchema"].clone(),
            data: item["payloadSchema"].clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn descriptor(index: usize) -> Value {
        json!({"name":format!("event-{index}"),"delivery":["poll"],"inputSchema":{},"payloadSchema":{}})
    }

    #[test]
    fn a_duplicate_across_the_item_boundary_stays_ambiguous() {
        let mut items = (0..MAX_TYPES).map(descriptor).collect::<Vec<_>>();
        items.push(descriptor(0));
        let result = EventCatalog::parse("activity", &items, Delivery::Poll, false).unwrap();
        assert!(result.truncated);
        assert_eq!(result.events.len(), MAX_TYPES - 1);
        assert!(!result.events.iter().any(|e| e.event == "event-0"));
    }

    #[test]
    fn oversized_schema_does_not_skip_a_smaller_sibling_or_overrun_output_budget() {
        let mut large = descriptor(0);
        large["payloadSchema"]["description"] = json!("x".repeat(MAX_BYTES));
        let result =
            EventCatalog::parse("activity", &[large, descriptor(1)], Delivery::All, false).unwrap();
        assert!(result.truncated);
        assert_eq!(result.events.len(), 1);
        assert_eq!(result.events[0].event, "event-1");
    }
}
