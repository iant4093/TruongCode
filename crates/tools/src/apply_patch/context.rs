//! Context patches use line anchors instead of numeric hunk positions.
//! Parsing is independent of disk access so the scheduler can lock move
//! destinations and the tool can authorize all paths before reading files.
use super::{join_text_lines, malformed, split_text_lines, Body, FileAction, FilePatch, TextLine};
use opencode_core::ToolError;

#[derive(Debug, Clone, Default)]
pub(super) struct Chunk {
    anchors: Vec<String>,
    lines: Vec<(char, String)>,
    eof: bool,
}

impl Chunk {
    pub(super) fn preview(&self, body: &mut crate::proposal::Preview) -> bool {
        for anchor in &self.anchors {
            if !body.row("@@ ", anchor) {
                return false;
            }
        }
        if self.anchors.is_empty() && !body.row("@@", "") {
            return false;
        }
        for (marker, line) in &self.lines {
            let prefix = match marker {
                '+' => "+ ",
                '-' => "- ",
                _ => "  ",
            };
            if !body.row(prefix, line) {
                return false;
            }
        }
        !self.eof || body.row("  ", "[end of file]")
    }
}

fn filename(name: &str) -> Result<String, ToolError> {
    let name = name.trim();
    if name.is_empty() || name.contains(char::is_control) {
        return Err(malformed("missing or invalid file name".into()));
    }
    Ok(name.to_owned())
}

pub(super) fn parse(patch: &str) -> Result<Vec<FilePatch>, ToolError> {
    let mut lines = patch.trim().lines().peekable();
    if lines.next() != Some("*** Begin Patch") {
        return Err(malformed("missing Begin Patch".into()));
    }
    let mut files = Vec::new();
    while let Some(header) = lines.next() {
        if header == "*** End Patch" {
            if files.is_empty() || lines.next().is_some() {
                return Err(malformed("empty patch or trailing text".into()));
            }
            return Ok(files);
        }
        let (action, path) = if let Some(path) = header.strip_prefix("*** Add File: ") {
            (FileAction::Create, filename(path)?)
        } else if let Some(path) = header.strip_prefix("*** Delete File: ") {
            (FileAction::Delete, filename(path)?)
        } else if let Some(path) = header.strip_prefix("*** Update File: ") {
            (FileAction::Modify, filename(path)?)
        } else {
            return Err(malformed(format!("unexpected patch header {header:?}")));
        };
        let move_to = if action == FileAction::Modify {
            lines
                .next_if(|line| line.starts_with("*** Move to: "))
                .and_then(|line| line.strip_prefix("*** Move to: "))
                .map(filename)
                .transpose()?
        } else {
            None
        };
        let mut chunks = Vec::new();
        let mut chunk = Chunk::default();
        let mut pending = false;
        while let Some(line) =
            lines.next_if(|line| !line.starts_with("*** ") || *line == "*** End of File")
        {
            if action == FileAction::Delete || chunk.eof {
                return Err(malformed(format!("unexpected line in {path}: {line:?}")));
            }
            if action == FileAction::Modify {
                if line == "*** End of File" {
                    if chunk.lines.is_empty() {
                        return Err(malformed(format!("missing lines before EOF in {path}")));
                    }
                    chunk.eof = true;
                    continue;
                }
                if line == "@@" || line.starts_with("@@ ") {
                    if !chunk.lines.is_empty() {
                        chunks.push(std::mem::take(&mut chunk));
                    }
                    if let Some(anchor) = line.strip_prefix("@@ ") {
                        chunk.anchors.push(anchor.to_owned());
                    }
                    pending = true;
                    continue;
                }
            }
            let (kind, text) = match line.as_bytes().first() {
                Some(b'+') => ('+', &line[1..]),
                Some(b'-' | b' ') if action == FileAction::Modify => {
                    (char::from(line.as_bytes()[0]), &line[1..])
                }
                _ => {
                    return Err(malformed(format!(
                        "expected prefixed line for {path}, got {line:?}"
                    )))
                }
            };
            chunk.lines.push((kind, text.into()));
            pending = false;
        }
        if !chunk.lines.is_empty() {
            chunks.push(chunk);
        }
        if pending
            || (action == FileAction::Modify && chunks.is_empty() && move_to.is_none())
            || chunks
                .iter()
                .any(|chunk| chunk.lines.iter().all(|(kind, _)| *kind == ' '))
        {
            return Err(malformed(format!("incomplete change in {path}")));
        }
        files.push(FilePatch {
            action,
            path,
            move_to,
            body: Body::Context(chunks),
        });
    }
    Err(malformed("missing End Patch".into()))
}

fn identity(text: &str) -> &str {
    text
}

fn locate(
    path: &str,
    source: &[TextLine],
    cursor: usize,
    old: &[&str],
    eof: bool,
) -> Result<usize, ToolError> {
    if old.is_empty() {
        return Ok(source.len());
    }
    let start = if eof {
        source.len().saturating_sub(old.len()).max(cursor)
    } else {
        cursor
    };
    // Prefer exact text. Only fall back to whitespace-tolerant matching if
    // no exact match exists. Never guess between indistinguishable edits.
    for normalize in [identity as fn(&str) -> &str, str::trim_end, str::trim] {
        let mut matches = source[start..]
            .windows(old.len())
            .enumerate()
            .filter(|(_, window)| {
                window
                    .iter()
                    .zip(old)
                    .all(|(line, want)| normalize(&line.text) == normalize(want))
            });
        if let Some((index, _)) = matches.next() {
            if matches.next().is_some() {
                return Err(ToolError::InvalidInput(format!(
                    "ambiguous context in {path}; include more surrounding lines or an @@ anchor"
                )));
            }
            return Ok(start + index);
        }
    }
    Err(ToolError::InvalidInput(format!(
        "context not found in {path}; re-read the file and retry"
    )))
}

pub(super) fn apply(path: &str, original: &str, chunks: &[Chunk]) -> Result<String, ToolError> {
    if chunks.is_empty() {
        return Ok(original.to_owned());
    }
    let (bom, text) = original
        .strip_prefix('\u{feff}')
        .map_or(("", original), |text| ("\u{feff}", text));
    let source = split_text_lines(text);
    let newline = source.first().map_or(
        "\n",
        |line| if line.ending == "\r\n" { "\r\n" } else { "\n" },
    );
    let mut cursor = 0;
    let mut result = Vec::new();
    for chunk in chunks {
        let mut after = cursor;
        for anchor in &chunk.anchors {
            after = locate(path, &source, after, &[anchor], false)? + 1;
        }
        let old: Vec<_> = chunk
            .lines
            .iter()
            .filter(|(kind, _)| *kind != '+')
            .map(|(_, line)| line.as_str())
            .collect();
        let start = locate(path, &source, after, &old, chunk.eof)?;
        result.extend_from_slice(&source[cursor..start]);
        cursor = start;
        for (kind, line) in &chunk.lines {
            match kind {
                '+' => {
                    if let Some(prev) = result.last_mut() {
                        if prev.ending.is_empty() {
                            prev.ending = newline.into();
                        }
                    }
                    result.push(TextLine {
                        text: line.clone(),
                        ending: newline.into(),
                    });
                }
                ' ' => {
                    result.push(source[cursor].clone());
                    cursor += 1;
                }
                _ => cursor += 1,
            }
        }
    }
    result.extend_from_slice(&source[cursor..]);
    if !text.is_empty() && !text.ends_with('\n') {
        if let Some(last) = result.last_mut() {
            last.ending.clear();
        }
    }
    Ok(format!("{bom}{}", join_text_lines(&result)))
}
