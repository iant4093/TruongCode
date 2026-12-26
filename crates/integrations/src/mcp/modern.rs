//! Sessionless MCP discovery and routing for the 2026-07-28 revision.

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{json, Value};

use super::{McpError, MODERN_PROTOCOL_VERSION};

pub(super) const EVENTS: &str = "io.modelcontextprotocol/events";
const VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const MAX_FIELDS: usize = 64;
const MAX_HEADER_BYTES: usize = 16 * 1024;

pub(super) fn params(mut params: Value) -> Value {
    params["_meta"] = json!({
        (VERSION): MODERN_PROTOCOL_VERSION,
        "io.modelcontextprotocol/clientInfo": {
            "name": "opencode-rs",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "io.modelcontextprotocol/clientCapabilities": {
            "extensions": { (EVENTS): {} },
        },
    });
    params
}

pub(super) fn is_modern(message: &Value) -> bool {
    is_modern_params(&message["params"])
}

pub(super) fn is_modern_params(params: &Value) -> bool {
    params["_meta"][VERSION] == MODERN_PROTOCOL_VERSION
}

pub(super) fn check_discovery(result: &Value) -> Result<(), McpError> {
    if !result["supportedVersions"]
        .as_array()
        .is_some_and(|versions| {
            versions
                .iter()
                .any(|version| version == MODERN_PROTOCOL_VERSION)
        })
    {
        return Err(McpError::Protocol(
            "MCP discovery did not advertise supported revision 2026-07-28".into(),
        ));
    }
    if !result["capabilities"].is_object() {
        return Err(McpError::Protocol(
            "missing MCP discovery capabilities".into(),
        ));
    }
    Ok(())
}

fn invalid() -> McpError {
    McpError::Protocol("invalid MCP routing header or value".into())
}

fn header(value: &str) -> Result<HeaderValue, McpError> {
    if value.len() > MAX_HEADER_BYTES {
        return Err(invalid());
    }
    let plain = value.trim() == value
        && !value.bytes().any(|b| !(0x20..=0x7e).contains(&b))
        && !(value.starts_with("=?base64?") && value.ends_with("?="));
    let mut encoded = if plain {
        HeaderValue::from_str(value)
    } else {
        let encoded = opencode_core::encode_base64(value.as_bytes());
        HeaderValue::from_str(&format!("=?base64?{encoded}?="))
    }
    .map_err(|_| invalid())?;
    encoded.set_sensitive(true);
    Ok(encoded)
}

#[derive(Clone, Copy, PartialEq)]
enum Location {
    Root,
    Property,
    Unsupported,
}

/// Read annotations only from statically reachable object properties. A schema
/// error removes that tool, never the whole catalog. Invalid argument values
/// fail the call without sending a body whose headers would disagree with it.
fn parameters(
    schema: &Value,
    args: Option<&Value>,
    location: Location,
    fields: &mut HeaderMap<Option<HeaderValue>>,
) -> Result<(), McpError> {
    match schema {
        Value::Object(object) => {
            if let Some(annotation) = object.get("x-mcp-header") {
                let name = annotation.as_str().ok_or_else(invalid)?;
                if location != Location::Property
                    || name.is_empty()
                    || name.len() > 128
                    || fields.len() >= MAX_FIELDS
                {
                    return Err(invalid());
                }
                let key = HeaderName::from_bytes(format!("mcp-param-{name}").as_bytes())
                    .map_err(|_| invalid())?;
                let kind = schema["type"].as_str().ok_or_else(invalid)?;
                if fields.contains_key(&key) || !matches!(kind, "string" | "integer" | "boolean") {
                    return Err(invalid());
                }
                let value = match args {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) if kind == "string" => Some(header(s)?),
                    Some(Value::Bool(b)) if kind == "boolean" => {
                        Some(header(if *b { "true" } else { "false" })?)
                    }
                    Some(Value::Number(n)) if kind == "integer" => {
                        let n = n
                            .as_i64()
                            .filter(|v| v.unsigned_abs() <= 9_007_199_254_740_991)
                            .ok_or_else(invalid)?;
                        Some(header(&n.to_string())?)
                    }
                    _ => return Err(invalid()),
                };
                fields.insert(key, value);
            }
            for (key, child) in object {
                match key.as_str() {
                    // These contain literal instances. A property named
                    // x-mcp-header in a default or example is ordinary data.
                    "const" | "default" | "enum" | "examples" | "example" => {}
                    // A map's keys are user-selected names, not schema
                    // keywords. Only a chain of properties mirrors an argument.
                    "properties" | "patternProperties" | "dependentSchemas" | "dependencies"
                    | "$defs" | "definitions" => {
                        let map = child.as_object().ok_or_else(invalid)?;
                        let reachable = key == "properties" && location != Location::Unsupported;
                        for (property, definition) in map {
                            let (value, location) = if reachable {
                                (args.and_then(|a| a.get(property)), Location::Property)
                            } else {
                                (None, Location::Unsupported)
                            };
                            parameters(definition, value, location, fields)?;
                        }
                    }
                    _ if child.is_object() || child.is_array() => {
                        parameters(child, None, Location::Unsupported, fields)?;
                    }
                    _ => {}
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                parameters(item, None, Location::Unsupported, fields)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn valid_schema(schema: &Value) -> bool {
    parameters(schema, None, Location::Root, &mut HeaderMap::default()).is_ok()
}

/// Permit a second reviewed submission only when it would change the
/// effective routing headers and nothing in the actual argument contract.
/// Preserve all literal data, including defaults with "x-mcp-header" keys.
pub(super) fn reroutes(before: &Value, after: &Value, args: &Value) -> bool {
    fn strip(schema: &mut Value) {
        if let Some(fields) = schema.get_mut("properties").and_then(Value::as_object_mut) {
            for field in fields.values_mut() {
                if let Some(object) = field.as_object_mut() {
                    object.remove("x-mcp-header");
                }
                strip(field);
            }
        }
    }
    fn effective(schema: &Value, args: &Value) -> Option<HeaderMap> {
        let mut fields = HeaderMap::default();
        parameters(schema, Some(args), Location::Root, &mut fields).ok()?;
        let mut sent = HeaderMap::new();
        for (key, value) in fields.iter() {
            if let Some(value) = value {
                sent.insert(key.clone(), value.clone());
            }
        }
        Some(sent)
    }
    if before == after {
        return false;
    }
    let (Some(old), Some(new)) = (effective(before, args), effective(after, args)) else {
        return false;
    };
    if old == new {
        return false;
    }
    let (mut a, mut b) = (before.clone(), after.clone());
    strip(&mut a);
    strip(&mut b);
    a == b
}

/// Body and HTTP routing metadata come from the same request. Configured
/// headers cannot override the method, inject a session, or provide arguments.
pub(super) fn route(
    headers: &mut HeaderMap,
    message: &Value,
    method: &str,
    schema: Option<&Value>,
) -> Result<(), McpError> {
    headers.remove("mcp-session-id");
    headers.remove("mcp-name");
    let configured = headers
        .keys()
        .filter(|k| k.as_str().starts_with("mcp-param-"))
        .cloned()
        .collect::<Vec<_>>();
    for key in configured {
        headers.remove(key);
    }
    headers.insert(
        "mcp-protocol-version",
        HeaderValue::from_static(MODERN_PROTOCOL_VERSION),
    );
    headers.insert(
        "mcp-method",
        HeaderValue::from_str(method).map_err(|_| invalid())?,
    );
    let params = &message["params"];
    let name = match method {
        "tools/call" | "prompts/get" | "events/poll" => Some(&params["name"]),
        "resources/read" => Some(&params["uri"]),
        _ => None,
    };
    if let Some(name) = name {
        headers.insert("mcp-name", header(name.as_str().ok_or_else(invalid)?)?);
    }
    if let Some(schema) = schema {
        let mut fields = HeaderMap::default();
        parameters(schema, params.get("arguments"), Location::Root, &mut fields)?;
        let mut total = 0;
        for (key, value) in &fields {
            if let Some(value) = value {
                total += key.as_str().len() + value.as_bytes().len();
                if total > MAX_HEADER_BYTES {
                    return Err(invalid());
                }
                headers.insert(key.clone(), value.clone());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_lookup_keeps_the_uri_in_the_body_while_resource_reads_route_by_uri() {
        let uri = "skill://example/private/SKILL.md";
        let message = json!({"params":params(json!({"uri":uri}))});
        let mut headers = HeaderMap::new();
        headers.insert("mcp-name", HeaderValue::from_static("untrusted"));
        headers.insert("mcp-param-uri", HeaderValue::from_static("untrusted"));
        route(&mut headers, &message, "skills/get", None).unwrap();
        assert_eq!(headers["mcp-method"], "skills/get");
        assert!(!headers.contains_key("mcp-name"));
        assert!(!headers.contains_key("mcp-param-uri"));
        assert!(headers.values().all(|value| value != uri));
        assert_eq!(message["params"]["uri"], uri);
        route(&mut headers, &message, "resources/read", None).unwrap();
        assert_eq!(headers["mcp-name"], uri);
    }

    #[test]
    fn header_annotations_are_distinct_from_instance_keys_and_schema_names() {
        for (key, value) in [
            ("example", json!({"x-mcp-header":false})),
            ("examples", json!([{"x-mcp-header":"invalid name"}])),
            ("const", json!({"x-mcp-header":"value"})),
            ("default", json!({"x-mcp-header":"value"})),
            ("enum", json!([{"x-mcp-header":"value"}])),
            ("$defs", json!({"x-mcp-header":{"type":"string"}})),
            (
                "patternProperties",
                json!({"x-mcp-header":{"type":"string"}}),
            ),
            ("properties", json!({"x-mcp-header":{"type":"string"}})),
        ] {
            let schema = json!({"type":"object",key:value});
            assert!(valid_schema(&schema), "{key}");
            let mut fields = HeaderMap::default();
            parameters(
                &schema,
                Some(&json!({"x-mcp-header":"value"})),
                Location::Root,
                &mut fields,
            )
            .unwrap();
            assert!(fields.is_empty());
        }
    }
    #[test]
    fn unreachable_header_annotations_are_rejected_even_inside_named_schema_maps() {
        let annotation = json!({"type":"integer","x-mcp-header":"count"});
        for key in [
            "patternProperties",
            "$defs",
            "definitions",
            "dependentSchemas",
            "dependencies",
        ] {
            for name in ["sample", "default", "x-mcp-header"] {
                let schema = json!({key:{name:{"properties":{"limit":annotation}}}});
                assert!(!valid_schema(&schema), "{key}/{name}");
            }
        }
        for key in [
            "not",
            "if",
            "then",
            "else",
            "contains",
            "items",
            "additionalProperties",
            "unevaluatedItems",
            "propertyNames",
            "contentSchema",
        ] {
            assert!(
                !valid_schema(&json!({key:{"properties":{"limit":annotation}}})),
                "{key}"
            );
        }
        for key in ["oneOf", "allOf", "anyOf", "prefixItems"] {
            assert!(
                !valid_schema(&json!({key:[{"properties":{"limit":annotation}}]})),
                "{key}"
            );
        }
    }
}
