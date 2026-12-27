//! Fenced source keeps indentation, separators and trailing spaces. Prose
//! wrapping trims those bytes and can change the meaning of the example.
use super::{
    content_spans, highlight_code_lines, is_whitespace_unit, line_units, Line, Span, Style, Theme,
    Unit,
};

pub(super) fn render(
    code: &str,
    language: Option<&str>,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let (top, bar, bottom) = match width {
        1..=2 => ("╭", "", "╰"),
        3 => ("╭─", "│", "╰─"),
        4..=5 => ("╭─ ", "│ ", "╰─"),
        _ => ("  ╭─ ", "  │ ", "  ╰─"),
    };
    let open = Span::styled(top, theme.border_style());
    let room = width.saturating_sub(open.width());
    let label = language.unwrap_or("code");
    let mut header = vec![open];
    if room > 0 {
        header.push(Span::styled(
            super::truncate_display(label, room),
            Style::new().fg(theme.secondary),
        ));
    }
    // Tag this decoration for Find just as tables tag their own borders.
    // The same label in the first code row must remain a distinct hit.
    let mut out = vec![Line::from(header).left_aligned()];
    let gutter = Span::styled(bar, theme.muted_style());
    let available = width - gutter.width();
    for line in highlight_code_lines(code, language, theme) {
        let units = line_units(&line);
        let mut rest = &units[..];
        let mut carry = false;
        loop {
            let end = break_at(rest, available, carry);
            carry = end < rest.len()
                && !is_whitespace_unit(&rest[end - 1])
                && !is_whitespace_unit(&rest[end]);
            let mut spans = vec![gutter.clone()];
            if end == 1 && rest[0].width > available {
                // A one-cell viewport cannot display a wide glyph.
                spans.push(Span::styled("…", rest[0].style));
            } else {
                spans.extend(content_spans(&rest[..end]));
            }
            out.push(Line::from(spans).style(line.style));
            rest = &rest[end..];
            if rest.is_empty() {
                break;
            }
        }
    }
    out.push(Line::from(Span::styled(bottom, theme.border_style())));
    out
}

// A separator belongs to the text. Keep it on the first row if it
// fits, otherwise on the next. Never dedicate a row to a short indent
// just because the first token is longer than the viewport.
fn break_at(units: &[Unit], room: usize, carry: bool) -> usize {
    let mut used = 0;
    let mut boundary = None;
    let mut content = false;
    for (i, unit) in units.iter().enumerate() {
        let space = is_whitespace_unit(unit);
        if used + unit.width > room {
            if i == 0 {
                return 1;
            }
            if space {
                return i;
            }
            // After splitting an oversized token, prefer to leave the
            // remaining command together if it fits on a single next row.
            // This costs no extra line. Stop scanning after one row.
            if carry {
                if let Some(space) = units[..i].iter().position(is_whitespace_unit) {
                    if units[space + 1..]
                        .iter()
                        .try_fold(room, |left, u| left.checked_sub(u.width))
                        .is_some()
                    {
                        return space + 1;
                    }
                }
            }
            return boundary.unwrap_or(i);
        }
        used += unit.width;
        if space {
            if content {
                boundary = Some(i + 1);
            }
        } else {
            content = true;
        }
    }
    units.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rows(source: &str, language: Option<&str>, width: usize) -> Vec<String> {
        let lines = render(source, language, width, &Theme::default());
        for line in &lines {
            assert!(line.width() <= width, "{width}: {line:?}");
        }
        lines[1..lines.len() - 1]
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .skip(1)
                    .map(|s| s.content.as_ref())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn words_move_as_a_unit_without_eating_spaces_or_splitting_long_paths_too_early() {
        assert_eq!(
            rows("alpha beta gamma", Some("sh"), 16),
            ["alpha beta ", "gamma"]
        );
        assert_eq!(rows("alpha beta gamma", None, 14), ["alpha beta", " gamma"]);
        assert_eq!(rows("   1234567890 z", None, 12), ["   12345", "67890 z"]);
        assert_eq!(rows("a    b  ", Some("rs"), 8), ["a   ", " b  "]);
        assert_eq!(rows("\n   \n", None, 10), ["", "   ", ""]);
    }

    #[test]
    fn every_width_preserves_sanitized_code_graphemes_and_highlight_styles() {
        let theme = Theme::default();
        let source = super::super::sanitize("\tlet 文 = \"e\u{301} 👨‍👩‍👧‍👦 🐱\";   //   example  ");
        let raw = highlight_code_lines(&source, Some("rs"), &theme);
        let styled = |line: &Line<'_>| {
            line_units(line)
                .into_iter()
                .map(|u| (u.symbol, u.style))
                .collect::<Vec<_>>()
        };
        let tokens = styled(&raw[0]);
        assert!(tokens.windows(2).any(|pair| pair[0].1 != pair[1].1));
        for width in 2..=80 {
            assert_eq!(rows(&source, Some("rs"), width).concat(), source);
            let mut lines = render(&source, Some("rs"), width, &theme);
            let bottom = lines.len() - 1;
            let restored = lines[1..bottom]
                .iter_mut()
                .flat_map(|line| {
                    line.spans.remove(0);
                    styled(line)
                })
                .collect::<Vec<_>>();
            assert_eq!(restored, tokens, "at {width}");
        }
        assert_eq!(rows("🐱", Some("rust"), 1), ["…"]);
        assert_eq!(rows("abc", Some("a very long label"), 1), ["a", "b", "c"]);
    }

    #[test]
    fn top_level_and_list_replies_keep_their_command_tail_when_the_view_changes() {
        let command = format!(
            "STORY_ROOT=/{}/test.json STORY=example bun run dev:live",
            "a".repeat(63)
        );
        let fence = "\x60\x60\x60";
        let source=format!("Run\n\n{fence}sh\n{command}\n{fence}\n\n1. Then in a list\n\n   {fence}sh\n   {command}\n   {fence}\n\nDone.");
        for width in [80, 42, 96] {
            let lines = super::super::render_markdown(&source, width, &Theme::default());
            let text = lines.iter().map(ToString::to_string).collect::<Vec<_>>();
            assert_eq!(
                text.iter()
                    .filter(|row| row.contains("STORY=example bun run dev:live"))
                    .count(),
                2,
                "{text:?}"
            );
            assert!(text.last().unwrap().ends_with("Done."));
            assert!(lines.iter().all(|row| row.width() <= width));
        }
    }
}
