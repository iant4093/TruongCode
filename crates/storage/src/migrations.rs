//! Frozen Phase 0 migration registry.
//!
//! T1.C1's SQLite repository applies [`MIGRATIONS`] in version order using
//! `PRAGMA user_version` as the applied-version cursor. Each migration file
//! ends by bumping `user_version` to its own [`Migration::version`].

/// One forward-only SQLite migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Migration {
    /// Monotonic schema version, stored in `PRAGMA user_version`.
    pub version: u32,
    /// Human-readable migration name.
    pub name: &'static str,
    /// Full SQL script (executed with `Connection::execute_batch`).
    pub sql: &'static str,
}

/// `001_init.sql`: sessions, messages, message_parts, permission_approvals,
/// and snapshots.
pub const MIGRATION_001_INIT: Migration = Migration {
    version: 1,
    name: "001_init",
    sql: include_str!("../migrations/001_init.sql"),
};

/// Every migration in application order.
pub const MIGRATIONS: &[Migration] = &[MIGRATION_001_INIT];

/// Latest schema version known to this build.
pub const LATEST_SCHEMA_VERSION: u32 = 1;
