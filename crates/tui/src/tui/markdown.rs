//! Terminal Markdown, syntax highlighting and unified-diff rendering.
//!
//! The renderer is intentionally self-contained and width-aware: every helper
//! takes the available column count and returns already-wrapped
//! [`ratatui::text::Line`] values, so the transcript renderer can scroll by
//! logical line without relying on Ratatui's own wrapping. This also makes the
//! helpers deterministic to test with no terminal attached.
//!
//! Supported Markdown subset: ATX headings, unordered/ordered lists,
//! blockquotes, horizontal rules, pipe tables, fenced code blocks (`syntect` highlighting
//! with a language token), inline code, bold, italic, strikethrough and links.
//! Fences tagged `diff` / `patch` are rendered as colored unified diffs.
//!
//! All input text passes through [`sanitize`] first: tabs expand to four
//! spaces, `\r` is dropped and control characters (including ANSI escapes that
//! a tool may have printed) are removed before anything reaches the terminal
//! buffer.

mod diagram;
#[cfg(test)]
mod diagram_tests;
mod fence;
mod math;
mod references;
pub(super) mod table;

use std::sync::OnceLock;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, ThemeSet};
use syntect::parsing::SyntaxSet;

use crate::tui::display::DiffWrap;
use crate::tui::theme::Theme;

/// How overflow beyond the available width is handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrapMode {
    /// Break at whitespace when possible (`hello world` never splits a word
    /// unless that word alone is wider than the line).
    Word,
    /// Break at the exact column; used for diff lines so the `+`/`-`
    /// column stays meaningful.
    Hard,
}

/// Strip terminal control characters, normalize `\r`, and expand tabs.
///
/// Newlines survive so block structure is preserved. ANSI escape sequences
/// become harmless literal text without their ESC byte (`ESC [ 31 m` -> `[31m`)
/// rather than reaching the terminal.
pub fn sanitize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            '\r' => {}
            other if other.is_control() => {}
            other => out.push(other),
        }
    }
    out
}

/// Display width of one character in terminal cells.
pub fn char_display_width(ch: char) -> usize {
    if ch.is_ascii() {
        if ch.is_ascii_control() {
            0
        } else {
            1
        }
    } else {
        Span::raw(ch.to_string()).width()
    }
}

/// Truncate `text` to at most `max` display columns, appending `…` when cut.
pub fn truncate_display(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if Span::raw(text).width() <= max {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0usize;
    // Clip at the same cluster boundaries as the renderer. Ratatui
    // excludes newlines from styled_graphemes, so keep them explicitly.
    'rows: for (index, row) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        for cluster in Span::raw(row).styled_graphemes(Style::new()) {
            let width = unit_width(cluster.symbol);
            if used + width + 1 > max {
                break 'rows;
            }
            out.push_str(cluster.symbol);
            used += width;
        }
    }
    out.push('…');
    out
}

#[derive(Debug, Clone)]
struct Unit {
    symbol: String,
    style: Style,
    width: usize,
}

fn unit_width(symbol: &str) -> usize {
    if symbol.is_ascii() {
        if symbol.chars().all(|ch| !ch.is_control()) {
            1
        } else {
            0
        }
    } else {
        Span::raw(symbol).width()
    }
}

/// Byte ranges for one sanitized line of code or path text. Preserve
/// every space, including indentation and the word separator at a break.
/// An oversized grapheme gets its own row so a caller can refuse to clip it.
pub(super) fn wrap_ranges(text: &str, width: usize, mode: WrapMode) -> Vec<std::ops::Range<usize>> {
    let width = width.max(1);
    let mut ranges = Vec::new();
    let (mut start, mut end, mut columns) = (0, 0, 0);
    let mut word = None;
    for grapheme in Span::raw(text).styled_graphemes(Style::new()) {
        let cells = unit_width(grapheme.symbol);
        if end > start && columns + cells > width {
            if let Some((cut, used)) = word.take() {
                ranges.push(start..cut);
                start = cut;
                columns -= used;
            }
            // A word longer than a row may still need a hard break.
            if end > start && columns + cells > width {
                ranges.push(start..end);
                start = end;
                columns = 0;
            }
        }
        end += grapheme.symbol.len();
        columns += cells;
        if mode == WrapMode::Word && grapheme.symbol.chars().all(char::is_whitespace) {
            word = Some((end, columns));
        }
    }
    ranges.push(start..text.len());
    ranges
}

fn is_whitespace_unit(unit: &Unit) -> bool {
    unit.symbol.chars().all(char::is_whitespace)
}

fn line_units(line: &Line<'_>) -> Vec<Unit> {
    line.styled_graphemes(Style::default())
        .map(|grapheme| Unit {
            symbol: grapheme.symbol.to_owned(),
            style: grapheme.style,
            width: unit_width(grapheme.symbol),
        })
        .collect()
}

fn prefix_width(prefix: &[Span<'_>]) -> usize {
    prefix.iter().map(Span::width).sum()
}

/// Greedy wrap over styled grapheme units. Returns groups of units, one per
/// output line, with trailing whitespace trimmed and leading whitespace on
/// wrapped continuations skipped.
fn wrap_units(
    units: &[Unit],
    first_available: usize,
    continuation_available: usize,
    mode: WrapMode,
) -> Vec<Vec<Unit>> {
    if units.is_empty() {
        return vec![Vec::new()];
    }
    let mut groups: Vec<Vec<Unit>> = Vec::new();
    let mut start = 0usize;
    let mut first = true;
    while start < units.len() {
        let available = if first {
            first_available.max(1)
        } else {
            continuation_available.max(1)
        };
        if !first {
            while start < units.len() && is_whitespace_unit(&units[start]) {
                start += 1;
            }
            if start >= units.len() {
                break;
            }
        }
        let mut end = start;
        let mut used = 0usize;
        while end < units.len() {
            let unit = &units[end];
            if used + unit.width > available && end > start {
                break;
            }
            used += unit.width;
            end += 1;
            if used >= available {
                break;
            }
        }
        if end < units.len() && mode == WrapMode::Word {
            if let Some(space) = (start..end)
                .rev()
                .find(|&index| is_whitespace_unit(&units[index]))
            {
                if space > start {
                    end = space;
                }
            }
        }
        if end == start {
            end = (start + 1).min(units.len());
        }
        let mut trimmed_end = end;
        while trimmed_end > start && is_whitespace_unit(&units[trimmed_end - 1]) {
            trimmed_end -= 1;
        }
        groups.push(units[start..trimmed_end.max(start)].to_vec());
        first = false;
        start = end;
    }
    if groups.is_empty() {
        groups.push(Vec::new());
    }
    groups
}

fn content_spans(units: &[Unit]) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut current_style: Option<Style> = None;
    let mut buffer = String::new();
    for unit in units {
        match current_style {
            Some(style) if style == unit.style => buffer.push_str(&unit.symbol),
            Some(style) => {
                if !buffer.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut buffer), style));
                }
                current_style = Some(unit.style);
                buffer.push_str(&unit.symbol);
            }
            None => {
                current_style = Some(unit.style);
                buffer.push_str(&unit.symbol);
            }
        }
    }
    if let Some(style) = current_style {
        if !buffer.is_empty() {
            spans.push(Span::styled(buffer, style));
        }
    }
    spans
}

