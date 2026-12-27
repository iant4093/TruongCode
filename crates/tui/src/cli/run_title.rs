//! Only an explicitly empty --title requests a name from the positional
//! prompt. This path runs before merging any redirected input or attachments.
use opencode_integrations::config::ConfigPaths;
use ratatui::{style::Style, text::Span};

use super::{display, runtime, CliError};

const LIMIT: usize = 50;

fn unavailable() -> CliError {
    CliError::Message(
        "Cannot derive a safe --title. Give a positional prompt or specify a title explicitly."
            .into(),
    )
}

pub(super) fn derive(paths: &ConfigPaths, prompt: &str) -> Result<String, CliError> {
    let allowed = runtime::reference_text_check(paths).ok_or_else(unavailable)?;
    checked(prompt, &allowed)
}

fn checked(prompt: &str, allowed: &dyn Fn(&str) -> bool) -> Result<String, CliError> {
    // Check the source before normalization or clipping could expose a fragment.
    if !allowed(prompt) {
        return Err(unavailable());
    }
    let line = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if display::label(&line) != line || (line != prompt && !allowed(&line)) {
        return Err(unavailable());
    }
    // Use the OpenCode UTF-16 budget but keep the final grapheme whole.
    let mut units = 0;
    let mut title = String::new();
    for part in Span::raw(&line).styled_graphemes(Style::default()) {
        units += part.symbol.encode_utf16().count();
        if units > LIMIT {
            break;
        }
        title.push_str(part.symbol);
    }
    title.truncate(title.trim_end().len());
    if super::stdin::is_blank(&title) || Span::raw(&title).width() == 0 {
        return Err(unavailable());
    }
    if units > LIMIT {
        title.push_str("...");
    }
    if !allowed(&title) {
        return Err(unavailable());
    }
    Ok(title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_auto_title_preserves_complete_graphemes_at_the_utf16_edge() {
        let prefix = "x".repeat(48);
        let title = |text: &str| checked(text, &|_| true).unwrap();
        assert_eq!(title(" \n First\t  two   words "), "First two words");
        assert_eq!(title(&format!("{prefix}界a")), format!("{prefix}界a"));
        assert_eq!(title(&format!("{prefix}🙂")), format!("{prefix}🙂"));
        assert_eq!(title(&format!("{prefix}🙂x")), format!("{prefix}🙂..."));
        for suffix in ["🙂", "e\u{301}", "👩‍💻"] {
            assert_eq!(
                title(&format!("{prefix}x{suffix}")),
                format!("{prefix}x...")
            );
        }
        assert_eq!(title(&format!("{prefix} 🧑‍🧑‍🧒")), format!("{prefix}..."));
    }

    #[test]
    fn explicit_auto_title_checks_the_entire_source_normalized_line_and_display_value() {
        let long = format!("{}private", "x".repeat(49));
        let denied = |text: &str| {
            !text.contains("private") && !text.contains("a b") && !text.contains("end...")
        };
        for bad in [
            "",
            "   ",
            "\u{feff}",
            "ok\u{202e}BAD",
            "a\tb",
            &long,
            &format!("{}end plus", "y".repeat(47)),
            &format!("a{}", "\u{301}".repeat(51)),
        ] {
            assert!(checked(bad, &denied).is_err());
        }
    }
}
