//! Project server output onto the authorized document. Never forward a raw
//! URI, description, command or server error. All positions are one-based
//! UTF-16 offsets. The server must not override the local path or contents.
use serde::Serialize;
use serde_json::Value;

const MAX_ROWS: usize = 128;
const MAX_VISITS: usize = 512;
const MAX_DEPTH: usize = 16;
const MAX_NAME: usize = 192;
const MAX_COLUMN: usize = 8192;

/// Failures safe to surface to the user and the model.
#[derive(Clone, Copy, PartialEq, Eq, Debug, thiserror::Error)]
pub enum NavigationError {
    #[error("No configured language server supports this operation for the file.")]
    Unsupported,
    #[error("The configured language server is unavailable.")]
    Unavailable,
    #[error("Use a readable UTF-8 workspace file of at most 2 MiB.")]
    Document,
    #[error("The file changed during the lookup. Retry using the latest contents.")]
    Changed,
    #[error("The language server did not respond in time.")]
    Timeout,
    #[error("The language server could not complete the lookup.")]
    Request,
    #[error("Use a valid one-based line and UTF-16 character in this file.")]
    Position,
    #[error("Use query only for workspaceSymbol, with at most 512 UTF-8 bytes and no control characters.")]
    Query,
    #[error("The language server returned an invalid response.")]
    Invalid,
}

/// Document symbols in source/server traversal order.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct DocumentOutline {
    pub symbols: Vec<DocumentSymbol>,
    /// Also true when an unsafe or malformed entry was omitted.
    pub truncated: bool,
}

/// A symbol from the requested file, never a cross-document jump target.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct DocumentSymbol {
    pub name: String,
    pub kind: &'static str,
    pub depth: usize,
    pub line: usize,
    pub column: usize,
    pub end_line: usize,
}

const KINDS: [&str; 26] = [
    "file",
    "module",
    "namespace",
    "package",
    "class",
    "method",
    "property",
    "field",
    "constructor",
    "enum",
    "interface",
    "function",
    "variable",
    "constant",
    "string",
    "number",
    "boolean",
    "array",
    "object",
    "key",
    "null",
    "enum_member",
    "struct",
    "event",
    "operator",
    "type_parameter",
];

pub(super) fn unsafe_character(c: char) -> bool {
    c.is_control()
        || matches!(c,'\u{061c}' | '\u{200b}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

pub(super) fn symbol_label(row: &Value) -> Option<(&str, &'static str)> {
    let raw = row.get("name")?.as_str()?;
    if raw.len() > MAX_NAME
        || raw.trim().is_empty()
        || raw.chars().any(unsafe_character)
        || raw.contains("://")
    {
        return None;
    }
    let kind = usize::try_from(row.get("kind")?.as_u64()?).ok()?;
    let kind = *KINDS.get(kind.checked_sub(1)?)?;
    Some((raw.trim(), kind))
}

pub(super) type Position = (usize, usize);
pub(super) type Range = (Position, Position);

pub(super) struct Source<'a> {
    text: &'a str,
    // At most 2 MiB of UTF-8, so every start fits in a u32.
    starts: Vec<u32>,
}

impl<'a> Source<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        let starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| (i + 1) as u32))
            .collect();
        Self { text, starts }
    }

    fn position(&self, value: &Value) -> Option<Position> {
        let line = usize::try_from(value.get("line")?.as_u64()?).ok()?;
        let col = usize::try_from(value.get("character")?.as_u64()?).ok()?;
        self.valid_position((line, col)).then_some((line, col))
    }

    pub(super) fn valid_position(&self, (line, col): Position) -> bool {
        let Some(&offset) = self.starts.get(line) else {
            return false;
        };
        let start = offset as usize;
        let end = self
            .starts
            .get(line + 1)
            .map_or(self.text.len(), |offset| *offset as usize - 1);
        let Some(raw) = self.text.get(start..end) else {
            return false;
        };
        let text = raw.strip_suffix('\r').unwrap_or(raw);
        // Do not split a surrogate pair. Bound work on a single huge line.
        if col > MAX_COLUMN || col > text.len() {
            return false;
        }
        let mut offset = 0;
        for ch in text.chars() {
            if offset >= col {
                break;
            }
            offset += ch.len_utf16();
        }
        offset == col
    }

    pub(super) fn range(&self, value: &Value) -> Option<Range> {
        let start = self.position(value.get("start")?)?;
        let end = self.position(value.get("end")?)?;
        (start <= end).then_some((start, end))
    }

    fn symbol(
        &self,
        row: &Value,
        uri: &str,
        depth: usize,
        parent: Option<Range>,
    ) -> Option<(DocumentSymbol, Range)> {
        let (name, kind) = symbol_label(row)?;
        let (range, selection) = if let Some(location) = row.get("location") {
            // SymbolInformation. Match only the URI supplied by this client,
            // without even resolving a path selected by the language server.
            if parent.is_some()
                || location.get("uri")?.as_str()? != uri
                || row.get("children").is_some()
            {
                return None;
            }
            let range = self.range(location.get("range")?)?;
            (range, range)
        } else {
            (
                self.range(row.get("range")?)?,
                self.range(row.get("selectionRange")?)?,
            )
        };
        if range.0 > selection.0
            || range.1 < selection.1
            || parent.is_some_and(|outer| range.0 < outer.0 || range.1 > outer.1)
        {
            return None;
        }
        let ((line, column), _) = selection;
        let (_, (end, end_column)) = range;
        let end_line = if end_column == 0 && end > line {
            end
        } else {
            end + 1
        };
        Some((
            DocumentSymbol {
                name: name.to_owned(),
                kind,
                depth,
                line: line + 1,
                column: column + 1,
                end_line,
            },
            range,
        ))
    }
}