/// Wrap one styled line to `width` columns.
///
/// `continuation` spans are prepended to every wrapped line after the first
/// (for example a hanging list indent or a code-block gutter).
pub fn wrap_line(
    line: Line<'static>,
    width: usize,
    mode: WrapMode,
    continuation: &[Span<'static>],
) -> Vec<Line<'static>> {
    let units = line_units(&line);
    let continuation_width = prefix_width(continuation);
    let groups = wrap_units(
        &units,
        width,
        width.saturating_sub(continuation_width),
        mode,
    );
    let mut out = Vec::with_capacity(groups.len());
    for (index, group) in groups.into_iter().enumerate() {
        let mut spans = if index == 0 {
            Vec::new()
        } else {
            continuation.to_vec()
        };
        spans.extend(content_spans(&group));
        let mut rendered = Line::from(spans);
        rendered.style = rendered.style.patch(line.style);
        out.push(rendered);
    }
    out
}

fn wrap_prefixed(
    line: Line<'static>,
    width: usize,
    mode: WrapMode,
    first_prefix: &[Span<'static>],
    continuation_prefix: &[Span<'static>],
) -> Vec<Line<'static>> {
    let units = line_units(&line);
    let first_width = prefix_width(first_prefix);
    let continuation_width = prefix_width(continuation_prefix);
    let groups = wrap_units(
        &units,
        width.saturating_sub(first_width),
        width.saturating_sub(continuation_width),
        mode,
    );
    let mut out = Vec::with_capacity(groups.len());
    for (index, group) in groups.into_iter().enumerate() {
        let mut spans = if index == 0 {
            first_prefix.to_vec()
        } else {
            continuation_prefix.to_vec()
        };
        spans.extend(content_spans(&group));
        let mut rendered = Line::from(spans);
        rendered.style = rendered.style.patch(line.style);
        out.push(rendered);
    }
    out
}

/// Render plain text (user text, reasoning, tool output, notices) wrapped to
/// `width` with the same `prefix` on every line. Control characters are
/// stripped first.
pub fn render_text_block(
    text: &str,
    width: usize,
    style: Style,
    prefix: &[Span<'static>],
) -> Vec<Line<'static>> {
    styled_text_block(text, width, prefix, |raw| {
        Line::from(Span::styled(raw.to_owned(), style))
    })
}

/// Style sanitized text before the ordinary grapheme-aware layout pass.
/// Prefix cells, wrapping, trimming and hard breaks stay identical.
pub(super) fn styled_text_block(
    text: &str,
    width: usize,
    prefix: &[Span<'static>],
    mut style_line: impl FnMut(&str) -> Line<'static>,
) -> Vec<Line<'static>> {
    let clean = sanitize(text);
    let mut out = Vec::new();
    for raw in clean.split('\n') {
        out.extend(wrap_prefixed(
            style_line(raw),
            width,
            WrapMode::Word,
            prefix,
            prefix,
        ));
    }
    out
}

/// The same plain-text rows as `render_text_block`, with a fixed display
/// budget. A folded tool result still needs an exact count for its footer.
/// Borrow from each source line and build spans for visible rows only.
pub(super) fn preview_text_block(
    text: &str,
    width: usize,
    style: Style,
    prefix: &[Span<'static>],
    limit: usize,
) -> (Vec<Line<'static>>, usize) {
    let available = width.saturating_sub(prefix_width(prefix)).max(1);
    let mut rows = Vec::new();
    let mut hidden = 0;
    visit_preview_rows(text, available, |row| {
        if rows.len() < limit {
            rows.push(preview_line(row.to_owned(), prefix, style));
        } else {
            hidden += 1;
        }
    });
    (rows, hidden)
}

/// Keep the end of a reviewed shell receipt, with the same visual-row
/// budget as a leading preview. Reuse the oldest row's string at capacity.
pub(super) fn preview_text_tail(
    text: &str,
    width: usize,
    style: Style,
    prefix: &[Span<'static>],
    limit: usize,
) -> (Vec<Line<'static>>, usize) {
    let available = width.saturating_sub(prefix_width(prefix)).max(1);
    let mut rows = std::collections::VecDeque::<String>::new();
    let mut hidden = 0;
    visit_preview_rows(text, available, |row| {
        let mut text = if rows.len() < limit {
            String::new()
        } else {
            hidden += 1;
            let Some(mut old) = rows.pop_front() else {
                return;
            };
            old.clear();
            old
        };
        text.push_str(row);
        rows.push_back(text);
    });
    (
        rows.into_iter()
            .map(|row| preview_line(row, prefix, style))
            .collect(),
        hidden,
    )
}

fn preview_line(text: String, prefix: &[Span<'static>], style: Style) -> Line<'static> {
    let mut spans = prefix.to_vec();
    if !text.is_empty() {
        spans.push(Span::styled(text, style));
    }
    Line::from(spans)
}

fn visit_preview_rows(text: &str, available: usize, mut visit: impl FnMut(&str)) {
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let clean;
        let mut rest = if raw.chars().any(char::is_control) {
            clean = sanitize(raw);
            clean.as_str()
        } else {
            raw
        };
        let ascii = rest.is_ascii();
        loop {
            let (row, next) = if ascii {
                // Sanitized ASCII has one cell per byte and only space
                // breaks words. Compiler diagnostics often take this path.
                let mut end = available.min(rest.len());
                if end < rest.len() {
                    if let Some(space) = rest[..end].rfind(' ').filter(|&at| at > 0) {
                        end = space;
                    }
                }
                (
                    rest[..end].trim_end_matches(' '),
                    rest[end..].trim_start_matches(' '),
                )
            } else {
                preview_row(rest, available)
            };
            visit(row);
            if next.is_empty() {
                break;
            }
            rest = next;
        }
    }
}

// As in wrap_units, prefer the last whitespace inside a full row, trim
// both sides of the break, and always fit at least one whole grapheme.
fn preview_row(text: &str, available: usize) -> (&str, &str) {
    let mut end = 0;
    let mut used = 0;
    let mut trimmed = 0;
    let mut word = None;
    for grapheme in Span::raw(text).styled_graphemes(Style::new()) {
        let cells = unit_width(grapheme.symbol);
        if end > 0 && used + cells > available {
            break;
        }
        let next = end + grapheme.symbol.len();
        if grapheme.symbol.chars().all(char::is_whitespace) {
            if end > 0 {
                word = Some((end, trimmed));
            }
        } else {
            trimmed = next;
        }
        end = next;
        used += cells;
        if used >= available {
            break;
        }
    }
    if end < text.len() {
        if let Some(cut) = word {
            (end, trimmed) = cut;
        }
        // Trimming characters here could detach a combining mark from
        // a space. Only skip entire whitespace graphemes.
        for grapheme in Span::raw(&text[end..]).styled_graphemes(Style::new()) {
            if !grapheme.symbol.chars().all(char::is_whitespace) {
                break;
            }
            end += grapheme.symbol.len();
        }
    }
    (&text[..trimmed], &text[end..])
}

fn find_char(chars: &[char], from: usize, target: char) -> Option<usize> {
    (from..chars.len()).find(|&index| chars[index] == target)
}

fn find_pair(chars: &[char], from: usize, target: char) -> Option<usize> {
    let mut index = from;
    while index + 1 < chars.len() {
        if chars[index] == target && chars[index + 1] == target {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn strike_end(chars: &[char], start: usize) -> Option<usize> {
    if chars[start..].get(1) != Some(&'~')
        || chars[start..].get(2) == Some(&'~')
        || chars[..start].last() == Some(&'~')
        || chars[..start]
            .iter()
            .rev()
            .take_while(|&&ch| ch == '\\')
            .count()
            % 2
            != 0
    {
        return None;
    }
    let mut at = start + 2;
    while let Some(&ch) = chars.get(at) {
        match ch {
            // An inline sample can itself describe Markdown delimiters.
            '`' => at = find_char(chars, at + 1, '`')? + 1,
            '\\' => at += 2,
            '~' if chars.get(at + 1) == Some(&'~') => {
                return (chars.get(at + 2) != Some(&'~')).then_some(at);
            }
            _ => at += 1,
        }
    }
    None
}

fn flush_plain(spans: &mut Vec<Span<'static>>, plain: &mut String, base: Style) {
    if !plain.is_empty() {
        spans.push(Span::styled(std::mem::take(plain), base));
    }
}

// Only complete double-quoted phrases in ordinary prose. A backslash
// before an apostrophe can be a real Windows path separator. Never consume
// a path's last separator or reinterpret Markdown inside a phrase. Each
// lookahead stops at the next backslash or earlier.
fn quoted_phrase(chars: &[char], at: usize) -> Option<usize> {
    if chars.get(at + 1) != Some(&'"') || (at > 0 && !chars[at - 1].is_whitespace()) {
        return None;
    }
    let start = at + 2;
    let end = start
        + chars[start..].iter().position(|&c| {
            matches!(
                c,
                '"' | '\\' | '/' | '`' | '$' | '*' | '~' | '[' | ']' | '<' | '>'
            )
        })?;
    (chars[end] == '\\'
        && chars.get(end + 1) == Some(&'"')
        && chars
            .get(end + 2)
            .is_none_or(|&c| c.is_whitespace() || ".,;:!?…。！？".contains(c)))
    .then_some(end)
}

/// Parse the inline Markdown subset (code, bold, italic, strikethrough, links)
/// into styled spans. Unmatched markers stay literal.
pub fn inline_spans(text: &str, base: Style, theme: &Theme) -> Vec<Span<'static>> {
    inline_body(text, base, theme, true)
}

fn inline_body(text: &str, base: Style, theme: &Theme, mut prose: bool) -> Vec<Span<'static>> {
    let chars: Vec<char> = text.chars().collect();
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut plain = String::new();
    let mut brackets = 0usize;
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        let quotes = prose && brackets == 0;
        if matches!(ch, '$' | '\\') {
            if let Some((next, formula)) = math::inline(&chars, index) {
                flush_plain(&mut spans, &mut plain, base);
                spans.push(Span::styled(formula, base.fg(theme.secondary)));
                index = next;
                continue;
            }
            // A construct may be incomplete while streaming. Keep its
            // unparsed tail literal until the next complete render.
            if ch == '$' || matches!(chars.get(index + 1), Some('(' | '[')) {
                prose = false;
            } else if quotes {
                if let Some(close) = quoted_phrase(&chars, index) {
                    plain.extend(&chars[index + 1..close]);
                    plain.push(chars[close + 1]);
                    index = close + 2;
                    continue;
                }
            }
        }
        if ch == '`' {
            if let Some(close) = find_char(&chars, index + 1, '`') {
                if close == index + 1 {
                    prose = false;
                }
                flush_plain(&mut spans, &mut plain, base);
                let content: String = chars[index + 1..close].iter().collect();
                spans.push(Span::styled(
                    content,
                    Style::new()
                        .fg(theme.code_fg)
                        .bg(theme.inline_code_bg)
                        .add_modifier(Modifier::BOLD),
                ));
                index = close + 1;
                continue;
            }
            prose = false;
        } else if ch == '*' {
            if index + 1 < chars.len() && chars[index + 1] == '*' {
                if let Some(close) = find_pair(&chars, index + 2, '*') {
                    flush_plain(&mut spans, &mut plain, base);
                    let inner: String = chars[index + 2..close].iter().collect();
                    spans.extend(inline_body(
                        &inner,
                        base.add_modifier(Modifier::BOLD),
                        theme,
                        quotes,
                    ));
                    index = close + 2;
                    continue;
                }
            } else if let Some(close) = find_char(&chars, index + 1, '*') {
                if close > index + 1 {
                    flush_plain(&mut spans, &mut plain, base);
                    let inner: String = chars[index + 1..close].iter().collect();
                    spans.extend(inline_body(
                        &inner,
                        base.add_modifier(Modifier::ITALIC),
                        theme,
                        quotes,
                    ));
                    index = close + 1;
                    continue;
                }
            }
        } else if ch == '~' {
            if let Some(close) = strike_end(&chars, index) {
                flush_plain(&mut spans, &mut plain, base);
                let inner: String = chars[index + 2..close].iter().collect();
                // Apply the outer deletion last. Code and links choose
                // their own colors and can replace inherited modifiers.
                spans.extend(inline_body(&inner, base, theme, quotes).into_iter().map(
                    |mut span| {
                        span.style = span
                            .style
                            .fg(theme.muted)
                            .add_modifier(Modifier::CROSSED_OUT);
                        span
                    },
                ));
                index = close + 2;
                continue;
            }
        } else if ch == '[' {
            if let Some(label_end) = find_char(&chars, index + 1, ']') {
                if label_end + 1 < chars.len() && chars[label_end + 1] == '(' {
                    if let Some(url_end) = find_char(&chars, label_end + 2, ')') {
                        flush_plain(&mut spans, &mut plain, base);
                        let label: String = chars[index + 1..label_end].iter().collect();
                        let url: String = chars[label_end + 2..url_end].iter().collect();
                        let label_style =
                            base.fg(theme.secondary).add_modifier(Modifier::UNDERLINED);
                        spans.extend(inline_body(&label, label_style, theme, false));
                        if !url.is_empty() {
                            spans.push(Span::styled(
                                format!(" ({url})"),
                                Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC),
                            ));
                        }
                        index = url_end + 1;
                        continue;
                    }
                }
            }
            brackets += 1;
        } else if ch == ']' {
            brackets = brackets.saturating_sub(1);
            if matches!(chars.get(index + 1), Some('(' | ':')) {
                prose = false;
            }
        }
        plain.push(ch);
        index += 1;
    }
    flush_plain(&mut spans, &mut plain, base);
    spans
}

struct SyntaxAssets {
    syntaxes: SyntaxSet,
    themes: ThemeSet,
}

fn syntax_assets() -> &'static SyntaxAssets {
    static ASSETS: OnceLock<SyntaxAssets> = OnceLock::new();
    ASSETS.get_or_init(|| SyntaxAssets {
        syntaxes: SyntaxSet::load_defaults_nonewlines(),
        themes: ThemeSet::load_defaults(),
    })
}

fn plain_code_lines(code: &str, style: Style) -> Vec<Line<'static>> {
    code.split('\n')
        .map(|raw| Line::from(Span::styled(raw.to_owned(), style)))
        .collect()
}

/// Syntax-highlight code lines with `syntect` (language token from the fence,
/// for example `rust`, `ts`, `python`, `json`, `bash`).
///
/// Unknown or missing languages fall back to a plain code style; highlighting
/// errors fall back per line and never panic. No trailing newline is required
/// on the input; every input line yields exactly one output line (wrapping
/// happens later in [`render_code`]).
pub fn highlight_code_lines(code: &str, lang: Option<&str>, theme: &Theme) -> Vec<Line<'static>> {
    let plain_style = Style::new().fg(theme.code_fg).bg(theme.code_bg);
    let Some(language) = lang.map(str::trim).filter(|value| !value.is_empty()) else {
        return plain_code_lines(code, plain_style);
    };
    let assets = syntax_assets();
    let Some(syntax) = assets.syntaxes.find_syntax_by_token(language) else {
        return plain_code_lines(code, plain_style);
    };
    let Some(highlight_theme) = assets.themes.themes.get("base16-ocean.dark") else {
        return plain_code_lines(code, plain_style);
    };
    let mut highlighter = HighlightLines::new(syntax, highlight_theme);
    let mut lines = Vec::new();
    for raw in code.split('\n') {
        match highlighter.highlight_line(raw, &assets.syntaxes) {
            Ok(ranges) => {
                let spans: Vec<Span<'static>> = ranges
                    .into_iter()
                    .filter_map(|(style, text)| {
                        if text.is_empty() {
                            return None;
                        }
                        let foreground = style.foreground;
                        let mut rendered = Style::new()
                            .fg(Color::Rgb(foreground.r, foreground.g, foreground.b))
                            .bg(theme.code_bg);
                        if style.font_style.contains(FontStyle::BOLD) {
                            rendered = rendered.add_modifier(Modifier::BOLD);
                        }
                        if style.font_style.contains(FontStyle::ITALIC) {
                            rendered = rendered.add_modifier(Modifier::ITALIC);
                        }
                        if style.font_style.contains(FontStyle::UNDERLINE) {
                            rendered = rendered.add_modifier(Modifier::UNDERLINED);
                        }
                        Some(Span::styled(text.to_owned(), rendered))
                    })
                    .collect();
                lines.push(Line::from(spans));
            }
            Err(error) => {
                tracing::debug!(%error, "syntect failed to highlight a code line");
                lines.push(Line::from(Span::styled(raw.to_owned(), plain_style)));
            }
        }
    }
    lines
}

