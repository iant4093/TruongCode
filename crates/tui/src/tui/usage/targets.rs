//! Launch-local targets compare the active chat's receipts. No account balance
//! or spending permission can be inferred from provider telemetry.
use super::AppState;
use crate::cli::stats::CostTarget;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Targets {
    pub(crate) cost: Option<CostTarget>,
    pub(crate) tokens: Option<u64>,
}

pub(in crate::tui) struct Reading {
    label: &'static str,
    target: String,
    status: String,
    pub(in crate::tui) reached: bool,
}

impl Reading {
    pub(in crate::tui) fn sidebar(&self) -> String {
        // Keep whole figures and units in the 19-column sidebar value.
        let value = if self.status.len() > 19 {
            "See /usage"
        } else {
            &self.status
        };
        format!("{:<17}{value}", self.label)
    }
}

fn usd(micros: u64) -> String {
    let s = format!("${}.{:06}", micros / 1_000_000, micros % 1_000_000);
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

impl AppState {
    fn target_status(
        &self,
        reached: bool,
        missing: bool,
        remaining: impl FnOnce() -> String,
    ) -> String {
        if reached {
            "Reached".to_owned()
        } else if self.usage.partial || self.usage.missing_receipt || missing {
            "Incomplete".to_owned()
        } else if self.tokens.steps == 0 {
            "No receipts".to_owned()
        } else if self.mini_replay.is_some() {
            "Displayed only".to_owned()
        } else {
            remaining()
        }
    }

    pub(in crate::tui) fn usage_targets(&self) -> impl Iterator<Item = Reading> {
        let cost = self.targets.cost.map(|limit| {
            let value = self.tokens.cost_usd;
            let valid = !self.usage.invalid_cost && value.is_finite() && value >= 0.0;
            let left = limit.remaining(value);
            let reached = valid && left.is_none();
            let missing = !valid || self.usage.unpriced > 0;
            Reading {
                label: "Cost target",
                target: usd(limit.micros()),
                status: self.target_status(reached, missing, || match left {
                    Some(0) => "<$0.000001 left".to_owned(),
                    Some(micros) => format!("{} left", usd(micros)),
                    None => "Reached".to_owned(),
                }),
                reached,
            }
        });
        let tokens = self.targets.tokens.map(|target| {
            let recorded = self.total_tokens();
            let reached = recorded >= target;
            Reading {
                label: "Token target",
                target: target.to_string(),
                status: self.target_status(
                    reached,
                    self.usage.missing_tokens || self.usage.ambiguous,
                    || format!("{} left", target.saturating_sub(recorded)),
                ),
                reached,
            }
        });
        [cost, tokens].into_iter().flatten()
    }

    pub(super) fn describe_targets(&self, lines: &mut Vec<String>) {
        let mut readings = self.usage_targets().peekable();
        if readings.peek().is_none() {
            return;
        }
        lines.push("Local targets · advisory only · based on recorded usage".to_owned());
        for reading in readings {
            lines.push(format!(
                "{} {} · {}",
                reading.label, reading.target, reading.status
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use clap::Parser;
    use opencode_core::TokenUsage;
    use uuid::Uuid;

    fn limits() -> AppState {
        let mut state = AppState::new(".");
        state.targets = Targets {
            cost: Some(".8".parse().unwrap()),
            tokens: Some(10),
        };
        state
    }

    fn record(state: &mut AppState, price: f64, counts: [u32; 4]) {
        let [input_tokens, output_tokens, cache_read_tokens, cache_write_tokens] = counts;
        state.usage_step(
            Uuid::new_v4(),
            "retired",
            TokenUsage {
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_write_tokens,
            },
            price,
        );
    }

    #[test]
    fn target_defaults_limits_and_invalid_amounts_agree_on_both_launch_routes() {
        for command in ["", "tui", "mini"] {
            let mut args = vec!["opencode-rs"];
            if !command.is_empty() {
                args.push(command);
            }
            for (option, valid, bad) in [
                (
                    "--cost-target",
                    ".000001",
                    ["0", "1e2", "1000000001", "NaN", ".0000001"],
                ),
                (
                    "--token-target",
                    "9007199254740991",
                    ["0", "1e2", "9007199254740992", "-1", "1.1"],
                ),
            ] {
                let parse =
                    |value| Cli::try_parse_from(args.iter().copied().chain([option, value]));
                assert!(parse(valid).is_ok());
                for invalid in bad {
                    assert!(parse(invalid).is_err());
                }
            }
        }
        let state = AppState::new(".");
        assert_eq!(state.usage_targets().count(), 0);
        assert!(!state.usage_details().contains("Local targets"));
    }

    #[test]
    fn recorded_targets_count_duplicate_and_cache_only_receipts_once_and_reset() {
        let mut state = limits();
        assert_eq!(state.usage_details().matches("No receipts").count(), 2);
        let id = Uuid::new_v4();
        for _ in 0..2 {
            state.usage_step(
                id,
                "retired",
                TokenUsage {
                    input_tokens: 0,
                    output_tokens: 1,
                    cache_read_tokens: 3,
                    cache_write_tokens: 1,
                },
                0.1,
            );
        }
        let summary = state.usage_details();
        assert!(
            summary.contains("Cost target $0.8 · $0.7 left"),
            "{summary}"
        );
        assert!(summary.contains("Token target 10 · 5 left"), "{summary}");
        state.mini_replay = Some(2);
        assert_eq!(state.usage_details().matches("Displayed only").count(), 2);
        state.mini_replay = None;
        record(&mut state, 0.7, [3, 2, 0, 0]);
        assert_eq!(state.usage_targets().filter(|r| r.reached).count(), 2);
        state.usage.reset();
        state.tokens = Default::default();
        assert_eq!(state.usage_details().matches("No receipts").count(), 2);
    }

    #[test]
    fn incomplete_usage_never_offers_a_remaining_balance_and_large_values_fit() {
        for (price, usage) in [
            (f64::NAN, [1, 0, 3, 0]),
            (0.0, [0; 4]),
            (f64::INFINITY, [0; 4]),
            (-1.0, [0; 4]),
        ] {
            let mut state = limits();
            record(&mut state, price, usage);
            assert_eq!(state.usage_details().matches("Incomplete").count(), 2);
            assert!(!state.usage_details().contains(" left"));
        }
        let mut state = limits();
        record(&mut state, 0.7999995, [2, 1, 0, 0]);
        assert!(state.usage_details().contains("<$0.000001 left"));
        state.targets = Targets {
            cost: Some("999999999.999999".parse().unwrap()),
            tokens: Some(9_007_199_254_740_991),
        };
        for row in state.usage_targets() {
            assert!(row.sidebar().ends_with("See /usage"));
            assert!(row.sidebar().len() <= 36);
        }
        state.usage.missed();
        assert_eq!(state.usage_details().matches("Incomplete").count(), 2);
    }
}
