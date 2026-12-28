//! Offline usage reports over retained session history.
use std::io::{self, Write};

use clap::Args;
use opencode_core::{normalize_path, now_millis};
use opencode_storage::repository::StorageError;
use opencode_storage::stats::{Stats, StatsScan, SystemCalendar, ToolCounts, UsageChecks};
use serde::Serialize;
use uuid::Uuid;

use super::{print_json_listing, print_listing, runtime, CliError};

mod calendar;
pub(super) mod layout;
mod local;
mod targets;
pub use targets::Cost as CostTarget;

/// Milliseconds in a UTC calendar day.
pub const DAY: i64 = 86_400_000;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Project {
    All,
    Directory(std::path::PathBuf),
}

fn project(raw: &str) -> Result<Project, String> {
    if raw.is_empty() {
        Ok(Project::All)
    } else if raw.trim().is_empty() {
        Err("Use a project directory or --all-projects.".into())
    } else {
        super::interactive::directory(raw).map(Project::Directory)
    }
}

/// Select a time range, project scope and detail level for a usage report.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct StatsArgs {
    /// Include the last N calendar days, counting today. Defaults to UTC.
    #[arg(long,value_parser=clap::value_parser!(u32).range(1..))]
    days: Option<u32>,
    /// Select a calendar year. Defaults to the current UTC year.
    #[arg(long,value_parser=clap::value_parser!(u16).range(1970..=9999))]
    year: Option<u16>,
    /// Include all retained history for the selected scope.
    #[arg(long)]
    all: bool,
    /// Use system local dates and calendar days for 1970 through 2037.
    /// An explicit offset or Z selects an exact instant. Include one for repeated times.
    #[arg(long)]
    local_time: bool,
    /// Start on this date or at this ISO 8601 timestamp, inclusive. Defaults
    /// to UTC. With --until alone the report starts at the Unix epoch.
    #[arg(long, value_name = "DATE", conflicts_with_all = ["days", "year", "all"])]
    since: Option<String>,
    /// Include this whole date or end at an exact instant such as
    /// 2024-02-29T12:30:00.123-05:00. With --since alone the report ends now.
    #[arg(long, value_name = "DATE", conflicts_with_all = ["days", "year", "all"])]
    until: Option<String>,
    /// Filter by a local directory. Defaults to the current workspace.
    /// Use . for this workspace or an empty string for all projects.
    #[arg(long, value_name = "DIRECTORY", conflicts_with = "all_projects", value_parser = project)]
    project: Option<Project>,
    /// Include every workspace in the local database.
    #[arg(long)]
    all_projects: bool,
    /// Show one primary session and its workers in the selected workspace.
    /// Includes archived history. Add --all for all dates.
    #[arg(
        short = 's',
        long,
        value_name = "UUID",
        conflicts_with = "all_projects"
    )]
    session: Option<Uuid>,
    /// Show per-model token, step, title and compaction counts.
    #[arg(long)]
    models: bool,
    /// Show calls and outcomes per tool. Success rates exclude unfinished calls.
    /// Known results belong to the date the tool was called.
    #[arg(long)]
    tools: bool,
    /// Show recorded costs, highest first. Equal costs keep the usual model order.
    /// All reports exclude ambiguous steps and unconfirmed charges from totals.
    #[arg(long)]
    cost: bool,
    /// Compare recorded costs with a local USD target. Advisory only.
    /// Use a positive decimal up to 1000000000 with at most six decimal places.
    #[arg(long, value_name = "USD")]
    cost_target: Option<targets::Cost>,
    /// Compare recorded tokens with a positive local target. Advisory only.
    /// Counts cache tokens separately only when a request has zero input.
    #[arg(long, value_name = "TOKENS", value_parser = clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
    token_target: Option<u64>,
    /// Show model, tool and checked cost breakdowns together.
    #[arg(long)]
    full: bool,
    /// Maximum rows per detail section in text output.
    #[arg(long,default_value_t=10,value_parser=clap::value_parser!(u16).range(1..))]
    limit: u16,
    /// Emit all detail rows and daily reply counts as JSON. Active days count
    /// prompts or replies. Reply days and streaks count replies only.
    #[arg(long)]
    json: bool,
}

