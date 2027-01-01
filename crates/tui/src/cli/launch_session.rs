//! Launch names are explicitly distinguished from immutable history IDs.
use std::str::FromStr;

use opencode_storage::repository::SessionName;
use uuid::Uuid;

/// A selector accepted at launch. Receipts, ownership checks and all
/// subsequent operations always use the underlying session UUID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchSession {
    /// An existing local session.
    Id(Uuid),
    /// A local name chosen by the caller.
    Named(SessionName),
}

impl FromStr for LaunchSession {
    type Err = &'static str;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        if raw.starts_with("ses_") {
            raw.parse().map(Self::Named)
        } else {
            Uuid::parse_str(raw)
                .map(Self::Id)
                .map_err(|_| "expected a session UUID or a name such as ses_review")
        }
    }
}

// Clap's standard FromStr diagnostic repeats the whole argument, including
// embedded newlines. A pasted path or prompt should not end up in stderr.
#[derive(Clone)]
struct Selector;

impl clap::builder::ValueParserFactory for LaunchSession {
    type Parser = clap::builder::ValueParser;

    fn value_parser() -> Self::Parser {
        Self::Parser::new(Selector)
    }
}

impl clap::builder::TypedValueParser for Selector {
    type Value = LaunchSession;

    fn parse_ref(
        &self,
        cmd: &clap::Command,
        arg: Option<&clap::Arg>,
        value: &std::ffi::OsStr,
    ) -> Result<LaunchSession, clap::Error> {
        let raw = value.to_str().unwrap_or_default();
        raw.parse::<LaunchSession>().map_err(|reason| {
            // Include only small, plain words to help spot a typo. Everything
            // else gets the same actionable advice without quoting the input.
            let mut message = String::from("Invalid session ID");
            if (1..=16).contains(&raw.len())
                && raw
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || matches!(b, b'_' | b'-'))
                && !["sk-", "sk_", "ghp_", "gho_"]
                    .iter()
                    .any(|prefix| raw.starts_with(prefix))
            {
                message.push_str(": ");
                message.push_str(raw);
            }
            let field = arg
                .map(ToString::to_string)
                .unwrap_or_else(|| "session".to_owned());
            clap::Error::raw(
                clap::error::ErrorKind::ValueValidation,
                format!("{message}\n  invalid value for '{field}': {reason}"),
            )
            .with_cmd(cmd)
        })
    }
}

impl LaunchSession {
    pub(super) fn name(&self) -> Option<&SessionName> {
        match self {
            Self::Named(name) => Some(name),
            Self::Id(_) => None,
        }
    }
}
