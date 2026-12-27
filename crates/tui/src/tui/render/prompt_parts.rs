//! Decoration of visible user text only. A mention is an inert token,
//! not proof of skill availability, loading or filesystem access.
use super::{markdown, render_text_block, AppState, Line, Span, Style, Theme};

pub(super) enum Parts {
    Plain,
    Mentions,
    Media,
}

impl Parts {
    pub(super) fn new(state: &AppState, index: usize, text: &str) -> Self {
        if state.quiet_mini() || state.worker_parent.is_some() || state.session_id.is_none() {
            return Self::Plain;
        }
        if state.media_history.contains(index) {
            return if state.media_history.is_caption(index, text) {
                Self::Media
            } else {
                Self::Plain
            };
        }
        if text.len() <= 16 * 1024
            && text.contains('@')
            && !text.contains('`')
            && !text
                .chars()
                .any(|c| !matches!(c, '\n' | '\t') && super::super::palette::unsafe_character(c))
        {
            Self::Mentions
        } else {
            Self::Plain
        }
    }

    pub(super) fn render(
        &self,
        text: &str,
        width: usize,
        theme: &Theme,
        base: Style,
        prefix: Span<'static>,
    ) -> Vec<Line<'static>> {
        match self {
            Self::Plain => render_text_block(text, width, base, &[prefix]),
            Self::Media => render_text_block(text, width, theme.keycap().fg(theme.user), &[prefix]),
            Self::Mentions => {
                let mut remaining = 32;
                markdown::styled_text_block(text, width, &[prefix], |line| {
                    mentions(line, base, theme.keycap(), &mut remaining)
                })
            }
        }
    }
}

// Only self-contained @ids get a tint. Leave punctuation, emails,
// session references, paths and any surrounding Unicode unchanged.
fn mentions(line: &str, base: Style, token: Style, remaining: &mut usize) -> Line<'static> {
    let mut spans = Vec::new();
    let mut start = 0;
    let mut copied = 0;
    for word in line.split_inclusive(char::is_whitespace) {
        if *remaining == 0 {
            break;
        }
        let raw = word.trim_end();
        let stem = opencode_tools::skill::mention_stem(raw);
        if stem
            .strip_prefix('@')
            .is_some_and(opencode_integrations::config::valid_skill_mention_id)
        {
            if start > copied {
                spans.push(Span::styled(line[copied..start].to_owned(), base));
            }
            spans.push(Span::styled(stem.to_owned(), token));
            copied = start + stem.len();
            *remaining -= 1;
        }
        start += word.len();
    }
    if copied < line.len() || spans.is_empty() {
        spans.push(Span::styled(line[copied..].to_owned(), base));
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn canvas(state: &AppState, text: &str, width: usize) -> Vec<Line<'static>> {
        let theme = Theme::default();
        let prefix = Span::styled("▌ ", theme.base().fg(theme.user));
        let actual =
            Parts::new(state, 0, text).render(text, width, &theme, theme.base(), prefix.clone());
        let expected = render_text_block(text, width, theme.base(), &[prefix]);
        assert_eq!(
            actual.iter().map(ToString::to_string).collect::<Vec<_>>(),
            expected.iter().map(ToString::to_string).collect::<Vec<_>>()
        );
        actual
    }
    #[test]
    fn prompt_parts_are_inert_bounded_and_wrap_as_unstyled_unicode_text() {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        let theme = Theme::default();
        let text="始 🙂 e\u{301}\t@rust, @a-b. @file.ext!\nmail@org @session:here @src/a @/path @trailing/ @.test";
        for width in 1..=72 {
            canvas(&state, text, width);
        }
        let tint = |state: &AppState, text: &str| {
            canvas(state, text, 140)
                .into_iter()
                .flat_map(|line| line.spans)
                .filter(|s| s.style.bg == Some(theme.surface_alt))
                .map(|s| s.content.into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(tint(&state, text), ["@rust", "@a-b", "@file.ext"]);
        assert_eq!(tint(&state, &"@word ".repeat(120)).len(), 32);
        for invalid in [
            "[image: diagram.png]",
            "[PDF: notes.pdf]",
            "`@code` @example",
            "\u{202e}@name",
            "@run\rnow",
            "@a/@b",
        ] {
            assert!(tint(&state, invalid).is_empty(), "{invalid:?}");
        }
        state.mini_replay = Some(2);
        state.mini_quiet = true;
        assert!(tint(&state, text).is_empty());
        state.mini_quiet = false;
        state
            .media_history
            .record(0, Some("letters.png"), "image/png", "AA==", false);
        assert!(tint(&state, "[image: diagram.png]").is_empty());
        assert!(tint(&state, "@code").is_empty());
        assert_eq!(
            tint(&state, "[image: letters.png]"),
            ["[image: letters.png]"]
        );
        state.worker_parent = Some(Uuid::new_v4());
        assert!(tint(&state, "[image: letters.png]").is_empty());
    }
}
