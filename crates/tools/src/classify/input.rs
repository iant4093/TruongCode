//! Strict local subset of the Decisions API. Build a fresh request so no
//! caller-controlled network option, message role or media part can escape.

use super::{google, MODEL, REFERENCE};
use opencode_core::{agent::MAX_TOOL_OUTPUT_BYTES, ToolError};
use serde_json::{json, Map, Value};
use std::{
    collections::HashSet,
    io::{self, Write},
};

const MAX_BODY: usize = 512 * 1024;
const MAX_INPUT: usize = 256 * 1024;
const MAX_QUESTIONS: usize = 400;
const MAX_PARTS: usize = 128;
const MAX_LABEL: usize = 256;
const MAX_NAME: usize = 64;

type Object = Map<String, Value>;
type Result<T> = std::result::Result<T, ToolError>;

pub(super) struct Request {
    pub google: Option<google::Model>,
    pub body: Vec<u8>,
    pub questions: Vec<Expected>,
}

pub(super) struct Expected {
    pub name: String,
    pub kind: Kind,
}

pub(super) enum Kind {
    Predicate,
    Choice(Vec<Value>),
    Score(Vec<String>),
}

pub(super) fn schema() -> Value {
    let descriptions = json!({"type":"string","maxLength":4096});
    let predicate = json!({
        "type":"object","additionalProperties":false,
        "required":["type","name","instructions"],
        "properties":{
            "type":{"type":"string","enum":["predicate"]},
            "criteria":{"type":"object","properties":{"true":descriptions,"false":descriptions},"additionalProperties":false}
        }
    });
    let choice = json!({
        "type":"object","additionalProperties":false,
        "required":["type","name","instructions","choices"],
        "properties":{
            "type":{"type":"string","enum":["choice"]},
            "choices":{"type":"array","minItems":2,"maxItems":255,"items":{
                "type":"object","required":["value"],"additionalProperties":false,
                "properties":{"value":{"anyOf":[{"type":"string","maxLength":MAX_LABEL},{"type":"boolean"},{"type":"number"}],"description":"Distinct options. Numbers become strings."},"description":descriptions}
            }}
        }
    });
    let score = json!({
        "type":"object","additionalProperties":false,
        "required":["type","name","instructions","levels"],
        "properties":{
            "type":{"type":"string","enum":["score"]},
            "levels":{"type":"array","minItems":2,"maxItems":10,"description":"Lowest first.","items":{
                "type":"object","required":["label"],"additionalProperties":false,
                "properties":{"label":{"type":"string","maxLength":MAX_LABEL},"description":descriptions}
            }}
        }
    });
    let mut questions = [predicate, choice, score];
    for question in &mut questions {
        question["properties"]["name"] = json!({"type":"string","pattern":"^[A-Za-z0-9_.-]{1,64}$","description":"Unique within this request."});
        question["properties"]["instructions"] =
            json!({"type":"string","minLength":1,"maxLength":16384});
    }
    json!({
        "type":"object","required":["input","questions"],"additionalProperties":false,
        "properties":{
            "input":{"description":"Up to 256 KiB of text, one JSON object, or ordered text and JSON parts. No links to fetch or files.","anyOf":[
                {"type":"string","minLength":1},
                {"type":"object"},
                {"type":"array","minItems":1,"maxItems":MAX_PARTS,"items":{"anyOf":[
                    {"type":"object","required":["type","text"],"additionalProperties":false,
                     "properties":{"type":{"type":"string","enum":["text"]},"text":{"type":"string"}}},
                    {"type":"object","required":["type","value"],"additionalProperties":false,
                     "properties":{"type":{"type":"string","enum":["json"]},"value":{}}}
                ]}}
            ]},
            "questions":{"type":"array","minItems":1,"maxItems":MAX_QUESTIONS,"items":{"anyOf":questions}},
            "model":{"type":"string","enum":[REFERENCE],"description":"Omit unless the user requested this exact model."}
        }
    })
}

fn invalid(reason: &str) -> ToolError {
    ToolError::InvalidArguments(reason.to_owned())
}

fn object<'a>(value: &'a Value, keys: &[&str]) -> Result<&'a Object> {
    let item = value
        .as_object()
        .ok_or_else(|| invalid("Expected an object."))?;
    if item.keys().any(|key| !keys.contains(&key.as_str())) {
        return Err(invalid("Unexpected property in classification request."));
    }
    Ok(item)
}

fn string(value: &Value, max: usize) -> Result<&str> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= max)
        .ok_or_else(|| invalid("Expected a nonempty string within its size limit."))
}

