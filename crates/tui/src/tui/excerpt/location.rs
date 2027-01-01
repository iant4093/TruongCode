//! Position aliases for an interactive, whole-line workspace review.
//! Named references and direct CLI requests retain their own grammar.
use super::Lines;

fn number(value: &str) -> Option<u32> {
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok().filter(|n| *n > 0)
}

pub(super) fn point(value: &str, separator: char) -> Option<Lines> {
    let line = match value.split_once(separator) {
        Some((line, column)) => {
            number(column)?;
            number(line)?
        }
        None => number(value)?,
    };
    Lines::bounded(line, line)
}

pub(super) fn anchor(value: &str) -> Option<Lines> {
    match value.split_once("-L") {
        Some((start, end)) => Lines::bounded(number(start)?, number(end)?),
        None => point(value, 'C'),
    }
}