/// Render a fenced code block as a subtle gutter panel:
///
/// ```text
///   ╭─ rust
///   │ fn main() {}
///   ╰─
/// ```
///
/// Long lines wrap between words inside the gutter, preserving spaces. `diff` / `patch` fences are routed
/// to [`render_diff`] so unified diffs always get colored bars.
pub fn render_code(
    code: &str,
    lang: Option<&str>,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    render_code_with(code, lang, width, theme, DiffWrap::Column)
}

fn render_code_with(
    code: &str,
    lang: Option<&str>,
    width: usize,
    theme: &Theme,
    diff_wrap: DiffWrap,
) -> Vec<Line<'static>> {
    let clean = sanitize(code);
    let normalized = lang
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    if matches!(normalized.as_deref(), Some("diff") | Some("patch")) {
        return render_diff_with(&clean, width, theme, diff_wrap);
    }
    fence::render(&clean, normalized.as_deref(), width.max(1), theme)
}

fn diff_header(line: &str) -> bool {
    line.starts_with("+++")
        || line.starts_with("---")
        || line.starts_with("diff --git")
        || line.starts_with("index ")
        || line.starts_with("new file mode")
        || line.starts_with("deleted file mode")
        || line.starts_with("old mode")
        || line.starts_with("new mode")
        || line.starts_with("rename from")
        || line.starts_with("rename to")
        || line.starts_with("similarity index")
        || line.starts_with("dissimilarity index")
}

