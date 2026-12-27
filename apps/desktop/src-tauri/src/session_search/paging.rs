//! Navigation for bounded local scans. A continuation carries no project,
//! title, transcript, or session ID. It is a freshness check, never an
//! authority to access data. Every page uses the same admission and final
//! ownership checks as the initial search.

use super::{
    check, AtomicBool, BTreeMap, SearchVisibility, SessionRecord, Uuid, VisibleSearchHit,
    INVALID_FILTERS, SEARCH_MAX_SESSIONS_SCANNED, STOPPED,
};
use serde::Serialize;
use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::sync::LazyLock;

// Scope the fingerprint to one process. Nothing needs to be saved on disk,
// and there is no retained query history or collection of issued cursors.
static STATE: LazyLock<RandomState> = LazyLock::new(RandomState::new);

#[derive(Debug, Serialize)]
pub struct Continuation {
    cursor: String,
    kind: Kind,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Matches,
    Older,
}

#[derive(Clone, Copy)]
pub(super) struct Cursor {
    from: usize,
    skip: usize,
    stamp: u64,
}

impl Cursor {
    pub(super) fn read(raw: &serde_json::Value) -> Result<Self, &'static str> {
        let value = raw
            .as_str()
            .filter(|s| {
                s.len() == 36
                    && s.bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            })
            .ok_or(INVALID_FILTERS)?;
        let from = usize::from_str_radix(&value[..16], 16).map_err(|_| INVALID_FILTERS)?;
        let skip = usize::from_str_radix(&value[16..20], 16).map_err(|_| INVALID_FILTERS)?;
        let stamp = u64::from_str_radix(&value[20..], 16).map_err(|_| INVALID_FILTERS)?;
        if (from == 0 && skip == 0) || skip >= SEARCH_MAX_SESSIONS_SCANNED {
            return Err(INVALID_FILTERS);
        }
        Ok(Self { from, skip, stamp })
    }
}

pub(super) struct Page {
    cursor: Option<Cursor>,
    total: usize,
    scope: u64,
}

impl Page {
    pub(super) fn new(
        policy: &SearchVisibility,
        query: &str,
        runtime: &opencode_tui::runtime::Runtime,
        workspace: Option<&str>,
        candidates: &[&SessionRecord],
        archives: &BTreeMap<Uuid, bool>,
        cancelled: &AtomicBool,
    ) -> Result<Self, String> {
        let mut state = STATE.build_hasher();
        let criteria = policy.criteria;
        (&runtime.workspace_key, &runtime.db_path).hash(&mut state);
        (
            query,
            workspace,
            criteria.range.since,
            criteria.range.until,
            criteria.updated_first,
            policy.show_archived,
            policy.show_hidden,
            &policy.pinned,
            &policy.hidden,
            &policy.archived,
            &policy.omitted,
        )
            .hash(&mut state);
        // Use the same ordered metadata we already loaded for project
        // membership, including rows not visited in this bounded pass.
        for row in candidates {
            check(cancelled)?;
            (
                row.id,
                row.created_at,
                row.updated_at,
                &row.workspace_path,
                &row.title,
                row.mode.as_str(),
                &row.model_id,
                archives.get(&row.id),
            )
                .hash(&mut state);
        }
        let page = Self {
            cursor: policy.cursor,
            total: candidates.len(),
            scope: state.finish(),
        };
        if let Some(cursor) = page.cursor {
            if cursor.from >= page.total
                || (cursor.skip == 0 && cursor.stamp != page.stamp(cursor.from, 0, 0))
            {
                return Err(STOPPED.into());
            }
        }
        Ok(page)
    }

    pub(super) fn offset(&self) -> usize {
        self.cursor.map_or(0, |cursor| cursor.from)
    }

    fn stamp(&self, from: usize, skip: usize, ranking: u64) -> u64 {
        STATE.hash_one((self.scope, from, skip, ranking))
    }

    fn next(&self, from: usize, skip: usize, ranking: u64) -> Continuation {
        let stamp = self.stamp(from, skip, ranking);
        Continuation {
            cursor: format!("{from:016x}{skip:04x}{stamp:016x}"),
            kind: if skip == 0 {
                Kind::Older
            } else {
                Kind::Matches
            },
        }
    }

    // Skip only after the full batch was rechecked, filtered and pinned.
    // A changed rank or a missing owner must not slide an unseen hit into
    // the portion we skip when returning the next group of matches.
    pub(super) fn select(
        &self,
        hits: &mut Vec<VisibleSearchHit>,
        limit: usize,
        scanned: usize,
    ) -> Result<Option<Continuation>, String> {
        let from = self.offset();
        let skip = self.cursor.map_or(0, |cursor| cursor.skip);
        let end = from
            .checked_add(scanned)
            .filter(|&n| n <= self.total)
            .ok_or(STOPPED)?;
        let mut order = STATE.build_hasher();
        end.hash(&mut order);
        for row in hits.iter() {
            (row.hit.session.id, row.hit.score, row.archived).hash(&mut order);
        }
        let ranking = order.finish();
        if let Some(cursor) = self.cursor {
            if skip > 0 && (skip >= hits.len() || cursor.stamp != self.stamp(from, skip, ranking)) {
                return Err(STOPPED.into());
            }
        }
        hits.drain(..skip);
        let next = if hits.len() > limit {
            Some(self.next(from, skip + limit, ranking))
        } else if scanned > 0 && end < self.total {
            Some(self.next(end, 0, 0))
        } else {
            None
        };
        hits.truncate(limit);
        Ok(next)
    }
}
