use super::{
    centered_rect, compact_prompts::Chrome, markdown, AppState, Block, Clear, Frame, Line,
    Paragraph, Span, Style, Theme, WrapMode,
};
use crate::tui::state::feedback::Form;

// Preserve whitespace at hard wraps. Word-wrapping a correction can hide a
// meaningful space in a filename. The cursor occupies one real column.
fn rows(note: &Form, width: usize, theme: &Theme, chrome: Chrome) -> (Vec<Line<'static>>, usize) {
    let (left, right) = note.parts();
    let marker = chrome.choose("▌", "|");
    let text = zeroize::Zeroizing::new(format!("{left}{marker}{right}"));
    let mut caret = 0;
    let rows = markdown::wrap_ranges(&text, width, WrapMode::Hard)
        .into_iter()
        .enumerate()
        .map(|(i, range)| {
            if range.contains(&left.len()) {
                caret = i;
                Line::from(vec![
                    Span::raw(text[range.start..left.len()].to_owned()),
                    Span::styled(marker, Style::new().fg(theme.accent)),
                    Span::raw(text[left.len() + marker.len()..range.end].to_owned()),
                ])
            } else {
                Line::raw(text[range].to_owned())
            }
        })
        .collect();
    (rows, caret)
}

pub(super) fn draw(frame: &mut Frame, state: &mut AppState) {
    let screen = frame.area();
    let theme = Theme::default();
    let chrome = Chrome::new(state, screen);
    frame.render_widget(Clear, screen);
    frame.render_widget(Block::new().style(theme.base()), screen);
    let current = state
        .permission_note
        .as_ref()
        .is_some_and(|form| form.matches(state));
    let Some(note) = &mut state.permission_note else {
        return;
    };
    note.painted = None;
    if !current {
        note.retire();
    }
    let hint = if note.closed {
        Some("Request closed · Esc to return")
    } else if state.directory_blurred {
        Some("Deny with note · paused")
    } else if screen.width < 40 || screen.height < 8 {
        Some("Resize or Esc to go back")
    } else {
        None
    };
    if let Some(message) = hint {
        let rect = centered_rect(screen, screen.width.min(40), 1);
        frame.render_widget(
            Paragraph::new(chrome.label(message)).style(theme.base()),
            rect,
        );
        return;
    }
    let width = screen.width.min(78);
    let (rows, caret) = rows(note, usize::from(width - 2), &theme, chrome);
    let height = screen
        .height
        .min(u16::try_from(rows.len() + 6).unwrap_or(u16::MAX));
    let rect = centered_rect(screen, width, height);
    let block = chrome.block("Deny with note".into(), theme.warning, &theme);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let space = usize::from(inner.height - 4);
    let fits = rows.len() <= space;
    let (left, right) = note.parts();
    let mut lines = vec![
        Line::styled(
            "Sent to the assistant. Saved in chat.",
            Style::new().fg(theme.warning),
        ),
        Line::default(),
    ];
    let offset = (caret + 1).saturating_sub(space);
    lines.extend(rows.into_iter().skip(offset).take(space));
    let status = if let Some(error) = note.error {
        Line::styled(chrome.label(error), Style::new().fg(theme.error))
    } else if !fits {
        Line::styled(
            "Shorten or resize to review all text",
            Style::new().fg(theme.warning),
        )
    } else {
        Line::styled(
            chrome.label(&format!(
                "{}/512 bytes · Ctrl+U Clear",
                left.len() + right.len()
            )),
            Style::new().fg(theme.muted),
        )
    };
    lines.push(status);
    let controls =
        if fits && note.error.is_none() && (!left.trim().is_empty() || !right.trim().is_empty()) {
            note.painted = Some(screen.as_size());
            "Enter Deny and send · Esc Back"
        } else {
            "Esc Back"
        };
    lines.push(Line::styled(
        chrome.label(controls),
        Style::new().fg(theme.accent),
    ));
    frame.render_widget(Paragraph::new(lines), inner);
}
