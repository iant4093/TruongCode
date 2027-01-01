//! Match in the same LF view the reader shows, but replace on the original
//! bytes. The source cursor and the match cursor each advance only forward.
use super::{file_io, hints::Hints, lines, BLOCK_ANCHOR_MIN_SIMILARITY};
use opencode_core::tool::ToolError;
use similar::TextDiff;
use std::borrow::Cow;
use std::collections::VecDeque;
use tokio_util::sync::CancellationToken;

pub(crate) fn fold(ch: char) -> char {
    match ch {
        '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => '\'',
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' => '"',
        '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}'
        | '\u{2212}' => '-',
        '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
        other => other,
    }
}

pub(super) fn normalize_for_match(text: &str) -> String {
    text.chars().map(fold).collect()
}

fn normalized(text: &str) -> Cow<'_, str> {
    if text.is_ascii() || !text.chars().any(|ch| fold(ch) != ch) {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(normalize_for_match(text))
    }
}

fn match_view(text: &str, endings_only: bool) -> Cow<'_, str> {
    if endings_only || !text.contains("\r\n") {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.replace("\r\n", "\n"))
    }
}

struct Edits<'a> {
    source: &'a str,
    replacement: &'a str,
    cancel: &'a CancellationToken,
    replace_all: bool,
    endings_only: bool,
    file_ending: &'static str,
    count: usize,
    output: String,
    cursor: usize,
    position: usize,
    exact_offsets: bool,
    folded_offsets: bool,
    view_offset: usize,
    hints: &'a mut Hints,
}

impl Edits<'_> {
    fn check(&self) -> Result<(), ToolError> {
        if self.cancel.is_cancelled() {
            Err(ToolError::Cancelled)
        } else {
            Ok(())
        }
    }

    // Folding keeps the number of characters, not the number of UTF-8
    // bytes. Count each CRLF pair as a single LF in both search tiers.
    fn original(&mut self, offset: usize, folded: bool) -> Result<usize, ToolError> {
        let aligned = if folded {
            self.folded_offsets
        } else {
            self.exact_offsets
        };
        if aligned {
            return Ok(offset);
        }
        while self.view_offset < offset {
            let tail = &self.source[self.position..];
            if tail.starts_with("\r\n") {
                self.position += 2;
                self.view_offset += 1;
            } else if let Some(ch) = tail.chars().next() {
                self.position += ch.len_utf8();
                self.view_offset += if folded {
                    fold(ch).len_utf8()
                } else {
                    ch.len_utf8()
                };
            } else {
                break;
            }
        }
        if self.view_offset != offset {
            return Err(ToolError::Other("Invalid edit boundary".into()));
        }
        Ok(self.position)
    }

    fn found(
        &mut self,
        view: &str,
        start: usize,
        end: usize,
        folded: bool,
    ) -> Result<(), ToolError> {
        self.check()?;
        self.count += 1;
        if !self.replace_all {
            self.hints.found(view, start, end);
        }
        if self.count > 1 && !self.replace_all {
            return Ok(());
        }
        let start = self.original(start, folded)?;
        let end = self.original(end, folded)?;
        let between = self
            .source
            .get(self.cursor..start)
            .ok_or_else(|| ToolError::Other("Overlapping edit ranges".into()))?;
        let region = self
            .source
            .get(start..end)
            .ok_or_else(|| ToolError::Other("Invalid edit range".into()))?;
        file_io::check_file_size(
            self.output
                .len()
                .saturating_add(between.len())
                .saturating_add(self.replacement.len()),
        )?;
        self.output.push_str(between);
        if self.endings_only {
            self.output.push_str(self.replacement);
        } else {
            lines::append(&mut self.output, region, self.replacement, self.file_ending)?;
        }
        file_io::check_file_size(self.output.len())?;
        self.cursor = end;
        Ok(())
    }

    fn substrings(&mut self, view: &str, needle: &str, folded: bool) -> Result<(), ToolError> {
        if needle.is_empty() || !view.contains(needle) {
            return Ok(());
        }
        if self.replace_all && self.replacement.len() > needle.len() && !self.endings_only {
            // Reject a replace-all expansion before allocating its output.
            file_io::check_file_size(
                self.replacement
                    .len()
                    .saturating_mul(view.matches(needle).count()),
            )?;
        }
        if self.endings_only && needle.starts_with('\n') {
            // Skipping the LF of CRLF must not skip the next possible match.
            let mut cursor = 0;
            while let Some(index) = view[cursor..].find(needle) {
                let start = cursor + index;
                if view[..start].ends_with('\r') {
                    cursor = start + 1;
                } else {
                    cursor = start + needle.len();
                    self.found(view, start, cursor, folded)?;
                }
            }
        } else {
            for (start, _) in view.match_indices(needle) {
                self.found(view, start, start + needle.len(), folded)?;
            }
        }
        Ok(())
    }
}

