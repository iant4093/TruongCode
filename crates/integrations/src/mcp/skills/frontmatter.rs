//! A bounded YAML subset for equality checks, not a general-purpose YAML
//! loader. Unknown fields, duplicate keys, tags, aliases, implicit scalar
//! coercions, multiline quotes and ambiguous indentation are unsupported.
//! In particular no field is interpreted as permission or an instruction.

use super::uri;
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

const HEADER_BYTES: usize = 64 * 1024;
const MAX_FIELDS: usize = 64;

#[derive(Clone, PartialEq, Eq, Serialize)]
pub(super) struct Header {
    pub(super) name: String,
    pub(super) description: String,
    extra: BTreeMap<String, String>,
    metadata: Option<BTreeMap<String, String>>,
}

fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(c,
        '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

pub(super) fn safe_label(text: &str) -> bool {
    !text.chars().any(invisible)
}

fn field(value: &Value, max_chars: usize, budget: &mut usize) -> Option<String> {
    let text = value.as_str()?;
    *budget = budget.checked_sub(text.len())?;
    if text.chars().count() > max_chars || !safe_label(text) {
        return None;
    }
    Some(text.to_owned())
}

fn key(text: &str) -> bool {
    (1..=256).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_-.+".contains(&b))
}

impl Header {
    pub(super) fn parse(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        if object.len() > 6 {
            return None;
        }
        let mut budget = HEADER_BYTES;
        let name = field(object.get("name")?, 64, &mut budget)?;
        let description = field(object.get("description")?, 1024, &mut budget)?;
        if !uri::name(&name) || description.trim().is_empty() {
            return None;
        }
        let mut extra = BTreeMap::new();
        let mut metadata = None;
        for (k, value) in object {
            match k.as_str() {
                "name" | "description" => {}
                "license" | "allowed-tools" | "compatibility" => {
                    let limit = if k == "compatibility" { 500 } else { 1024 };
                    extra.insert(k.clone(), field(value, limit, &mut budget)?);
                }
                "metadata" => {
                    let values = value.as_object()?;
                    if values.len() > MAX_FIELDS {
                        return None;
                    }
                    let mut map = BTreeMap::new();
                    for (k, v) in values {
                        if !key(k) {
                            return None;
                        }
                        budget = budget.checked_sub(k.len())?;
                        map.insert(k.clone(), field(v, 1024, &mut budget)?);
                    }
                    metadata = Some(map);
                }
                _ => return None,
            }
        }
        Some(Self {
            name,
            description,
            extra,
            metadata,
        })
    }

    pub(super) fn matches(&self, bytes: &[u8]) -> bool {
        let Ok(text) = std::str::from_utf8(bytes) else {
            return false;
        };
        if text
            .chars()
            .any(|c| !matches!(c, '\t' | '\n' | '\r') && invisible(c))
            || text
                .match_indices('\r')
                .any(|(i, _)| bytes.get(i + 1) != Some(&b'\n'))
        {
            return false;
        }
        yaml(text).as_ref() == Some(self)
    }
}

fn yaml(text: &str) -> Option<Header> {
    let mut input = text.lines();
    if input.next()? != "---" {
        return None;
    }
    let mut lines = Vec::new();
    let mut remaining = HEADER_BYTES;
    loop {
        let line = input.next()?;
        remaining = remaining.checked_sub(line.len() + 1)?;
        if line == "---" {
            break;
        }
        if line.contains('\t') {
            return None;
        }
        let trimmed = line.trim_start_matches(' ');
        if !trimmed.is_empty() {
            if lines.len() >= 128 {
                return None;
            }
            lines.push((line.len() - trimmed.len(), trimmed));
        }
    }
    let mut lines = lines.into_iter().peekable();
    let depth = lines.peek()?.0;
    let mut object = Map::new();
    while let Some((indent, line)) = lines.next() {
        if indent != depth {
            return None;
        }
        let (key, value) = pair(line)?;
        let value = if key == "metadata" {
            let mut map = Map::new();
            if value.is_empty() {
                let child = lines.peek()?.0;
                if child <= depth {
                    return None;
                }
                while let Some((_, item)) = lines.next_if(|(d, _)| *d == child) {
                    let (k, v) = pair(item)?;
                    if map
                        .insert(k.to_owned(), Value::String(scalar(v)?))
                        .is_some()
                    {
                        return None;
                    }
                }
            } else if value != "{}" {
                return None;
            }
            Value::Object(map)
        } else {
            Value::String(scalar(value)?)
        };
        if object.insert(key.to_owned(), value).is_some() {
            return None;
        }
    }
    Header::parse(&Value::Object(object))
}

fn pair(line: &str) -> Option<(&str, &str)> {
    let (k, v) = line.split_once(':')?;
    if !key(k) || implicit(k) || (!v.is_empty() && !v.starts_with(' ')) {
        return None;
    }
    Some((k, v.trim_matches(' ')))
}

// A string written as a number, timestamp or implicit YAML 1.1/1.2
// constant must be quoted. Matching its spelling would compare the wrong
// type, especially in version metadata.
fn implicit(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "~" | "null"
            | "true"
            | "false"
            | "y"
            | "n"
            | "yes"
            | "no"
            | "on"
            | "off"
            | ".nan"
            | ".inf"
            | "+.inf"
            | "-.inf"
    ) {
        return true;
    }
    let digits = lower.trim_start_matches(['-', '+']);
    if digits.starts_with("0x") || digits.starts_with("0o") || digits.starts_with("0b") {
        return true;
    }
    digits.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && (digits
            .bytes()
            .all(|c| c.is_ascii_digit() || b"._e:+- tz".contains(&c))
            || digits.as_bytes().get(4) == Some(&b'-') && digits.as_bytes().get(7) == Some(&b'-'))
}

fn scalar(text: &str) -> Option<String> {
    if text.starts_with('"') {
        // The JSON escape subset of single-line YAML double quotes.
        return serde_json::from_str::<String>(text).ok();
    }
    if let Some(quoted) = text.strip_prefix('\'') {
        let mut inner = quoted.strip_suffix('\'')?.chars();
        let mut out = String::new();
        while let Some(c) = inner.next() {
            if c == '\'' && inner.next()? != '\'' {
                return None;
            }
            out.push(c);
        }
        return Some(out);
    }
    if text.is_empty()
        || implicit(text)
        || text.starts_with([
            '!', '&', '*', '#', '%', '@', '|', '>', '`', '{', '}', '[', ']', ',', '?', ':',
        ])
        || text == "-"
        || text.starts_with("- ")
        || text.ends_with(':')
        || text.contains(": ")
        || text.contains(" #")
    {
        return None;
    }
    Some(text.to_owned())
}
