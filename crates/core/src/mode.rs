//! Agent operating modes.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// The mode an [`crate::AgentEvent`] session or tool call runs under.
///
/// `Plan` and `Explore` are read-only: tools must reject mutations (write,
/// edit, apply_patch, bash, etc.) while one of those modes is active. `Explore`
/// is the isolated child-session mode used by the `subagent` tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    /// Full tool access; mutating tools require permission.
    #[default]
    Build,
    /// Read-only planning mode.
    Plan,
    /// Read-only cheap-model mode used by `subagent` child sessions.
    Explore,
}

impl AgentMode {
    /// Every mode in display order.
    pub const ALL: [AgentMode; 3] = [AgentMode::Build, AgentMode::Plan, AgentMode::Explore];

    /// Canonical configuration / serialization key.
    pub const fn as_str(self) -> &'static str {
        match self {
            AgentMode::Build => "build",
            AgentMode::Plan => "plan",
            AgentMode::Explore => "explore",
        }
    }

    /// Whether the mode forbids workspace mutations.
    pub const fn is_read_only(self) -> bool {
        matches!(self, AgentMode::Plan | AgentMode::Explore)
    }
}

impl fmt::Display for AgentMode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Error returned when parsing an unknown mode name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown agent mode `{0}` (expected `build`, `plan`, or `explore`)")]
pub struct ParseAgentModeError(pub String);

impl FromStr for AgentMode {
    type Err = ParseAgentModeError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "build" => Ok(AgentMode::Build),
            "plan" => Ok(AgentMode::Plan),
            "explore" => Ok(AgentMode::Explore),
            other => Err(ParseAgentModeError(other.to_owned())),
        }
    }
}
