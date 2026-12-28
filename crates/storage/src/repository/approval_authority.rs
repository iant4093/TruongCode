//! A named history holds chats only. Its permission rows, even if copied
//! from another repository, never contribute to a bound repository's policy.
use super::{
    approvals::readonly::{entry, parent_id},
    existing_database_path, SqliteRepository, StorageError,
};
use crate::stats::snapshot::Snapshot;
use rusqlite::{Connection, Params, TransactionBehavior::Immediate};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

fn unavailable() -> StorageError {
    std::io::Error::other("Cannot verify the local project approval store.").into()
}

struct Store {
    path: PathBuf,
    files: Snapshot,
}

impl Store {
    fn bind(path: PathBuf, db: &Connection) -> Result<Self, StorageError> {
        if db.is_readonly(rusqlite::MAIN_DB)? || !db.is_autocommit() {
            return Err(unavailable());
        }
        let files = Snapshot::live(&path)?;
        files.verify(db)?;
        Ok(Self { path, files })
    }

    fn verify(&self) -> Result<(), StorageError> {
        if Snapshot::live(&self.path)? != self.files {
            return Err(unavailable());
        }
        Ok(())
    }
}

pub(super) struct Authority {
    connection: Arc<Mutex<Connection>>,
    chat: Store,
    rules: Store,
}

impl Authority {
    fn bind(chat: &Connection, path: &Path) -> Result<Self, StorageError> {
        let source = chat
            .path()
            .map(Path::new)
            .filter(|p| p.is_absolute())
            .ok_or_else(unavailable)?;
        let chat = Store::bind(existing_database_path(source)?, chat)?;
        let path = existing_database_path(path)?;
        let parent = path.parent().ok_or_else(unavailable)?;
        let directory = parent_id(parent)?;
        let existing = entry(&path, false)?.map(|row| row.0);
        if let Some(id) = existing {
            if id == chat.files.database_id() {
                return Err(unavailable());
            }
            // Opening a live SHM as another SQLite database can release
            // this process's WAL locks on Unix, even if schema checks fail.
            for suffix in ["-wal", "-shm"] {
                let mut name = chat.path.as_os_str().to_owned();
                name.push(suffix);
                if entry(Path::new(&name), false)?.is_none_or(|file| file.0 == id) {
                    return Err(unavailable());
                }
            }
        }
        // A store present at admission must never be recreated if it moves.
        let repo = if existing.is_some() {
            SqliteRepository::open_existing(&path)?.ok_or_else(unavailable)?
        } else {
            SqliteRepository::open_history(&path)?
        };
        let rules = {
            let db = repo.lock()?;
            Store::bind(path.clone(), &db)?
        };
        if rules.files.database_id() == chat.files.database_id()
            || existing.is_some_and(|id| id != rules.files.database_id())
            || directory.is_some() && parent_id(parent)? != directory
        {
            return Err(unavailable());
        }
        chat.verify()?;
        Ok(Self {
            connection: repo.connection,
            chat,
            rules,
        })
    }

    fn verify(&self) -> Result<(), StorageError> {
        self.chat.verify()?;
        self.rules.verify()
    }

    fn run<T>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T, StorageError>,
    ) -> Result<T, StorageError> {
        let mut db = self.connection.lock().map_err(|_| unavailable())?;
        self.verify().map_err(|_| unavailable())?;
        let result = operation(&mut db).map_err(|_| unavailable())?;
        self.verify().map_err(|_| unavailable())?;
        Ok(result)
    }
}

impl SqliteRepository {
    /// Bind a fresh, unshared writable chat repository to the trusted default
    /// database for all saved project approvals. A missing authority can be
    /// initialized here. All later checks require the same two live WAL stores.
    /// Call this before cloning the alternate repository or reading any rules.
    pub fn with_approval_authority(mut self, path: &Path) -> Result<Self, StorageError> {
        if self.approval_authority.is_some()
            || Arc::strong_count(&self.connection) != 1
            || !path.is_absolute()
        {
            return Err(unavailable());
        }
        let binding = {
            let chat = self.lock()?;
            Authority::bind(&chat, path).map_err(|_| unavailable())?
        };
        self.approval_authority = Some(Arc::new(binding));
        Ok(self)
    }

