//! Phase-specific MCP deadlines. Keep the unit explicit at the config
//! boundary and the bound in the type used by both native clients.
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u64", into = "u64")]
pub struct McpTimeout(u64);

impl McpTimeout {
    pub const MAX_MS: u64 = 12 * 60 * 60 * 1000;

    pub fn from_millis(ms: u64) -> Option<Self> {
        (1..=Self::MAX_MS).contains(&ms).then_some(Self(ms))
    }

    pub fn as_millis(self) -> u64 {
        self.0
    }

    pub fn duration(self) -> Duration {
        Duration::from_millis(self.0)
    }
}

impl TryFrom<u64> for McpTimeout {
    type Error = &'static str;

    fn try_from(ms: u64) -> Result<Self, Self::Error> {
        Self::from_millis(ms).ok_or("MCP timeout must be from 1 to 43200000 milliseconds")
    }
}

impl From<McpTimeout> for u64 {
    fn from(timeout: McpTimeout) -> Self {
        timeout.as_millis()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct McpTimeouts {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup: Option<McpTimeout>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog: Option<McpTimeout>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution: Option<McpTimeout>,
}

impl McpTimeouts {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn with_defaults(self, defaults: Self) -> Self {
        Self {
            startup: self.startup.or(defaults.startup),
            catalog: self.catalog.or(defaults.catalog),
            execution: self.execution.or(defaults.execution),
        }
    }
}

impl<'de> Deserialize<'de> for McpTimeouts {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Older OpenCode files use one integer for all three phases.
        #[derive(Deserialize)]
        #[serde(untagged, deny_unknown_fields)]
        enum Input {
            All(McpTimeout),
            Phases {
                startup: Option<McpTimeout>,
                catalog: Option<McpTimeout>,
                execution: Option<McpTimeout>,
            },
        }
        let (startup, catalog, execution) = match Input::deserialize(deserializer)? {
            Input::All(ms) => (Some(ms), Some(ms), Some(ms)),
            Input::Phases {
                startup,
                catalog,
                execution,
            } => (startup, catalog, execution),
        };
        Ok(Self {
            startup,
            catalog,
            execution,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_legacy_number_expands_to_three_explicit_phase_limits() {
        let limits: McpTimeouts = serde_json::from_value(json!(43000)).unwrap();
        assert_eq!(limits.catalog.unwrap().duration(), Duration::from_secs(43));
        assert_eq!(
            serde_json::to_value(limits).unwrap(),
            json!({"startup":43000,"catalog":43000,"execution":43000})
        );
        let single: McpTimeouts = serde_json::from_value(json!({"catalog":7})).unwrap();
        assert_eq!(serde_json::to_value(single).unwrap(), json!({"catalog":7}));
        assert_eq!(single.with_defaults(limits).startup, limits.startup);
        assert_eq!(single.with_defaults(limits).catalog, single.catalog);
        assert_eq!(
            serde_json::to_value(McpTimeouts::default()).unwrap(),
            json!({})
        );
    }

    #[test]
    fn reject_invalid_or_ambiguous_timeout_units() {
        for value in [
            json!(0),
            json!(1.5),
            json!("1s"),
            json!(-1),
            json!(43200001),
            json!({"catalog":false}),
            json!({"typo":1}),
            json!({"startup":2,"execution":0}),
            json!({"startup":1,"catalog":1,"execution":1,"units":"sec"}),
        ] {
            assert!(
                serde_json::from_value::<McpTimeouts>(value.clone()).is_err(),
                "{value}"
            );
        }
        assert_eq!(McpTimeout::from_millis(1).unwrap().as_millis(), 1);
        assert_eq!(
            McpTimeout::from_millis(43200000).unwrap().duration(),
            Duration::from_secs(43200)
        );
    }
}
