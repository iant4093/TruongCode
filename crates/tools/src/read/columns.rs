//! A single redacted line, in bounded UTF-8 windows. The normal reader
//! still verifies and hashes every byte before the caller can use a window.
use opencode_core::{
    agent::MAX_TOOL_OUTPUT_BYTES,
    secret_redaction::{Redactor, StreamingRedactor},
    ToolError, ToolOutput,
};
use serde_json::json;

// Leave room for the prefix, continuation and nested directory guidance.
// A later guidance pass must never replace a column cursor with a line offset.
const BYTES: usize = MAX_TOOL_OUTPUT_BYTES / 2;

pub(super) fn invalid() -> ToolError {
    ToolError::InvalidInput("A text excerpt needs a file, a nonzero line offset, a positive column and limit 1 or no limit.".into())
}

pub(super) struct Window {
    stream: StreamingRedactor,
    page: Page,
    pending_cr: bool,
}

struct Page {
    column: usize,
    skip: usize,
    text: String,
    more: bool,
}

impl Page {
    fn consume(&mut self, bytes: &[u8]) -> Result<(), ToolError> {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| ToolError::Other("Cannot prepare a text excerpt safely.".into()))?;
        for ch in text.chars() {
            if self.skip > 0 {
                self.skip -= 1;
            } else if self.text.len() + ch.len_utf8() <= BYTES {
                self.text.push(ch);
            } else {
                self.more = true;
                break;
            }
        }
        Ok(())
    }
}

impl Window {
    pub(super) fn new(column: usize, redactor: &Redactor) -> Self {
        Self {
            stream: redactor.streaming(),
            page: Page {
                column,
                skip: column - 1,
                text: String::new(),
                more: false,
            },
            pending_cr: false,
        }
    }

    /// The file reader supplies complete UTF-8, split at LF or a buffer
    /// boundary. Only strip CR if it belongs to a CRLF, even across reads.
    pub(super) fn feed(&mut self, part: &str) -> Result<(), ToolError> {
        if self.page.more {
            return Ok(());
        }
        if self.pending_cr && part != "\n" {
            self.page.consume(&self.stream.push_bytes(b"\r"))?;
        }
        let text = part.strip_suffix('\n').unwrap_or(part);
        self.pending_cr = text.ends_with('\r') && !part.ends_with('\n');
        let body = text.strip_suffix('\r').unwrap_or(text);
        if !body.is_empty() && !self.page.more {
            self.page
                .consume(&self.stream.push_bytes(body.as_bytes()))?;
        }
        Ok(())
    }

    pub(super) fn finish(
        mut self,
        path: &str,
        line: usize,
        total: usize,
    ) -> Result<ToolOutput, ToolError> {
        let page = &mut self.page;
        if self.pending_cr && !page.more {
            page.consume(&self.stream.push_bytes(b"\r"))?;
        }
        if !page.more {
            page.consume(&self.stream.finish())?;
        }
        if line > total || page.skip > 0 || page.column > 1 && page.text.is_empty() {
            return Err(ToolError::InvalidInput("Line or column is past the end of the requested text. Use column=1 to start the line.".into()));
        }

        let column = page.column;
        let shown = page.text.chars().count();
        let mut result = ToolOutput::text(format!("{line}: {}\n", page.text));
        result.metadata = json!({
            "path":path,"offset":line,"limit":1,"column":column,
            "columns_returned":shown,"total_lines":total,
            "lines_returned":1,"lines_omitted":0,"truncated":page.more
        });
        if page.more {
            let next = column.checked_add(shown).ok_or_else(invalid)?;
            result.content.push_str(&format!(
                "[Line {line} from column {column}. Continue with offset={line} column={next}]\n"
            ));
            result.metadata["next_column"] = json!(next);
            result.truncated = true;
        } else {
            result.content.push_str(&format!(
                "[End of line {line} from column {column}. {total} lines total.]\n"
            ));
        }
        Ok(result)
    }
}
