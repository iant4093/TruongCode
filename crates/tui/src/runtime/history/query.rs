//! Bounded search expressions over already-redacted text. Never pass a
//! model-supplied expression to SQLite or include it in a diagnostic.
use opencode_core::ToolError;
use opencode_storage::recall::RecallRange;
use serde::Deserialize;

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Matching {
    #[default]
    All,
    Any,
    Literal,
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Sort {
    #[default]
    Relevance,
    Recent,
}

const MAX_TERMS: usize = 16;

#[derive(PartialEq)]
struct Term {
    text: String,
    prefix: bool,
}

#[derive(Default)]
struct Clause {
    required: u16,
    excluded: u16,
}

#[derive(Default)]
pub(super) struct Query {
    terms: Vec<Term>,
    alternatives: Vec<Clause>,
    pub range: RecallRange,
    pub sort: Sort,
}

#[derive(Default, Clone, Copy)]
pub(super) struct Hit {
    pub terms: u16,
    pub position: usize,
}

fn invalid() -> ToolError {
    ToolError::InvalidInput("Use at most 16 search terms, quoted phrases, prefix* or uppercase AND, OR, NOT between terms.".into())
}

impl Query {
    pub fn search(
        input: &str,
        matching: Matching,
        sort: Sort,
        range: RecallRange,
    ) -> Result<Self, ToolError> {
        let mut query = match matching {
            Matching::All => Self::terms(input, true)?,
            Matching::Any => Self::parse(input)?,
            Matching::Literal => {
                if input.is_empty() {
                    return Err(invalid());
                }
                Self {
                    terms: vec![Term {
                        text: input.to_lowercase(),
                        prefix: false,
                    }],
                    alternatives: vec![Clause {
                        required: 1,
                        excluded: 0,
                    }],
                    ..Self::default()
                }
            }
        };
        query.range = range;
        query.sort = sort;
        Ok(query)
    }

    /// Preserve coverage-and-rarity search when the caller selects any term.
    pub fn parse(input: &str) -> Result<Self, ToolError> {
        Self::terms(input, false)
    }

    fn terms(mut input: &str, all: bool) -> Result<Self, ToolError> {
        let mut query = Self::default();
        let mut clause = Clause::default();
        let mut operator = None;
        let mut count = 0;
        while !input.is_empty() {
            let quoted = input.starts_with('"');
            let mut quoted_prefix = false;
            let word = if let Some(rest) = input.strip_prefix('"') {
                let (value, tail) = rest.split_once('"').ok_or_else(invalid)?;
                let tail = if let Some(rest) = tail.strip_prefix('*') {
                    quoted_prefix = true;
                    rest
                } else {
                    tail
                };
                if !tail.is_empty() && !tail.starts_with(char::is_whitespace) {
                    return Err(invalid());
                }
                input = tail.trim_start();
                value
            } else {
                let (word, tail) =
                    input.split_at(input.find(char::is_whitespace).unwrap_or(input.len()));
                if word.contains('"') {
                    return Err(invalid());
                }
                input = tail.trim_start();
                word
            };
            if !quoted && matches!(word, "AND" | "OR" | "NOT") {
                if operator.is_some() || clause.required == 0 {
                    return Err(invalid());
                }
                operator = Some(word);
                continue;
            }
            count += 1;
            let prefix = !quoted && word.ends_with('*');
            let word = if prefix {
                &word[..word.len() - 1]
            } else {
                word
            };
            if word.trim().is_empty() || count > MAX_TERMS {
                return Err(invalid());
            }
            let term = Term {
                text: word.to_lowercase(),
                prefix: prefix || quoted_prefix,
            };
            let index = match query.terms.iter().position(|other| other == &term) {
                Some(index) => index,
                None => {
                    query.terms.push(term);
                    query.terms.len() - 1
                }
            };
            // Each alternative must match a single visible part or title.
            // Never satisfy a conjunction with words from different chats.
            if (operator == Some("OR") || (!all && operator.is_none())) && clause.required != 0 {
                query.alternatives.push(std::mem::take(&mut clause));
            }
            if operator.take() == Some("NOT") {
                clause.excluded |= 1 << index;
            } else {
                clause.required |= 1 << index;
            }
        }
        if operator.is_some() {
            return Err(invalid());
        }
        if clause.required != 0 {
            query.alternatives.push(clause);
        }
        Ok(query)
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    pub fn find(&self, text: &str) -> Option<Hit> {
        if self.is_empty() {
            return Some(Hit::default());
        }
        let folded = text.to_lowercase();
        let mut mask = 0u16;
        let mut positions = [usize::MAX; MAX_TERMS];
        for (index, term) in self.terms.iter().enumerate() {
            if let Some((at, _)) = folded.match_indices(&term.text).find(|(at, _)| {
                !term.prefix || !folded[..*at].ends_with(|c: char| c.is_alphanumeric() || c == '_')
            }) {
                mask |= 1 << index;
                positions[index] = at;
            }
        }
        let mut accepted = 0u16;
        for clause in &self.alternatives {
            if mask & clause.required == clause.required && mask & clause.excluded == 0 {
                accepted |= clause.required;
            }
        }
        if accepted == 0 {
            return None;
        }
        let first = positions
            .iter()
            .enumerate()
            .filter_map(|(i, &at)| (accepted & (1 << i) != 0).then_some(at))
            .min()?;
        // Map case expansion back to the original Unicode character offset.
        let position = if first == 0 {
            0
        } else {
            let mut bytes = 0;
            text.chars()
                .take_while(|ch| {
                    bytes += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
                    bytes <= first
                })
                .count()
        };
        Some(Hit {
            terms: accepted,
            position,
        })
    }
}

/// Count a term at most once per session. A long repetitive conversation
/// cannot drown out a short, highly relevant result.
#[derive(Default)]
pub(super) struct Frequencies([usize; MAX_TERMS]);

impl Frequencies {
    pub fn record(&mut self, terms: u16) {
        for (i, count) in self.0.iter_mut().enumerate() {
            if terms & (1 << i) != 0 {
                *count += 1;
            }
        }
    }
    pub fn score(&self, terms: u16) -> (u32, usize) {
        let rarity = self
            .0
            .iter()
            .enumerate()
            .filter_map(|(i, &count)| (terms & (1 << i) != 0).then_some(4096 / count.max(1)))
            .sum();
        (terms.count_ones(), rarity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrase_prefix_and_boolean_matching_handle_case_expansion_and_boundaries() {
        let query = Query::parse("\"file tools\" AND pars* NOT stale OR cli").unwrap();
        assert!(query.find("File tools parser").is_some());
        assert!(query.find("file tools sparse").is_none());
        assert!(query.find("stale parsing file tools").is_none());
        assert!(query.find("tools file parser").is_none());
        assert_eq!(query.find("İ🦀 CLI").unwrap().position, 3);
        assert_eq!(
            Query::parse("cli tools cli")
                .unwrap()
                .find("CLI tools")
                .unwrap()
                .terms
                .count_ones(),
            2
        );
        assert!(Query::parse("\"AND\"").unwrap().find("and").is_some());
    }

    #[test]
    fn malformed_and_overlong_expressions_are_rejected() {
        for bad in [
            "AND foo",
            "a OR",
            "foo AND NOT bar",
            "\"bad",
            "*",
            "foo\"bar",
            "foo OR \"\"",
            &"x ".repeat(17),
        ] {
            assert!(Query::parse(bad).is_err(), "{bad}");
        }
    }
}
