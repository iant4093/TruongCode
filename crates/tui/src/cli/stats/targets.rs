//! Opt-in advisory comparisons over the same retained records as the report.
//! No catalog lookup can establish a historical route's pricing or cache rules.
use super::{io, Serialize, Stats, StatsArgs, Write};
use opencode_storage::stats::UsageChecks;
use std::str::FromStr;

const MICROS: u64 = 1_000_000;
const INVALID: &str = "use a positive USD amount up to 1000000000 with at most six decimal places";

/// Parse decimal USD directly into millionths. Neither an exponent nor
/// rounding an out-of-range fraction should change an advisory threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cost(u64);

impl Cost {
    /// Return whole millionths left, rounding a fractional charge up.
    /// None indicates that recorded usage has reached the target.
    pub(crate) fn remaining(self, usd: f64) -> Option<u64> {
        let rounded = near_millionth(usd);
        let amount = rounded.unwrap_or(usd);
        if amount >= self.usd() {
            return None;
        }
        let micros = amount * MICROS as f64;
        let charged = if rounded.is_some() {
            micros.round()
        } else {
            micros.ceil()
        };
        Some(self.0.saturating_sub(charged as u64))
    }
    pub(crate) fn micros(self) -> u64 {
        self.0
    }
    fn usd(self) -> f64 {
        self.0 as f64 / MICROS as f64
    }
}

impl FromStr for Cost {
    type Err = &'static str;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let (whole, fraction) = raw.split_once('.').unwrap_or((raw, ""));
        if whole.len() > 10
            || fraction.len() > 6
            || raw.ends_with('.')
            || !whole
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return Err(INVALID);
        }
        let dollars = if whole.is_empty() {
            0
        } else {
            whole.parse::<u64>().map_err(|_| INVALID)?
        };
        let mut micros = dollars * MICROS;
        if !fraction.is_empty() {
            micros += fraction.parse::<u64>().map_err(|_| INVALID)?
                * 10_u64.pow(6 - fraction.len() as u32);
        }
        (1..=1_000_000_000 * MICROS)
            .contains(&micros)
            .then_some(Self(micros))
            .ok_or(INVALID)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Reached,
    Below,
    Incomplete,
    NoData,
}

impl Status {
    fn label(&self) -> &'static str {
        match self {
            Self::Reached => "reached",
            Self::Below => "below target",
            Self::Incomplete => "incomplete records",
            Self::NoData => "no recorded usage",
        }
    }
}

#[derive(Serialize)]
struct Comparison<T> {
    target: T,
    recorded: Option<T>,
    status: Status,
    incomplete: bool,
}

impl<T: Copy + PartialOrd> Comparison<T> {
    fn new(target: T, recorded: Option<T>, incomplete: bool) -> Self {
        let status = match recorded {
            Some(value) if value >= target => Status::Reached,
            _ if incomplete => Status::Incomplete,
            None => Status::NoData,
            Some(_) => Status::Below,
        };
        Self {
            target,
            recorded,
            status,
            incomplete,
        }
    }
}

#[derive(Serialize)]
pub(super) struct Targets {
    advisory_only: bool,
    cost_basis: &'static str,
    missing_step_reports: u64,
    unconfirmed_costs: u64,
    missing_token_reports: u64,
    uncertain_cache_overlap: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    cost_usd: Option<Comparison<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tokens: Option<Comparison<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_counting: Option<&'static str>,
}

// A sum of binary floats, e.g. 0.1 + 0.7, can land one representable
// value below an exact decimal. Never round a whole request to cents.
fn near_millionth(usd: f64) -> Option<f64> {
    let rounded = (usd * MICROS as f64).round() / MICROS as f64;
    (rounded.is_finite() && (usd - rounded).abs() <= 4.0 * f64::EPSILON * rounded)
        .then_some(rounded)
}

pub(super) fn amount(usd: f64) -> String {
    if !usd.is_finite() || usd <= 0.0 {
        "unreported".into()
    } else if usd >= 1e15 {
        format!("${usd:e}")
    } else if let Some(rounded) = near_millionth(usd) {
        format!("${rounded:.6}")
    } else if usd < 0.000001 {
        "<$0.000001".into()
    } else {
        format!("${usd}")
    }
}

impl Targets {
    pub(super) fn new(args: &StatsArgs, stats: &Stats, checks: UsageChecks) -> Self {
        let missing = checks.missing_steps > 0;
        let cost_usd = args.cost_target.map(|cost| {
            let target = cost.usd();
            let usd = stats.usage.cost_usd;
            let recorded =
                (usd.is_finite() && usd > 0.0).then(|| near_millionth(usd).unwrap_or(usd));
            Comparison::new(
                target,
                recorded,
                missing || checks.unconfirmed_costs > 0 || !usd.is_finite(),
            )
        });
        let tokens = args.token_target.map(|target| {
            let usage = &stats.usage;
            let total = usage.input_tokens.saturating_add(usage.output_tokens);
            let total = stats
                .models
                .iter()
                .fold(total, |n, m| n.saturating_add(m.cache_only_tokens));
            Comparison::new(
                target,
                (total > 0).then_some(total),
                missing || checks.missing_tokens > 0 || checks.mixed_cache > 0,
            )
        });
        Self {
            advisory_only: true,
            cost_basis: "positive charges or estimates in retained local records",
            missing_step_reports: checks.missing_steps,
            unconfirmed_costs: checks.unconfirmed_costs,
            missing_token_reports: checks.missing_tokens,
            uncertain_cache_overlap: checks.mixed_cache,
            cost_usd,
            tokens,
            token_counting: args.token_target.map(|_| {
                "input + output + cache reads and writes only for requests with zero input"
            }),
        }
    }

    pub(super) fn write(&self, out: &mut impl Write) -> io::Result<()> {
        writeln!(
            out,
            "Local targets · advisory only · retained records may include estimated costs"
        )?;
        if let Some(cost) = &self.cost_usd {
            writeln!(
                out,
                "Cost target · {} · {}",
                amount(cost.target),
                cost.status.label()
            )?;
        }
        if let Some(tokens) = &self.tokens {
            let observed = tokens
                .recorded
                .map_or_else(String::new, |n| format!("{n} recorded of "));
            writeln!(
                out,
                "Token target · {}{} · {}",
                observed,
                tokens.target,
                tokens.status.label()
            )?;
            writeln!(out, "  Input + output. Cache reads and writes count separately only for requests with zero input.")?;
        }
        write_cost_notes(out, self.missing_step_reports, self.unconfirmed_costs)?;
        if self.missing_token_reports > 0 {
            writeln!(
                out,
                "  Requests with no token counts · {}",
                self.missing_token_reports
            )?;
        }
        if self.uncertain_cache_overlap > 0 {
            writeln!(
                out,
                "  Requests with uncertain cache overlap · {} · token totals may be higher",
                self.uncertain_cache_overlap
            )?;
        }
        Ok(())
    }
}

pub(super) fn write_cost_notes(
    out: &mut impl Write,
    missing_steps: u64,
    unconfirmed_costs: u64,
) -> io::Result<()> {
    if missing_steps > 0 {
        writeln!(
            out,
            "  Missing or ambiguous step reports · {}",
            missing_steps
        )?;
    }
    if unconfirmed_costs > 0 {
        writeln!(
            out,
            "  Requests with zero or unreported cost · {} · pricing unconfirmed",
            unconfirmed_costs
        )?;
    }
    Ok(())
}
