//! Text-only transport for the [Gemini Decisions API](https://aistudio.google.com/docs/decisions-api).
//! Question keys are part of the wire format. Never accept a provider-supplied
//! label or echo an error, the input or arbitrary response metadata.

use super::{
    input::{self, Expected, Kind, Request},
    output,
};
use opencode_core::{ToolError, ToolOutput};
use serde_json::{json, Map, Value};

pub(super) const ENDPOINT: &str = "https://generativelanguage.googleapis.com/v1beta/decisions";
pub(super) const DESCRIPTION:&str="Send only supplied text or JSON and named questions to paid Google Gemini Decisions on the current Google connection. Gemini Decision 2 is the default. Ask several questions about one input. Use predicate for probability, choice for a fixed set, score for ordered levels starting at zero. Never include credentials. Get authorization for private material. Results are estimates. Check usage before retrying a failure.";
const FIRST: &str = "google/gemini-decision-1";
const SECOND: &str = "google/gemini-decision-2";

type Result<T> = std::result::Result<T, ToolError>;

/// Supported Gemini classifiers. They are never chat routes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    /// The original classifier.
    One,
    /// The current default.
    Two,
}
impl Model {
    /// Available versions in default order.
    pub const ALL: [Self; 2] = [Self::Two, Self::One];

    /// Exact identifier accepted at the provider endpoint.
    pub fn id(self) -> &'static str {
        match self {
            Self::One => "gemini-decision-1",
            Self::Two => "gemini-decision-2",
        }
    }
    /// Exact qualified identifier accepted from the classifier tool.
    pub fn reference(self) -> &'static str {
        match self {
            Self::One => FIRST,
            Self::Two => SECOND,
        }
    }
    pub(super) fn target(self) -> &'static str {
        match self {
            Self::One => "classify:google/gemini-decision-1",
            Self::Two => "classify:google/gemini-decision-2",
        }
    }
}

pub(super) fn schema() -> Value {
    let mut schema = input::schema();
    schema["properties"]["model"] = json!({"type":"string","enum":[SECOND,FIRST],"description":"Defaults to Gemini Decision 2."});
    if let Some(questions) = schema["properties"]["questions"]["items"]["anyOf"].as_array_mut() {
        for question in questions {
            question["properties"]["name"]["pattern"] = json!("^[A-Za-z0-9_-]{1,64}$");
            if let Some(choice) = question["properties"].get_mut("choices") {
                let field = &mut choice["items"]["properties"]["value"];
                field["anyOf"][0]["maxLength"] = json!(128);
                field["description"] =
                    json!("Distinct as text. Omit surrounding whitespace. Numbers become strings.");
            }
        }
    }
    schema
}

pub(super) fn prepare(args: Value) -> Result<Request> {
    let model = match args.get("model") {
        None => Model::Two,
        Some(m) if m == SECOND => Model::Two,
        Some(m) if m == FIRST => Model::One,
        _ => {
            return Err(ToolError::InvalidArguments(
                "Use google/gemini-decision-2 or google/gemini-decision-1.".into(),
            ))
        }
    };
    input::prepare_on(args, Some(model))
}

fn option_key(value: &Value) -> String {
    value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string())
}

