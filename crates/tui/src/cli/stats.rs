//! Offline usage reports over retained session history.
use std::io::{self, Write};

use clap::Args;
use opencode_core::{normalize_path, now_millis};
use opencode_storage::stats::{read_stats, Stats, ToolCounts};
use serde::Serialize;

use super::{print_json_listing, print_listing, runtime, CliError};

/// Milliseconds in a UTC calendar day.
pub const DAY: i64 = 86_400_000;

/// Select a time range, project scope and detail level for a usage report.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct StatsArgs {
    /// Include the last N UTC calendar days, counting today.
    #[arg(long,conflicts_with_all=["year","all"],value_parser=clap::value_parser!(u32).range(1..))]
    days: Option<u32>,
    /// Select a UTC calendar year (default: current year).
    #[arg(long,conflicts_with="all",value_parser=clap::value_parser!(u16).range(1970..=9999))]
    year: Option<u16>,
    /// Include all retained history for the selected scope.
    #[arg(long)]
    all: bool,
    /// Filter by a local project directory. Use . for the current workspace.
    #[arg(long, value_name = "DIRECTORY", conflicts_with = "all_projects", value_parser = super::interactive::directory)]
    project: Option<std::path::PathBuf>,
    /// Include every workspace in the local database.
    #[arg(long)]
    all_projects: bool,
    /// Show per-model token, step, title and compaction counts.
    #[arg(long)]
    models: bool,
    /// Show calls and outcomes per tool. Success rates exclude unfinished calls.
    /// Known results belong to the date the tool was called.
    #[arg(long)]
    tools: bool,
    /// Show the recorded cost for each model.
    #[arg(long)]
    cost: bool,
    /// Show model, tool and cost breakdowns together.
    #[arg(long)]
    full: bool,
    /// Maximum rows per detail section in text output.
    #[arg(long,default_value_t=10,value_parser=clap::value_parser!(u16).range(1..))]
    limit: u16,
    /// Emit the complete structured report, including all detail rows.
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct Report {
    scope: &'static str,
    from_ms: i64,
    to_ms_exclusive: i64,
    #[serde(flatten)]
    stats: Stats,
}

/// Days before January 1, accounting for Gregorian leap years.
fn start_of_year(year: i64) -> i64 {
    let y = year - 1;
    let days = 365 * y + y / 4 - y / 100 + y / 400;
    (days - 719_162) * DAY
}

/// UTC half-open interval for CLI, terminal and desktop usage reports.
///
/// Supply the current Unix time in milliseconds. Days include today.
/// When no timeframe is selected, start at January 1 of the current year.
pub fn window(days: Option<u32>, year: Option<u16>, all: bool, now: i64) -> (i64, i64) {
    let end = now.saturating_add(1);
    if all {
        return (0, end);
    }
    if let Some(days) = days {
        return (((now / DAY - i64::from(days) + 1) * DAY).max(0), end);
    }
    let year = year.map(i64::from).unwrap_or_else(|| {
        // Find the year from an upper bound, then account for leap days.
        let mut year = 1970 + now / (365 * DAY);
        while start_of_year(year) > now {
            year -= 1;
        }
        year
    });
    let from = start_of_year(year);
    (from, start_of_year(year + 1).min(end).max(from))
}

pub(crate) fn date(millis: i64) -> String {
    super::format_utc_millis(millis).chars().take(10).collect()
}

pub(super) fn command(args: StatsArgs) -> Result<i32, CliError> {
    let workspace = runtime::current_workspace_root()?;
    let path = runtime::database_path(&runtime::config_paths(&workspace)?);
    let selected = args.project.as_deref().unwrap_or(&workspace);
    let key = normalize_path(selected);
    let (from, to) = window(args.days, args.year, args.all, now_millis());
    let report = Report {
        scope: if args.all_projects {
            "all projects"
        } else if selected != workspace {
            "selected workspace"
        } else {
            "current workspace"
        },
        from_ms: from,
        to_ms_exclusive: to,
        stats: read_stats(
            &path,
            (!args.all_projects).then_some(key.as_str()),
            from,
            to,
        )?,
    };
    if args.json {
        print_json_listing(&report)
    } else {
        print_listing(|out| render(out, &args, &report))
    }
}

