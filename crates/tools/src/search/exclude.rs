//! Subtractive file filters. These cannot override ignore rules or
//! permission checks. Compile once, before requesting access to the root.
use super::FilePattern;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{path::Path, sync::Arc};

const MAX_RULES: usize = 16;
const MAX_BYTES: usize = 512;

pub(crate) fn schema() -> Value {
    json!({
        "type":"array","maxItems":MAX_RULES,
        "items":{"type":"string","minLength":1},
        "description":"Skip matching files or directories. Examples: *.log anywhere, ./cache/ only at the search root, src/**/*.gen.ts. Use a trailing / for directories only. No negation."
    })
}

#[derive(Debug)]
struct Rule {
    pattern: FilePattern,
    directory_only: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(try_from = "Vec<String>")]
pub(crate) struct Exclusions(Arc<[Rule]>);

impl TryFrom<Vec<String>> for Exclusions {
    type Error = String;
    fn try_from(values: Vec<String>) -> Result<Self, Self::Error> {
        if values.len() > MAX_RULES {
            return Err(format!("exclude accepts at most {MAX_RULES} globs"));
        }
        let mut rules = Vec::with_capacity(values.len());
        for (index, raw) in values.iter().enumerate() {
            let invalid = |reason: &str| format!("invalid exclude glob {}: {reason}", index + 1);
            if raw.len() > MAX_BYTES {
                return Err(invalid(&format!("maximum {MAX_BYTES} bytes")));
            }
            let body = raw.trim_end_matches(std::path::is_separator);
            if body.trim().is_empty()
                || raw.starts_with(std::path::is_separator)
                || raw.chars().any(char::is_control)
                || body.split(std::path::is_separator).any(|part| part == "..")
                || body
                    .split(std::path::is_separator)
                    .all(|part| part == "." || part.is_empty())
                || (raw.as_bytes().get(1) == Some(&b':') && raw.as_bytes()[0].is_ascii_alphabetic())
            {
                return Err(invalid(
                    "use a nonempty relative glob inside the search directory",
                ));
            }
            let pattern = FilePattern::new(body).map_err(|_| invalid("check wildcard syntax"))?;
            rules.push(Rule {
                pattern,
                directory_only: body.len() != raw.len(),
            });
        }
        Ok(Self(rules.into()))
    }
}

impl Exclusions {
    pub(crate) fn matches(&self, path: &Path, root: &Path, directory: bool) -> bool {
        self.0
            .iter()
            .any(|rule| (!rule.directory_only || directory) && rule.pattern.matches(path, root))
    }
}
