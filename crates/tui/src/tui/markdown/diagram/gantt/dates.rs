//! Millisecond resolution throughout. Never round malformed numbers or
//! normalize an invalid calendar day into a different month.
use crate::{cli::format_utc_millis, runtime::session_date_range};

fn decimal(value: &str, unit: i64) -> Option<i64> {
    let (whole, fraction) = match value.split_once('.') {
        Some((whole, tail)) if !tail.is_empty() => (whole, tail.trim_end_matches('0')),
        Some(_) => return None,
        None => (value, ""),
    };
    if whole.is_empty()
        || fraction.len() > 9
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let base = whole.parse::<i64>().ok()?.checked_mul(unit)?;
    if fraction.is_empty() {
        return Some(base);
    }
    let numerator = fraction.parse::<i64>().ok()?.checked_mul(unit)?;
    let denominator = 10i64.pow(fraction.len() as u32);
    if numerator % denominator != 0 {
        return None;
    }
    base.checked_add(numerator / denominator)
}

pub(super) fn duration(value: &str) -> Option<i64> {
    let index = value.find(|ch: char| ch.is_ascii_alphabetic())?;
    let (number, suffix) = value.split_at(index);
    let unit = match suffix.to_ascii_lowercase().as_str() {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        "w" => 604_800_000,
        _ => return None,
    };
    decimal(number.trim_end(), unit)
}

pub(super) fn instant(value: &str, format: &str) -> Option<i64> {
    if matches!(format, "s" | "X" | "x") {
        let time = decimal(
            value.strip_prefix('-').unwrap_or(value),
            if format == "x" { 1 } else { 1000 },
        )?;
        return Some(if value.starts_with('-') { -time } else { time });
    }
    if !matches!(value.len(), 10 | 16 | 19)
        || !value.is_ascii()
        || !matches!(
            format,
            "YYYY-MM-DD" | "YYYY-MM-DD HH:mm" | "YYYY-MM-DD HH:mm:ss"
        )
        || value.len() > 10
            && (!matches!(value.as_bytes()[10], b'T' | b' ')
                || !value[11..].bytes().all(|c| c.is_ascii_digit() || c == b':'))
    {
        return None;
    }
    let iso = value.replacen(' ', "T", 1);
    session_date_range(Some(&iso), None).ok()?.since
}

pub(super) fn stamp(millis: i64, format: &str) -> Option<String> {
    let utc = format_utc_millis(millis);
    // Fixed fields remain valid for years 0000..=9999 only.
    if utc.len() != 20 || !utc.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let mut output = String::new();
    let mut chars = format.chars();
    let mut has_time = false;
    while let Some(ch) = chars.next() {
        if ch != '%' {
            output.push(ch);
            continue;
        }
        let field = match chars.next()? {
            'Y' => &utc[..4],
            'm' => &utc[5..7],
            'd' => &utc[8..10],
            'H' => &utc[11..13],
            'M' => &utc[14..16],
            'S' => &utc[17..19],
            'L' => {
                output.push_str(&format!("{:03}", millis.rem_euclid(1000)));
                has_time = true;
                continue;
            }
            '%' => {
                output.push('%');
                continue;
            }
            _ => return None,
        };
        output.push_str(field);
        has_time = true;
    }
    has_time.then_some(output)
}
