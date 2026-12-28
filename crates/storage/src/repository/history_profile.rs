//! Named histories live under the native data directory. Mark them before
//! publication so a copied default database, a history from another profile,
//! or a similarly named upstream file cannot be silently adopted.
//! The marker identifies the format. Directory and file ownership checks
//! protect the location, and permissions come from the default database.
use super::{
    approvals::readonly::{entry, parent_id},
    invalid_history, StorageError,
};
use rusqlite::Connection;
use std::{fs, path::Path};

const APPLICATION_ID: i32 = i32::from_be_bytes(*b"TRCH");

pub(crate) fn name(path: &Path) -> Result<Option<&str>, StorageError> {
    let Some(parent) = path.parent() else {
        return Ok(None);
    };
    let component = |p: &Path, expected: &str| {
        p.file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case(expected))
    };
    if !component(parent, "history")
        || !parent.parent().is_some_and(|p| component(p, "opencode-rs"))
    {
        return Ok(None);
    }
    let label = path
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_suffix(".db"))
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 48
                && s.as_bytes()[0].is_ascii_alphanumeric()
                && s.bytes().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_')
                })
        })
        .ok_or_else(invalid_history)?;
    Ok(Some(label))
}

#[cfg(unix)]
fn private(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no arguments or preconditions.
    metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o077 == 0
}

pub(crate) fn directory(parent: &Path) -> Result<(), StorageError> {
    parent_id(parent)?.ok_or_else(invalid_history)?;
    #[cfg(unix)]
    if !private(&fs::symlink_metadata(parent)?) {
        return Err(invalid_history());
    }
    Ok(())
}

pub(crate) fn prepare_directory(parent: &Path) -> Result<(), StorageError> {
    if parent_id(parent)?.is_none() {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(parent)?;
    }
    directory(parent)
}

pub(super) fn initialize(connection: &mut Connection, label: &str) -> Result<(), StorageError> {
    let tx = connection.transaction()?;
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    tx.execute_batch(
        "CREATE TABLE local_history_profile (
        singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
        name TEXT NOT NULL,
        format INTEGER NOT NULL
    )",
    )?;
    tx.execute(
        "INSERT INTO local_history_profile(singleton,name,format) VALUES (1,?1,1)",
        [label],
    )?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn verify(path: &Path, db: &Connection) -> Result<(), StorageError> {
    let Some(label) = name(path)? else {
        return Ok(());
    };
    directory(path.parent().ok_or_else(invalid_history)?)?;
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        let metadata = entry(Path::new(&file), false)?;
        if suffix.is_empty() && metadata.is_none() {
            return Err(invalid_history());
        }
        #[cfg(unix)]
        if metadata.is_some_and(|(_, m)| !private(&m)) {
            return Err(invalid_history());
        }
    }
    let id: i32 = db.pragma_query_value(None, "application_id", |row| row.get(0))?;
    if id != APPLICATION_ID || !db.table_exists(None, "local_history_profile")? {
        return Err(invalid_history());
    }
    let valid: bool = db.query_row(
        "SELECT count(*)=1 AND min(singleton=1 AND name=?1 COLLATE BINARY AND format=1)
         FROM local_history_profile NOT INDEXED",
        [label],
        |r| r.get(0),
    )?;
    if !valid {
        return Err(invalid_history());
    }
    Ok(())
}