fn label(value: &Value) -> Result<&str> {
    let value = string(value, MAX_LABEL)?;
    if value.chars().any(char::is_control) {
        return Err(invalid(
            "Choice values and level labels must be single-line text.",
        ));
    }
    Ok(value)
}

fn description(obj: &Object) -> Result<&str> {
    match obj.get("description") {
        None => Ok(""),
        Some(Value::String(text)) if text.len() <= 4096 => Ok(text),
        _ => Err(invalid(
            "An option description must be at most 4096 bytes of text.",
        )),
    }
}

/// Traverse in place before serializing. This also bounds work for direct
/// Tool callers that supply a Value without going through serde's parser.
fn shape(value: &Value, depth: usize, remaining: &mut usize) -> Result<()> {
    *remaining = remaining
        .checked_sub(1)
        .ok_or_else(|| invalid("Too many JSON values."))?;
    if (value.is_object() || value.is_array()) && depth == 0 {
        return Err(invalid("JSON exceeds the nesting limit."));
    }
    match value {
        Value::Array(values) => {
            for item in values {
                shape(item, depth - 1, remaining)?;
            }
        }
        Value::Object(values) => {
            for item in values.values() {
                shape(item, depth - 1, remaining)?;
            }
        }
        _ => {}
    }
    Ok(())
}

struct Counter(usize);

impl Write for Counter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(buf.len())
            .ok_or_else(|| io::Error::other("byte limit"))?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn validate_size(value: &Value, bytes: usize) -> Result<()> {
    serde_json::to_writer(Counter(bytes), value)
        .map_err(|_| invalid("Classification exceeds its UTF-8 byte limit."))
}

fn json_part(value: &Value) -> Result<Value> {
    shape(value, 32, &mut 10_000)?;
    if value.is_object()
        || value
            .as_array()
            .is_some_and(|values| values.iter().all(Value::is_object))
    {
        Ok(json!({"type":"input_json","data":value}))
    } else {
        Ok(json!({"type":"input_text","text":value.to_string()}))
    }
}

fn part(value: &Value) -> Result<Value> {
    let fields = object(value, &["type", "text", "value"])?;
    match value["type"].as_str() {
        Some("text") if fields.len() == 2 => {
            Ok(json!({"type":"input_text","text":string(&value["text"],MAX_INPUT)?}))
        }
        Some("json") if fields.len() == 2 => json_part(
            fields
                .get("value")
                .ok_or_else(|| invalid("Missing JSON value."))?,
        ),
        _ => Err(invalid("Expected a text or JSON input part.")),
    }
}

fn evidence(value: &Value) -> Result<Vec<Value>> {
    // Text is measured in raw UTF-8 bytes, JSON in compact serialized bytes.
    if !value.is_string() {
        validate_size(value, MAX_INPUT)?;
    }
    match value {
        Value::String(_) => Ok(vec![
            json!({"type":"input_text","text":string(value,MAX_INPUT)?}),
        ]),
        Value::Object(_) => match value["type"].as_str() {
            Some("json" | "text") => Ok(vec![part(value)?]),
            Some(
                "image" | "image_url" | "input_image" | "file" | "input_file" | "document"
                | "audio" | "video",
            ) => Err(invalid("Media inputs are unavailable for classification.")),
            _ => Ok(vec![json_part(value)?]),
        },
        Value::Array(parts) if (1..=MAX_PARTS).contains(&parts.len()) => {
            parts.iter().map(part).collect()
        }
        _ => Err(invalid(
            "Expected evidence as text, an object, or 1–128 ordered parts.",
        )),
    }
}

fn choice_value(value: &Value) -> Result<Value> {
    match value {
        Value::Bool(_) => Ok(value.clone()),
        Value::String(_) => Ok(json!(label(value)?)),
        Value::Number(number) => {
            let formatted = if number.is_f64() {
                number
                    .as_f64()
                    .ok_or_else(|| invalid("Invalid numeric choice."))?
                    .to_string()
            } else {
                number.to_string()
            };
            if formatted.len() > MAX_LABEL {
                return Err(invalid("Numeric choice exceeds the label size limit."));
            }
            Ok(Value::String(formatted))
        }
        _ => Err(invalid(
            "Choice values must be text, booleans or finite numbers.",
        )),
    }
}

