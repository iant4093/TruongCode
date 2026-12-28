//! Restricted flat schemas with explicit omission and no automatic defaults.

use serde_json::{Map, Value};

use super::{only, Checked, McpFormAnswer, McpFormOption, McpFormPrompt, INVALID, UNSUPPORTED};

const OMIT: &str = "Leave out";
const BAD_INPUT: &str = "Use plain text only. Do not enter credentials or URLs in an MCP form.";
const BAD_NUMBER: &str = "Enter a number within the requested range, without rounding.";
const BAD_LENGTH: &str = "Check the length of your text against the requested range.";
const BAD_CHOICE: &str = "Choose the requested number of options, or leave an optional field out.";

pub(super) struct Field {
    pub name: String,
    kind: Kind,
    optional: bool,
}

enum Kind {
    Text(usize, usize),
    Numeric {
        integer: bool,
        low: Option<f64>,
        high: Option<f64>,
    },
    Boolean,
    Choices(Vec<String>),
    Many(Vec<String>, usize, usize),
}

// Reject credential collection, control characters and lookalike redirects.
// This supplements the always-visible warning. Labels and descriptions
// remain untrusted content and can never change the actual wire values.
pub(crate) fn safe(s: &str, limit: usize) -> bool {
    if s.is_empty()
        || s.trim() != s
        || s.len() > limit * 4
        || s.chars().count() > limit
        || s.contains("://")
        || s.chars().any(|c| {
            c.is_control()
                || matches!(c,
            '\u{ad}'|'\u{34f}'|'\u{61c}'|'\u{180e}'|'\u{200b}'..='\u{200f}'|
            '\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'|
            '\u{fff9}'..='\u{fffb}'|'\u{e0001}'|'\u{e0020}'..='\u{e007f}')
        })
    {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    let key: String = lower.chars().filter(char::is_ascii_alphanumeric).collect();
    ![
        "password",
        "passphrase",
        "passwd",
        "secret",
        "apikey",
        "token",
        "privatekey",
        "accesskey",
        "credential",
        "creditcard",
        "debitcard",
        "cardnumber",
        "onetimecode",
        "verificationcode",
        "authenticationcode",
        "recoverycode",
        "securitycode",
        "seedphrase",
        "recoveryphrase",
        "sessioncookie",
        "authorization",
        "bearer",
        "socialsecurity",
        "routingnumber",
        "bankaccount",
        "securitykey",
        "authcode",
        "clientkey",
        "githubpat",
    ]
    .iter()
    .any(|term| key.contains(term))
        && !lower.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| {
            matches!(
                w,
                "otp" | "pin" | "cvv" | "cvc" | "ssn" | "totp" | "2fa" | "mfa"
            )
        })
        && ![
            "sk-",
            "ghp_",
            "gho_",
            "ghs_",
            "xoxb-",
            "xoxp-",
            "akia",
            "-----begin",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

pub(super) fn checked(v: &Value, n: usize) -> Checked<&str> {
    v.as_str().filter(|s| safe(s, n)).ok_or(UNSUPPORTED)
}

fn size(spec: &Value, key: &str, default: usize) -> Checked<usize> {
    match spec.get(key) {
        Some(v) => v
            .as_u64()
            .and_then(|n| n.try_into().ok())
            .ok_or(UNSUPPORTED),
        None => Ok(default),
    }
}

fn number(v: &Value) -> Checked<f64> {
    v.as_f64()
        .filter(|n| n.is_finite() && n.abs() <= 9_007_199_254_740_991.0)
        .ok_or(BAD_NUMBER)
}

fn options(spec: &Value, multiple: bool, capacity: usize) -> Checked<Vec<McpFormOption>> {
    let titled = if multiple { "anyOf" } else { "oneOf" };
    let mut output = Vec::new();
    let mut add = |label: &Value, title: Option<&Value>| -> Checked<()> {
        let label = checked(label, 80)?;
        if label == OMIT
            || output.iter().any(|e: &McpFormOption| e.label == label)
            || output.len() >= capacity
        {
            return Err(UNSUPPORTED);
        }
        output.push(McpFormOption {
            label: label.into(),
            description: title
                .map(|v| checked(v, 160).map(str::to_owned))
                .transpose()?,
        });
        Ok(())
    };
    if let Some(items) = spec.get(titled) {
        if spec.get("enum").is_some() || spec.get("enumNames").is_some() {
            return Err(UNSUPPORTED);
        }
        for item in items.as_array().ok_or(UNSUPPORTED)? {
            only(item.as_object().ok_or(UNSUPPORTED)?, &["const", "title"])?;
            add(&item["const"], Some(&item["title"]))?;
        }
    } else {
        let values = spec["enum"].as_array().ok_or(UNSUPPORTED)?;
        let titles = spec
            .get("enumNames")
            .map(|v| {
                v.as_array()
                    .filter(|a| a.len() == values.len())
                    .ok_or(UNSUPPORTED)
            })
            .transpose()?;
        for (i, item) in values.iter().enumerate() {
            add(item, titles.and_then(|t| t.get(i)))?;
        }
    }
    if output.is_empty() {
        return Err(UNSUPPORTED);
    }
    Ok(output)
}

fn fields(map: &Map<String, Value>, allowed: &[&str]) -> Checked<()> {
    if map.keys().any(|k| {
        !matches!(k.as_str(), "title" | "description" | "type" | "default")
            && !allowed.contains(&k.as_str())
    }) {
        return Err(UNSUPPORTED);
    }
    Ok(())
}

impl Field {
    pub(super) fn parse(
        name: &str,
        spec: &Value,
        required: bool,
        message: &str,
    ) -> Checked<(Self, McpFormPrompt)> {
        if !safe(name, 30)
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        {
            return Err(UNSUPPORTED);
        }
        let object = spec.as_object().ok_or(UNSUPPORTED)?;
        let capacity = if required { 8 } else { 7 };
        let mut choices = Vec::new();
        let (kind, hint) = match spec["type"].as_str() {
            Some("boolean") => {
                fields(object, &[])?;
                for label in ["false", "true"] {
                    choices.push(McpFormOption {
                        label: label.into(),
                        description: None,
                    });
                }
                (Kind::Boolean, "true or false".into())
            }
            Some("integer" | "number") => {
                fields(object, &["minimum", "maximum"])?;
                let low = spec.get("minimum").map(number).transpose()?;
                let high = spec.get("maximum").map(number).transpose()?;
                if low.zip(high).is_some_and(|(l, h)| l > h) {
                    return Err(UNSUPPORTED);
                }
                let integer = spec["type"] == "integer";
                let mut hint = if integer {
                    "Whole number".to_string()
                } else {
                    "Number".to_string()
                };
                if let Some(n) = low {
                    hint.push_str(&format!(", min {n}"));
                }
                if let Some(n) = high {
                    hint.push_str(&format!(", max {n}"));
                }
                (Kind::Numeric { integer, low, high }, hint)
            }
            Some("string") if spec.get("enum").is_some() || spec.get("oneOf").is_some() => {
                fields(object, &["enum", "enumNames", "oneOf"])?;
                choices = options(spec, false, capacity)?;
                (Kind::Choices(labels(&choices)), "Choose one".into())
            }
            Some("string") => {
                fields(object, &["minLength", "maxLength"])?;
                let min = size(spec, "minLength", 1)?.max(1);
                let max = size(spec, "maxLength", 500)?.min(500);
                if min > max {
                    return Err(UNSUPPORTED);
                }
                (
                    Kind::Text(min, max),
                    format!("Plain text, {min}–{max} characters"),
                )
            }
            Some("array") => {
                fields(object, &["minItems", "maxItems", "items"])?;
                let items = &spec["items"];
                only(
                    items.as_object().ok_or(UNSUPPORTED)?,
                    &["type", "enum", "anyOf", "enumNames"],
                )?;
                if items["type"] != "string" {
                    return Err(UNSUPPORTED);
                }
                choices = options(items, true, capacity)?;
                let min = size(spec, "minItems", 1)?.max(1);
                let max = size(spec, "maxItems", choices.len())?.min(choices.len());
                if min > max {
                    return Err(UNSUPPORTED);
                }
                (
                    Kind::Many(labels(&choices), min, max),
                    format!("Choose {min}–{max}"),
                )
            }
            _ => return Err(UNSUPPORTED),
        };
        let mut question = format!("{message}\n{name}");
        if let Some(title) = spec.get("title") {
            question.push_str(&format!(" · {}", checked(title, 60)?));
        }
        if let Some(description) = spec.get("description") {
            question.push_str(&format!("\n{}", checked(description, 110)?));
        }
        question.push_str(&format!(
            "\n{hint} · {}",
            if required { "Required" } else { "Optional" }
        ));
        if question.chars().count() > 500 {
            return Err(UNSUPPORTED);
        }
        if !required {
            choices.push(McpFormOption {
                label: OMIT.into(),
                description: Some("Do not send this field.".into()),
            });
        }
        let prompt = McpFormPrompt {
            header: name.into(),
            question,
            options: choices,
            multiple: matches!(kind, Kind::Many(..)),
            custom: matches!(kind, Kind::Numeric { .. } | Kind::Text(..)),
        };
        Ok((
            Self {
                name: name.into(),
                kind,
                optional: !required,
            },
            prompt,
        ))
    }

    pub(super) fn value(&self, answer: &McpFormAnswer) -> Checked<Option<Value>> {
        let picks = answer.selected.as_slice();
        let count = match &self.kind {
            Kind::Boolean => 2,
            Kind::Choices(values) | Kind::Many(values, ..) => values.len(),
            _ => 0,
        };
        if self.optional && picks == [count] && answer.custom.is_none() {
            return Ok(None);
        }
        if picks.len() > count
            || picks
                .iter()
                .enumerate()
                .any(|(i, k)| *k >= count || picks[..i].contains(k))
        {
            return Err(BAD_CHOICE);
        }
        let value = match (&self.kind, picks, answer.custom.as_deref()) {
            (Kind::Text(min, max), [], Some(text)) => {
                if !safe(text, 500) {
                    return Err(BAD_INPUT);
                }
                if !(*min..=*max).contains(&text.chars().count()) {
                    return Err(BAD_LENGTH);
                }
                Value::String(text.into())
            }
            (Kind::Numeric { integer, low, high }, [], Some(text)) => {
                if text.len() > 64
                    || !text
                        .bytes()
                        .all(|b| b.is_ascii_digit() || b"-+.eE".contains(&b))
                {
                    return Err(BAD_NUMBER);
                }
                let value: Value = serde_json::from_str(text).map_err(|_| BAD_NUMBER)?;
                let n = number(&value)?;
                if *integer && !value.is_i64()
                    || low.is_some_and(|l| n < l)
                    || high.is_some_and(|h| n > h)
                {
                    return Err(BAD_NUMBER);
                }
                value
            }
            (Kind::Boolean, [k], None) => Value::Bool(*k == 1),
            (Kind::Choices(labels), [k], None) => Value::String(labels[*k].clone()),
            (Kind::Many(labels, min, max), _, None) if (*min..=*max).contains(&picks.len()) => {
                Value::Array(
                    picks
                        .iter()
                        .map(|&k| Value::String(labels[k].clone()))
                        .collect(),
                )
            }
            _ => return Err(INVALID),
        };
        Ok(Some(value))
    }
}

fn labels(choices: &[McpFormOption]) -> Vec<String> {
    choices.iter().map(|item| item.label.clone()).collect()
}
