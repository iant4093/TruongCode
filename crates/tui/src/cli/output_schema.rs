//! A closed subset of JSON Schema for one structured reply. Validate the
//! original JSON text locally, including duplicate names and exact integers.
use serde::de::{DeserializeSeed, Error, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{value::RawValue, Value};
use std::{collections::HashSet, fmt};

const SCHEMA_BYTES: usize = 32 * 1024;
const ANSWER_BYTES: usize = 1024 * 1024;
const MAX_DEPTH: usize = 10;
const MAX_NODES: usize = 256;
const MAX_ENUM: usize = 256;
const MAX_ANSWER_VALUES: usize = 65_536;
const INVALID_JSON: &str =
    "Expected a single JSON value with unique keys within the size and nesting limits.";
const INVALID_SCHEMA: &str =
    "Unsupported output schema. Use closed objects, typed arrays and primitive types.";
const MISMATCH: &str = "The final response did not match the requested JSON schema.";

pub(super) struct OutputSchema(Value);

impl OutputSchema {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() > SCHEMA_BYTES {
            return Err("Output schema exceeds 32 KiB.");
        }
        // Check the wire form before serde_json::Value can merge duplicate
        // names. Schema JSON includes extra levels for properties and types.
        check_json(bytes, None, 4096).map_err(|_| INVALID_JSON)?;
        let schema: Value = serde_json::from_slice(bytes).map_err(|_| INVALID_JSON)?;
        if schema.get("type").and_then(Value::as_str) != Some("object") {
            return Err("The output schema must have an object root.");
        }
        let mut nodes = MAX_NODES;
        check_schema(&schema, 0, &mut nodes)?;
        Ok(Self(schema))
    }

    pub(super) fn as_value(&self) -> &Value {
        &self.0
    }

    pub(super) fn validate(&self, answer: &str) -> Result<(), &'static str> {
        if answer.len() > ANSWER_BYTES {
            return Err("The final response exceeds the 1 MiB JSON limit.");
        }
        check_json(answer.as_bytes(), Some(&self.0), MAX_ANSWER_VALUES).map_err(|_| MISMATCH)
    }
}

fn kind(schema: &Value) -> Option<(&str, bool)> {
    match schema.get("type")? {
        Value::String(name) => Some((name, name == "null")),
        Value::Array(types) => match types.as_slice() {
            [a, b] if a == "null" && b != "null" => Some((b.as_str()?, true)),
            [a, b] if b == "null" && a != "null" => Some((a.as_str()?, true)),
            _ => None,
        },
        _ => None,
    }
}

fn check_schema(node: &Value, depth: usize, left: &mut usize) -> Result<(), &'static str> {
    if depth > MAX_DEPTH || *left == 0 {
        return Err("Output schema exceeds 10 nested levels or 256 typed values.");
    }
    *left -= 1;
    let fields = node.as_object().ok_or(INVALID_SCHEMA)?;
    let (name, nullable) = kind(node).ok_or(INVALID_SCHEMA)?;
    for (key, value) in fields {
        match key.as_str() {
            "type" => {}
            "title" | "description" if value.is_string() => {}
            "properties" | "required" | "additionalProperties" if name == "object" => {}
            "items" if name == "array" => {}
            "enum" if name == "string" => {}
            _ => return Err(INVALID_SCHEMA),
        }
    }
    match name {
        "object" => {
            let properties = node["properties"].as_object().ok_or(INVALID_SCHEMA)?;
            let required = node["required"].as_array().ok_or(INVALID_SCHEMA)?;
            let mut seen = HashSet::new();
            if node["additionalProperties"] != false
                || required.len() != properties.len()
                || !required.iter().all(|v| {
                    v.as_str()
                        .is_some_and(|key| properties.contains_key(key) && seen.insert(key))
                })
            {
                return Err("Every object must require all its properties exactly once and set additionalProperties to false.");
            }
            for property in properties.values() {
                check_schema(property, depth + 1, left)?;
            }
        }
        "array" => check_schema(&node["items"], depth + 1, left)?,
        "string" => {
            if let Some(values) = fields.get("enum") {
                let values = values.as_array().ok_or(INVALID_SCHEMA)?;
                let mut seen = HashSet::new();
                if values.len() > MAX_ENUM
                    || !values.iter().any(Value::is_string)
                    || !values.iter().all(|v| {
                        (v.is_string() || (nullable && v.is_null())) && seen.insert(v.as_str())
                    })
                {
                    return Err("Use an enum with 1 to 256 distinct strings and only include null for a nullable string.");
                }
            }
        }
        "number" | "integer" | "boolean" | "null" => {}
        _ => return Err(INVALID_SCHEMA),
    }
    Ok(())
}