/// Render a unified diff with colored full-row bars: additions green, removals
/// red, hunk headers mint, file headers copper, context muted. Long lines
/// hard-wrap and keep their background tint.
pub fn render_diff(diff: &str, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    render_diff_with(diff, width, theme, DiffWrap::Column)
}

pub(super) fn render_diff_with(
    diff: &str,
    width: usize,
    theme: &Theme,
    diff_wrap: DiffWrap,
) -> Vec<Line<'static>> {
    let clean = sanitize(diff);
    let width = width.max(1);
    let mut out: Vec<Line<'static>> = Vec::new();
    for raw in clean.split('\n') {
        if raw.is_empty() {
            out.push(Line::default());
            continue;
        }
        let (style, fill_row) = if diff_header(raw) {
            (
                Style::new()
                    .fg(theme.accent_soft)
                    .add_modifier(Modifier::BOLD),
                false,
            )
        } else if raw.starts_with("@@") {
            (
                Style::new()
                    .fg(theme.diff_hunk)
                    .bg(theme.diff_hunk_bg)
                    .add_modifier(Modifier::BOLD),
                true,
            )
        } else if raw.starts_with('+') {
            (Style::new().fg(theme.diff_add).bg(theme.diff_add_bg), true)
        } else if raw.starts_with('-') {
            (
                Style::new().fg(theme.diff_remove).bg(theme.diff_remove_bg),
                true,
            )
        } else if raw.starts_with(' ') {
            (Style::new().fg(theme.muted), false)
        } else if raw.starts_with("\\ No newline") {
            (
                Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC),
                false,
            )
        } else {
            (Style::new().fg(theme.text), false)
        };
        let rows = if diff_wrap == DiffWrap::Off {
            vec![Line::from(Span::styled(
                truncate_display(raw, width),
                style,
            ))]
        } else {
            let mode = if diff_wrap == DiffWrap::Word {
                WrapMode::Word
            } else {
                WrapMode::Hard
            };
            wrap_line(
                Line::from(Span::styled(raw.to_owned(), style)),
                width,
                mode,
                &[],
            )
        };
        for mut wrapped in rows {
            if fill_row {
                let remaining = width.saturating_sub(wrapped.width());
                if remaining > 0 {
                    wrapped
                        .spans
                        .push(Span::styled(" ".repeat(remaining), style));
                }
            }
            out.push(wrapped);
        }
    }
    if out.is_empty() {
        out.push(Line::default());
    }
    out
}

fn heading_parts(trimmed: &str) -> Option<(usize, &str)> {
    let hashes = trimmed.chars().take_while(|&ch| ch == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &trimmed[hashes..];
    if rest.is_empty() {
        return Some((hashes, ""));
    }
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    Some((hashes, rest.trim()))
}

pub(super) fn fence_open(trimmed: &str) -> Option<(String, Option<String>)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let marker_len = trimmed.chars().take_while(|&ch| ch == first).count();
    if marker_len < 3 {
        return None;
    }
    let marker: String = std::iter::repeat_n(first, marker_len).collect();
    let info = trimmed[marker_len..].trim();
    let lang = info
        .split_whitespace()
        .next()
        .map(|word| {
            word.trim_matches(|ch| ch == '{' || ch == '}' || ch == '.' || ch == ',')
                .to_ascii_lowercase()
        })
        .filter(|word| !word.is_empty());
    Some((marker, lang))
}

