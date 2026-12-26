//! A bounded, fail-closed JSON Schema subset for untrusted event declarations.
//! Check all branches before approval, including optional fields and alternatives
//! never visited by the submitted arguments. No reference resolution, regexes,
//! remote fetches, or silent acceptance of unrecognized assertion keywords.

use opencode_core::tool::ToolError;
use serde_json::Value;

const MAX_DEPTH: usize = 24;
const MAX_BRANCHES: usize = 16;
const MAX_FIELDS: usize = 256;
const MAX_WORK: usize = 65_536;

fn unsupported() -> ToolError {
    ToolError::Unsupported("This MCP event has an invalid or unsupported JSON Schema.".into())
}

fn limit() -> ToolError {
    ToolError::Unsupported("MCP event schema validation exceeded its complexity limit.".into())
}

/// One budget across both schemas, argument validation and the entire page.
pub(super) struct Validator {
    left: usize,
}

impl Validator {
    pub(super) fn new() -> Self {
        Self { left: MAX_WORK }
    }

    fn charge(&mut self, cost: usize) -> Result<(), ToolError> {
        self.left = self.left.checked_sub(cost).ok_or_else(limit)?;
        Ok(())
    }

    pub(super) fn check(&mut self, schema: &Value) -> Result<(), ToolError> {
        self.visit(schema, 0)
    }

    fn visit(&mut self, schema: &Value, depth: usize) -> Result<(), ToolError> {
        self.charge(1)?;
        if depth > MAX_DEPTH {
            return Err(limit());
        }
        if schema.is_boolean() {
            return Ok(());
        }
        let fields = schema.as_object().ok_or_else(unsupported)?;
        self.charge(fields.len())?;
        for (key, rule) in fields {
            match key.as_str() {
                "type" if valid_types(rule) => {}
                "properties" => {
                    let map = rule.as_object().ok_or_else(unsupported)?;
                    if map.len() > MAX_FIELDS {
                        return Err(limit());
                    }
                    for sub in map.values() {
                        self.visit(sub, depth + 1)?;
                    }
                }
                "required"
                    if rule.as_array().is_some_and(|keys| {
                        keys.len() <= MAX_FIELDS && keys.iter().all(Value::is_string)
                    }) => {}
                "additionalProperties" | "items" | "not" => self.visit(rule, depth + 1)?,
                "allOf" | "anyOf" | "oneOf" => {
                    let branches = rule
                        .as_array()
                        .filter(|a| !a.is_empty())
                        .ok_or_else(unsupported)?;
                    if branches.len() > MAX_BRANCHES {
                        return Err(limit());
                    }
                    for branch in branches {
                        self.visit(branch, depth + 1)?;
                    }
                }
                "const" if literal(rule) => {}
                "enum"
                    if rule.as_array().is_some_and(|values| {
                        !values.is_empty()
                            && values.len() <= MAX_FIELDS
                            && values.iter().all(literal)
                    }) => {}
                "minLength" | "maxLength" | "minItems" | "maxItems" | "minProperties"
                | "maxProperties"
                    if rule.as_u64().is_some() => {}
                "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum"
                    if number(rule).is_some() => {}
                "title" | "description" | "$comment" | "x-mcp-header" if rule.is_string() => {}
                "default" | "example" | "examples" => {}
                "deprecated" | "readOnly" | "writeOnly" if rule.is_boolean() => {}
                "$schema"
                    if matches!(
                        rule.as_str(),
                        Some(
                            "https://json-schema.org/draft/2020-12/schema"
                                | "http://json-schema.org/draft-07/schema#"
                        )
                    ) => {}
                _ => return Err(unsupported()),
            }
        }
        Ok(())
    }