pub(crate) fn outcome_text(counts: ToolCounts) -> String {
    let completed = counts.succeeded.saturating_add(counts.failed);
    let pending = if counts.cancelled == 0 {
        format!("{} unfinished", counts.unfinished)
    } else {
        format!(
            "{} cancelled · {} unfinished",
            counts.cancelled, counts.unfinished
        )
    };
    if completed == 0 {
        return pending;
    }
    let percent = 100.0 * counts.succeeded as f64 / completed as f64;
    let rate = if counts.succeeded != 0 && percent < 0.1 {
        "<0.1".into()
    } else if counts.failed != 0 && percent > 99.9 {
        ">99.9".into()
    } else {
        format!("{percent:.1}")
    };
    format!(
        "{} succeeded · {} failed · {pending} · {rate}% success",
        counts.succeeded, counts.failed,
    )
}

pub(crate) fn tool_line(name: &str, calls: u64, counts: ToolCounts) -> String {
    if calls == 0 || counts.calls() != calls {
        return format!("{name} · {calls}");
    }
    format!("{name} · {calls} · {}", outcome_text(counts))
}

fn render(out: &mut impl Write, args: &StatsArgs, report: &Report) -> io::Result<()> {
    let stats = &report.stats;
    let limit = usize::from(args.limit);
    let start = date(report.from_ms);
    let last = date((report.to_ms_exclusive - 1).max(report.from_ms));
    writeln!(out, "Usage · {} · {start} to {last} UTC", report.scope)?;
    writeln!(
        out,
        "Sessions {} · Subagents {} · Active days {}",
        stats.sessions, stats.subagents, stats.active_days
    )?;
    writeln!(
        out,
        "User messages {} · Assistant messages {} · Steps {} · Tool calls {}",
        stats.user_messages, stats.assistant_messages, stats.usage.steps, stats.tool_calls
    )?;
    if stats.tool_calls > 0 {
        writeln!(
            out,
            "Tool outcomes · {}",
            outcome_text(stats.tool_outcomes.totals)
        )?;
    }
    if stats.usage.titles > 0
        || stats.usage.compactions > 0
        || stats.usage.asides > 0
        || stats.usage.goal_checks > 0
    {
        writeln!(
            out,
            "Additional requests in total · Titles {} · Compactions {} · Side questions {} · Goal checks {}",
            stats.usage.titles, stats.usage.compactions, stats.usage.asides, stats.usage.goal_checks
        )?;
    }
    writeln!(
        out,
        "Tokens · {} input · {} output · {} cache read · {} cache write",
        stats.usage.input_tokens,
        stats.usage.output_tokens,
        stats.usage.cache_read_tokens,
        stats.usage.cache_write_tokens
    )?;
    writeln!(out, "Recorded cost · ${:.6}", stats.usage.cost_usd)?;
    if args.models || args.cost || args.full {
        writeln!(
            out,
            "\nModels · showing {} of {}",
            limit.min(stats.models.len()),
            stats.models.len()
        )?;
        for model in stats.models.iter().take(limit) {
            let usage = &model.usage;
            write!(out, "  {} · {} steps", model.model_id, usage.steps)?;
            if usage.titles > 0
                || usage.compactions > 0
                || usage.asides > 0
                || usage.goal_checks > 0
            {
                write!(
                    out,
                    " · Titles {} · Compactions {} · Side questions {} · Goal checks {}",
                    usage.titles, usage.compactions, usage.asides, usage.goal_checks
                )?;
            }
            if args.models || args.full {
                write!(
                    out,
                    " · {} in · {} out · {} cache read · {} cache write",
                    usage.input_tokens,
                    usage.output_tokens,
                    usage.cache_read_tokens,
                    usage.cache_write_tokens
                )?;
            }
            if args.cost || args.full {
                write!(out, " · ${:.6}", usage.cost_usd)?;
            }
            writeln!(out)?;
        }
    }
    if args.tools || args.full {
        writeln!(
            out,
            "\nTools · showing {} of {}",
            limit.min(stats.tools.len()),
            stats.tools.len()
        )?;
        for tool in stats.tools.iter().take(limit) {
            let counts = stats
                .tool_outcomes
                .by_tool
                .get(&tool.name)
                .copied()
                .unwrap_or_default();
            writeln!(out, "  {}", tool_line(&tool.name, tool.calls, counts))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_tools_count_as_calls_but_have_no_success_rate() {
        let mut counts = ToolCounts {
            cancelled: 2,
            ..ToolCounts::default()
        };
        assert_eq!(
            tool_line("bash", 2, counts),
            "bash · 2 · 2 cancelled · 0 unfinished"
        );
        counts.succeeded = 1;
        counts.failed = 1;
        assert_eq!(
            outcome_text(counts),
            "1 succeeded · 1 failed · 2 cancelled · 0 unfinished · 50.0% success"
        );
    }

    #[test]
    fn success_rates_exclude_unfinished_and_never_round_a_mixed_result_to_all_or_none() {
        let rate = |succeeded, failed| {
            outcome_text(ToolCounts {
                succeeded,
                failed,
                cancelled: 0,
                unfinished: 10,
            })
        };
        assert_eq!(rate(0, 0), "10 unfinished");
        assert!(rate(1, 1).ends_with("50.0% success"));
        assert!(rate(1, 9999).ends_with("<0.1% success"));
        assert!(rate(9999, 1).ends_with(">99.9% success"));
        assert!(rate(0, 2).ends_with("0.0% success"));
        assert!(rate(2, 0).ends_with("100.0% success"));
    }

    #[test]
    fn auxiliary_counts_are_distinct_from_steps_in_cli_details_and_json() {
        use crate::cli::{Cli, Command};
        use clap::Parser;
        use opencode_storage::stats::{ModelUsage, Usage};
        let cli = Cli::try_parse_from(["tc", "stats", "--full"]).unwrap();
        let Some(Command::Stats(args)) = cli.command else {
            panic!("missing stats")
        };
        let usage = || Usage {
            steps: 1,
            compactions: 2,
            asides: 4,
            goal_checks: 5,
            titles: 3,
            cost_usd: 0.8,
            ..Usage::default()
        };
        let report = Report {
            scope: "project",
            from_ms: 0,
            to_ms_exclusive: DAY,
            stats: Stats {
                usage: usage(),
                models: vec![ModelUsage {
                    model_id: "base".into(),
                    cache_only_tokens: 0,
                    usage: usage(),
                }],
                ..Stats::default()
            },
        };
        let mut bytes = Vec::new();
        render(&mut bytes, &args, &report).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert_eq!(text.matches("Titles 3 · Compactions 2").count(), 2);
        assert!(text.contains("Steps 1 · Tool calls 0"));
        assert!(text.contains("Recorded cost · $0.800000"));
        let value = serde_json::to_value(report).unwrap();
        assert_eq!(value["usage"]["titles"], 3);
        assert_eq!(value["models"][0]["compactions"], 2);
        assert_eq!(value["usage"]["asides"], 4);
        assert_eq!(value["models"][0]["asides"], 4);
        assert_eq!(text.matches("Side questions 4").count(), 2);
        assert_eq!(value["usage"]["goal_checks"], 5);
        assert_eq!(value["models"][0]["goal_checks"], 5);
        assert_eq!(text.matches("Goal checks 5").count(), 2);
    }

    #[test]
    fn utc_year_windows_account_for_century_and_leap_days() {
        assert_eq!(start_of_year(1970), 0);
        assert_eq!(start_of_year(2000), 946_684_800_000);
        assert_eq!(start_of_year(2001) - start_of_year(2000), 366 * DAY);
        assert_eq!(start_of_year(2101) - start_of_year(2100), 365 * DAY);
    }
}
