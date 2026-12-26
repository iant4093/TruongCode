//! Account for parallel readers while a step is still in flight. Limiting a
//! single tool result cannot bound a large batch of independent image reads.
use super::super::truncate::{preview, MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};
use super::CallOutcome;
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

pub(super) const PARALLEL_READERS: usize = 8;

pub(super) fn needs_slot(tool: &dyn crate::Tool) -> bool {
    // Ordinary MCP invocations already queue on the mutation lock.
    // Never give those waiters the slots needed by independent reads.
    tool.is_read_only()
        && matches!(
            tool.name(),
            "read" | "read_mcp_resource" | "webfetch" | "websearch"
        )
}

// Account for encoded bytes while outcomes await persistence. This leaves
// room for 16 MiB of images plus both 6 MiB live file allowances in base64.
// Tool-specific validation and per-turn limits still apply independently.
const MAX_MEDIA: usize = 40 * 1024 * 1024;

pub(super) struct Batch {
    rows: BTreeMap<usize, CallOutcome>,
    bytes: usize,
    limit: usize,
    // Once a payload cannot fit, no later call may fill the gap. Otherwise
    // a late first completion could change which files are sent to a model.
    first_omitted: usize,
}

impl Batch {
    pub(super) fn new() -> Self {
        Self {
            rows: BTreeMap::new(),
            bytes: 0,
            limit: MAX_MEDIA,
            first_omitted: usize::MAX,
        }
    }

    pub(super) fn record(&mut self, index: usize, mut row: CallOutcome) {
        let size = media_size(&row);
        if size > 0 && index >= self.first_omitted {
            omit(&mut row);
        } else {
            self.bytes += size;
        }
        self.rows.insert(index, row);
        if self.bytes <= self.limit {
            return;
        }
        // Charge a whole result or omit its media together. Walk backwards
        // only over previously unvisited rows, always favoring earlier calls.
        for (&position, row) in self.rows.range_mut(..self.first_omitted).rev() {
            let size = media_size(row);
            if size == 0 {
                continue;
            }
            self.bytes -= size;
            self.first_omitted = position;
            omit(row);
            if self.bytes <= self.limit {
                break;
            }
        }
    }

    pub(super) fn into_order(self) -> Vec<CallOutcome> {
        self.rows.into_values().collect()
    }
}

fn media_size(row: &CallOutcome) -> usize {
    row.images
        .iter()
        .map(|item| item.data.len())
        .chain(row.documents.iter().map(|item| item.data.len()))
        .chain(row.recordings.iter().map(|item| item.data.len()))
        .sum()
}

fn omit(row: &mut CallOutcome) {
    row.images.clear();
    row.documents.clear();
    row.recordings.clear();
    row.truncated = true;
    const NOTICE: &str = "[Tool media omitted from this step. Request fewer files at once.]";
    if row.output.len() + NOTICE.len() + 1 > MAX_TOOL_OUTPUT_BYTES
        || row.output.split('\n').count() >= MAX_TOOL_OUTPUT_LINES
    {
        row.output = preview(&row.output, NOTICE);
    } else {
        if !row.output.is_empty() && !row.output.ends_with('\n') {
            row.output.push('\n');
        }
        row.output.push_str(NOTICE);
    }
}
