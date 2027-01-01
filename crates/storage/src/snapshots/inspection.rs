//! Choose the local session and read its rows in the same SQLite snapshot.
//! A live desktop review must also match the displayed chat's creation time.
use super::{run_blocking, GitSnapshotManager};
use crate::{
    repository::{select_session, session_key, SqliteRepository},
    review::{review_session, ReviewCursor, ReviewPath, ReviewSlice, SessionReview},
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
                .inspect_session(Selection::Native(session_id), None)?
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
        self.review_local_session_path(requested, None).await
    }

    /// As for review_local_session, restricted to a literal file or subtree
    /// before the file and patch limits are applied.
    pub async fn review_local_session_path(
        &self,
        requested: Option<Uuid>,
        path: Option<ReviewPath>,
    ) -> Result<Option<SessionReview>, SnapshotError> {
        let manager = self.clone();
        run_blocking(move || {
            manager.inspect_session(
                Selection::Local(requested),
                path.as_ref().map(ReviewSlice::Within),
            )
        })
        .await
    }

    /// Inspect the exact saved chat selected by the caller. A missing or
    /// recreated chat cannot supply a review or an export for its predecessor.
    pub async fn review_displayed_session(
        &self,
        id: Uuid,
        created_at: i64,
    ) -> Result<SessionReview, SnapshotError> {
        self.review_displayed_session_page(id, created_at, None)
            .await
    }

    /// Reopen a bounded page against the same live chat identity. Previous
    /// pages contain no permissions and do not bypass any current checks.
    pub async fn review_displayed_session_page(
        &self,
        id: Uuid,
        created_at: i64,
        after: Option<ReviewCursor>,
    ) -> Result<SessionReview, SnapshotError> {
        let manager = self.clone();
        run_blocking(move || {
            manager
                .inspect_session(
                    Selection::Displayed(id, created_at),
                    after.as_ref().map(ReviewSlice::After),
                )?
                .ok_or_else(unavailable)
        })
        .await
    }

    fn inspect_session(
        &self,
        selection: Selection,
        scope: Option<ReviewSlice<'_>>,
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
            scope,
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
    id.map(|value| session_key("sessions.id", &value).map_err(|_| unavailable()))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::SnapshotManager;

    #[tokio::test]
    async fn implicit_review_does_not_open_a_different_chat_with_the_same_parsed_id() {
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("workspace");
        std::fs::create_dir(&work).unwrap();
        let path = root.path().join("data").join("opencode.db");
        let repo = SqliteRepository::open(&path).unwrap();
        let manager =
            GitSnapshotManager::new(work.clone(), root.path().join("state"), path.clone()).unwrap();
        let workspace = normalize_path(&manager.inner.git_work_tree);
        let owner = repo
            .create_session(&NewSession::new(&workspace, "test"))
            .unwrap();
        drop(repo);
        let file = work.join("reviewed.txt");
        std::fs::write(&file, "before\n").unwrap();
        manager
            .snapshot(owner.id, Uuid::new_v4(), std::slice::from_ref(&file))
            .await
            .unwrap();
        std::fs::write(&file, "after\n").unwrap();
        let expected = manager.review_local_session(None).await.unwrap().unwrap();
        assert_eq!(expected.session_id, owner.id);
        assert_eq!(expected.files.len(), 1);
        for alias in [
            owner.id.simple().to_string(),
            Uuid::nil().to_string(),
            "PRIVATE_ALIAS".into(),
        ] {
            let db = Connection::open(&path).unwrap();
            db.execute(
                "INSERT INTO sessions SELECT ?1,parent_id,title,workspace_path,mode,model_id,created_at,updated_at
                 FROM sessions WHERE id=?2", [&alias,&owner.id.to_string()]).unwrap();
            db.execute(
                "INSERT INTO snapshots SELECT ?1,?2,message_id,git_tree_oid,files_json,created_at
                 FROM snapshots WHERE session_id=?3",
                [
                    Uuid::new_v4().to_string(),
                    alias.clone(),
                    owner.id.to_string(),
                ],
            )
            .unwrap();
            drop(db);
            let before = std::fs::read(&path).unwrap();
            let error = manager.review_local_session(None).await.unwrap_err();
            assert_eq!(error.to_string(), unavailable().to_string());
            let explicit = manager
                .review_local_session(Some(owner.id))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(explicit, expected);
            assert!(std::fs::read(&path).unwrap() == before);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "after\n");
            let db = Connection::open(&path).unwrap();
            db.execute(
                "UPDATE sessions SET workspace_path='/other' WHERE id=?1",
                [alias],
            )
            .unwrap();
            drop(db);
            assert_eq!(
                manager.review_local_session(None).await.unwrap().unwrap(),
                expected
            );
        }
    }
}
