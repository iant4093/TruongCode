//! A snapshot of the in-memory ring only. Filter before taking the visible
//! suffix to avoid exposing partial credentials when a window cuts a match.
use crate::tui::{
    editor::{sensitive_line, ProtectedValues},
    fork_picker::unsafe_character,
    state::jobs::Tail,
};
use opencode_core::background_shells::ShellEntry;
use ratatui::{style::Style, text::Span};

// The command inspection, expanded tabs and verified clipboard page keep
// their smaller byte budgets. The private viewer counts UTF-16 code units.
const REVIEW_UNITS: usize = 64 * 1024;
const MAX_BYTES: usize = 16 * 1024;
const MAX_ROWS: usize = 256;

/// Only cut the oldest already-filtered row. Ratatui's grapheme iterator
/// keeps combining marks, emoji sequences and flags attached to their base.
fn suffix_start(line: &str, units: usize, bytes: usize) -> usize {
    let mut excess = line.encode_utf16().count().saturating_sub(units);
    let first = line.len().saturating_sub(bytes);
    if excess == 0 && first == 0 {
        return 0;
    }
    let mut start = 0;
    for grapheme in Span::raw(line).styled_graphemes(Style::new()) {
        start += grapheme.symbol.len();
        excess = excess.saturating_sub(grapheme.symbol.encode_utf16().count());
        if start >= first && excess == 0 {
            break;
        }
    }
    start
}

pub(super) fn read(entry: &ShellEntry, protected: &ProtectedValues) -> Tail {
    let finished = entry.status().is_finished();
    let snapshot = entry.review_output();
    let mut bytes = snapshot.bytes;
    let mut earlier = snapshot.truncated;
    // Describe the raw line boundary, not the redactor's lookahead.
    // Filtering may withhold additional bytes and entire lines.
    let pending_line = !finished && bytes.last().is_some_and(|&b| b != b'\n');
    let mut clipped = earlier;
    let filters = [entry.redactor(), Some(protected.output_redactor())];
    // A prefix may have been evicted from the raw ring. Exclude the first
    // row past the longest possible overlap, even with a short requested view.
    if clipped {
        let overlap = filters
            .iter()
            .flatten()
            .map(|r| r.max_needle_len())
            .max()
            .unwrap_or_default();
        let skip = bytes
            .iter()
            .enumerate()
            .skip(overlap)
            .find(|(_, b)| **b == b'\n')
            .map_or(bytes.len(), |(i, _)| i + 1);
        bytes.drain(..skip);
    }
    for filter in filters.iter().flatten() {
        let mut stream = filter.streaming();
        let mut cleaned = stream.push_bytes(&bytes);
        if finished {
            cleaned.extend(stream.finish());
        }
        clipped |= cleaned != bytes;
        bytes = cleaned;
    }
    // Unfinished lines can contain a credential prefix or part of a
    // command argument, including short values below the redactor threshold.
    if !finished && !bytes.is_empty() && !bytes.ends_with(b"\n") {
        bytes.truncate(bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1));
        clipped = true;
    }
    let text = String::from_utf8_lossy(&bytes);
    let command = entry.command().trim();
    let command_safe = command.len() <= MAX_BYTES;
    let words = if command_safe { command } else { "" }.replace(['\\', '\'', '"'], "");
    let arguments = words
        .split_whitespace()
        .enumerate()
        .filter(|(i, w)| *i > 0 || w.contains('='))
        .flat_map(|(_, word)| word.split(['=', ';', '|', '(', ')', '&']))
        .filter(|word| !word.is_empty())
        .take(257)
        .collect::<Vec<_>>();
    let mut remaining = REVIEW_UNITS;
    let mut shown_bytes = 0usize;
    let mut lines = Vec::new();
    for line in text.lines().rev() {
        if lines.len() >= MAX_ROWS {
            earlier = true;
            clipped = true;
            break;
        }
        let safe = line.replace('\t', "    ");
        let expanded = safe.len() != line.len();
        let private = !command_safe
            || arguments.len() > 256
            || (!command.is_empty() && line.contains(command))
            || arguments.iter().any(|word| {
                if word.len() >= 3 {
                    line.contains(word)
                } else {
                    line.split(|ch: char| !ch.is_alphanumeric())
                        .any(|part| part == *word)
                }
            })
            || sensitive_line(line)
            || protected.contains_diff_value(line)
            || (expanded
                && (protected.contains_diff_value(&safe)
                    || sensitive_line(&safe)
                    || filters
                        .iter()
                        .flatten()
                        .any(|filter| filter.redact(&safe) != safe)))
            || line.chars().any(|c| {
                unsafe_character(c)
                    || matches!(c, '\u{200b}' | '\u{2060}'..='\u{206f}' | '\u{fffd}')
            });
        let displayed = if private {
            clipped = true;
            "[line hidden]".to_owned()
        } else {
            safe
        };
        // Check every original line before taking a suffix. In particular,
        // dropping a leading argument or header must not reveal the value.
        let newline = usize::from(!lines.is_empty());
        let bytes = if expanded && !private {
            MAX_BYTES.saturating_sub(shown_bytes + newline)
        } else {
            usize::MAX
        };
        let Some(units) = remaining.checked_sub(newline) else {
            earlier = true;
            clipped = true;
            break;
        };
        let start = suffix_start(&displayed, units, bytes);
        if start > 0 {
            earlier = true;
            clipped = true;
            if !private && start < displayed.len() {
                lines.push(displayed[start..].to_owned());
            }
            break;
        }
        remaining = units - displayed.encode_utf16().count();
        shown_bytes += displayed.len() + newline;
        lines.push(displayed);
    }
    let captured = !lines.is_empty();
    if !captured {
        lines.push(
            if clipped {
                "No safe complete output in this window."
            } else {
                "No output captured yet."
            }
            .into(),
        );
    }
    lines.reverse();
    Tail {
        captured,
        earlier,
        pending_line,
        lines: lines.into(),
        clipped,
    }
}