// Bound the sliding window by the requested context, not the size of the
// source. Large exact edits do not need this window.
const WINDOW_LINES: usize = 100_000;
fn smaller_context() -> ToolError {
    ToolError::InvalidInput("This fallback is too large. Use a shorter exact old_string.".into())
}

/// Prefix links avoid retrying the entire requested block at every repeated
/// line. Starts are kept only for the most recent pattern-sized window.
fn trimmed(view: &str, needle: &str, edits: &mut Edits<'_>) -> Result<(), ToolError> {
    let expected: Vec<_> = needle
        .split_inclusive('\n')
        .map(str::trim)
        .take(WINDOW_LINES + 1)
        .collect();
    if expected.len() > WINDOW_LINES {
        return Err(smaller_context());
    }
    if expected.is_empty() {
        return Ok(());
    }
    let mut prefix = vec![0; expected.len()];
    let advance = |mut state: usize, text: &str, links: &[usize]| {
        while state > 0 && expected[state] != text {
            state = links[state - 1];
        }
        state + usize::from(expected[state] == text)
    };
    for i in 1..expected.len() {
        prefix[i] = advance(prefix[i - 1], expected[i], &prefix);
    }
    let newline = needle.ends_with('\n');
    let mut starts = VecDeque::with_capacity(expected.len());
    let mut matched = 0;
    let mut end = 0;
    for line in view.split_inclusive('\n') {
        edits.check()?;
        if starts.len() == expected.len() {
            starts.pop_front();
        }
        starts.push_back(end);
        end += line.len();
        matched = advance(matched, line.trim(), &prefix);
        if matched == expected.len() {
            if !newline || line.ends_with('\n') {
                let stop = end - usize::from(!newline && line.ends_with('\n'));
                edits.found(view, starts[0], stop, true)?;
            }
            matched = 0;
        }
    }
    Ok(())
}

fn anchored(view: &str, needle: &str, edits: &mut Edits<'_>) -> Result<(), ToolError> {
    let mut count = 0;
    let mut anchors = needle
        .split_inclusive('\n')
        .enumerate()
        .filter_map(|(index, line)| {
            count += 1;
            let line = line.trim();
            (!line.is_empty()).then_some((index, line))
        });
    let Some((first, left)) = anchors.next() else {
        return Ok(());
    };
    let (last, right) = anchors.last().unwrap_or((first, left));
    if count > WINDOW_LINES {
        return Err(smaller_context());
    }
    if count < 2 {
        return Ok(());
    }
    let left = normalized(left);
    let right = normalized(right);
    let newline = needle.ends_with('\n');
    let mut lines = VecDeque::with_capacity(count);
    let mut cursor = 0;
    let mut next = 0;
    // Never select a candidate from an incomplete search. Exceeding the
    // character comparison budget refuses the edit, including replace-all.
    let mut remaining = 64 * 1024 * 1024usize;
    for line in view.split_inclusive('\n') {
        edits.check()?;
        if lines.len() == count {
            lines.pop_front();
        }
        lines.push_back((cursor, line));
        cursor += line.len();
        if lines.len() < count
            || lines[0].0 < next
            || (newline && !line.ends_with('\n'))
            || normalized(lines[first].1.trim()) != left
            || normalized(lines[last].1.trim()) != right
        {
            continue;
        }
        let start = lines[0].0;
        let end = cursor - usize::from(!newline && line.ends_with('\n'));
        let candidate = &view[start..end];
        if needle.len().max(candidate.len()) > 128 * 1024 {
            return Err(smaller_context());
        }
        remaining = remaining
            .checked_sub(needle.len().saturating_mul(candidate.len()))
            .ok_or_else(smaller_context)?;
        if TextDiff::from_chars(needle, candidate).ratio() >= BLOCK_ANCHOR_MIN_SIMILARITY {
            edits.found(view, start, end, false)?;
            next = end;
        }
    }
    Ok(())
}