// An absent schema checks the schema document itself for duplicate keys.
// For replies, validate each value directly without copying a second tree.
struct Check<'a> {
    schema: Option<&'a Value>,
    left: &'a mut usize,
    depth: usize,
}

fn check_json(bytes: &[u8], schema: Option<&Value>, mut left: usize) -> serde_json::Result<()> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    Check {
        schema,
        left: &mut left,
        depth: 0,
    }
    .deserialize(&mut de)?;
    de.end()
}

impl<'de> DeserializeSeed<'de> for Check<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<(), D::Error> {
        if *self.left == 0 || self.depth > 2 * MAX_DEPTH + 2 {
            return Err(D::Error::custom(INVALID_JSON));
        }
        *self.left -= 1;
        if let Some((name @ ("integer" | "number"), nullable)) = self.schema.and_then(kind) {
            // RawValue checks JSON number syntax without converting a
            // fractional value to a nearby representable integer.
            let value = <&RawValue>::deserialize(de)?.get();
            if (nullable && value == "null")
                || (matches!(value.as_bytes().first(), Some(b'-' | b'0'..=b'9'))
                    && (name == "number" || integral(value)))
            {
                return Ok(());
            }
            return Err(D::Error::custom(MISMATCH));
        }
        de.deserialize_any(self)
    }
}

// After shifting by the exponent, every remaining fractional digit must
// be zero. An overflowing exponent dominates any possible decimal point
// position in a bounded reply. Zero stays integral for every exponent.
fn integral(raw: &str) -> bool {
    let (digits, exponent) = raw.split_once(['e', 'E']).unwrap_or((raw, "0"));
    if !digits.bytes().any(|b| matches!(b, b'1'..=b'9')) {
        return true;
    }
    let scale = digits
        .split_once('.')
        .map_or(0, |(_, fraction)| fraction.len());
    let zeros = digits
        .bytes()
        .rev()
        .filter(|b| *b != b'.')
        .take_while(|b| *b == b'0')
        .count();
    match exponent.parse::<i64>() {
        Ok(shift) => shift >= scale as i64 - zeros as i64,
        Err(_) => !exponent.starts_with('-'),
    }
}

