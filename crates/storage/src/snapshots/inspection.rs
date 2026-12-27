//! Choose the local session and read its rows in the same SQLite snapshot.
//! A live desktop review must also match the displayed chat's creation time.
use super::{run_blocking, GitSnapshotManager};
use crate::{
    repository::{parse_uuid, select_session, SqliteRepository},
    review::{review_session, SessionReview},
};
use opencode_core::{normalize_path, SnapshotError};
use rusqlite::{Connection, OptionalExtension};
use std::path::Path;
use uuid::Uuid;

fn unavailable() -> SnapshotError {
    SnapshotError::Storage("Could not verify the local session review.".into())
}

#[derive(Clone, Copy)]
enum Selection {
    Local(Option<Uuid>),
    Displayed(Uuid, i64),
    // The storage API also supports the caller-supplied spelling of the
    // native workspace and returns typed review errors to the embedder.
    Native(Uuid),
}

impl GitSnapshotManager {
    /// T30: bounded, read-only session review.
    ///
    /// Compares the session's earliest snapshot tree (its pre-first-edit
    /// baseline) with the current workspace for the union of every path the
    /// session's snapshots recorded. Runs on a blocking worker and serializes
    /// on the same lock as snapshots/restores so a review never races a
    /// snapshot write; it never writes the workspace, the hidden index or the
    /// user's `.git` (only a temporary index file is created and removed).
    pub async fn review_session(
        &self,
        session_id: Uuid,
    ) -> Result<crate::review::SessionReview, SnapshotError> {
        let manager = self.clone();
        run_blocking(move || {
            manager
                .inspect_session(Selection::Native(session_id))?
                .ok_or_else(unavailable)
        })
        .await
    }

    /// Inspect the requested local chat, or the newest local chat with
    /// snapshots. An absent profile or missing selection returns no review.
    /// No history, snapshot repository or runtime tables are initialized.
    pub async fn review_local_session(
        &self,
        requested: Option<Uuid>,
    ) -> Result<Option<SessionReview>, SnapshotError> {
        let manager = self.clone();
        run_blocking(move || manager.inspect_session(Selection::Local(requested))).await
    }

    /// Inspect the exact saved chat selected by the caller. A missing or
    /// recreated chat cannot supply a review or an export for its predecessor.
    pub async fn review_displayed_session(
        &self,
        id: Uuid,
        created_at: i64,
    ) -> Result<SessionReview, SnapshotError> {
        let manager = self.clone();
        run_blocking(move || {
            manager
                .inspect_session(Selection::Displayed(id, created_at))?
                .ok_or_else(unavailable)
        })
        .await
    }

    fn inspect_session(
        &self,
        selection: Selection,
    ) -> Result<Option<SessionReview>, SnapshotError> {
        let inner = &self.inner;
        let _guard = inner.acquire_lock()?;
        inner.verify_root().map_err(|_| unavailable())?;
        let missing = || match selection {
            Selection::Native(id) => Some(crate::review::with_metadata(
                SessionReview::empty(id, None),
                self.canonical_workspace_root(),
            )),
            _ => None,
        };
        let workspace = normalize_path(&inner.git_work_tree);
        if Path::new(&workspace) != inner.git_work_tree {
            return Err(unavailable());
        }
        let Some((snapshot, db)) =
            SqliteRepository::history_reader(&inner.db_path).map_err(|_| unavailable())?
        else {
            return Ok(missing());
        };
        if !self.history_attached(&db) {
            return Err(unavailable());
        }
        let session = match selection {
            Selection::Local(None) => newest(&db, &workspace)?,
            Selection::Local(Some(id)) | Selection::Displayed(id, _) | Selection::Native(id) => {
                Some(id)
            }
        };
        let Some(session) = session else {
            return Ok(missing());
        };
        let Some(row) = select_session(&db, session).map_err(|_| unavailable())? else {
            return Ok(missing());
        };
        if row.id != session
            || matches!(selection, Selection::Displayed(_,expected) if expected != row.created_at)
        {
            return Err(unavailable());
        }
        let local = match selection {
            Selection::Native(_) => self.owns_history(&row.workspace_path),
            Selection::Local(_) | Selection::Displayed(_, _) => row.workspace_path == workspace,
        };
        if !local {
            return Err(SnapshotError::Other(
                "The session belongs to a different workspace.".into(),
            ));
        }
        let review = review_session(
            &inner.git_dir,
            &inner.git_work_tree,
            &inner.canonical_workspace_root,
            &db,
            row.id,
        );
        snapshot.verify(&db).map_err(|_| unavailable())?;
        if !self.history_attached(&db) {
            return Err(unavailable());
        }
        review.map(Some).map_err(|error| match selection {
            Selection::Native(_) => error,
            _ => unavailable(),
        })
    }
}

fn newest(db: &Connection, workspace: &str) -> Result<Option<Uuid>, SnapshotError> {
    let id: Option<String> = db
        .query_row(
            "SELECT s.id FROM sessions s WHERE s.workspace_path=?1
         AND EXISTS (SELECT 1 FROM snapshots WHERE session_id=s.id)
         ORDER BY s.updated_at DESC, s.rowid DESC LIMIT 1",
            [workspace],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| unavailable())?;
    id.map(|value| parse_uuid("sessions.id", &value).map_err(|_| unavailable()))
        .transpose()
}