pub(super) fn replace_in_source(
    source: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
    display: &str,
    cancel: &CancellationToken,
    hints: &mut Hints,
) -> Result<(String, usize), ToolError> {
    if cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    file_io::check_file_size(old_string.len())?;
    file_io::check_file_size(new_string.len())?;
    let endings_only = old_string
        .bytes()
        .filter(|&b| b != b'\r')
        .eq(new_string.bytes().filter(|&b| b != b'\r'));
    let view = match_view(source, endings_only);
    let needle = match_view(old_string, endings_only);
    let replacement = match_view(new_string, endings_only);
    let (file_ending, _) = lines::ending(source, "\n");
    let mut edits = Edits {
        source,
        replacement: &replacement,
        cancel,
        replace_all,
        endings_only,
        file_ending,
        exact_offsets: view.len() == source.len(),
        folded_offsets: false,
        count: 0,
        output: String::new(),
        cursor: 0,
        position: 0,
        view_offset: 0,
        hints,
    };
    edits.substrings(&view, &needle, false)?;
    if !endings_only && edits.count == 0 {
        edits.check()?;
        let folded = normalized(&view);
        let pattern = normalized(&needle);
        edits.folded_offsets = folded.len() == source.len();
        if matches!(folded, Cow::Owned(_)) || matches!(pattern, Cow::Owned(_)) {
            edits.substrings(&folded, &pattern, true)?;
        }
        if edits.count == 0 {
            trimmed(&folded, &pattern, &mut edits)?;
        }
        if edits.count == 0 {
            anchored(&view, &needle, &mut edits)?;
        }
    }
    edits.check()?;
    if edits.count == 0 {
        // Never quote nearby source. Only the workspace reader's confirmed
        // page can contribute line numbers to a failed edit.
        let hint = if replacement.trim().chars().nth(19).is_some()
            && normalized(&view).contains(normalized(&replacement).as_ref())
        {
            ". The file already contains new_string, so this edit may already be applied."
        } else {
            ""
        };
        if hint.is_empty() && !endings_only {
            edits.hints.miss(&view, &needle, cancel);
        }
        let requirement = if endings_only {
            "line-ending conversions require an exact byte match"
        } else {
            "it must match the file text exactly, with equivalent punctuation, after trimming each line, or as a sufficiently similar anchored block"
        };
        return Err(ToolError::InvalidInput(format!(
            "Could not find old_string in {display}; {requirement}{hint}"
        )));
    }

    if edits.count > 1 && !replace_all {
        edits.hints.ambiguous();
        return Err(ToolError::InvalidInput(format!(
            "Found {} matches for old_string in {display}; add more surrounding context to make \
             old_string unique, or set replace_all to true to replace every occurrence",
            edits.count
        )));
    }
    let rest = &source[edits.cursor..];
    file_io::check_file_size(edits.output.len().saturating_add(rest.len()))?;
    edits.output.push_str(rest);
    Ok((edits.output, edits.count))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replace(source: &str, old: &str, new: &str) -> Result<(String, usize), ToolError> {
        replace_in_source(
            source,
            old,
            new,
            true,
            "fixture",
            &CancellationToken::new(),
            &mut Hints::default(),
        )
    }

    #[test]
    fn folded_offsets_map_both_directions_across_multibyte_input() {
        for first in ["", "🚀\r\n", "\u{00a0}−\r\n🙂 “hi”\n"] {
            for old in [r#""a""#, "“a”"] {
                let found = if old.starts_with('"') {
                    "“a”"
                } else {
                    r#""a""#
                };
                let source = format!("{first}before {found}\r\né{found}\nend");
                let search = format!("{old}\né{old}");
                assert_eq!(
                    replace(&source, &search, "‘b’\n終").unwrap(),
                    (format!("{first}before ‘b’\r\n終\nend"), 1)
                );
            }
        }
    }

    #[test]
    fn repeated_trimmed_lines_use_earliest_nonoverlapping_ranges_and_restore_endings() {
        let mut text = " a  \r\n".repeat(90_000);
        text.push_str(" z \r\nrest");
        let old = format!("{}z\n", "a\n".repeat(4_000));
        let expected = format!("{}updated\r\nrest", " a  \r\n".repeat(86_000));
        assert_eq!(replace(&text, &old, "updated\n").unwrap(), (expected, 1));
        assert_eq!(
            replace(" a \n a \n a \n a \n", "a\na\n", "ok\n").unwrap(),
            ("ok\nok\n".into(), 2)
        );
    }

    #[test]
    fn dense_exact_replacements_and_pure_newline_edits_keep_correct_counts() {
        assert_eq!(
            replace(&"x".repeat(200_000), "x", "").unwrap(),
            (String::new(), 200_000)
        );
        assert_eq!(
            replace("\r\n\n\n", "\n\n", "\r\n\r\n").unwrap(),
            ("\r\n\r\n\r\n".into(), 1)
        );
        assert!(replace("’\r\n", "'\r\n", "'\n").is_err());
    }

    #[test]
    fn cancelled_search_fails_before_building_an_output_or_returning_a_hint() {
        let token = CancellationToken::new();
        token.cancel();
        assert!(matches!(
            replace_in_source(
                "note",
                "n",
                "x",
                true,
                "file",
                &token,
                &mut Hints::default()
            ),
            Err(ToolError::Cancelled)
        ));
    }
}