    /// Only called on checked schema nodes. Schema depth bounds recursion
    /// even when a payload contains deeply nested, unconstrained values.
    pub(super) fn matches(&mut self, schema: &Value, value: &Value) -> Result<bool, ToolError> {
        self.charge(1)?;
        if let Some(flag) = schema.as_bool() {
            return Ok(flag);
        }
        let fields = schema.as_object().ok_or_else(unsupported)?;
        self.charge(fields.len())?;
        if let Some(kind) = fields.get("type") {
            let matches = match kind.as_array() {
                Some(kinds) => kinds.iter().any(|kind| has_type(kind, value)),
                None => has_type(kind, value),
            };
            if !matches {
                return Ok(false);
            }
        }
        if let Some(expected) = fields.get("const") {
            if !self.equals(expected, value)? {
                return Ok(false);
            }
        }
        if let Some(options) = schema["enum"].as_array() {
            let mut found = false;
            for option in options {
                if self.equals(option, value)? {
                    found = true;
                    break;
                }
            }
            if !found {
                return Ok(false);
            }
        }
        if let Some(not) = fields.get("not") {
            if self.matches(not, value)? {
                return Ok(false);
            }
        }
        for key in ["allOf", "anyOf", "oneOf"] {
            if let Some(branches) = schema[key].as_array() {
                let mut matched = 0;
                for sub in branches {
                    if self.matches(sub, value)? {
                        matched += 1;
                    }
                }
                if match key {
                    "allOf" => matched != branches.len(),
                    "anyOf" => matched == 0,
                    _ => matched != 1,
                } {
                    return Ok(false);
                }
            }
        }
        match value {
            Value::Object(map) => {
                if !size(schema, "minProperties", "maxProperties", map.len()) {
                    return Ok(false);
                }
                if let Some(required) = schema["required"].as_array() {
                    self.charge(required.len())?;
                    if required
                        .iter()
                        .any(|key| !key.as_str().is_some_and(|name| map.contains_key(name)))
                    {
                        return Ok(false);
                    }
                }
                self.charge(map.len())?;
                for (name, child) in map {
                    let rule = schema["properties"]
                        .get(name)
                        .or_else(|| fields.get("additionalProperties"));
                    if let Some(rule) = rule {
                        if !self.matches(rule, child)? {
                            return Ok(false);
                        }
                    }
                }
            }
            Value::Array(items) => {
                if !size(schema, "minItems", "maxItems", items.len()) {
                    return Ok(false);
                }
                if let Some(rule) = fields.get("items") {
                    for child in items {
                        if !self.matches(rule, child)? {
                            return Ok(false);
                        }
                    }
                }
            }
            Value::String(text)
                if fields.contains_key("minLength") || fields.contains_key("maxLength") =>
            {
                self.charge(text.len())?;
                if !size(schema, "minLength", "maxLength", text.chars().count()) {
                    return Ok(false);
                }
            }
            Value::Number(_) => {
                for key in ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum"] {
                    let Some(bound) = number(&schema[key]) else {
                        continue;
                    };
                    let Some(n) = number(value) else {
                        return Ok(false);
                    };
                    if match key {
                        "minimum" => n < bound,
                        "maximum" => n > bound,
                        "exclusiveMinimum" => n <= bound,
                        _ => n >= bound,
                    } {
                        return Ok(false);
                    }
                }
            }
            _ => {}
        }
        Ok(true)
    }

    fn equals(&mut self, expected: &Value, value: &Value) -> Result<bool, ToolError> {
        self.charge(1 + expected.as_str().map_or(0, str::len))?;
        Ok(expected == value)
    }
}

fn size(schema: &Value, minimum: &str, maximum: &str, actual: usize) -> bool {
    schema[minimum].as_u64().is_none_or(|n| actual as u64 >= n)
        && schema[maximum].as_u64().is_none_or(|n| actual as u64 <= n)
}

fn number(raw: &Value) -> Option<f64> {
    raw.as_f64()
        .filter(|n| n.abs() <= super::MAX_SAFE_INTEGER as f64)
}

fn literal(value: &Value) -> bool {
    !matches!(value, Value::Object(_) | Value::Array(_))
}

fn valid_types(value: &Value) -> bool {
    let known = |v: &Value| {
        matches!(
            v.as_str(),
            Some("null" | "boolean" | "string" | "integer" | "number" | "object" | "array")
        )
    };
    known(value)
        || value.as_array().is_some_and(|kinds| {
            !kinds.is_empty()
                && kinds.len() <= 7
                && kinds
                    .iter()
                    .enumerate()
                    .all(|(i, v)| known(v) && !kinds[..i].contains(v))
        })
}

fn has_type(kind: &Value, value: &Value) -> bool {
    match kind.as_str() {
        Some("null") => value.is_null(),
        Some("boolean") => value.is_boolean(),
        Some("string") => value.is_string(),
        Some("integer") => value.is_i64() || value.is_u64(),
        Some("number") => value.is_number(),
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        _ => false,
    }
}