fn question(value: &Value) -> Result<(Value, Expected)> {
    let name = string(&value["name"], MAX_NAME)?;
    if !name
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        || matches!(name, "__proto__" | "prototype" | "constructor")
    {
        return Err(invalid("Use unique question names with up to 64 letters, digits, dots, underscores or hyphens."));
    }
    let instructions = string(&value["instructions"], 16_384)?;
    let mut wire = json!({"type":value["type"],"name":name,"instructions":instructions});
    let kind = match value["type"].as_str() {
        Some("predicate") => {
            let fields = object(value, &["type", "name", "instructions", "criteria"])?;
            if let Some(criteria) = fields.get("criteria") {
                let criteria = object(criteria, &["true", "false"])?;
                let mut prompt = instructions.to_owned();
                for (key, meaning) in [("true", "True means "), ("false", "False means ")] {
                    if let Some(text) = criteria.get(key) {
                        prompt.push('\n');
                        prompt.push_str(meaning);
                        prompt.push_str(string(text, 4096)?);
                    }
                }
                wire["instructions"] = Value::String(prompt);
            }
            Kind::Predicate
        }
        Some("choice") => {
            object(value, &["type", "name", "instructions", "choices"])?;
            let choices = value["choices"]
                .as_array()
                .filter(|items| (2..=255).contains(&items.len()))
                .ok_or_else(|| invalid("A choice requires 2–255 distinct options."))?;
            let mut expected = Vec::new();
            let mut options = Vec::new();
            for choice in choices {
                let obj = object(choice, &["value", "description"])?;
                let item = choice_value(&choice["value"])?;
                if expected.contains(&item) {
                    return Err(invalid("Duplicate choice value."));
                }
                options.push(json!({"value":item,"description":description(obj)?}));
                expected.push(item);
            }
            wire["choices"] = Value::Array(options);
            Kind::Choice(expected)
        }
        Some("score") => {
            object(value, &["type", "name", "instructions", "levels"])?;
            let levels = value["levels"]
                .as_array()
                .filter(|items| (2..=10).contains(&items.len()))
                .ok_or_else(|| invalid("A score requires 2–10 ordered levels."))?;
            let mut expected = Vec::new();
            for level in levels {
                let obj = object(level, &["label", "description"])?;
                description(obj)?;
                let name = label(&level["label"])?.to_owned();
                if expected.contains(&name) {
                    return Err(invalid("Duplicate score label."));
                }
                expected.push(name);
            }
            wire["levels"] = value["levels"].clone();
            Kind::Score(expected)
        }
        _ => return Err(invalid("Expected predicate, choice or score.")),
    };
    Ok((
        wire,
        Expected {
            name: name.to_owned(),
            kind,
        },
    ))
}

pub(super) fn prepare(args: Value) -> Result<Request> {
    prepare_on(args, None)
}

pub(super) fn prepare_on(args: Value, google: Option<google::Model>) -> Result<Request> {
    shape(&args, 40, &mut 50_000)?;
    validate_size(&args, MAX_BODY)?;
    let fields = object(&args, &["input", "questions", "model"])?;
    if google.is_none() && fields.get("model").is_some_and(|model| model != REFERENCE) {
        return Err(invalid(
            "Only openai/gpt-6-luna is available for classification.",
        ));
    }
    let parts = evidence(&args["input"])?;
    let questions = args["questions"]
        .as_array()
        .filter(|q| (1..=MAX_QUESTIONS).contains(&q.len()))
        .ok_or_else(|| invalid("Provide between 1 and 400 named questions."))?;
    let mut names = HashSet::new();
    let mut expected = Vec::new();
    let mut wire = Vec::new();
    let mut summary_bytes = 0;
    for q in questions {
        let (encoded, answer) = question(q)?;
        if !names.insert(answer.name.clone()) {
            return Err(invalid("Duplicate question name."));
        }
        let longest = match &answer.kind {
            Kind::Choice(options) => options
                .iter()
                .map(|o| o.to_string().len())
                .max()
                .unwrap_or_default(),
            _ => 0,
        };
        summary_bytes += answer.name.len() + longest + 48;
        wire.push(encoded);
        expected.push(answer);
    }
    if summary_bytes > MAX_TOOL_OUTPUT_BYTES {
        return Err(invalid(
            "Question labels are too long for a single classification result.",
        ));
    }
    let body = match google {
        Some(model) => google::body(model, parts, questions, &expected)?,
        None => json!({"model":MODEL,"input":[{"role":"user","content":parts}],"questions":wire}),
    };
    validate_size(&body, MAX_BODY)?;
    let body = serde_json::to_vec(&body)
        .map_err(|_| invalid("Could not encode the classification request."))?;
    Ok(Request {
        google,
        body,
        questions: expected,
    })
}
