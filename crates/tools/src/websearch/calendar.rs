//! Local calendar day only. Never include the user's zone, locale or wall
//! clock time in a tool schema. Descriptions stay stable throughout the day.
#[cfg(unix)]
pub(super) fn today() -> Option<(i32, u32, u32)> {
    let seconds: libc::time_t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs()
        .try_into()
        .ok()?;
    let mut parts = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: seconds and the caller-owned output buffer live for this call.
    // Unlike localtime, localtime_r writes into our own buffer on success.
    if unsafe { libc::localtime_r(&seconds, parts.as_mut_ptr()) }.is_null() {
        return None;
    }
    // SAFETY: the successful call initialized the calendar fields. No zone
    // pointer is read or retained.
    let date = unsafe { parts.assume_init() };
    Some((
        date.tm_year.checked_add(1900)?,
        u32::try_from(date.tm_mon.checked_add(1)?).ok()?,
        u32::try_from(date.tm_mday).ok()?,
    ))
}

#[cfg(windows)]
pub(super) fn today() -> Option<(i32, u32, u32)> {
    use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};
    let mut date = SYSTEMTIME::default();
    // SAFETY: a single non-null writable SYSTEMTIME is valid for this call.
    unsafe { GetLocalTime(&mut date) };
    Some((date.wYear.into(), date.wMonth.into(), date.wDay.into()))
}

#[cfg(not(any(unix, windows)))]
pub(super) fn today() -> Option<(i32, u32, u32)> {
    None
}

pub(super) fn guidance(date: Option<(i32, u32, u32)>) -> String {
    let Some((year @ 1..=9999, month, day)) = date else {
        return String::new();
    };
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 0,
    };
    if !(1..=days).contains(&day) {
        return String::new();
    }
    format!("The current year is {year}. Today's local date is {year:04}-{month:02}-{day:02}. ")
}

#[cfg(test)]
#[test]
fn invalid_or_unavailable_calendar_omits_date_guidance() {
    for day in [
        None,
        Some((2026, 2, 29)),
        Some((2100, 2, 29)),
        Some((2026, 13, 1)),
        Some((2028, 1, 0)),
        Some((0, 12, 31)),
    ] {
        assert!(guidance(day).is_empty());
    }
    assert!(guidance(Some((2000, 2, 29))).contains("2000-02-29"));
}

#[cfg(all(test, any(unix, windows)))]
#[test]
fn native_calendar_reports_a_valid_day_without_a_clock_or_zone() {
    let day = guidance(today());
    assert!(day.starts_with("The current year is "));
    let date = day.split_whitespace().last().unwrap().trim_end_matches('.');
    assert_eq!(date.len(), 10);
    assert_eq!(date.bytes().filter(u8::is_ascii_digit).count(), 8);
    assert!(day.contains(&format!("year is {}.", &date[..4])));
}