// Called only after common bounds, shape, type and duplicate-name validation.
// Keep JSON as plain text. Object keys must never become links or media.
pub(super) fn body(
    model: Model,
    parts: Vec<Value>,
    questions: &[Value],
    expected: &[Expected],
) -> Result<Value> {
    let input = parts
        .into_iter()
        .map(|part| match part["text"].as_str() {
            Some(text) => text.to_owned(),
            None => part["data"].to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut named = Map::new();
    for (q, expected) in questions.iter().zip(expected) {
        if expected.name.contains('.') {
            return Err(ToolError::InvalidArguments(
                "Google question names allow letters, digits, underscores and hyphens.".into(),
            ));
        }
        let mut wire = json!({"type":q["type"],"instructions":q["instructions"]});
        match &expected.kind {
            Kind::Predicate => {
                wire["type"] = json!("noul");
                for key in ["true", "false"] {
                    if let Some(description) = q["criteria"].get(key) {
                        wire["criteria"][format!("{key}_description")] = description.clone();
                    }
                }
            }
            Kind::Choice(choices) => {
                let mut criteria = Map::new();
                for (i, option) in choices.iter().enumerate() {
                    let name = option_key(option);
                    if name.trim() != name
                        || name.chars().count() > 128
                        || name.chars().any(|c| c.is_whitespace() && c != ' ')
                        || matches!(name.as_str(), "__proto__" | "prototype" | "constructor")
                        || criteria.contains_key(&name)
                    {
                        return Err(ToolError::InvalidArguments("Use distinct Google choice labels of up to 128 characters with only internal ASCII spaces.".into()));
                    }
                    criteria.insert(
                        name,
                        json!(q["choices"][i]["description"].as_str().unwrap_or_default()),
                    );
                }
                wire["criteria"] = Value::Object(criteria);
            }
            Kind::Score(labels) => {
                let criteria = labels
                    .iter()
                    .enumerate()
                    .map(|(i, label)| match q["levels"][i]["description"].as_str() {
                        Some(detail) if !detail.is_empty() => format!("{label}: {detail}"),
                        _ => label.clone(),
                    })
                    .collect::<Vec<_>>();
                wire["criteria"] = json!(criteria);
            }
        }
        named.insert(expected.name.clone(), wire);
    }
    Ok(json!({"model":model.id(),"input":input,"questions":named}))
}

fn invalid() -> ToolError {
    ToolError::Other("Invalid Google Decisions response. Check usage before retrying.".into())
}

fn answer(q: &Expected, raw: &Value) -> Result<Value> {
    if !raw["error"].is_null() {
        return Err(invalid());
    }
    let mut line = json!({"name":q.name,"type":raw["type"]});
    match (&q.kind, raw["type"].as_str()) {
        (Kind::Predicate, Some("noul")) => {
            line["type"] = json!("predicate");
            line["probability"] = raw["noul"].clone();
        }
        (Kind::Choice(choices), Some("choice")) => {
            let key = raw["choice"].as_str().ok_or_else(invalid)?;
            let odds = raw["probabilities"]
                .as_object()
                .filter(|o| o.len() == choices.len())
                .ok_or_else(invalid)?;
            let mut probabilities = Vec::with_capacity(choices.len());
            for option in choices {
                let text = option_key(option);
                if text == key {
                    line["choice"] = option.clone();
                }
                probabilities.push(
                    json!({"value":option,"probability":odds.get(&text).ok_or_else(invalid)?}),
                );
            }
            line["confidence"] = raw["confidence"].clone();
            line["probabilities"] = Value::Array(probabilities);
        }
        (Kind::Score(levels), Some("score")) => {
            let odds = raw["probabilities"]
                .as_object()
                .filter(|o| o.len() == levels.len())
                .ok_or_else(invalid)?;
            let mut probabilities = Vec::with_capacity(levels.len());
            for (i, label) in levels.iter().enumerate() {
                probabilities.push(json!({"value":i,"label":label,"probability":odds.get(&i.to_string()).ok_or_else(invalid)?}));
            }
            line["score"] = raw["score"].clone();
            line["confidence"] = raw["confidence"].clone();
            line["probabilities"] = Value::Array(probabilities);
        }
        _ => return Err(invalid()),
    }
    Ok(line)
}

fn usage(raw: &Value) -> Result<Value> {
    let mut counts = json!({"input_tokens":raw["total_input_tokens"],"output_tokens":raw["total_output_tokens"]});
    if let Some(total) = raw.get("total_tokens") {
        counts["total_tokens"] = total.clone();
    }
    output::usage(&counts).map_err(|_| invalid())
}

pub(super) fn read(bytes: &[u8], questions: &[Expected], model: Model) -> Result<ToolOutput> {
    let response: Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if !response["error"].is_null()
        || response.get("model").is_some_and(|m| m != model.id())
        || matches!(
            response["status"].as_str(),
            Some("error" | "failed" | "incomplete" | "cancelled")
        )
    {
        return Err(invalid());
    }
    let answers = response["answers"]
        .as_object()
        .filter(|items| items.len() == questions.len())
        .ok_or_else(invalid)?;
    let ordered = questions
        .iter()
        .map(|q| answer(q, answers.get(&q.name).ok_or_else(invalid)?))
        .collect::<Result<Vec<_>>>()?;
    let tokens = response.get("usage").map(usage).transpose()?;
    output::render(&ordered, questions, model.reference(), tokens).map_err(|_| invalid())
}
