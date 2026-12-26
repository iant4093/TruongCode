//! Use the same SQLite localtime conversion for range boundaries and activity.
//! Never open the history file just to interpret a date.
use super::{Connection, StatsScan, StorageError};
use std::io;

/// SQLite substitutes a different year outside the native Unix time range.
/// Support 1970 through 2037 plus room to locate the last local midnight.
const LIMIT: i64 = 2_146_089_600_000; // 2038-01-03 UTC

pub(super) fn check(instant: i64) -> Result<(), StorageError> {
    if !(0..LIMIT).contains(&instant) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "System local dates require years 1970 through 2037. Use UTC for later dates.",
        )
        .into());
    }
    Ok(())
}

/// A private connection for calculating system-local calendar boundaries.
pub struct SystemCalendar(Connection);

impl SystemCalendar {
    /// Open an in-memory calendar. A missing localtime implementation is an
    /// error even when there are no messages in the selected window.
    pub fn open() -> Result<Self, StorageError> {
        let calendar = Self(Connection::open_in_memory()?);
        calendar.civil_millis(0)?;
        Ok(calendar)
    }

    /// Convert a Unix instant to wall-clock milliseconds. Use these synthetic
    /// values only to label or compare civil dates, never as query instants.
    pub fn civil_millis(&self, instant: i64) -> Result<i64, StorageError> {
        check(instant)?;
        let unavailable = || {
            io::Error::other(
                "System local time is unavailable on this host. Run stats without --local-time.",
            )
        };
        let seconds: i64 = self
            .0
            .prepare_cached("SELECT unixepoch(?1,'unixepoch','localtime')")?
            .query_row([instant / 1000], |row| row.get(0))
            .map_err(|_| unavailable())?;
        let wall = seconds * 1000 + instant % 1000;
        if wall.abs_diff(instant) >= 86_400_000 {
            return Err(unavailable().into());
        }
        Ok(wall)
    }

    /// Group prompts and replies by system-local date. Query bounds and all
    /// receipts remain absolute Unix instants.
    pub fn scan(&self) -> StatsScan {
        StatsScan {
            local_days: true,
            ..StatsScan::default()
        }
    }
}