impl StatsArgs {
    // Keep the same errors in the CLI and the wizard, before any database
    // or calendar lookup. An explicitly empty project is a global report.
    pub(super) fn validate_scope(&self) -> Result<(), &'static str> {
        if [self.days.is_some(), self.year.is_some(), self.all]
            .into_iter()
            .filter(|set| *set)
            .count()
            > 1
        {
            return Err("--days, --year, and --all cannot be combined");
        }
        if self.session.is_some() && self.global() {
            return Err(
                "--session requires a single project. Choose a directory or omit --project.",
            );
        }
        Ok(())
    }

    fn global(&self) -> bool {
        self.all_projects || matches!(self.project, Some(Project::All))
    }

    fn models_only(&self) -> bool {
        (self.models || self.cost) && !self.full && !self.tools && !self.json
    }

    fn custom_window(&self) -> bool {
        self.since.is_some() || self.until.is_some()
    }

    fn bounds(&self, now: i64) -> Result<(i64, i64), CliError> {
        if !self.custom_window() {
            return Ok(window(self.days, self.year, self.all, now));
        }
        let range = runtime::session_date_range(self.since.as_deref(), self.until.as_deref())
            .map_err(|err| CliError::Message(err.to_string()))?;
        let first = range.since.unwrap_or(0);
        let last = range.until.unwrap_or(now);
        let supported = 0..start_of_year(10_000);
        if !supported.contains(&first) || !supported.contains(&last) {
            return Err(CliError::Message(
                "Choose a UTC date between 1970 and 9999 for usage reports.".into(),
            ));
        }
        if first > last {
            return Err(CliError::Message(
                "A future --since requires an explicit --until.".into(),
            ));
        }
        // Search endpoints include the last millisecond. All usage scans
        // take a half-open interval, including worker and auxiliary costs.
        Ok((first, last + 1))
    }
}

#[derive(Serialize)]
struct Report {
    scope: &'static str,
    #[serde(skip)]
    local: Option<local::Labels>,
    from_ms: i64,
    to_ms_exclusive: i64,
    #[serde(flatten)]
    stats: Stats,
    #[serde(skip_serializing_if = "Option::is_none")]
    targets: Option<targets::Targets>,
    #[serde(skip)]
    cost_checks: Option<UsageChecks>,
}

/// Display a measured amount at the ordinary CLI precision, without
/// rounding a positive sub-millionth charge to zero.
pub(super) fn recorded_amount(usd: f64) -> String {
    if (0.000001..1e15).contains(&usd) {
        format!("${usd:.6}")
    } else {
        targets::amount(usd)
    }
}

impl Report {
    fn amount(&self, usd: f64) -> String {
        if self.targets.is_some() {
            targets::amount(usd)
        } else if self.cost_checks.is_some() {
            recorded_amount(usd)
        } else {
            format!("${usd:.6}")
        }
    }
}

#[derive(Serialize)]
struct ReplyDay {
    date: String,
    replies: u64,
}

#[derive(Serialize)]
struct JsonReport<'a> {
    #[serde(flatten)]
    report: &'a Report,
    #[serde(skip_serializing_if = "Option::is_none")]
    time_zone: Option<&'static str>,
    reply_days: usize,
    best_streak: usize,
    activity: Vec<ReplyDay>,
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

pub(crate) fn streak(activity: &[(i64, u64)]) -> usize {
    let mut streak = 0;
    let mut best = 0;
    let mut prev = None;
    for &(day, _) in activity {
        streak = if day.checked_sub(1) == prev {
            streak + 1
        } else {
            1
        };
        best = best.max(streak);
        prev = Some(day);
    }
    best
}

