//! Plain terminal output for untrusted stream deltas, labels and diagnostics.
//! JSON and transcript persistence deliberately bypass these display filters.

use std::borrow::Cow;

fn unsafe_char(ch: char) -> bool {
    ch.is_control()
        || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Filter individual scalars so an escape split across two deltas is inert.
/// Keep tabs and line breaks in code, but never allow carriage-return rewrites.
pub(super) fn prose(text: &str) -> Cow<'_, str> {
    let keep = |ch: char| !unsafe_char(ch) || matches!(ch, '\n' | '\t');
    if text.chars().all(keep) {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.chars().filter(|ch| keep(*ch)).collect())
    }
}

/// A table cell, filename, tool label or status must occupy a single line.
pub(super) fn label(text: &str) -> Cow<'_, str> {
    if text.chars().any(unsafe_char) {
        Cow::Owned(text.replace(unsafe_char, " "))
    } else {
        Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_escapes_and_bidi_marks_never_reach_human_output() {
        let pieces = ["λ\t\n\u{1b}", "[31mred\r", "x\u{9b}\u{7}\u{202e}🙂"];
        let shown: String = pieces.iter().map(|part| prose(part)).collect();
        assert_eq!(shown, "λ\t\n[31mredx🙂");
        assert_eq!(label("file\nrow\t\u{1b}more\u{2028}"), "file row  more ");
        assert!(matches!(prose("plain\ntext"), Cow::Borrowed(_)));
    }
}
