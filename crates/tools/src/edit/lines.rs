//! Line-ending selection after a match has been mapped back to source bytes.

use similar::{capture_diff_slices_by_key, Algorithm};

use super::normalize_for_match;

/// Return the dominant ending (using the fallback for ties), and whether
/// there are both LF and CRLF lines to align.
pub(super) fn ending(text: &str, fallback: &'static str) -> (&'static str, bool) {
    let crlf = text.matches("\r\n").count();
    let bare = text.matches('\n').count() - crlf;
    let dominant = match crlf.cmp(&bare) {
        std::cmp::Ordering::Less => "\n",
        std::cmp::Ordering::Greater => "\r\n",
        std::cmp::Ordering::Equal => fallback,
    };
    (dominant, crlf > 0 && bare > 0)
}

pub(super) fn append(
    output: &mut String,
    region: &str,
    replacement: &str,
    file_ending: &'static str,
) {
    if !replacement.contains('\n') {
        output.push_str(replacement);
        return;
    }
    let (fallback, mixed) = ending(region, file_ending);
    if !mixed {
        if fallback == "\n" {
            output.push_str(replacement);
        } else {
            output.push_str(&replacement.replace('\n', fallback));
        }
        return;
    }

    // Align retained lines before pairing up changed lines. This keeps an
    // insertion or deletion from shifting every following line's terminator.
    let before: Vec<_> = region.split_inclusive('\n').collect();
    let after: Vec<_> = replacement.split_inclusive('\n').collect();
    let ops = capture_diff_slices_by_key(Algorithm::Myers, &before, &after, |line| {
        normalize_for_match(line.trim_end())
    });
    for op in ops {
        let mut original = op.old_range();
        for index in op.new_range() {
            let line = after[index];
            let Some(text) = line.strip_suffix('\n') else {
                output.push_str(line);
                continue;
            };
            let ending = match original.next().map(|i| before[i]) {
                Some(old) if old.ends_with("\r\n") => "\r\n",
                Some(old) if old.ends_with('\n') => "\n",
                _ => fallback,
            };
            output.push_str(text);
            output.push_str(ending);
        }
    }
}