// Rank distinct daily totals once per report. Equal days get equal
// shades, and a high-activity outlier cannot wash out the entire calendar.
pub(crate) fn levels(activity: &[(i64, u64)]) -> Vec<(i64, usize)> {
    let mut counts: Vec<_> = activity.iter().map(|(_, count)| *count).collect();
    counts.sort_unstable();
    counts.dedup();
    activity
        .iter()
        .map(|(day, count)| {
            let rank = counts.partition_point(|n| n <= count);
            (*day, (4 * rank).div_ceil(counts.len()))
        })
        .collect()
}

pub(super) fn command(args: StatsArgs) -> Result<i32, CliError> {
    let now = now_millis();
    let (from, to, local, scan) = if args.local_time {
        let calendar = SystemCalendar::open()?;
        let (from, to) = local::bounds(&args, &calendar, now)?;
        let labels = local::Labels::new(&calendar, from, to)?;
        (from, to, Some(labels), calendar.scan())
    } else {
        let (from, to) = args.bounds(now)?;
        (from, to, None, StatsScan::default())
    };
    let scan = if args.models_only() {
        scan.without_tool_outcomes()
    } else {
        scan
    };
    let workspace = runtime::current_workspace_root()?;
    let path = runtime::database_path(&runtime::config_paths(&workspace)?);
    let selected: &std::path::Path = match &args.project {
        Some(Project::Directory(path)) => path,
        Some(Project::All) | None => &workspace,
    };
    let key = normalize_path(selected);
    let scope = if args.session.is_some() {
        "session and workers"
    } else if args.global() {
        "all projects"
    } else if selected != workspace {
        "selected workspace"
    } else {
        "current workspace"
    };
    let project = (!args.global()).then_some(key.as_str());
    let compare = args.cost_target.is_some() || args.token_target.is_some();
    let (stats, checks) = scan
        .read_checked(&path, project, args.session, from, to)
        .map_err(|err| match err {
            StorageError::SessionNotFound(_) => {
                CliError::Message("No matching primary session in the selected workspace.".into())
            }
            err => err.into(),
        })?;
    let (targets, cost_checks) = if compare {
        (Some(targets::Targets::new(&args, &stats, checks)), None)
    } else if stats.assistant_messages > 0 || !stats.models.is_empty() {
        // A missing step can be the only sign that a request took place.
        // Auxiliary-only reports, conversely, may have no assistant message.
        (None, Some(checks))
    } else {
        (None, None)
    };
    let mut report = Report {
        scope,
        local,
        from_ms: from,
        to_ms_exclusive: to,
        stats,
        targets,
        cost_checks,
    };
    if args.cost {
        report
            .stats
            .models
            .sort_by(|a, b| b.usage.cost_usd.total_cmp(&a.usage.cost_usd));
    }
    if args.json {
        let days = &report.stats.activity;
        print_json_listing(&JsonReport {
            report: &report,
            time_zone: args.local_time.then_some("system local"),
            reply_days: days.len(),
            best_streak: streak(days),
            activity: days
                .iter()
                .map(|&(day, replies)| ReplyDay {
                    date: date(day * DAY),
                    replies,
                })
                .collect(),
        })
    } else {
        print_listing(|out| render(out, &args, &report, layout::columns()))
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
    format!("{name} · {}", tool_detail(calls, counts))
}

// Check totals without saturating an inconsistent inventory into a match.
fn covers(calls: u64, counts: ToolCounts) -> bool {
    u128::from(calls)
        == u128::from(counts.succeeded)
            + u128::from(counts.failed)
            + u128::from(counts.cancelled)
            + u128::from(counts.unfinished)
}

fn tool_detail(calls: u64, counts: ToolCounts) -> String {
    if calls == 0 || !covers(calls, counts) {
        return calls.to_string();
    }
    format!("{calls} · {}", outcome_text(counts))
}

// An unfinished or cancelled call is covered. Missing per-tool rows and
// counters that do not match the call inventory cannot support a success rate.
// Check the full inventory before applying the text-only row limit.
fn tool_notice(stats: &Stats) -> Option<&'static str> {
    if stats.tool_calls == 0 && stats.tools.is_empty() {
        return Some("No tool calls recorded.");
    }
    let mut covered = 0_u128;
    let mut incomplete = stats.tools.len() != stats.tool_outcomes.by_tool.len();
    let mut totals = ToolCounts::default();
    for tool in &stats.tools {
        match stats.tool_outcomes.by_tool.get(&tool.name) {
            Some(counts) if tool.calls > 0 && covers(tool.calls, *counts) => {
                covered += u128::from(tool.calls);
                totals.include(*counts);
            }
            _ => incomplete = true,
        }
    }
    if covered == 0 {
        Some("Tool details unavailable.")
    } else if incomplete
        || covered != u128::from(stats.tool_calls)
        || totals != stats.tool_outcomes.totals
    {
        Some("Tool details incomplete.")
    } else {
        None
    }
}