pub(super) fn fence_closing(trimmed: &str, marker: &str) -> bool {
    trimmed.starts_with(marker) && trimmed[marker.len()..].trim().is_empty()
}

/// Leave the source iterator untouched until a complete supported diagram
/// is available. Streaming, annotated and oversized fences stay code.
fn diagram_block(
    line: &str,
    lines: &mut std::str::Split<'_, char>,
    width: usize,
    intact: bool,
) -> Option<diagram::Diagram> {
    if line.len() > 256 || !line.starts_with(['~', '`']) {
        return None;
    }
    let (marker, _) = fence_open(line)?;
    if !line[marker.len()..].trim().eq_ignore_ascii_case("mermaid") {
        return None;
    }
    let mut probe = lines.clone();
    let mut body = String::new();
    let mut first = true;
    while let Some(raw) = probe.next() {
        if fence_closing(raw.trim_start(), &marker) {
            let diagram = diagram::parse(&body)?;
            if !diagram.fits(width, intact) {
                return None;
            }
            *lines = probe;
            return Some(diagram);
        }
        if body.len() + raw.len() + usize::from(!first) > diagram::MAX_BYTES {
            return None;
        }
        if !first {
            body.push('\n');
        }
        first = false;
        body.push_str(raw);
    }
    None
}

struct ListItem<'a> {
    marker: String,
    content: &'a str,
}

fn list_item(trimmed: &str) -> Option<ListItem<'_>> {
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(bullet) {
            return Some(ListItem {
                marker: "• ".to_owned(),
                content: rest,
            });
        }
    }
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && digits <= 3 {
        let rest = &trimmed[digits..];
        if let Some(content) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            let marker = format!("{}. ", &trimmed[..digits]);
            return Some(ListItem { marker, content });
        }
    }
    None
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let mut count = 0usize;
    let mut marker: Option<char> = None;
    for ch in trimmed.chars() {
        if ch == ' ' || ch == '\t' {
            continue;
        }
        if !matches!(ch, '-' | '*' | '_') {
            return false;
        }
        match marker {
            Some(existing) if existing != ch => return false,
            _ => marker = Some(ch),
        }
        count += 1;
    }
    count >= 3
}

// Both projections must agree on visible definitions. Never form a new
// Markdown token by deleting a control from an untrusted label or URL.
fn document(text: &str, source: bool, live: bool) -> (std::borrow::Cow<'_, str>, bool, bool) {
    use std::borrow::Cow;
    let control = |ch: char| ch.is_control() && ch != '\n';
    let has_control = text.chars().any(control);
    let preview = live && !has_control;
    // Tabs and CRLF are ordinary structural whitespace. Dropping a
    // different control could silently join two IDs or invent a command.
    let intact = !has_control
        || text
            .split("\r\n")
            .all(|s| !s.chars().any(|c| control(c) && c != '\t'));
    let clean = if has_control {
        Cow::Owned(sanitize(text))
    } else {
        Cow::Borrowed(text)
    };
    if !source && clean.contains("]:") && text.split("\r\n").all(|s| !s.chars().any(control)) {
        if let Some(resolved) = references::resolve(&clean) {
            return (Cow::Owned(resolved), preview, intact);
        }
    }
    (clean, preview, intact)
}

/// Plain text visible in normal Markdown mode. Reuse the renderer's
/// parsing for inline styles, link labels and fenced blocks. Fence
/// metadata is never rendered except for the displayed language.
pub(super) fn search_text(text: &str, source: bool) -> std::borrow::Cow<'_, str> {
    // Clipboard checks must still see every displayed language label.
    visible_text(text, source, false, true, usize::MAX)
}

pub(super) fn search_projection(
    text: &str,
    source: bool,
    live: bool,
    width: usize,
) -> std::borrow::Cow<'_, str> {
    visible_text(text, source, live, false, width)
}

fn visible_text(
    text: &str,
    source: bool,
    live: bool,
    include_languages: bool,
    width: usize,
) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    let (clean, preview, intact) = document(text, source, live);
    let inline = |text: &str| {
        text.contains(['*', '`', '$', '\\']) || text.contains("~~") || text.contains("](")
    };
    if source
        || !clean.lines().any(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with(['#', '>', '-', '+', '_'])
                || (trimmed.contains('|') && trimmed.contains('-'))
                || inline(trimmed)
                || trimmed.starts_with(|ch: char| ch.is_ascii_digit())
                    && list_item(trimmed).is_some()
        })
    {
        return clean;
    }
    let theme = Theme::default();
    let mut shown = String::new();
    let mut fence: Option<String> = None;
    let mut lines = clean.split('\n');
    while let Some(raw) = lines.next() {
        if !shown.is_empty() {
            shown.push('\n');
        }
        let trimmed = raw.trim_start();
        if let Some(marker) = &fence {
            if fence_closing(trimmed, marker) {
                fence = None;
            } else {
                shown.push_str(raw);
            }
            continue;
        }
        if let Some(diagram) = diagram_block(trimmed, &mut lines, width, intact) {
            shown.push_str(&diagram.text());
            continue;
        }
        if let Some(display) = math::display(trimmed, &mut lines, preview) {
            shown.push_str(&display);
            continue;
        }
        if let Some((marker, language)) = fence_open(trimmed) {
            fence = Some(marker);
            if let Some(lang) = language
                .filter(|lang| include_languages && !matches!(lang.as_str(), "diff" | "patch"))
            {
                shown.push_str(&lang);
            }
            continue;
        }
        if let Some(grid) = table::parse(raw, &mut lines, &theme) {
            grid.append_text(&mut shown);
            continue;
        }
        if is_horizontal_rule(trimmed) {
            continue;
        }
        let body = if let Some((_, heading)) = heading_parts(trimmed) {
            heading
        } else if let Some(quote) = trimmed.strip_prefix('>') {
            quote.trim_start()
        } else if let Some(item) = list_item(trimmed) {
            shown.push_str(&item.marker);
            item.content
        } else {
            trimmed
        };
        if inline(body) {
            for span in inline_spans(body, Style::default(), &theme) {
                shown.push_str(&span.content);
            }
        } else {
            shown.push_str(body);
        }
    }
    if shown == clean {
        clean
    } else {
        Cow::Owned(shown)
    }
}

/// Render a Markdown document to wrapped terminal lines.
pub fn render_markdown(text: &str, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    render_markdown_with(text, width, theme, DiffWrap::Column)
}

pub(super) fn render_markdown_with(
    text: &str,
    width: usize,
    theme: &Theme,
    diff_wrap: DiffWrap,
) -> Vec<Line<'static>> {
    render_projection(text, width, theme, diff_wrap, false)
}

pub(super) fn render_projection(
    text: &str,
    width: usize,
    theme: &Theme,
    diff_wrap: DiffWrap,
    live: bool,
) -> Vec<Line<'static>> {
    render_with_panel(text, width, theme, diff_wrap, live, None).0
}

/// Only the ordinary code panel containing a requested rendered row.
/// Row bounds include the header and footer for the selection checks.
pub(super) struct CodePanel<'a> {
    pub(super) rows: std::ops::Range<usize>,
    pub(super) source: &'a str,
}

