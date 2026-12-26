//! Attribute known outcomes to the call date. A result can land after the
//! reporting window, and a provider can reuse a call ID on the next step.
//! The runner saves one Tool message per batch. Imported history can split
//! the same batch over consecutive Tool messages. Dense per-session sequence
//! numbers let us stop at any gap, copied message or change of role.
use super::{count, identifier, Stats, StatsScan, StorageError, ToolUsage};
use rusqlite::{ToSql, Transaction};
use serde::Serialize;
use std::collections::BTreeMap;

/// Completed and unverified calls from retained original steps.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ToolCounts {
    pub succeeded: u64,
    pub failed: u64,
    /// An explicit cancellation is neither a failed call nor a missing result.
    #[serde(skip_serializing_if = "is_zero")]
    pub cancelled: u64,
    /// No uniquely matched result with an explicit success or failure flag.
    pub unfinished: u64,
}

fn is_zero(count: &u64) -> bool {
    *count == 0
}

impl ToolCounts {
    /// All calls including those without a verified result.
    pub fn calls(self) -> u64 {
        self.succeeded
            .saturating_add(self.failed)
            .saturating_add(self.cancelled)
            .saturating_add(self.unfinished)
    }

    /// Combine disjoint sets, for example a display's other-tools row.
    pub fn include(&mut self, other: Self) {
        self.succeeded = self.succeeded.saturating_add(other.succeeded);
        self.failed = self.failed.saturating_add(other.failed);
        self.cancelled = self.cancelled.saturating_add(other.cancelled);
        self.unfinished = self.unfinished.saturating_add(other.unfinished);
    }
}

/// Outcomes keyed by the same sanitized names as the tools list.
#[derive(Debug, Default, Serialize)]
pub struct ToolOutcomes {
    pub totals: ToolCounts,
    pub by_tool: BTreeMap<String, ToolCounts>,
}

pub(super) fn read(
    scan: &StatsScan,
    tx: &Transaction<'_>,
    window: &[&dyn ToSql],
    scope: &str,
    join: &str,
    original: &str,
    stats: &mut Stats,
) -> Result<(), StorageError> {
    // Both sides must be unique within one assistant step. Never count a
    // repeated ID twice or match by position. Keep IDs and payloads in SQLite.
    let mut query = tx.prepare(&format!("WITH RECURSIVE {scope}, batch(owner,session_id,id,seq,is_call) AS (
            SELECT m.id,m.session_id,m.id,m.seq,1
            FROM scope s {join} messages m ON m.session_id=s.id
            WHERE m.created_at>=?2 AND m.created_at<?3
                AND m.role='assistant' {original}
                AND EXISTS(SELECT 1 FROM message_parts p WHERE p.message_id=m.id AND p.kind='tool_call')
            UNION ALL
            SELECT b.owner,m.session_id,m.id,m.seq,0
            FROM batch b JOIN messages m ON m.session_id=b.session_id AND m.seq=b.seq+1
            WHERE m.seq>b.seq AND m.role='tool' {original}
        ), parts AS (
            SELECT b.owner,b.is_call,
                CASE WHEN NOT json_valid(p.payload_json) THEN NULL
                     WHEN json_type(p.payload_json,'$.name')='text'
                     THEN json_extract(p.payload_json,'$.name') END AS tool,
                CASE WHEN NOT json_valid(p.payload_json) THEN NULL
                     WHEN json_type(p.payload_json,'$.call_id')='text'
                     THEN json_extract(p.payload_json,'$.call_id') END AS token,
                CASE WHEN json_valid(p.payload_json)
                     THEN json_extract(p.payload_json,'$.type')=p.kind END AS typed,
                CASE WHEN b.is_call=0 AND json_valid(p.payload_json) THEN
                   CASE coalesce(json_type(p.payload_json,'$.cancelled'),'false')
                     WHEN 'false' THEN
                       CASE
                         WHEN json_extract(p.payload_json,'$.name')='bash'
                              AND json_type(p.payload_json,'$.exit_code')<>'null'
                           THEN CASE
                             WHEN json_type(p.payload_json,'$.exit_code')='integer'
                                  AND json_extract(p.payload_json,'$.exit_code') BETWEEN 0 AND 4294967295
                                  AND json_type(p.payload_json,'$.is_error') IN ('true','false')
                               THEN CASE WHEN json_extract(p.payload_json,'$.exit_code')>0 THEN 'true'
                                         ELSE json_type(p.payload_json,'$.is_error') END
                           END
                         ELSE json_type(p.payload_json,'$.is_error')
                       END
                     WHEN 'true' THEN
                       CASE WHEN json_type(p.payload_json,'$.is_error')='true'
                             AND coalesce(json_type(p.payload_json,'$.truncated'),'false')='false'
                             AND coalesce(json_type(p.payload_json,'$.images'),'array')='array'
                             AND coalesce(json_array_length(p.payload_json,'$.images'),0)=0
                            THEN 'cancelled' END
                   END
                END AS error_kind
            FROM batch b JOIN message_parts p ON p.message_id=b.id
            WHERE p.kind=CASE b.is_call WHEN 1 THEN 'tool_call' ELSE 'tool_result' END
        ), matched AS (
            SELECT tool,is_call,
                CASE WHEN token<>'' AND tool<>'' AND count(*) OVER pair=2
                          AND sum(is_call) OVER pair=1 AND sum(typed) OVER pair=2
                          AND max(CASE WHEN is_call=0 THEN tool END) OVER pair=tool
                     THEN max(error_kind) OVER pair END AS outcome
            FROM parts WINDOW pair AS (PARTITION BY owner,token)
        )
        SELECT coalesce(tool,''),count(*),
               count(*) FILTER(WHERE outcome='false'),count(*) FILTER(WHERE outcome='true'),
               count(*) FILTER(WHERE outcome='cancelled')
        FROM matched WHERE is_call=1 GROUP BY tool"))?;
    let rows = query.query_map(window, |row| {
        let calls = count(row, 1)?;
        let succeeded = count(row, 2)?;
        let failed = count(row, 3)?;
        let cancelled = count(row, 4)?;
        Ok((
            identifier(row.get(0)?),
            ToolCounts {
                succeeded,
                failed,
                cancelled,
                unfinished: calls - succeeded - failed - cancelled,
            },
        ))
    })?;
    let outcomes = &mut stats.tool_outcomes;
    for row in rows {
        scan.check()?;
        let (name, counts) = row?;
        outcomes.totals.include(counts);
        outcomes.by_tool.entry(name).or_default().include(counts);
    }
    // Keep the original name/calls JSON shape and deterministic ranking.
    // Invalid imported names share the same sanitized bucket in both views.
    stats.tool_calls = outcomes.totals.calls();
    stats.tools = outcomes
        .by_tool
        .iter()
        .map(|(name, counts)| ToolUsage {
            name: name.clone(),
            calls: counts.calls(),
        })
        .collect();
    stats
        .tools
        .sort_by_key(|tool| std::cmp::Reverse(tool.calls));
    Ok(())
}

#[cfg(test)]
#[path = "outcomes_tests.rs"]
mod tests;