fn heading(args: &StatsArgs, report: &Report) -> String {
    let endpoint = |ms: i64| {
        if args.custom_window() {
            let timestamp = super::format_utc_millis(ms);
            format!(
                "{}.{:03}",
                timestamp.trim_end_matches('Z'),
                ms.rem_euclid(1000)
            )
        } else {
            date(ms)
        }
    };
    let end = (report.to_ms_exclusive - 1).max(report.from_ms);
    if let Some(labels) = &report.local {
        let mut start = endpoint(labels.first);
        let mut last = endpoint(labels.last);
        if args.custom_window() {
            start.push_str(&local::offset(labels.first, report.from_ms));
            last.push_str(&local::offset(labels.last, end));
        }
        format!("Usage · {} · {start} to {last} system local", report.scope)
    } else {
        let start = endpoint(report.from_ms);
        let last = endpoint(end);
        format!("Usage · {} · {start} to {last} UTC", report.scope)
    }
}

fn summary(out: &mut impl Write, args: &StatsArgs, report: &Report) -> io::Result<()> {
    let stats = &report.stats;
    writeln!(
        out,
        "Sessions {} · Subagents {} · Active days {}",
        stats.sessions, stats.subagents, stats.active_days
    )?;
    let best = streak(&stats.activity);
    writeln!(
        out,
        "Primary prompts {} · Reply days {} · Best streak {best} {}",
        stats.primary_prompts,
        stats.activity.len(),
        if best == 1 { "day" } else { "days" },
    )?;
    writeln!(
        out,
        "User messages {} · Assistant messages {} · Steps {} · Tool calls {}",
        stats.user_messages, stats.assistant_messages, stats.usage.steps, stats.tool_calls
    )?;
    if stats.tool_calls > 0 && !args.models_only() {
        let counts = stats.tool_outcomes.totals;
        if covers(stats.tool_calls, counts) {
            writeln!(out, "Tool outcomes · {}", outcome_text(counts))?;
        } else {
            writeln!(out, "Tool outcomes unavailable.")?;
        }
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
    writeln!(
        out,
        "Recorded cost · {}",
        report.amount(stats.usage.cost_usd)
    )?;
    if let Some(targets) = &report.targets {
        targets.write(out)?;
    } else if let Some(checks) = &report.cost_checks {
        targets::write_cost_notes(out, checks.missing_steps, checks.unconfirmed_costs)?;
    }
    Ok(())
}

fn render(
    out: &mut impl Write,
    args: &StatsArgs,
    report: &Report,
    columns: Option<usize>,
) -> io::Result<()> {
    let stats = &report.stats;
    let limit = usize::from(args.limit);
    let width = columns.unwrap_or(usize::MAX);
    layout::line(out, width, &heading(args, report))?;
    if !(args.models || args.tools || args.cost || args.full) {
        // A missing reply is not evidence of an empty report. Include
        // unanswered prompts, auxiliary-only usage and requested targets.
        if stats.user_messages == 0
            && stats.assistant_messages == 0
            && stats.sessions == 0
            && stats.subagents == 0
            && stats.models.is_empty()
            && stats.tool_calls == 0
            && report.targets.is_none()
        {
            layout::line(
                out,
                width,
                "No activity in this range. No replies recorded.",
            )?;
            layout::line(out, width, "Sessions 0 · Subagents 0 · Active days 0")?;
            layout::line(out, width, "Primary prompts 0 · Steps 0 · Tool calls 0")?;
            return layout::line(out, width, "Tokens 0 · Recorded cost · $0.000000");
        }
        // The calendar clips by weeks before adding any terminal styles.
        calendar::render(out, report, columns)?;
    }
    if let Some(width) = columns {
        // Only the fixed-size summary is buffered. Stream detail rows even
        // when --limit requests the entire inventory.
        let mut head = Vec::new();
        summary(&mut head, args, report)?;
        for line in std::str::from_utf8(&head)
            .map_err(io::Error::other)?
            .lines()
        {
            layout::line(out, width, line)?;
        }
    } else {
        summary(out, args, report)?;
    }
    if args.models || args.cost || args.full {
        layout::section(out, columns, "Models", limit, stats.models.len())?;
        for model in stats.models.iter().take(limit) {
            let usage = &model.usage;
            let mut detail = format!("{} steps", usage.steps);
            if usage.titles > 0
                || usage.compactions > 0
                || usage.asides > 0
                || usage.goal_checks > 0
            {
                detail.push_str(&format!(
                    " · Titles {} · Compactions {} · Side questions {} · Goal checks {}",
                    usage.titles, usage.compactions, usage.asides, usage.goal_checks
                ));
            }
            if args.models || args.full {
                detail.push_str(&format!(
                    " · {} in · {} out · {} cache read · {} cache write",
                    usage.input_tokens,
                    usage.output_tokens,
                    usage.cache_read_tokens,
                    usage.cache_write_tokens
                ));
            }
            if args.cost || args.full {
                detail.push_str(" · ");
                detail.push_str(&report.amount(usage.cost_usd));
            }
            layout::item(out, columns, &model.model_id, &detail)?;
        }
        let more = stats.models.len().saturating_sub(limit);
        if more > 0 {
            let noun = if more == 1 { "model" } else { "models" };
            layout::line(out, width, &format!("  +{more} more {noun}"))?;
        }
    }
    if args.tools || args.full {
        if stats.tools.is_empty() && stats.tool_calls > 0 {
            writeln!(out)?;
            layout::line(out, width, "Tools")?;
        } else {
            layout::section(out, columns, "Tools", limit, stats.tools.len())?;
        }
        let notice = tool_notice(stats);
        if let Some(notice) = notice {
            layout::line(out, width, &format!("  {notice}"))?;
        }
        for tool in stats.tools.iter().take(limit) {
            let counts = stats
                .tool_outcomes
                .by_tool
                .get(&tool.name)
                .copied()
                .unwrap_or_default();
            layout::item(out, columns, &tool.name, &tool_detail(tool.calls, counts))?;
        }
        let more = stats.tools.len().saturating_sub(limit);
        if more > 0 {
            if notice.is_none() {
                let counts = stats.tool_outcomes.totals;
                let finished = counts.succeeded + counts.failed;
                let noun = if finished == 1 { "call" } else { "calls" };
                layout::line(
                    out,
                    width,
                    &format!(
                        "  {finished} finished {noun} · {} cancelled · {} unfinished",
                        counts.cancelled, counts.unfinished
                    ),
                )?;
            }
            let noun = if more == 1 { "tool" } else { "tools" };
            layout::line(out, width, &format!("  +{more} more {noun}"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_windows_keep_fractional_instants_and_distinguish_open_from_future_ends() {
        use crate::cli::{Cli, Command};
        use clap::Parser;
        let now = start_of_year(2000) + 756;
        let bounds = |flags: &[&str]| {
            let cli = Cli::try_parse_from([&["tc", "stats"][..], flags].concat()).unwrap();
            let Some(Command::Stats(args)) = cli.command else {
                panic!("missing stats");
            };
            args.bounds(now)
        };
        assert!(bounds(&["--since", "1969-12-31"]).is_err());
        assert!(bounds(&["--since", "2001-01-01"]).is_err());
        assert_eq!(
            bounds(&["--until", "9999-12-31"]).unwrap(),
            (0, start_of_year(10_000))
        );
        assert_eq!(
            bounds(&["--since", "2000-01-01T00:00:00.7Z"]).unwrap(),
            (start_of_year(2000) + 700, now + 1)
        );
        assert_eq!(
            bounds(&[
                "--since",
                "2000-01-01T00:00:00.75Z",
                "--until",
                "2000-01-01T00:00:00.759Z"
            ])
            .unwrap(),
            (start_of_year(2000) + 750, start_of_year(2000) + 760)
        );
    }

    #[test]
    fn calendar_bounds_long_ranges_without_clipping_the_best_streak() {
        let report = Report {
            scope: "project",
            local: None,
            targets: None,
            cost_checks: None,
            from_ms: 0,
            to_ms_exclusive: 701 * DAY,
            stats: Stats {
                activity: vec![(0, 21), (1, 22), (2, 23), (700, 2)],
                ..Stats::default()
            },
        };
        for width in [8, 19, 20, 31, 32, 57, 80, 500] {
            let mut bytes = Vec::new();
            calendar::draw(&mut bytes, &report, width, None).unwrap();
            let shown = String::from_utf8(bytes).unwrap();
            assert!(shown
                .lines()
                .all(|line| line.chars().count() <= width.min(57)));
            if width < 20 {
                assert!(shown.is_empty());
            } else {
                let weeks = (width - 4).min(53);
                assert!(shown.contains(&format!("last {weeks}")));
                let thursday = shown.lines().find(|row| row.starts_with("Thu ")).unwrap();
                assert_eq!(thursday.chars().count(), 4 + weeks);
                assert!(thursday.ends_with('░'));
                assert_eq!(streak(&report.stats.activity), 3);
            }
        }
    }

    fn tool_report(stats: Stats, columns: Option<usize>, args: &[&str]) -> String {
        use crate::cli::{Cli, Command};
        use clap::Parser;
        let cli =
            Cli::try_parse_from(["tc", "stats"].into_iter().chain(args.iter().copied())).unwrap();
        let Some(Command::Stats(args)) = cli.command else {
            panic!("stats expected")
        };
        let report = Report {
            scope: "project",
            local: None,
            targets: None,
            cost_checks: None,
            from_ms: 0,
            to_ms_exclusive: DAY,
            stats,
        };
        let mut out = Vec::new();
        render(&mut out, &args, &report, columns).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn tool_details_disclose_summary_only_counts_without_implying_zero_activity() {
        use opencode_storage::stats::ToolUsage;
        let mut stats = Stats {
            tool_calls: 4,
            ..Stats::default()
        };
        let text = tool_report(
            Stats {
                tool_calls: 4,
                ..Stats::default()
            },
            None,
            &["--tools"],
        );
        assert!(text.contains("Tool calls 4"));
        assert!(text.contains("Tools\n  Tool details unavailable."));
        for invalid in ["0 of 0", "No tool calls", "0 unfinished", "% success"] {
            assert!(!text.contains(invalid));
        }

        stats.tools.push(ToolUsage {
            name: "read".into(),
            calls: 4,
        });
        // A stale result for another tool must not be substituted or disclosed.
        stats.tool_outcomes.by_tool.insert(
            "PRIVATE_TOOL".into(),
            ToolCounts {
                succeeded: 4,
                ..ToolCounts::default()
            },
        );
        stats.tool_outcomes.totals = ToolCounts {
            failed: 1,
            ..ToolCounts::default()
        };
        let text = tool_report(stats, Some(28), &["--full", "--cost"]);
        assert!(text.contains("Tool outcomes unavailable."));
        assert!(text.contains("Tool details unavailable."));
        assert!(text.contains("  read · 4\n"));
        assert!(!text.contains("PRIVATE_TOOL") && !text.contains("% success"));
    }

    #[test]
    fn partial_tool_outcomes_preserve_verified_rows_and_never_invent_rates() {
        use opencode_storage::stats::ToolUsage;
        let partial = || {
            let mut stats = Stats {
                tool_calls: 6,
                ..Stats::default()
            };
            for (name, calls) in [("read", 3), ("glob", 2), ("edit", 1)] {
                stats.tools.push(ToolUsage {
                    name: name.into(),
                    calls,
                });
            }
            stats.tool_outcomes.totals = ToolCounts {
                succeeded: 4,
                failed: 1,
                unfinished: 1,
                cancelled: 0,
            };
            stats.tool_outcomes.by_tool.insert(
                "read".into(),
                ToolCounts {
                    succeeded: 2,
                    failed: 1,
                    ..ToolCounts::default()
                },
            );
            stats.tool_outcomes.by_tool.insert(
                "glob".into(),
                ToolCounts {
                    succeeded: 1,
                    ..ToolCounts::default()
                },
            );
            stats
        };
        for width in [None, Some(60), Some(20)] {
            let text = tool_report(partial(), width, &["--tools"]);
            let tools = text.split_once("\nTools").unwrap().1;
            let normalized = tools.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(normalized.contains("Tool details incomplete."));
            assert!(normalized.contains("66.7% success"));
            assert!(normalized.contains("glob · 2 edit · 1"));
            assert_eq!(tools.matches("% success").count(), 1);
            if let Some(width) = width {
                assert!(text
                    .lines()
                    .all(|line| ratatui::text::Span::raw(line).width() <= width));
            }
        }
        let text = tool_report(partial(), None, &["--tools", "--limit", "1"]);
        assert!(text.contains("Tools · showing 1 of 3\n  Tool details incomplete."));
        assert!(!text.contains("glob") && !text.contains("edit"));
        assert!(!tool_report(partial(), None, &["--cost"]).contains("Tool details"));
    }

    #[test]
    fn clipped_tool_footers_require_consistent_results_even_in_the_hidden_rows() {
        use opencode_storage::stats::ToolUsage;
        let report = |hidden: ToolCounts, totals: ToolCounts| {
            let mut stats = Stats {
                tool_calls: 3,
                ..Stats::default()
            };
            for (name, calls, counts) in [
                (
                    "read",
                    2,
                    ToolCounts {
                        succeeded: 2,
                        ..ToolCounts::default()
                    },
                ),
                ("PRIVATE_TOOL", 1, hidden),
            ] {
                stats.tools.push(ToolUsage {
                    name: name.into(),
                    calls,
                });
                stats.tool_outcomes.by_tool.insert(name.into(), counts);
            }
            stats.tool_outcomes.totals = totals;
            tool_report(stats, None, &["--tools", "--limit", "1"])
        };
        let failed = ToolCounts {
            failed: 1,
            ..ToolCounts::default()
        };
        let totals = ToolCounts {
            succeeded: 2,
            ..failed
        };
        for (hidden, totals) in [
            (ToolCounts::default(), totals),
            (
                failed,
                ToolCounts {
                    succeeded: 3,
                    ..ToolCounts::default()
                },
            ),
            (
                failed,
                ToolCounts {
                    failed: 2,
                    ..totals
                },
            ),
        ] {
            let text = report(hidden, totals);
            assert!(text.contains("Tool details incomplete."));
            assert!(text.contains("  read · 2 · 2 succeeded"));
            assert!(text.ends_with("  +1 more tool\n"));
            assert!(!text.contains("finished call") && !text.contains("PRIVATE_TOOL"));
        }
        assert!(!covers(
            u64::MAX,
            ToolCounts {
                succeeded: u64::MAX,
                ..failed
            }
        ));
    }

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
            local: None,
            targets: None,
            cost_checks: None,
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
        render(&mut bytes, &args, &report, None).unwrap();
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
