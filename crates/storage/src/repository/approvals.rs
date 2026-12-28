//! Review and revoke remembered project grants without exporting their targets.

use super::{
    params, raw_approval, Connection, PermissionAction, PermissionEffect, SqliteRepository,
    StorageError,
};
use opencode_core::permission::engine::is_paid_classification;
use rusqlite::{OptionalExtension, TransactionBehavior};
use std::collections::BTreeMap;

pub(crate) mod readonly;
pub use readonly::ReadOnlyApprovals;

/// Private snapshot of one project's approvals. Only the aggregate group
/// counts are intended for display. A reused ID or an unchanged count on
/// its own does not establish that a review is still current.
#[derive(PartialEq, Eq)]
pub struct ApprovalReview {
    workspace: String,
    // Identical rows in an imported or cloned chat store cannot grant
    // authority to revoke the original rules.
    authority: Option<(u64, u64)>,
    fingerprint: blake3::Hash,
    counts: BTreeMap<String, usize>,
}

impl ApprovalReview {
    /// Nonempty categories of saved allows. Each billed model has its own
    /// category, separate from ordinary worker delegation.
    pub fn counts(&self) -> &BTreeMap<String, usize> {
        &self.counts
    }
}

fn group(action: PermissionAction, pattern: &str) -> &str {
    if !pattern.contains('\\') && is_paid_classification(action, pattern) {
        pattern
    } else {
        action.as_str()
    }
}

fn scan(
    conn: &Connection,
    workspace: &str,
    select: Option<&str>,
    authority: Option<(u64, u64)>,
) -> Result<(ApprovalReview, Vec<String>), StorageError> {
    if workspace.trim().is_empty() {
        return Err(StorageError::InvalidWorkspacePath);
    }
    let mut digest = blake3::Hasher::new();
    let mut counts = BTreeMap::new();
    let mut selected = Vec::new();
    let mut statement = conn.prepare(
        "SELECT id, workspace_path, action, pattern, effect, created_at
         FROM permission_approvals WHERE workspace_path = ?1
         ORDER BY created_at, rowid",
    )?;
    for row in statement.query_map([workspace], raw_approval)? {
        let raw = row?;
        for field in [&raw.id, &raw.action, &raw.pattern, &raw.effect] {
            digest.update(&(field.len() as u64).to_le_bytes());
            digest.update(field.as_bytes());
        }
        digest.update(&raw.created_at.to_le_bytes());
        let row = raw.into_record()?;
        if row.effect != PermissionEffect::Allow {
            continue;
        }
        let label = group(row.action, &row.pattern);
        *counts.entry(label.to_owned()).or_default() += 1;
        if select == Some(label) {
            selected.push(row.id.to_string());
        }
    }
    Ok((
        ApprovalReview {
            workspace: workspace.to_owned(),
            authority,
            fingerprint: digest.finalize(),
            counts,
        },
        selected,
    ))
}

impl SqliteRepository {
    /// Review saved allows for a normalized workspace. No command text,
    /// file paths or glob patterns appear in the returned counts.
    pub fn review_approvals(&self, workspace: &str) -> Result<ApprovalReview, StorageError> {
        self.with_approvals(|conn| Ok(scan(conn, workspace, None, self.approval_source())?.0))
    }

    /// Forget one reviewed group of saved allows. A stale or mismatched
    /// review returns None and never deletes a subset. All comparisons and
    /// deletes share a single writer reservation, including across processes.
    pub fn forget_approvals(
        &self,
        workspace: &str,
        review: &ApprovalReview,
        group: &str,
    ) -> Result<Option<usize>, StorageError> {
        self.forget_approvals_if(workspace, review, group, || Some(()))
    }

    /// As in [Self::forget_approvals], but acquire a final owner guard while
    /// the deletion can still be rolled back. The guard lives through commit.
    /// The callback runs with the database locked. Never wait on a host
    /// lock or call back into the repository. Returning None cancels.
    pub fn forget_approvals_if<G>(
        &self,
        workspace: &str,
        review: &ApprovalReview,
        group: &str,
        guard: impl FnOnce() -> Option<G>,
    ) -> Result<Option<usize>, StorageError> {
        if workspace != review.workspace || !review.counts.contains_key(group) {
            return Ok(None);
        }
        self.with_approvals(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            self.verify_approval_source()?;
            let (current, ids) = scan(&tx, workspace, Some(group), self.approval_source())?;
            if &current != review || ids.is_empty() {
                return Ok(None);
            }
            {
                let mut delete = tx.prepare(
                    "DELETE FROM permission_approvals
                     WHERE workspace_path = ?1 AND id = ?2 AND effect = 'allow'",
                )?;
                for id in &ids {
                    if delete.execute(params![workspace, id])? != 1 {
                        return Ok(None);
                    }
                }
            }
            let Some(_owner) = guard() else {
                return Ok(None);
            };
            self.verify_approval_source()?;
            tx.commit()?;
            Ok(Some(ids.len()))
        })
    }

    /// Revalidate a cached deliberate grant before using it. Query the
    /// escaped stored pattern verbatim, never as a fresh wildcard match.
    pub fn approval_effect(
        &self,
        workspace: &str,
        action: PermissionAction,
        pattern: &str,
    ) -> Result<Option<PermissionEffect>, StorageError> {
        self.with_approvals(|conn| {
            let mut query = conn.prepare_cached(
                "SELECT effect FROM permission_approvals
                 WHERE workspace_path = ?1 AND action = ?2 AND pattern = ?3",
            )?;
            let effect: Option<String> = query
                .query_row(params![workspace, action.as_str(), pattern], |row| {
                    row.get(0)
                })
                .optional()?;
            effect.as_deref().map(super::effect_from_key).transpose()
        })
    }
}
