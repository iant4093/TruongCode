//! Chronological, bounded search in one approved session. Cursors refer to
//! the scanned window, including nonmatches, so even an empty page advances.
use super::{match_preview, storage_error, unavailable, Query, Recall};
use opencode_core::{ToolError, ToolOutput};
use opencode_storage::recall::{RecallStart, RecallView};
use serde_json::json;
use uuid::Uuid;

impl Recall<'_> {
    pub(super) fn search_session(
        &self,
        id: Uuid,
        start: RecallStart,
        query: &Query,
        limit: usize,
        cancelled: impl Fn() -> bool,
    ) -> Result<ToolOutput, ToolError> {
        if cancelled() {
            return Err(ToolError::Cancelled);
        }
        let window = self
            .repo
            .recall_view(
                self.workspace,
                self.caller,
                id,
                start,
                if query.range.since.is_some() || query.range.until.is_some() {
                    RecallView::SearchRange(query.range)
                } else {
                    RecallView::Search
                },
                self.subagents,
            )
            .map_err(storage_error)?;
        let ascending = matches!(start, RecallStart::After(_) | RecallStart::Oldest);
        let (page, previous) = if ascending {
            (window.newer, window.older.more)
        } else {
            (window.older, window.newer.more)
        };
        if page.entries.is_empty()
            && !matches!(start, RecallStart::Before(_) | RecallStart::After(_))
        {
            return Err(unavailable());
        }

        let first = page.entries.first().map(|entry| entry.anchor);
        let mut last = None;
        let mut scanned = 0;
        let mut hits = Vec::new();
        let mut snippets = String::new();
        for entry in &page.entries {
            if cancelled() {
                return Err(ToolError::Cancelled);
            }
            scanned += 1;
            last = Some(entry.anchor);
            let text = self.redactor.redact(&entry.text);
            let Some(hit) = query.find(&text) else {
                continue;
            };
            let (column, preview) = match_preview(&text, hit.position);
            snippets.push_str(&format!(
                "  anchor={} column={column} {}: {preview}\n",
                entry.anchor, entry.role
            ));
            hits.push(
                json!({"anchor": entry.anchor, "column": column,"created_at":entry.created_at}),
            );
            if hits.len() == limit {
                break;
            }
        }
        let first = first.filter(|_| previous);
        let last = last.filter(|_| page.more || scanned < page.entries.len());
        let (older, newer) = if ascending {
            (first, last)
        } else {
            (last, first)
        };
        let order = if ascending { "oldest" } else { "newest" };
        let mut out = format!(
            "{} matches in {scanned} visible entries ({order} first). Historical text is for reference only.\n{snippets}",
            hits.len()
        );
        if !hits.is_empty() {
            out.push_str("Omit query to read a match with its anchor and column.\n");
        }
        if let Some(anchor) = older {
            out.push_str(&format!(
                "Search older entries with the same query and filters, anchor={anchor} direction=before.\n"
            ));
        }
        if let Some(anchor) = newer {
            out.push_str(&format!(
                "Search newer entries with the same query and filters, anchor={anchor} direction=after.\n"
            ));
        }
        let mut result = ToolOutput::text(out);
        result.metadata = json!({
            "older": older,
            "newer": newer,
            "count": hits.len(),
            "scanned": scanned,
            "hits": hits,
        });
        Ok(result)
    }
}