struct Collector<'a> {
    source: Source<'a>,
    uri: &'a str,
    visits: usize,
    output: DocumentOutline,
}

impl Collector<'_> {
    fn add(&mut self, rows: &[Value], depth: usize, parent: Option<Range>) {
        for row in rows {
            if self.output.symbols.len() >= MAX_ROWS
                || self.visits >= MAX_VISITS
                || depth > MAX_DEPTH
            {
                self.output.truncated = true;
                return;
            }
            self.visits += 1;
            let Some((item, range)) = self.source.symbol(row, self.uri, depth, parent) else {
                self.output.truncated = true;
                continue;
            };
            self.output.symbols.push(item);
            match row.get("children") {
                Some(Value::Array(children)) => self.add(children, depth + 1, Some(range)),
                None | Some(Value::Null) => (),
                _ => self.output.truncated = true,
            }
        }
    }
}

pub(super) fn outline(
    result: &Value,
    uri: &str,
    content: &str,
) -> Result<DocumentOutline, NavigationError> {
    if result.is_null() {
        return Ok(DocumentOutline::default());
    }
    let rows = result.as_array().ok_or(NavigationError::Invalid)?;
    let mut collector = Collector {
        source: Source::new(content),
        uri,
        visits: 0,
        output: DocumentOutline::default(),
    };
    collector.add(rows, 0, None);
    Ok(collector.output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(column: usize) -> Value {
        let range = json!({"start":{"line":0,"character":column},"end":{"line":0,"character":4}});
        json!({"kind":12,"name":"ok","range":range,"selectionRange":range})
    }

    #[test]
    fn utf16_columns_crlf_nested_ranges_and_oversize_results_are_checked() {
        let text = "🌲ok\r\n";
        let mut unsafe_name = row(2);
        unsafe_name["name"] = json!("x\u{202e}secret");
        let mut outside = row(2);
        outside["selectionRange"]["end"]["line"] = json!(2);
        let mut inside = row(2);
        inside["children"] = json!([row(0), row(2)]);
        let result = json!([row(1), unsafe_name, outside, inside]);
        let list = outline(&result, "uri", text).unwrap();
        assert!(list.truncated);
        assert_eq!(list.symbols.len(), 2);
        assert_eq!(list.symbols[0].column, 3);
        assert_eq!(list.symbols[1].depth, 1);
        assert!(!serde_json::to_string(&list).unwrap().contains("secret"));
        let large = Value::Array(vec![row(2); MAX_ROWS + 1]);
        let list = outline(&large, "uri", text).unwrap();
        assert_eq!(list.symbols.len(), MAX_ROWS);
        assert!(list.truncated);
        assert_eq!(
            outline(&json!(null), "uri", text).unwrap(),
            DocumentOutline::default()
        );
        assert_eq!(
            outline(&json!({}), "uri", text),
            Err(NavigationError::Invalid)
        );
    }
}
