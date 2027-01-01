//! The lifetime of a turn undo is owned by the calling workbench. Only
//! that in-memory receipt can recover it. A new message, even one which
//! was subsequently deleted, must prevent replaying it into a changed chat.
use super::{HistoryError, RewindOutcome, RewindReview, SessionRecord};
use crate::repository::{current_revision, pin_revision, select_session};
use rusqlite::{params, Connection, Transaction};
use uuid::Uuid;

mod rows;
use rows::Rows;

pub(crate) struct Recovery {
    pub(crate) after: SessionRecord,
    boundary: Uuid,
    before: blake3::Hash,
    revisions: Vec<(Uuid, Uuid)>,
    rows: Rows,
}

fn active(db: &Connection, id: Uuid) -> Result<(), HistoryError> {
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_archives WHERE session_id=?1 AND archived=1)
            OR EXISTS(SELECT 1 FROM child_threads WHERE (parent=?1 OR child=?1) AND lease IS NOT NULL)",
        [id.to_string()], |row| row.get::<_, bool>(0))? {
        return Err(HistoryError::StalePlan);
    }
    Ok(())
}

impl Recovery {
    /// The caller already holds an immediate transaction. If this function
    /// or the corresponding file change fails, drop the whole transaction.
    pub(crate) fn stage(
        tx: &Transaction<'_>,
        review: &RewindReview,
    ) -> Result<(RewindOutcome, Self), HistoryError> {
        let owner = review.source.id;
        active(tx, owner)?;
        let first = review
            .plan
            .removed_message_ids
            .first()
            .ok_or(HistoryError::StalePlan)?;
        let boundary: i64 = tx.query_row(
            "SELECT seq FROM messages WHERE session_id=?1 AND id=?2",
            params![owner.to_string(), first.to_string()],
            |r| r.get(0),
        )?;
        let rows = Rows::capture(tx, &owner.to_string(), boundary)?;
        let children = Rows::validate(
            tx,
            &owner.to_string(),
            boundary,
            &review.source.workspace_path,
        )?;
        for &child in &children {
            let record = select_session(tx, child)?.ok_or(HistoryError::StalePlan)?;
            if record.parent_id != Some(owner)
                || record.workspace_path != review.source.workspace_path
            {
                return Err(HistoryError::StalePlan);
            }
            active(tx, child)?;
        }
        let outcome = review.stage(tx)?;
        let mut revisions = Vec::with_capacity(children.len() + 1);
        for id in std::iter::once(owner).chain(children) {
            let revision = pin_revision(tx, id)?.ok_or(HistoryError::StalePlan)?;
            revisions.push((id, revision));
        }
        let receipt = Self {
            after: outcome.session.clone(),
            boundary: review.message,
            before: review.revision,
            revisions,
            rows,
        };
        Ok((outcome, receipt))
    }

    pub(crate) fn check(&self, db: &Connection) -> Result<(), HistoryError> {
        if select_session(db, self.after.id)?.as_ref() != Some(&self.after) {
            return Err(HistoryError::StalePlan);
        }
        for &(id, revision) in &self.revisions {
            active(db, id)?;
            if current_revision(db, id)? != Some(revision) {
                return Err(HistoryError::StalePlan);
            }
        }
        Ok(())
    }

    pub(crate) fn restore(&self, tx: &Transaction<'_>) -> Result<SessionRecord, HistoryError> {
        self.check(tx)?;
        self.rows.restore(tx)?;
        // Recheck the entire ordered history including snapshot links,
        // original directory markers, agent and worker identity. Also reject
        // a snapshot taken since the undo, independently of message edits.
        if RewindReview::read(tx, &self.after, self.boundary, 0)?
            .0
            .revision
            != self.before
        {
            return Err(HistoryError::StalePlan);
        }
        crate::repository::restore_goal_progress(tx, self.after.id, None)?;
        let mut session = self.after.clone();
        session.updated_at = opencode_core::now_millis().max(session.updated_at.saturating_add(1));
        if tx.execute(
            "UPDATE sessions SET updated_at=?1 WHERE id=?2",
            params![session.updated_at, session.id.to_string()],
        )? != 1
        {
            return Err(HistoryError::StalePlan);
        }
        Ok(session)
    }
}

#[cfg(test)]
mod tests;