impl<'de> Visitor<'de> for Check<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a value matching the output schema")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let properties = self
            .schema
            .map(|s| {
                s["properties"]
                    .as_object()
                    .ok_or_else(|| A::Error::custom(MISMATCH))
            })
            .transpose()?;
        let mut seen = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            let schema = properties
                .map(|p| p.get(&key).ok_or_else(|| A::Error::custom(MISMATCH)))
                .transpose()?;
            if !seen.insert(key) {
                return Err(A::Error::custom(INVALID_JSON));
            }
            map.next_value_seed(Check {
                schema,
                left: self.left,
                depth: self.depth + 1,
            })?;
        }
        if properties.is_some_and(|p| p.len() != seen.len()) {
            return Err(A::Error::custom(MISMATCH));
        }
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let schema = self
            .schema
            .map(|s| s.get("items").ok_or_else(|| A::Error::custom(MISMATCH)))
            .transpose()?;
        while seq
            .next_element_seed(Check {
                schema,
                left: self.left,
                depth: self.depth + 1,
            })?
            .is_some()
        {}
        Ok(())
    }

    fn visit_unit<E: Error>(self) -> Result<(), E> {
        if let Some(schema) = self.schema {
            if !kind(schema).is_some_and(|(_, nullable)| nullable)
                || schema["enum"]
                    .as_array()
                    .is_some_and(|values| !values.iter().any(Value::is_null))
            {
                return Err(E::custom(MISMATCH));
            }
        }
        Ok(())
    }

    fn visit_str<E: Error>(self, text: &str) -> Result<(), E> {
        if let Some(schema) = self.schema {
            if !matches!(kind(schema), Some(("string", _)))
                || schema["enum"]
                    .as_array()
                    .is_some_and(|values| !values.iter().any(|v| v == text))
            {
                return Err(E::custom(MISMATCH));
            }
        }
        Ok(())
    }

    fn visit_bool<E: Error>(self, _: bool) -> Result<(), E> {
        if self
            .schema
            .is_some_and(|s| !matches!(kind(s), Some(("boolean", _))))
        {
            return Err(E::custom(MISMATCH));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object(field: Value) -> Value {
        json!({"type":"object","properties":{"answer":field},"required":["answer"],"additionalProperties":false})
    }

    fn schema(root: &Value) -> OutputSchema {
        OutputSchema::parse(root.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn preserves_closed_schema_and_validates_the_original_response() {
        let document = object(json!({"type":"integer","description":"A count"}));
        let schema = schema(&document);
        assert_eq!(schema.as_value(), &document);
        assert!(schema.validate(r#"{"answer":1.00e0}"#).is_ok());
        assert!(schema
            .validate(r#"{"answer":1.000000000000000000001}"#)
            .is_err());
        assert!(schema.validate(r#"{"answer":"1"}"#).is_err());
    }

    #[test]
    fn closed_objects_and_arrays_require_each_declared_value_at_every_level() {
        let item = json!({
            "type":"object", "title":"Sample",
            "properties":{
                "name":{"type":"string","enum":["one","二"]},
                "weight":{"type":["number","null"]},
                "eligible":{"type":"boolean"},
                "absent":{"type":"null"}
            },
            "required":["weight","absent","name","eligible"],
            "additionalProperties":false
        });
        let checked = schema(&object(json!({"type":["null","array"],"items":item})));
        let valid = json!({"name":"二","weight":-0.1,"eligible":true,"absent":null});
        let next = json!({"name":"one","weight":null,"eligible":false,"absent":null});
        for value in [Value::Null, json!([]), json!([valid, next])] {
            assert!(checked
                .validate(&json!({"answer":value}).to_string())
                .is_ok());
        }
        for invalid in [
            json!({}),
            json!({"answer":[], "extra":true}),
            json!({"answer":valid}),
            json!({"answer":[valid,null]}),
            json!({"answer":[{"name":"one","weight":null,"eligible":false}]}),
            json!({"answer":[{"name":"ONE","weight":0,"eligible":false,"absent":null}]}),
            json!({"answer":[{"name":"one","weight":"1","eligible":false,"absent":null}]}),
            json!({"answer":[{"name":"one","weight":0,"eligible":0,"absent":null}]}),
            json!({"answer":[{"name":"one","weight":0,"eligible":true,"absent":false}]}),
            json!({"answer":[{"name":"one","weight":0,"eligible":true,"absent":null,"extra":1}]}),
        ] {
            assert!(checked.validate(&invalid.to_string()).is_err(), "{invalid}");
        }
    }

    #[test]
    fn null_must_satisfy_the_type_and_any_enum() {
        let explicit = schema(&object(
            json!({"type":["string","null"],"enum":["yes",null]}),
        ));
        let implicit = schema(&object(json!({"type":["null","string"],"enum":["yes"]})));
        assert!(explicit.validate(r#"{"answer":null}"#).is_ok());
        assert!(implicit.validate(r#"{"answer":null}"#).is_err());
        for checked in [explicit, implicit] {
            assert!(checked.validate(r#"{"answer":"yes"}"#).is_ok());
            assert!(checked.validate(r#"{"answer":"null"}"#).is_err());
            assert!(checked.validate("{}").is_err());
        }
        let mut empty = json!({"type":["object","null"],"properties":{},"required":[],"additionalProperties":false});
        let nested = schema(&object(empty.clone()));
        assert!(nested.validate(r#"{"answer":{}}"#).is_ok());
        assert!(nested.validate(r#"{"answer":null}"#).is_ok());
        assert!(OutputSchema::parse(empty.to_string().as_bytes()).is_err());
        empty["type"] = json!("object");
        assert!(schema(&empty).validate("{}").is_ok());
    }

    #[test]
    fn integers_use_mathematical_value_without_rounding_or_exponent_overflow() {
        let integer = schema(&object(json!({"type":["integer","null"]})));
        let number = schema(&object(json!({"type":"number"})));
        for raw in [
            "0",
            "-0",
            "-4.000",
            "2e0",
            "-100.00e-2",
            "0.01000E+2",
            "9007199254740993",
            "1234567890123456789012345678901234567890",
            "1e99999999999999999999999",
            "0.000e-999999999999999999999999",
        ] {
            let answer = format!(r#"{{"answer": {raw} }}"#);
            assert!(integer.validate(&answer).is_ok(), "{raw}");
            assert!(number.validate(&answer).is_ok(), "{raw}");
        }
        for raw in [
            "0.1",
            "0.0100e1",
            "-100e-3",
            "9007199254740993.1",
            "1e-900",
            "1.00000000000000000001",
            "10e-999999999999999999999",
        ] {
            let answer = format!(r#"{{"answer":{raw}}}"#);
            assert!(integer.validate(&answer).is_err(), "{raw}");
            assert!(number.validate(&answer).is_ok(), "{raw}");
        }
        assert!(integer.validate(r#"{"answer":null}"#).is_ok());
        assert!(number.validate(r#"{"answer":null}"#).is_err());
        for raw in [
            "1.", ".5", "01", "-01", "+1", "-NaN", "Infinity", "1e", "false", "{}", r#""1""#,
        ] {
            let answer = format!(r#"{{"answer":{raw}}}"#);
            assert!(integer.validate(&answer).is_err(), "{raw}");
            assert!(number.validate(&answer).is_err(), "{raw}");
        }
    }

    #[test]
    fn unsupported_schema_shapes_and_references_fail_closed() {
        let field = json!({"type":"string"});
        let base = object(field.clone());
        for key in ["type", "properties", "required", "additionalProperties"] {
            let mut doc = base.clone();
            doc.as_object_mut().unwrap().remove(key);
            assert!(OutputSchema::parse(doc.to_string().as_bytes()).is_err());
        }
        for child in [
            json!(true),
            json!({}),
            json!({"type":"int"}),
            json!({"type":"array"}),
            json!({"type":"array","items":[field]}),
            json!({"type":"boolean","items":field}),
            json!({"type":["string","number"]}),
            json!({"type":["null","null"]}),
            json!({"type":["string","null","boolean"]}),
            json!({"type":"object","properties":{},"required":[],"additionalProperties":true}),
            json!({"type":"object","properties":{"q":field},"required":[],"additionalProperties":false}),
            json!({"type":"object","properties":{"q":field},"required":["x"],"additionalProperties":false}),
            json!({"type":"object","properties":{"q":field,"r":field},"required":["q","q"],"additionalProperties":false}),
            json!({"type":"string","enum":[]}),
            json!({"type":"string","enum":[null]}),
            json!({"type":"string","enum":["x","x"]}),
            json!({"type":"number","enum":["x"]}),
            json!({"type":"string","description":false}),
            json!({"type":"number","title":[]}),
            json!({"type":"integer","minimum":0}),
            json!({"type":"string","pattern":"private-text"}),
            json!({"type":"boolean","default":false}),
            json!({"anyOf":[field]}),
            json!({"type":"string","$ref":"https://private-host/schema"}),
            json!({"type":"array","items":{"$ref":"#/private-definition"}}),
        ] {
            let invalid = object(child);
            let error = OutputSchema::parse(invalid.to_string().as_bytes())
                .err()
                .unwrap();
            assert!(!error.contains("private"));
        }
    }

    #[test]
    fn rejects_duplicate_names_and_non_json_text_without_echoing_any_payload() {
        let root = object(json!({"type":"array","items":object(json!({"type":"string"}))}));
        let text = root.to_string();
        let duplicate = text.replace(
            r#""type":"string""#,
            r#""t\u0079pe":"private-value","type":"string""#,
        );
        assert_ne!(duplicate, text);
        for invalid in [
            duplicate,
            format!("{text} {text}"),
            format!("{text} private-value"),
        ] {
            let error = OutputSchema::parse(invalid.as_bytes()).err().unwrap();
            assert!(!error.contains("private-value"));
        }
        assert!(OutputSchema::parse(&[0xff]).is_err());
        let checked = schema(&root);
        assert!(checked.validate(" \n{\"answer\":[]}\t").is_ok());
        for invalid in [
            r#"{"answer":[{"answer":"private-value","ans\u0077er":"ok"}]}"#,
            r#"{"answer":[],"answer":[]}"#,
            r#"{"answer":[],"private-value":true}"#,
            r#"{"answer":[]} {"answer":[]}"#,
            r#"{"answer":[],}"#,
            r#"{"answer":[]}private-value"#,
            "",
            "null",
            "[]",
            " \n ",
            "private-value",
            "~~~json\n{\"answer\":[]}\n~~~",
        ] {
            assert_eq!(checked.validate(invalid), Err(MISMATCH), "{invalid}");
        }
    }

    #[test]
    fn byte_depth_and_complexity_limits_are_inclusive() {
        let mut document = object(json!({"type":"string"})).to_string();
        document.extend(std::iter::repeat_n(' ', SCHEMA_BYTES - document.len()));
        let checked = OutputSchema::parse(document.as_bytes()).unwrap();
        document.push(' ');
        assert!(OutputSchema::parse(document.as_bytes()).is_err());
        let mut answer = r#"{"answer":"二"}"#.to_string();
        answer.extend(std::iter::repeat_n(' ', ANSWER_BYTES - answer.len()));
        assert!(checked.validate(&answer).is_ok());
        answer.push(' ');
        assert!(checked.validate(&answer).is_err());

        let mut deep = json!({"type":"string"});
        for _ in 0..MAX_DEPTH {
            deep = object(deep);
        }
        assert!(OutputSchema::parse(deep.to_string().as_bytes()).is_ok());
        assert!(OutputSchema::parse(object(deep).to_string().as_bytes()).is_err());
        for count in [MAX_NODES - 1, MAX_NODES] {
            let names: Vec<_> = (0..count).map(|n| format!("k{n}")).collect();
            let props: serde_json::Map<_, _> = names
                .iter()
                .map(|name| (name.clone(), json!({"type":"boolean"})))
                .collect();
            let wide = json!({"type":"object","properties":props,"required":names,"additionalProperties":false});
            assert_eq!(
                OutputSchema::parse(wide.to_string().as_bytes()).is_ok(),
                count < MAX_NODES
            );
        }
        let entries: Vec<_> = (0..=MAX_ENUM).map(|n| n.to_string()).collect();
        assert!(OutputSchema::parse(
            object(json!({"type":"string","enum":entries}))
                .to_string()
                .as_bytes()
        )
        .is_err());
        let array = schema(&object(json!({"type":"array","items":{"type":"boolean"}})));
        for count in [MAX_ANSWER_VALUES - 2, MAX_ANSWER_VALUES - 1] {
            let reply = json!({"answer":vec![true;count]}).to_string();
            assert!(reply.len() < ANSWER_BYTES);
            assert_eq!(
                array.validate(&reply).is_ok(),
                count + 2 <= MAX_ANSWER_VALUES
            );
        }
    }
}
