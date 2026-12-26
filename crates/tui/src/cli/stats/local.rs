//! Resolve each civil endpoint separately. A numeric offset or Z always
//! describes an absolute instant, even when the other endpoint is local.
use opencode_storage::stats::SystemCalendar;

use super::{runtime, start_of_year, window, CliError, StatsArgs, DAY};

const YEARS: &str = "System local dates require years 1970 through 2037. Use UTC for later dates.";

pub(super) struct Labels {
    pub first: i64,
    pub last: i64,
}

impl Labels {
    pub fn new(calendar: &SystemCalendar, from: i64, to: i64) -> Result<Self, CliError> {
        Ok(Self {
            first: calendar.civil_millis(from)?,
            last: calendar.civil_millis((to - 1).max(from))?,
        })
    }
}

/// Find the first instant on or beyond a date without adding 24 hours to
/// the previous midnight. Some clocks jump at midnight or repeat that hour.
/// The epoch is the lower limit for all retained usage windows.
fn day_start(calendar: &SystemCalendar, date: i64) -> Result<i64, CliError> {
    let midnights = candidates(calendar, date)?;
    if let Some(&first) = midnights.first() {
        for &later in &midnights[1..] {
            if calendar.civil_millis(later - 1)? < date {
                // The date began, returned to the previous day, then began
                // again. A single UTC interval cannot express this boundary.
                return Err(CliError::Message(
                    "The clock crossed this date twice. Use exact timestamps with UTC offsets."
                        .into(),
                ));
            }
        }
        return Ok(first);
    }
    // There was no midnight. Find the first valid instant after a clock
    // jump, even if the transition skipped the entire date.
    let mut lo = (date - DAY).max(0) / 1000;
    let mut hi = (date + DAY) / 1000;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if calendar.civil_millis(mid * 1000)? < date {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    Ok(lo * 1000)
}

// Test the offsets on either side of a transition. Round-tripping protects
// the fractional part and never presumes that a clock change lasts an hour.
fn candidates(calendar: &SystemCalendar, wall: i64) -> Result<Vec<i64>, CliError> {
    let mut found = Vec::new();
    let mut previous = None;
    for probe in ((wall - DAY).max(0)..=wall + DAY).step_by(3_600_000) {
        let offset = calendar.civil_millis(probe)? - probe;
        if previous.replace(offset) == Some(offset) {
            continue;
        }
        let utc = wall - offset;
        if utc >= 0 && calendar.civil_millis(utc)? == wall {
            found.push(utc);
        }
    }
    found.sort_unstable();
    found.dedup();
    Ok(found)
}

fn endpoint(calendar: &SystemCalendar, text: &str, upper: bool) -> Result<i64, CliError> {
    let parsed = runtime::session_date_range(Some(text), None)
        .map_err(|err| CliError::Message(err.to_string()))?;
    let ms = parsed
        .since
        .ok_or_else(|| CliError::Message(YEARS.into()))?;
    let clock = text.split_once('T').map(|(_, clock)| clock);
    if clock.is_some_and(|time| time.contains(['Z', '+', '-'])) {
        // UTC can already be in the next year while the local calendar is
        // still on December 31. Validate the selected civil instant.
        if calendar.civil_millis(ms)? >= start_of_year(2038) {
            return Err(CliError::Message(YEARS.into()));
        }
        return Ok(ms + i64::from(upper));
    }
    if !(0..start_of_year(2038)).contains(&ms) {
        return Err(CliError::Message(YEARS.into()));
    }
    if clock.is_some() {
        return match candidates(calendar, ms)?.as_slice() {
            [instant] => Ok(*instant + i64::from(upper)),
            [] => Err(CliError::Message(
                "This local time does not exist in the supported range. Choose another time."
                    .into(),
            )),
            _ => Err(CliError::Message(
                "This local time occurs twice. Include a UTC offset or Z to choose an instant."
                    .into(),
            )),
        };
    }
    let start = day_start(calendar, ms)?;
    if calendar.civil_millis(start)?.div_euclid(DAY) != ms / DAY {
        return Err(CliError::Message(
            "This calendar date was skipped in the system time zone. Choose another date.".into(),
        ));
    }
    if upper {
        day_start(calendar, ms + DAY)
    } else {
        Ok(start)
    }
}

pub(super) fn bounds(
    args: &StatsArgs,
    calendar: &SystemCalendar,
    now: i64,
) -> Result<(i64, i64), CliError> {
    if args.custom_window() {
        let from = args
            .since
            .as_deref()
            .map(|s| endpoint(calendar, s, false))
            .transpose()?
            .unwrap_or(0);
        let to = args
            .until
            .as_deref()
            .map(|s| endpoint(calendar, s, true))
            .transpose()?
            .unwrap_or(now + 1);
        if from >= to {
            return Err(CliError::Message(
                "The start must be no later than the end of the report. With --since alone the report ends now.".into()
            ));
        }
        return Ok((from, to));
    }
    if args.all {
        return Ok((0, now + 1));
    }
    if args.year.is_some_and(|year| year > 2037) {
        return Err(CliError::Message(YEARS.into()));
    }
    let wall = calendar.civil_millis(now)?;
    let (start, end) = window(args.days, args.year, false, wall);
    let from = day_start(calendar, start)?;
    let to = if end == wall + 1 {
        now + 1
    } else {
        day_start(calendar, end)?
    };
    Ok((from, to.max(from)))
}

pub(super) fn offset(civil: i64, instant: i64) -> String {
    let sign = if civil < instant { '-' } else { '+' };
    let seconds = civil.abs_diff(instant) / 1000;
    let mut text = format!("{sign}{:02}:{:02}", seconds / 3600, seconds / 60 % 60);
    if !seconds.is_multiple_of(60) {
        text.push_str(&format!(":{:02}", seconds % 60));
    }
    text
}
