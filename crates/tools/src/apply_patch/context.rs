//! Context patches use line anchors instead of numeric hunk positions.
//! Parsing is independent of disk access so the scheduler can lock move
//! destinations and the tool can authorize all paths before reading files.
use super::{join_text_lines, malformed, split_text_lines, Body, FileAction, FilePatch, TextLine};
use opencode_core::ToolError;
use std::borrow::Cow;
use unicode_normalization::UnicodeNormalization;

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
    if name.trim().is_empty() || name.contains(char::is_control) {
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

fn normalized(text: &str) -> Cow<'_, str> {
    let text = text.trim();
    if text.is_ascii() {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.nfc().map(crate::edit::fold_punctuation).collect())
    }
}

// Match whole lines. The prefix table lets a repeated or overlapping
// context reuse earlier comparisons without normalizing each window.
fn advance(pattern: &[Cow<'_, str>], prefix: &[usize], mut count: usize, line: &str) -> usize {
    loop {
        if pattern[count] == line {
            return count + 1;
        }
        if count == 0 {
            return 0;
        }
        count = prefix[count - 1];
    }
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
    // Weaker tiers cannot make a stronger match ambiguous. Use the
    // normalized view only to find offsets, never for writing context.
    let tiers: [fn(&str) -> Cow<'_, str>; 4] = [
        |s| Cow::Borrowed(s),
        |s| Cow::Borrowed(s.trim_end()),
        |s| Cow::Borrowed(s.trim()),
        normalized,
    ];
    for view in tiers {
        let pattern: Vec<_> = old.iter().map(|s| view(s)).collect();
        let mut prefix = vec![0; pattern.len()];
        for i in 1..pattern.len() {
            prefix[i] = advance(&pattern, &prefix, prefix[i - 1], &pattern[i]);
        }
        let mut count = 0;
        let mut found = None;
        for (i, line) in source[start..].iter().enumerate() {
            count = advance(&pattern, &prefix, count, &view(&line.text));
            if count == pattern.len() {
                if found.is_some() {
                    return Err(ToolError::InvalidInput(format!(
                        "ambiguous context in {path}; include more surrounding lines or an @@ anchor"
                    )));
                }
                found = Some(start + i + 1 - count);
                count = prefix[count - 1];
            }
        }
        if let Some(index) = found {
            return Ok(index);
        }
    }
    Err(ToolError::InvalidInput(format!(
        "context not found in {path}; re-read the file and retry"
    )))
}

// Context patches use normalized line text. Pick a separator next to
// the insertion, skipping a possible unterminated last line. Each
// replacement still takes its own endings from the matched source run.
fn nearby_ending(source: &[TextLine], start: usize) -> &'static str {
    let (left, right) = source.split_at(start);
    match left
        .iter()
        .rev()
        .chain(right)
        .find(|line| !line.ending.is_empty())
    {
        Some(line) if line.ending == "\r\n" => "\r\n",
        _ => "\n",
    }
}

fn copy_lines(out: &mut String, lines: &[TextLine]) {
    for line in lines {
        out.push_str(&line.text);
        out.push_str(&line.ending);
    }
}

pub(super) fn apply(path: &str, original: &str, chunks: &[Chunk]) -> Result<String, ToolError> {
    if chunks.is_empty() {
        return Ok(original.to_owned());
    }
    let (bom, text) = original
        .strip_prefix('\u{feff}')
        .map_or(("", original), |text| ("\u{feff}", text));
    let source = split_text_lines(text);
    let mut cursor = 0;
    let mut result = String::with_capacity(original.len());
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
        copy_lines(&mut result, &source[cursor..start]);
        cursor = start;
        // Never align across a context line. It is a byte-for-byte copy
        // even when the patch matched with trimmed whitespace.
        for run in chunk
            .lines
            .chunk_by(|(a, _), (b, _)| (*a == ' ') == (*b == ' '))
        {
            if run[0].0 == ' ' {
                let end = cursor + run.len();
                copy_lines(&mut result, &source[cursor..end]);
                cursor = end;
                continue;
            }
            let begin = cursor;
            let mut added = String::new();
            for (kind, line) in run {
                if *kind == '-' {
                    cursor += 1;
                } else {
                    added.push_str(line);
                    added.push('\n');
                }
            }
            if added.is_empty() {
                continue;
            }
            let fallback = nearby_ending(&source, begin);
            if !result.is_empty() && !result.ends_with('\n') {
                result.push_str(fallback);
            }
            let removed = join_text_lines(&source[begin..cursor]);
            crate::edit::lines::append(&mut result, &removed, &added, fallback)?;
        }
    }
    copy_lines(&mut result, &source[cursor..]);
    if !text.is_empty() && !text.ends_with('\n') && result.ends_with('\n') {
        result.pop();
        if result.ends_with('\r') {
            result.pop();
        }
    }
    Ok(format!("{bom}{result}"))
}