    /// True for an unbound ordinary or in-memory repository. A named
    /// history always needs a separate authority before runtime reuse,
    /// including when a caller supplied a raw SQLite connection.
    pub fn uses_own_approvals(&self) -> bool {
        self.approval_authority.is_none()
            && self.lock().is_ok_and(|db| {
                db.path().is_some_and(|path| {
                    matches!(super::history_profile::name(Path::new(path)), Ok(None))
                })
            })
    }

    /// Require this exact named history and its live approval authority.
    /// Two named histories may legitimately share the same approval store.
    pub fn history_authority_matches(&self, chat: &Path, rules: &Path) -> bool {
        chat.is_absolute()
            && self.approval_authority.as_ref().is_some_and(|authority| {
                existing_database_path(chat).is_ok_and(|path| path == authority.chat.path)
            })
            && self.approval_authority_matches(rules)
    }

    /// Check an injected repository against the expected trusted authority.
    /// Never opens a new database, initializes files or consults a fallback.
    pub fn approval_authority_matches(&self, path: &Path) -> bool {
        path.is_absolute()
            && self.approval_authority.as_ref().is_some_and(|authority| {
                existing_database_path(path).is_ok_and(|path| path == authority.rules.path)
                    && authority.verify().is_ok()
            })
    }

    pub(super) fn approval_source(&self) -> Option<(u64, u64)> {
        self.approval_authority
            .as_ref()
            .map(|a| a.rules.files.database_id())
    }

    pub(crate) fn verify_approval_source(&self) -> Result<(), StorageError> {
        if let Some(bound) = &self.approval_authority {
            bound.verify().map_err(|_| unavailable())?;
        }
        Ok(())
    }

    pub(super) fn with_approvals<T>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T, StorageError>,
    ) -> Result<T, StorageError> {
        if let Some(authority) = &self.approval_authority {
            return authority.run(operation);
        }
        let mut db = self.lock()?;
        operation(&mut db)
    }

    pub(super) fn delete_approval_rows(
        &self,
        sql: &str,
        params: impl Params,
    ) -> Result<bool, StorageError> {
        self.with_approvals(|db| {
            if self.approval_authority.is_none() {
                return Ok(db.execute(sql, params)? > 0);
            }
            let tx = db.transaction_with_behavior(Immediate)?;
            self.verify_approval_source()?;
            let deleted = tx.execute(sql, params)?;
            self.verify_approval_source()?;
            tx.commit()?;
            Ok(deleted > 0)
        })
    }

    /// Reserve both writers in physical database order. The approval
    /// transaction makes no changes and remains live through chat commit.
    pub(crate) fn with_directory_approvals(
        &self,
        apply: impl FnOnce(&Connection, &Connection) -> Result<bool, StorageError>,
    ) -> Result<bool, StorageError> {
        let mut chat = self.lock()?;
        let Some(authority) = &self.approval_authority else {
            let tx = chat.transaction_with_behavior(Immediate)?;
            if !apply(&tx, &tx)? {
                return Ok(false);
            }
            tx.commit()?;
            return Ok(true);
        };
        authority.run(|rules| {
            let (tx, guard) =
                if authority.chat.files.database_id() < authority.rules.files.database_id() {
                    let chat = chat.transaction_with_behavior(Immediate)?;
                    (chat, rules.transaction_with_behavior(Immediate)?)
                } else {
                    let guard = rules.transaction_with_behavior(Immediate)?;
                    (chat.transaction_with_behavior(Immediate)?, guard)
                };
            authority.verify()?;
            if !apply(&tx, &guard)? {
                return Ok(false);
            }
            authority.verify()?;
            tx.commit()?;
            drop(guard);
            Ok(true)
        })
    }
}
