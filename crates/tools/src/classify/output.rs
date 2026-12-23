//! Only emit estimates bound to validated questions. Provider text, including
//! a refusal message or error body, is never a source of display text.

use super::{
    input::{Expected, Kind},
    MODEL, REFERENCE,
};
use opencode_core::{
    agent::{MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES},
    ToolError, ToolOutput,
};
use serde_json::{json, Value};
use std::collections::HashSet;

type Result<T> = std::result::Result<T, ToolError>;

fn invalid() -> ToolError {
    ToolError::Other("Invalid OpenAI Decisions response. Check usage before retrying.".into())
}

fn tokens(field: &Value) -> Result<u64> {
    field
        .as_u64()
        .filter(|n| *n <= i32::MAX as u64)
        .ok_or_else(invalid)
}

// Counts for cached or reasoning tokens are subsets, not additional tokens.
pub(super) fn usage(value: &Value) -> Result<Value> {
    let input = tokens(&value["input_tokens"])?;
    let output = tokens(&value["output_tokens"])?;
    let mut usage = json!({"input_tokens":input,"output_tokens":output});
    if let Some(total) = value.get("total_tokens") {
        if tokens(total)? != input + output {
            return Err(invalid());
        }
        usage["total_tokens"] = json!(input + output);
    }
    if let Some(details) = value.get("input_tokens_details") {
        let cached = tokens(&details["cached_tokens"])?;
        let written = details
            .get("cache_write_tokens")
            .map(tokens)
            .transpose()?
            .unwrap_or_default();
        if cached + written > input {
            return Err(invalid());
        }
        usage["cached_tokens"] = json!(cached);
        if details.get("cache_write_tokens").is_some() {
            usage["cache_write_tokens"] = json!(written);
        }
    }
    if let Some(details) = value.get("output_tokens_details") {
        let reasoning = tokens(&details["reasoning_tokens"])?;
        if reasoning > output {
            return Err(invalid());
        }
        usage["reasoning_tokens"] = json!(reasoning);
    }
    Ok(usage)
}

fn measure(field: &Value, max: f64) -> Result<f64> {
    field
        .as_f64()
        .filter(|n| (0.0..=max).contains(n))
        .ok_or_else(invalid)
}

fn distribution(answer: &Value, kind: &Kind) -> Result<Vec<(String, f64)>> {
    let values = answer["probabilities"].as_array().ok_or_else(invalid)?;
    let count = match kind {
        Kind::Choice(choices) => choices.len(),
        Kind::Score(levels) => levels.len(),
        Kind::Predicate => return Err(invalid()),
    };
    // A model may omit the distribution by returning an empty array.
    if values.is_empty() {
        return Ok(Vec::new());
    }
    if values.len() != count {
        return Err(invalid());
    }
    let mut seen = HashSet::new();
    let mut options = Vec::new();
    let mut sum = 0.0_f64;
    for item in values {
        let (index, label) = match kind {
            Kind::Choice(choices) => {
                let index = choices
                    .iter()
                    .position(|choice| choice == &item["value"])
                    .ok_or_else(invalid)?;
                (index, choices[index].to_string())
            }
            Kind::Score(levels) => {
                let index = item["value"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(invalid)?;
                let name = levels.get(index).ok_or_else(invalid)?;
                if item["label"].as_str() != Some(name.as_str()) {
                    return Err(invalid());
                }
                (index, json!(name).to_string())
            }
            Kind::Predicate => return Err(invalid()),
        };
        if !seen.insert(index) {
            return Err(invalid());
        }
        let p = measure(&item["probability"], 1.0)?;
        sum += p;
        options.push((label, p));
    }
    if (sum - 1.0).abs() > 0.02 {
        return Err(invalid());
    }
    options.sort_by(|a, b| b.1.total_cmp(&a.1));
    Ok(options)
}

fn line(question: &Expected, answer: &Value) -> Result<(String, String)> {
    let name = &question.name;
    if answer["name"].as_str() != Some(name.as_str()) || !answer["error"].is_null() {
        return Err(invalid());
    }
    let mut short = format!("{name}: ");
    match (&question.kind, answer["type"].as_str()) {
        (_, Some("refusal")) => short.push_str("error refusal"),
        (Kind::Predicate, Some("predicate")) => {
            let p = measure(&answer["probability"], 1.0)?;
            short.push_str(&format!("{} {:.4}", p >= 0.5, p.max(1.0 - p)));
        }
        (Kind::Choice(_), Some("choice")) | (Kind::Score(_), Some("score")) => {
            let confidence = measure(&answer["confidence"], 1.0)?;
            let selected = match &question.kind {
                Kind::Choice(choices) => choices
                    .iter()
                    .find(|value| *value == &answer["choice"])
                    .ok_or_else(invalid)?
                    .to_string(),
                Kind::Score(levels) => format!(
                    "{:.4}",
                    measure(&answer["score"], (levels.len() - 1) as f64)?
                ),
                Kind::Predicate => return Err(invalid()),
            };
            short.push_str(&format!("{selected} (confidence {confidence:.4})"));
            let options = distribution(answer, &question.kind)?;
            let close = options
                .iter()
                .enumerate()
                .filter(|(i, (_, p))| *i == 0 || *p >= 0.1)
                .map(|(_, (label, p))| format!("{label} {p:.4}"))
                .collect::<Vec<_>>();
            if !close.is_empty() {
                let full = format!("{short} [{}]", close.join(", "));
                return Ok((short, full));
            }
        }
        _ => return Err(invalid()),
    }
    Ok((short.clone(), short))
}

pub(super) fn read(bytes: &[u8], questions: &[Expected]) -> Result<ToolOutput> {
    let body: Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if !body["error"].is_null()
        || matches!(
            body["status"].as_str(),
            Some("error" | "failed" | "incomplete" | "cancelled")
        )
    {
        return Err(ToolError::Other(
            "OpenAI Decisions reported a failure. Check usage before retrying.".into(),
        ));
    }
    let answers = body["answers"].as_array().ok_or_else(invalid)?;
    if body["model"] != MODEL || answers.len() != questions.len() {
        return Err(invalid());
    }
    let token_usage = body.get("usage").map(usage).transpose()?;
    render(answers, questions, REFERENCE, token_usage)
}

pub(super) fn render(
    answers: &[Value],
    questions: &[Expected],
    model: &str,
    token_usage: Option<Value>,
) -> Result<ToolOutput> {
    if answers.len() != questions.len() {
        return Err(invalid());
    }
    let mut short = Vec::new();
    let mut full = Vec::new();
    for (question, answer) in questions.iter().zip(answers) {
        let (compact, detail) = line(question, answer)?;
        short.push(compact);
        full.push(detail);
    }
    // Preserve every primary estimate even when options would overflow the
    // host's per-tool transcript budget. The input budget reserves this space.
    let separator = if answers.len() > MAX_TOOL_OUTPUT_LINES {
        " | "
    } else {
        "\n"
    };
    let mut content = full.join(separator);
    let compact = content.len() > MAX_TOOL_OUTPUT_BYTES;
    if compact {
        content = short.join(separator);
    }
    if content.len() > MAX_TOOL_OUTPUT_BYTES {
        return Err(invalid());
    }
    let mut output = ToolOutput::text(content);
    output.metadata = json!({"model":model,"questions":questions.len(),"compact":compact});
    if let Some(tokens) = token_usage {
        output.metadata["tokens"] = tokens;
    }
    Ok(output)
}