/// Check the final, wrapped display text independently of the raw output.
/// Soft wrapping can create new line boundaries and credential matches.
pub(super) fn verify_copy(
    text: &str,
    entry: &ShellEntry,
    protected: &ProtectedValues,
) -> Result<(), &'static str> {
    if text.trim().is_empty()
        || text.len() > MAX_BYTES + MAX_ROWS
        || text.chars().any(|c| unsafe_character(c) || c == '\t')
        || protected.contains_diff_value(text)
        || protected.output_redactor().redact(text) != text
        || entry
            .redactor()
            .is_some_and(|filter| filter.redact(text) != text)
    {
        return Err("Could not verify the output page. Nothing copied.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn completed(text: &str) -> ShellEntry {
        use opencode_core::background_shells::{ShellCompletion, ShellStatus};
        let entry = ShellEntry::new(Uuid::new_v4(), ".", "demo", None);
        entry.append_output(text.as_bytes());
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: opencode_core::now_millis(),
        });
        entry
    }

    #[test]
    fn review_starts_after_an_entire_emoji_at_the_utf16_limit() {
        let protected = ProtectedValues::from_values(Vec::new());
        let rest = vec!["x".repeat(1023); 64].join("\n");
        assert_eq!(rest.len(), REVIEW_UNITS - 1);
        for prefix in ["😀", "y\u{301}", "🧑‍💻", "🇻🇳"] {
            let tail = read(&completed(&format!("{prefix}{rest}")), &protected);
            assert!(tail.captured && tail.clipped);
            assert_eq!(tail.lines.len(), 64);
            assert_eq!(tail.lines.join("\n"), rest);
        }

        let exact = "界".repeat(REVIEW_UNITS);
        let entry = completed(&exact);
        let tail = read(&entry, &protected);
        assert!(tail.captured && !tail.clipped);
        assert_eq!(tail.lines.as_ref(), [exact.as_str()]);
        assert!(verify_copy(&exact, &entry, &protected).is_err());
    }

    #[test]
    fn review_keeps_the_complete_safe_suffix_of_one_line_but_never_a_partial_private_line() {
        let protected = ProtectedValues::from_values(vec!["multi\nsecondpart".into()]);
        let end = "z".repeat(REVIEW_UNITS);
        let entry = completed(&format!("old{end}"));
        let tail = read(&entry, &protected);
        assert!(tail.captured && tail.clipped);
        assert_eq!(tail.lines.as_ref(), [end.as_str()]);
        for header in [
            "API_KEY: ",
            "Bearer ",
            "secondpart ",
            "\u{1b}[31m",
            "demo ",
            "api-key=",
        ] {
            let entry = completed(&format!("{header}{end}\npublic"));
            let tail = read(&entry, &protected);
            assert!(tail.clipped);
            assert_eq!(tail.lines.as_ref(), ["[line hidden]", "public"]);
        }

        let entry = ShellEntry::new(Uuid::new_v4(), ".", "demo --input opaque", None);
        entry.append_output(format!("opaque {end}\nconcealed\tvalue\nvisible\n{end}").as_bytes());
        entry.set_redaction_values(vec!["concealed    value".into()]);
        let tail = read(&entry, &protected);
        assert!(tail.clipped);
        assert_eq!(
            tail.lines.as_ref(),
            ["[line hidden]", "[line hidden]", "visible"]
        );
    }

    #[test]
    fn review_drops_evicted_prefixes_even_when_the_suffix_seems_safe() {
        let protected = ProtectedValues::from_values(vec!["opaque-credential".into()]);
        let long = "x".repeat(REVIEW_UNITS * 4);
        let entry = completed(&format!("password={long}unsafe_tail"));
        let tail = read(&entry, &protected);
        assert!(tail.clipped && !tail.captured);
        assert!(!tail.lines.join("").contains("unsafe_tail"));
        let entry = completed(&format!("{long}\nvisible only"));
        let tail = read(&entry, &protected);
        assert!(tail.clipped && tail.captured);
        assert_eq!(tail.lines.as_ref(), ["visible only"]);
    }

    #[test]
    fn jobs_output_omits_multiline_credential_fragments_and_verifies_the_wrapped_page() {
        let entry = ShellEntry::new(Uuid::new_v4(), ".", "demo", None);
        let protected = ProtectedValues::from_values(vec![
            "firstpiece\nsecondpiece".into(),
            "opaque-value".into(),
        ]);
        entry.append_output(b"start\nfirstpiece\nunrelated\nsecondpiece\n");
        let tail = read(&entry, &protected);
        assert_eq!(
            tail.lines.as_ref(),
            ["start", "[line hidden]", "unrelated", "[line hidden]"]
        );
        for unsafe_text in [
            "firstpiece",
            "secondpiece",
            "opaque-value",
            "b3BhcXVlLXZhbHVl",
            "unsafe\u{1b}[2J",
            "hidden\u{202e}control",
        ] {
            assert!(verify_copy(unsafe_text, &entry, &protected).is_err());
        }
        assert!(verify_copy("start\nunrelated", &entry, &protected).is_ok());
    }

    #[test]
    fn jobs_output_filters_before_clipping_and_bounds_expansion_and_unfinished_rows() {
        let entry = ShellEntry::new(Uuid::new_v4(), ".", "demo --key=private'Value' 42", None);
        let protected = ProtectedValues::from_values(vec!["sensitive-secret".into(), "abc".into()]);
        let mut payload = String::from("gone\n");
        payload.push_str(&"row\n".repeat(18000));
        payload.push_str("hello\nabc\nprivateValue\nid: 42\nAuthorization: Bearer NEW\n");
        payload
            .push_str("API_KEY=outside\nhttps://login:pass@example.net\nabc\u{1b}]2;owned\u{7}\n");
        payload.push_str("sensitive-sec");
        entry.append_output(payload.as_bytes());
        let tail = read(&entry, &protected);
        let all = tail.lines.join("\n");
        assert!(tail.clipped && all.contains("hello") && all.contains("[line hidden]"));
        assert!(tail.lines.len() <= MAX_ROWS && all.len() <= MAX_BYTES);
        for private in [
            "gone",
            "abc",
            "privateValue",
            "42",
            "NEW",
            "outside",
            "pass",
            "owned",
            "sensitive",
        ] {
            assert!(!all.contains(private), "{private}");
        }
        entry.append_output(b"ret\n");
        entry.append_output(&"\t\t\t\n".repeat(1800).into_bytes());
        entry.append_output(b"last\n");
        let tail = read(&entry, &protected);
        let all = tail.lines.join("\n");
        assert!(tail.clipped && tail.lines.len() == MAX_ROWS && all.ends_with("last"));
        assert!(!all.contains("ret") && !all.contains('\t'));
        entry.append_output(
            "\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\n"
                .repeat(300)
                .as_bytes(),
        );
        entry.append_output(b"end\n");
        let all = read(&entry, &protected).lines.join("\n");
        assert!(all.ends_with("end") && all.len() <= MAX_BYTES);
    }
}
