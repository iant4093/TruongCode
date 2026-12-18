//! Bounded plain-text pages of a completed, session-owned shell log.
use opencode_core::agent::{MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};
use opencode_core::background_shells::ShellEntry;
use opencode_core::{ToolContext, ToolError, ToolOutput};
use serde_json::json;
use std::sync::Arc;

use super::BashOutputArgs;

const MAX_ROWS: usize = MAX_TOOL_OUTPUT_LINES - 1;
const BODY_BYTES: usize = MAX_TOOL_OUTPUT_BYTES - 128;

pub(super) struct Page {
    offset: usize,
    column: usize,
    limit: usize,
}

impl Page {
    pub fn parse(args: &BashOutputArgs) -> Result<Option<Self>, ToolError> {
        let Some(offset) = args.offset else {
            if args.column.is_some() || args.limit.is_some() {
                return Err(ToolError::InvalidInput(
                    "Log column and limit require offset".into(),
                ));
            }
            return Ok(None);
        };
        if args.shell_id == "list" || args.wait_ms.is_some() || args.max_bytes.is_some() {
            return Err(ToolError::InvalidInput(
                "Use offset with one shell ID, without wait_ms or max_bytes".into(),
            ));
        }
        let column = args.column.unwrap_or(1);
        let limit = args.limit.unwrap_or(MAX_ROWS);
        if offset == 0 || column == 0 || limit == 0 {
            return Err(ToolError::InvalidInput(
                "Log offset, column and limit must be positive".into(),
            ));
        }
        Ok(Some(Self {
            offset,
            column,
            limit: limit.min(MAX_ROWS),
        }))
    }

    pub async fn read(
        self,
        entry: Arc<ShellEntry>,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        if entry.status().is_running() {
            return Err(ToolError::InvalidInput("Log pages require a completed shell. Omit offset for the live tail or use bash_wait.".into()));
        }
        let cancel = ctx.cancel.clone();
        let worker = tokio::task::spawn_blocking(move || {
            if cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            let Some((bytes, digest)) = entry
                .read_retained_log()
                .map_err(|_| ToolError::Io("Could not read the retained shell log.".into()))?
            else {
                return Err(ToolError::NotFound(
                    "No retained log for this shell. Omit offset for its in-memory tail.".into(),
                ));
            };
            if blake3::hash(&bytes).as_bytes() != &digest {
                return Err(ToolError::InvalidInput(
                    "The retained log changed after capture. Omit offset for the in-memory tail."
                        .into(),
                ));
            }
            if cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            // Decoding may join parts of a secret separated by an ANSI
            // sequence. Redact the complete plain text before any slicing.
            let text = entry.redact_text(&super::decode_output(&bytes));
            self.render(entry.id(), &text)
        });
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
            result = worker => result.map_err(|_|ToolError::Other("Log reader interrupted".into()))?,
        }
    }

    fn render(&self, id: &str, text: &str) -> Result<ToolOutput, ToolError> {
        let mut lines = text.lines().skip(self.offset - 1).peekable();
        let mut content = String::new();
        let mut next_offset = self.offset;
        let mut next_column = 1;
        for row in 0..self.limit {
            let Some(&line) = lines.peek() else { break };
            let from = if row == 0 { self.column } else { 1 };
            let line = if from == 1 {
                line
            } else {
                let index = line
                    .char_indices()
                    .nth(from - 1)
                    .ok_or_else(|| {
                        ToolError::InvalidInput("column is past the end of this log line".into())
                    })?
                    .0;
                &line[index..]
            };
            let remaining = BODY_BYTES - content.len();
            if line.len() + 1 > remaining {
                // Continue at the first unreturned line. Split only if the
                // line would not fit on a fresh page, even on its own.
                if row == 0 {
                    let end = line.floor_char_boundary(remaining - 1);
                    content.push_str(&line[..end]);
                    content.push('\n');
                    next_column = from + line[..end].chars().count();
                }
                break;
            }
            lines.next();
            content.push_str(line);
            content.push('\n');
            next_offset += 1;
        }
        let mut result = ToolOutput::text(content);
        result.metadata = json!({"shell_id":id, "offset":self.offset,"column":self.column});
        if result.content.is_empty() {
            result.content = "[End of retained shell log]".into();
        } else if next_column > 1 || lines.peek().is_some() {
            result.content.push_str(&format!(
                "[Continue bash_output shell_id={id} offset={next_offset} column={next_column}]\n"
            ));
            result.truncated = true;
            result.metadata["next_offset"] = json!(next_offset);
            result.metadata["next_column"] = json!(next_column);
        }
        Ok(result)
    }
}
