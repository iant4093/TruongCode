//! PDF page selection and bounded model-facing output. Page numbers are
//! absolute, 1-based document positions even when reading past page 200.
use opencode_core::agent::{MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};
use opencode_core::ToolError;

#[derive(Debug, Clone, Copy)]
pub(super) struct PageRange {
    pub first: usize,
    pub last: Option<usize>,
    pub character: usize,
}

fn invalid() -> ToolError {
    ToolError::InvalidInput(
        "Use pages for a PDF page or inclusive range, e.g. \"3\", \"3-7\" or \"201-\". Pages start at 1.".into()
    )
}

fn number(value: &str) -> Result<usize, ToolError> {
    let value = value.trim();
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    value
        .parse::<u32>()
        .ok()
        .filter(|n| *n > 0)
        .map(|n| n as usize)
        .ok_or_else(invalid)
}

impl PageRange {
    pub fn parse(pages: Option<&str>, character: Option<usize>) -> Result<Option<Self>, ToolError> {
        if character == Some(0) || (character.is_some() && pages.is_none()) {
            return Err(ToolError::InvalidInput(
                "page_char requires PDF pages and a positive character position.".into(),
            ));
        }
        let Some(pages) = pages else { return Ok(None) };
        let (first, last) = match pages.trim().split_once('-') {
            Some((start, end)) => (
                number(start)?,
                (!end.is_empty()).then(|| number(end)).transpose()?,
            ),
            None => {
                let n = number(pages)?;
                (n, Some(n))
            }
        };
        if last.is_some_and(|end| end < first) {
            return Err(invalid());
        }
        Ok(Some(Self {
            first,
            last,
            character: character.unwrap_or(1),
        }))
    }
}

#[derive(Debug)]
pub(super) struct Continuation {
    pub pages: String,
    pub character: usize,
}

impl Continuation {
    pub fn new(page: usize, end: usize, character: usize) -> Self {
        let pages = if page == end {
            page.to_string()
        } else {
            format!("{page}-{end}")
        };
        Self { pages, character }
    }

    pub fn hint(&self) -> String {
        let position = if self.character > 1 {
            format!(" and page_char={}", self.character)
        } else {
            String::new()
        };
        format!("[Continue with pages=\"{}\"{position}]", self.pages)
    }
}

/// Reserve space for truncation, ignored-offset and continuation notes. Prefer
/// whole pages. A single oversized page can still be read over several calls.
pub(super) struct Budget {
    bytes: usize,
    lines: usize,
}

impl Budget {
    pub fn new() -> Self {
        Self {
            bytes: MAX_TOOL_OUTPUT_BYTES - 512,
            lines: MAX_TOOL_OUTPUT_LINES - 8,
        }
    }

    /// Return the prefix length in bytes, or None to start a fresh result.
    pub fn accept(&mut self, text: &str, first: bool) -> Option<usize> {
        // Allow for a blank separator, page header and final newline.
        let bytes = self.bytes.checked_sub(32)?;
        let lines = self.lines.checked_sub(3)?;
        let mut end = text.floor_char_boundary(bytes.min(text.len()));
        if let Some((index, _)) = text[..end].match_indices('\n').nth(lines) {
            end = index;
        }
        if end < text.len() && !first {
            return None;
        }
        self.bytes = bytes - end;
        self.lines = lines - text[..end].matches('\n').count();
        Some(end)
    }
}
