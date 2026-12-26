//! A label is literal display text. No HTML, directives, link targets,
//! entity decoding, escape processing or inline Markdown.
use ratatui::{style::Style, text::Span};

pub(super) fn safe_source(text: &str) -> bool {
    if text.lines().flat_map(str::chars).any(|ch| {
        ch.is_control() && ch != '\t'
            || matches!(ch, '\u{ad}' | '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    }) {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    ![
        "%%{",
        "//",
        "http:",
        "https:",
        "ftp:",
        "javascript:",
        "vbscript:",
        "data:",
        "mailto:",
        "file:",
        "www.",
        "url(",
    ]
    .iter()
    .any(|token| lower.contains(token))
}

pub(super) fn identifier<'a>(input: &mut &'a str) -> Option<&'a str> {
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = input.as_bytes();
    if !word(*bytes.first()?) {
        return None;
    }
    let mut n = 1;
    while let Some(&b) = bytes.get(n) {
        if !(word(b) || b == b'-' && bytes.get(n + 1).is_some_and(|next| word(*next))) {
            break;
        }
        n += 1;
    }
    if n > 64 {
        return None;
    }
    let (name, rest) = input.split_at(n);
    *input = rest.trim_start();
    Some(name)
}

pub(super) fn label(value: &str) -> Option<String> {
    let value = value.trim();
    let quoted = value.starts_with('"');
    let text = if quoted {
        value.strip_prefix('"')?.strip_suffix('"')?
    } else {
        value
    };
    if text.trim().is_empty()
        || text.len() > 192
        || text.contains(['<', '>', '"', '\\', '|', ';', '\t', '\u{60}'])
        || text.contains("%%")
        || text.contains("](")
        || Span::raw(text)
            .styled_graphemes(Style::new())
            .any(|part| Span::raw(part.symbol).width() == 0)
    {
        return None;
    }
    Some(text.to_owned())
}