// Sanitizing and resolving references preserve newline boundaries. Locate
// the raw lines from the end once, only for the panel under selection.
// Equal rendered contents do not imply equal tabs or line breaks.
fn original_lines(text: &str, count: usize, after: usize) -> Option<&str> {
    let through = text.rsplitn(after + 1, '\n').nth(after)?;
    let before = through.rsplitn(count + 1, '\n').nth(count)?;
    through.get(before.len() + 1..)
}

pub(super) fn render_with_panel<'a>(
    text: &'a str,
    width: usize,
    theme: &Theme,
    diff_wrap: DiffWrap,
    live: bool,
    selected: Option<usize>,
) -> (Vec<Line<'static>>, Option<CodePanel<'a>>) {
    let (clean, preview, intact) = document(text, false, live);
    let width = width.max(1);
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut in_fence = false;
    let mut fence_marker = String::new();
    let mut fence_lang: Option<String> = None;
    let mut code_buffer: Vec<String> = Vec::new();
    let mut previous_blank = true;
    let paragraph_style = Style::new().fg(theme.text);
    let mut panel = None;
    let mut draw_code = |out: &mut Vec<_>,
                         buffer: &[String],
                         language: Option<&str>,
                         rest: Option<&std::str::Split<'_, char>>| {
        let start = out.len();
        out.extend(render_code_with(
            &buffer.join("\n"),
            language,
            width,
            theme,
            diff_wrap,
        ));
        let rows = start..out.len();
        if selected.is_some_and(|row| rows.contains(&row))
            && !matches!(language, Some("diff" | "patch"))
        {
            // A closed fence has a closing marker and zero or more lines
            // following it. An unfinished panel extends to the end of text.
            let after = rest.map_or(0, |tail| 1 + tail.clone().count());
            panel =
                original_lines(text, buffer.len(), after).map(|source| CodePanel { rows, source });
        }
    };

    let mut lines = clean.split('\n');
    while let Some(raw) = lines.next() {
        let trimmed = raw.trim_start();
        if in_fence {
            if fence_closing(trimmed, &fence_marker) {
                draw_code(&mut out, &code_buffer, fence_lang.as_deref(), Some(&lines));
                code_buffer.clear();
                in_fence = false;
                previous_blank = false;
            } else {
                code_buffer.push(raw.to_owned());
            }
            continue;
        }
        if let Some(diagram) = diagram_block(trimmed, &mut lines, width, intact) {
            out.extend(diagram.render(width, theme));
            previous_blank = false;
            continue;
        }
        if let Some(display) = math::display(trimmed, &mut lines, preview) {
            let line = Line::styled(display, Style::new().fg(theme.secondary));
            if width >= 8 {
                let bar = [Span::styled("│ ", Style::new().fg(theme.border_focus))];
                out.extend(wrap_prefixed(line, width, WrapMode::Word, &bar, &bar));
            } else {
                out.extend(wrap_line(line, width, WrapMode::Word, &[]));
            }
            previous_blank = false;
            continue;
        }
        if let Some((marker, lang)) = fence_open(trimmed) {
            in_fence = true;
            fence_marker = marker;
            fence_lang = lang;
            code_buffer.clear();
            previous_blank = false;
            continue;
        }
        if trimmed.is_empty() {
            if !previous_blank && !out.is_empty() {
                out.push(Line::default());
            }
            previous_blank = true;
            continue;
        }
        previous_blank = false;
        if let Some(grid) = table::parse(raw, &mut lines, theme) {
            out.extend(grid.render(width, theme));
            continue;
        }
        if let Some((level, heading)) = heading_parts(trimmed) {
            let (style, prefix, continuation) = match level {
                1 => (
                    Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
                    "▌ ",
                    "  ",
                ),
                2 => (
                    Style::new()
                        .fg(theme.secondary)
                        .add_modifier(Modifier::BOLD),
                    "▎ ",
                    "  ",
                ),
                _ => (
                    Style::new()
                        .fg(theme.accent_soft)
                        .add_modifier(Modifier::BOLD),
                    "  ",
                    "  ",
                ),
            };
            let content = Line::from(inline_spans(heading, style, theme));
            out.extend(wrap_prefixed(
                content,
                width,
                WrapMode::Word,
                &[Span::styled(prefix, style)],
                &[Span::raw(continuation)],
            ));
            continue;
        }
        if is_horizontal_rule(trimmed) {
            let rule_width = width.saturating_sub(2).clamp(4, 48);
            out.push(Line::from(Span::styled(
                format!("  {}", "─".repeat(rule_width)),
                theme.border_style(),
            )));
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('>') {
            let quote = rest.trim_start();
            let style = Style::new().fg(theme.muted).add_modifier(Modifier::ITALIC);
            let content = Line::from(inline_spans(quote, style, theme));
            let bar = vec![Span::styled("│ ", theme.secondary)];
            out.extend(wrap_prefixed(content, width, WrapMode::Word, &bar, &bar));
            continue;
        }
        if let Some(item) = list_item(trimmed) {
            let indent = raw.len().saturating_sub(raw.trim_start().len());
            let depth = (indent / 2).min(4);
            let indent_text = "  ".repeat(depth);
            let marker_width = item.marker.chars().count();
            let first_prefix = [
                Span::raw(indent_text.clone()),
                Span::styled(
                    item.marker.clone(),
                    Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
                ),
            ];
            let continuation = format!("{indent_text}{}", " ".repeat(marker_width));
            let content = Line::from(inline_spans(item.content, paragraph_style, theme));
            out.extend(wrap_prefixed(
                content,
                width,
                WrapMode::Word,
                &first_prefix,
                &[Span::raw(continuation)],
            ));
            continue;
        }
        let content = Line::from(inline_spans(trimmed, paragraph_style, theme));
        out.extend(wrap_line(content, width, WrapMode::Word, &[]));
    }
    if in_fence {
        draw_code(&mut out, &code_buffer, fence_lang.as_deref(), None);
    }
    if out.is_empty() {
        out.push(Line::default());
    }
    (out, panel)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>()
    }

    #[test]
    fn selection_source_is_bound_to_one_actual_rendered_code_panel() {
        let theme = Theme::default();
        for ending in ["", "\n~~~", "\n~~~\n\nMore"] {
            let text = format!(
                "[guide][link]\n[link]: https://hidden.invalid\n~~~diff\n+unrelated\n~~~\n\
                 ~~~math\nx^2\n~~~\n~~~text\nselect_me{ending}"
            );
            let ordinary = render_markdown(&text, 32, &theme);
            let target = ordinary
                .iter()
                .position(|line| plain(line).contains("select_me"))
                .unwrap();
            for row in 0..ordinary.len() {
                let (body, panel) =
                    render_with_panel(&text, 32, &theme, DiffWrap::Column, false, Some(row));
                assert_eq!(body, ordinary);
                assert_eq!(
                    panel.map(|p| (p.rows, p.source)),
                    (row.abs_diff(target) <= 1).then_some((target - 1..target + 2, "select_me")),
                );
            }
        }
    }

    #[test]
    fn sanitize_strips_control_characters_and_expands_tabs() {
        let cleaned = sanitize("a\x1b[31mred\x1b[0m\tb\r\nc");
        assert_eq!(cleaned, "a[31mred[0m    b\nc");
        assert!(!cleaned.contains('\x1b'));
        assert_eq!(sanitize("\u{0007}bell"), "bell");
    }

    #[test]
    fn exact_wrap_keeps_every_cell_and_grapheme_for_paths_and_edits() {
        let text = sanitize("  a bc\t界e\u{301} 👩\u{200d}🔬 extra-long\t  ");
        let mut boundaries = vec![0];
        let mut end = 0;
        for part in Span::raw(&text).styled_graphemes(Style::new()) {
            end += part.symbol.len();
            boundaries.push(end);
        }
        for mode in [WrapMode::Hard, WrapMode::Word] {
            assert_eq!(wrap_ranges("", 1, mode).first(), Some(&(0..0)));
            for width in 0..=18 {
                let ranges = wrap_ranges(&text, width, mode);
                let mut joined = String::new();
                for range in ranges {
                    assert_eq!(range.start, joined.len());
                    assert!(range.end > range.start && boundaries.contains(&range.end));
                    let fragment = &text[range];
                    let span = Span::raw(fragment);
                    assert!(
                        span.width() <= width.max(1)
                            || span.styled_graphemes(Style::new()).count() == 1
                    );
                    joined.push_str(fragment);
                }
                assert_eq!(joined, text);
            }
        }
        let sample = "one two  ";
        assert_eq!(wrap_ranges(sample, 5, WrapMode::Word), [0..4, 4..9]);
        assert_eq!(wrap_ranges(sample, 5, WrapMode::Hard), [0..5, 5..9]);
    }

    #[test]
    fn long_lines_wrap_at_words() {
        let theme = Theme::default();
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa";
        let lines = render_markdown(text, 22, &theme);
        assert!(lines.len() > 1, "text should wrap: {lines:?}");
        for line in &lines {
            assert!(line.width() <= 22, "line too wide: {:?}", plain(line));
        }
        let joined: String = lines.iter().map(plain).collect::<Vec<_>>().join(" ");
        for word in text.split_whitespace() {
            assert!(joined.contains(word), "missing word {word}");
        }
    }

    #[test]
    fn long_unbroken_tokens_hard_wrap() {
        let theme = Theme::default();
        let token = "x".repeat(50);
        let lines = render_markdown(&token, 12, &theme);
        assert!(lines.len() >= 4);
        assert!(lines.iter().all(|line| line.width() <= 12));
        assert_eq!(lines.iter().map(plain).collect::<String>(), token);
    }

    #[test]
    fn escaped_prose_quotes_leave_code_math_paths_and_link_material_literal() {
        let theme = Theme::default();
        let line = |src: &str| Line::from(inline_spans(src, theme.base(), &theme)).to_string();
        for (src, expected) in [
            (
                r#"[shell] hello-again \"prune\"."#,
                r#"[shell] hello-again "prune"."#,
            ),
            (r#"\"é界\" and \"☕ café\""#, r#""é界" and "☕ café""#),
            (r#"**\"alpha\"** ~~\"beta\"~~"#, r#""alpha" "beta""#),
            (r#"`\"literal\"` and \"read\""#, r#"\"literal\" and "read""#),
            (
                r#"[say \"no\" now](https://example.com/\"slug\")"#,
                r#"say \"no\" now (https://example.com/\"slug\")"#,
            ),
        ] {
            assert_eq!(line(src), expected, "{src}");
            assert_eq!(search_text(src, false), expected);
            assert_eq!(search_text(src, true), src);
        }
        for src in [
            r#"C:\Windows\foo\" "#,
            r#"open "C:\Program Files\Tools\" or "\\host\share\" now"#,
            r#"\\?\C:\path\" next"#,
            r#"\"C:\Users\alice\""#,
            r#"\"in progress"#,
            r#"\\\"literal\\\" and \\"double\\""#,
            r#"https://example.com/\"page\""#,
            r#"\"a/b\""#,
            r#"[node \"quoted\" here] \~~literal~~"#,
            r#"\'path\'"#,
            r#"`unfinished \"code\" here"#,
            r#"[ref]: https://example.com \"label\""#,
            r#"[label](https://example.com \"incomplete\""#,
            r#"$x \"unknown\" y$"#,
            r#"\(x \"unsupported\" y\)"#,
        ] {
            assert_eq!(search_text(src, true), src);
            assert_eq!(line(src), src);
            assert_eq!(search_text(src, false), src);
        }
        assert_eq!(line(r#"$x^2$ \"text\""#), "x² \"text\"");
        let fence = "```\n\\\"code\\\"\n```";
        assert!(search_text(fence, false).contains(r#"\"code\""#));
        assert_eq!(search_text(fence, true), fence);
        let reference = r#"[book][ref] beside \"text\".

[ref]: https://example.com/book"#;
        assert_eq!(
            search_text(reference, false).trim(),
            r#"book (https://example.com/book) beside "text"."#
        );
    }

    #[test]
    fn strikethrough_does_not_capture_code_delimiters_or_partially_streamed_text() {
        let theme = Theme::default();
        for source in [
            r"\~~escaped~~",
            "Answer ~~streaming~",
            "Use ~~~here~~~",
            "open ~~`literal~~",
        ] {
            let spans = inline_spans(source, theme.base(), &theme);
            assert_eq!(Line::from(spans.clone()).to_string(), source);
            assert!(spans
                .iter()
                .all(|s| !s.style.add_modifier.contains(Modifier::CROSSED_OUT)));
        }
        let literal = inline_spans("`~~gone~~`", theme.base(), &theme);
        assert_eq!(literal[0].content, "~~gone~~");
        assert!(!literal[0]
            .style
            .add_modifier
            .contains(Modifier::CROSSED_OUT));
        let mixed = inline_spans("~~Use `~~` for *these*~~ safely", theme.base(), &theme);
        assert_eq!(
            Line::from(mixed.clone()).to_string(),
            "Use ~~ for these safely"
        );
        assert!(mixed
            .iter()
            .any(|s| s.content == "~~" && s.style.bg == Some(theme.inline_code_bg)));
        assert!(mixed
            .iter()
            .any(|s| s.content == "these" && s.style.add_modifier.contains(Modifier::ITALIC)));
        for span in &mixed[..mixed.len() - 1] {
            assert_eq!(span.style.fg, Some(theme.muted));
            assert!(span.style.add_modifier.contains(Modifier::CROSSED_OUT));
        }
        assert_eq!(mixed.last().unwrap().content, " safely");
        assert!(!mixed
            .last()
            .unwrap()
            .style
            .add_modifier
            .contains(Modifier::CROSSED_OUT));
        let table = render_markdown("| Status |\n| --- |\n| ~~gone~~ |", 24, &theme);
        assert!(table
            .iter()
            .flat_map(|row| &row.spans)
            .any(|s| s.content == "gone"
                && s.style.fg == Some(theme.muted)
                && s.style.add_modifier.contains(Modifier::CROSSED_OUT)));
    }

    #[test]
    fn headings_lists_and_inline_styles_render() {
        let theme = Theme::default();
        let markdown =
            "# Title\n\n- one `code` item\n- **bold** item\n\n> quoted\n\n1. first\n2. second";
        let lines = render_markdown(markdown, 60, &theme);
        let text: Vec<String> = lines.iter().map(plain).collect();
        assert!(text.iter().any(|line| line.contains("Title")));
        assert!(text.iter().any(|line| line.contains("• one")));
        assert!(text.iter().any(|line| line.contains("1. first")));
        assert!(text.iter().any(|line| line.contains("quoted")));
        let all = text.join("\n");
        assert!(
            !all.contains("**"),
            "bold markers should be consumed: {all}"
        );
        // Inline code span is rendered without backticks.
        assert!(all.contains("one code item"));
        let code_span = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content == "code")
            .expect("inline code span");
        assert_eq!(code_span.style.bg, Some(theme.inline_code_bg));
        let bold_span = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content == "bold")
            .expect("bold span");
        assert!(bold_span.style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn fenced_code_is_highlighted_and_does_not_panic() {
        let theme = Theme::default();
        let markdown = "Before\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\nAfter";
        let lines = render_markdown(markdown, 80, &theme);
        let all: String = lines.iter().map(plain).collect::<Vec<_>>().join("\n");
        assert!(all.contains("fn main()"));
        assert!(all.contains("Before"));
        assert!(all.contains("After"));
        assert!(
            all.contains("rust"),
            "fence header shows the language: {all}"
        );
        let code_spans: Vec<&Span<'_>> = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .filter(|span| span.content.contains("fn") || span.content.contains("println"))
            .collect();
        assert!(!code_spans.is_empty());
        assert!(
            code_spans.iter().any(|span| span.style.fg.is_some()),
            "syntax-highlighted spans carry foreground colors"
        );
        // A real syntect theme yields multiple foreground colors, not just the
        // plain code fallback style.
        let highlighted = highlight_code_lines(
            "fn main() {\n    let message = \"hi\";\n    println!(\"{}\", message);\n}",
            Some("rust"),
            &theme,
        );
        let mut colors: Vec<Color> = highlighted
            .iter()
            .flat_map(|line| line.spans.iter())
            .filter_map(|span| span.style.fg)
            .collect();
        colors.sort_by_key(|color| format!("{color:?}"));
        colors.dedup();
        assert!(
            colors.len() >= 3,
            "expected a language-aware palette, got {colors:?}"
        );
        assert!(
            colors.iter().any(|color| *color != theme.code_fg),
            "highlighted tokens should not all use the plain code foreground"
        );
        // Unknown language and an unclosed fence must still render safely.
        let unknown = render_markdown("```notalanguage\nlet x = 1;\n```", 40, &theme);
        assert!(unknown
            .iter()
            .map(plain)
            .collect::<String>()
            .contains("let x = 1;"));
        let unclosed = render_markdown("```\nabc\n", 40, &theme);
        assert!(unclosed
            .iter()
            .map(plain)
            .collect::<String>()
            .contains("abc"));
    }

    #[test]
    fn fenced_code_long_lines_wrap_inside_the_gutter() {
        let theme = Theme::default();
        let code = format!("```rust\nlet value = \"{}\";\n```", "a".repeat(80));
        let lines = render_markdown(&code, 36, &theme);
        let body: Vec<&Line<'_>> = lines
            .iter()
            .filter(|line| plain(line).contains('│') && plain(line).contains('a'))
            .collect();
        assert!(body.len() > 1, "long code line should wrap");
        for line in lines {
            assert!(line.width() <= 36, "line too wide: {:?}", plain(&line));
        }
    }

    #[test]
    fn diff_renderer_colors_additions_removals_and_hunks() {
        let theme = Theme::default();
        let diff = "--- a/greeting.txt\n+++ b/greeting.txt\n@@ -1,2 +1,2 @@\n-old line\n+new line\n unchanged";
        let lines = render_diff(diff, 60, &theme);
        let find = |needle: &str| -> &Line<'_> {
            lines
                .iter()
                .find(|line| plain(line).contains(needle))
                .unwrap_or_else(|| panic!("missing diff line containing {needle}"))
        };
        let added = find("+new line");
        let added_span = added
            .spans
            .iter()
            .find(|span| span.content.contains("new line"))
            .expect("added span");
        assert_eq!(added_span.style.fg, Some(theme.diff_add));
        assert_eq!(added_span.style.bg, Some(theme.diff_add_bg));

        let removed = find("-old line");
        let removed_span = removed
            .spans
            .iter()
            .find(|span| span.content.contains("old line"))
            .expect("removed span");
        assert_eq!(removed_span.style.fg, Some(theme.diff_remove));
        assert_eq!(removed_span.style.bg, Some(theme.diff_remove_bg));

        let hunk = find("@@ -1,2 +1,2 @@");
        let hunk_span = hunk
            .spans
            .iter()
            .find(|span| span.content.contains("@@"))
            .expect("hunk span");
        assert_eq!(hunk_span.style.fg, Some(theme.diff_hunk));

        // Full-row tint pads to the requested width.
        assert_eq!(added.width(), 60);
        assert_eq!(removed.width(), 60);
    }

    #[test]
    fn diff_renderer_wraps_long_lines_with_tint() {
        let theme = Theme::default();
        let long = format!("+{}", "z".repeat(100));
        let lines = render_diff(&long, 30, &theme);
        assert!(lines.len() > 1);
        for line in &lines {
            assert!(line.width() <= 30);
            let span = line.spans.first().expect("span");
            assert_eq!(span.style.bg, Some(theme.diff_add_bg));
        }
    }

    #[test]
    fn diff_fence_in_markdown_is_colored() {
        let theme = Theme::default();
        let markdown = "Changes:\n```diff\n-old\n+new\n```";
        let lines = render_markdown(markdown, 60, &theme);
        let added = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.contains("+new"))
            .expect("diff fence routes to the diff renderer");
        assert_eq!(added.style.fg, Some(theme.diff_add));
    }

    #[test]
    fn very_narrow_widths_do_not_panic() {
        let theme = Theme::default();
        for width in 0..6 {
            let _ = render_markdown(
                "# heading\n\ntext *italic* and `code`\n```rust\nfn x() {}\n```",
                width,
                &theme,
            );
            let _ = render_diff("@@ -1 +1 @@\n-a\n+b", width, &theme);
            let _ = render_text_block("some text here", width, theme.base(), &[Span::raw("> ")]);
        }
    }

    #[test]
    fn clipping_keeps_whole_emoji_and_combining_clusters_within_the_cell_budget() {
        for cluster in ["🇨🇦", "e\u{301}", "👩‍💻", "👍🏽", "界", "✈️"] {
            let width = Span::raw(cluster).width();
            let input = format!("ab{cluster}cdef");
            assert_eq!(truncate_display(&input, 2 + width), "ab…", "{cluster}");
            assert_eq!(truncate_display(&input, 3 + width), format!("ab{cluster}…"));
            for budget in 0..=Span::raw(&input).width() + 1 {
                let clipped = truncate_display(&input, budget);
                assert!(
                    Span::raw(clipped.as_str()).width() <= budget,
                    "{input} @ {budget}"
                );
            }
        }
        assert_eq!(truncate_display("a\nbcdef", 3), "a\nb…");
    }

    #[test]
    fn truncate_display_adds_ellipsis() {
        assert_eq!(truncate_display("hello", 10), "hello");
        assert_eq!(truncate_display("hello world", 8), "hello w…");
        assert_eq!(truncate_display("hello", 0), "");
    }
}
