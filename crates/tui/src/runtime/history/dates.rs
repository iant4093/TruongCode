//! Calendar input for history queries. Missing offsets mean UTC, regardless
//! of the process time zone. A date-only upper bound includes its whole day.

use opencode_core::ToolError;

pub(crate) fn bounds(
    since: Option<&str>,
    until: Option<&str>,
) -> Result<(Option<i64>, Option<i64>), ToolError> {
    let endpoint = |value: Option<&str>, end| {
        value.map(|value| parse(value,end).ok_or_else(|| {
            ToolError::InvalidInput(
                "Use a valid ISO 8601 date or timestamp for since and until, such as 2026-10-01 or 2026-10-01T09:30:00Z.".into(),
            )
        })).transpose()
    };
    let first = endpoint(since, false)?;
    let last = endpoint(until, true)?;
    if first.zip(last).is_some_and(|(start, end)| start > end) {
        return Err(ToolError::InvalidInput(
            "since must be no later than until.".into(),
        ));
    }
    Ok((first, last))
}

fn digits(value: &str, width: usize) -> Option<i64> {
    (value.len() == width && value.bytes().all(|c| c.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

fn parse(value: &str, end: bool) -> Option<i64> {
    if !value.is_ascii() || !(10..=29).contains(&value.len()) {
        return None;
    }
    let (date, time) = value.split_at_checked(10)?;
    let (year, rest) = date.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    let year = digits(year, 4)?;
    let month = digits(month, 2)?;
    let day = digits(day, 2)?;
    let days = days_since_epoch(year, month, day)?;
    let within = if time.is_empty() {
        if end {
            86_399_999
        } else {
            0
        }
    } else {
        clock(time.strip_prefix('T')?)?
    };
    Some(days * 86_400_000 + within)
}

fn clock(text: &str) -> Option<i64> {
    let (local, zone) = text.split_at(text.find(['Z', '-', '+']).unwrap_or(text.len()));
    let offset = match zone {
        "" | "Z" => 0,
        _ => {
            let (sign, rest) = zone.split_at_checked(1)?;
            let (hour, minute) = rest.split_once(':')?;
            let minutes = clock_minutes(hour, minute)?;
            if sign == "+" {
                minutes
            } else if sign == "-" {
                -minutes
            } else {
                return None;
            }
        }
    };
    let (hour, rest) = local.split_once(':')?;
    let (minute, tail) = rest.split_at_checked(2)?;
    let minutes = clock_minutes(hour, minute)?;
    let extra = if tail.is_empty() {
        0
    } else {
        let (seconds, fraction) = tail.strip_prefix(':')?.split_at_checked(2)?;
        let seconds = digits(seconds, 2)?;
        if seconds > 59 {
            return None;
        }
        let milliseconds = if fraction.is_empty() {
            0
        } else {
            let raw = fraction.strip_prefix('.')?;
            let unit = match raw.len() {
                1 => 100,
                2 => 10,
                3 => 1,
                _ => return None,
            };
            digits(raw, raw.len())? * unit
        };
        seconds * 1000 + milliseconds
    };
    Some((minutes - offset) * 60_000 + extra)
}

fn clock_minutes(hour: &str, minute: &str) -> Option<i64> {
    let h = digits(hour, 2)?;
    let m = digits(minute, 2)?;
    (h < 24 && m < 60).then_some(h * 60 + m)
}

// Count leap days before January 1 in the proleptic Gregorian calendar.
// Year zero is a leap year, so division for the previous year must floor.
fn days_since_epoch(year: i64, month: i64, day: i64) -> Option<i64> {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let months = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let index = usize::try_from(month - 1).ok()?;
    if day < 1 || day > *months.get(index)? {
        return None;
    }
    let before = |y: i64| {
        let previous = y - 1;
        previous * 365 + previous.div_euclid(4) - previous.div_euclid(100)
            + previous.div_euclid(400)
    };
    Some(before(year) - before(1970) + months[..index].iter().sum::<i64>() + day - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inclusive_date_bounds_and_instant_offsets_share_epoch_milliseconds() {
        assert_eq!(bounds(None, None).unwrap(), (None, None));
        assert_eq!(
            bounds(Some("1970-01-01"), Some("1970-01-01")).unwrap(),
            (Some(0), Some(86_399_999))
        );
        for (timestamp, expected) in [
            ("1970-01-01T00:00", 0),
            ("1969-12-31T23:59:59.999Z", -1),
            ("1970-01-01T01:30:00.15+01:30", 150),
            ("1969-12-31T19:00:00.1-05:00", 100),
            ("1970-01-01T00:00:00.003", 3),
            ("1970-01-01T00:00+23:59", -86_340_000),
            ("2000-02-29T00:00Z", 951_782_400_000),
            ("2024-02-29T23:59:59.999Z", 1_709_251_199_999),
            ("0099-01-01T00:00Z", -59_042_995_200_000),
            ("0000-01-01T00:00Z", -62_167_219_200_000),
            ("9999-12-31T23:59:59.999+00:00", 253_402_300_799_999),
        ] {
            assert_eq!(
                bounds(Some(timestamp), Some(timestamp)).unwrap(),
                (Some(expected), Some(expected)),
                "{timestamp}"
            );
        }
    }
    #[test]
    fn invalid_ranges_do_not_roll_over_or_reflect_untrusted_input() {
        let date = "2024-01-31";
        for invalid in [
            "",
            " ",
            "2024-1-01",
            "2024-01-00",
            "2024-01-32",
            "2024-00-01",
            "2024-13-01",
            "2024-02-30",
            "1900-02-29",
            "2024-06-31",
            "2024-01-01Z",
            "2024-01-31T24:00",
            "2024-01-01T01:60:00",
            "2024-01-01T01:30:60Z",
            "2024-01-01T01:30:59.0000Z",
            "2024-01-01T01:30:59.",
            "2024-01-01T01:30-01:60",
            "2024-01-01T01:30+24:00",
            "2024-01-01T01:30.1",
            "2024-01-01T01:30Z+00:00",
            "2024-01-01T01:",
            "2024-01-01T01:30:00Z ",
            "2024-01-01T01:30:0Z",
            "20🦀-01-01",
            "PRIVATE",
        ] {
            assert!(bounds(Some(invalid), None).is_err(), "{invalid}");
            let error = bounds(None, Some(invalid)).unwrap_err();
            assert!(!error.to_string().contains("PRIVATE"));
        }
        assert!(bounds(Some("2024-02-01T00:00:00Z"), Some(date)).is_err());
        assert!(bounds(Some("2024-02-01T00:00+01:00"), Some(date)).is_ok());
    }
}
