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

impl LaunchSession {
    pub(super) fn name(&self) -> Option<&SessionName> {
        match self {
            Self::Named(name) => Some(name),
            Self::Id(_) => None,
        }
    }
}
