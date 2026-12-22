//! Optional, read-only chat context beside a diff. It has its own scroll
//! position, never borrows the editor, and never loads omitted history.

use super::{
    message_body, modal_block, render_text_block, AppState, Frame, Line, Paragraph, Rect, Theme,
    TranscriptEntry,
};
use crate::tui::{
    aside,
    export::text_part,
    mini,
    state::diff::{chat::Pane, Menu},
};

pub(super) fn available(area: Rect) -> bool {
    // Leave at least 40 columns for the chat and 80 for the review.
    area.width >= 120 && area.height >= 11
}

fn lines(state: &AppState, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let end = state.transcript.len();
    let start = end.saturating_sub(128);
    // A tool call for the same assistant can precede the visible tail.
    // Use the transcript's full visibility mask before clipping to recent rows.
    let hidden = state
        .quiet_mini()
        .then(|| mini::quiet::hidden(state, 0, end));
    let mut rest = 64 * 1024usize;
    let mut groups = Vec::new();
    for (index, entry) in state.transcript[start..end].iter().enumerate().rev() {
        let Some((_, text)) = text_part(entry) else {
            continue;
        };
        if state.media_history.contains(start + index)
            || matches!(entry, TranscriptEntry::Assistant{message_id,..} if hidden.as_ref().is_some_and(|set|set.contains(message_id)))
        {
            continue;
        }
        let user = matches!(entry, TranscriptEntry::User { .. });
        let mut group = vec![if user {
            Line::styled("You", theme.user)
        } else {
            Line::styled("Assistant", theme.accent)
        }];
        if text.len() > rest || !aside::printable(text) {
            group.push(Line::styled("Message omitted", theme.muted_style()));
            groups.push(group);
            break;
        }
        rest -= text.len();
        if user {
            group.extend(render_text_block(text, width, theme.base(), &[]));
        } else {
            group.extend(message_body(state, text, width, theme));
        }
        groups.push(group);
    }
    if groups.is_empty() {
        return vec![Line::styled(
            "No recent prompts or replies",
            theme.muted_style(),
        )];
    }
    groups.into_iter().rev().flatten().collect()
}

pub(super) fn draw(
    frame: &mut Frame,
    state: &AppState,
    menu: &Menu,
    theme: &Theme,
) -> (Rect, Pane) {
    let area = frame.area();
    let mut pane = menu.chat;
    pane.area = available(area).then(|| Rect {
        width: (area.width / 3).min(60),
        ..area
    });
    let Some(chat) = pane.area.filter(|_| pane.enabled) else {
        return (area, pane);
    };
    let block = modal_block("Recent chat".to_owned(), theme.secondary, theme);
    let inner = block.inner(chat);
    frame.render_widget(block, chat);
    let body = Rect {
        height: inner.height - 1,
        ..inner
    };
    let page = usize::from(body.height);
    let lines = lines(state, usize::from(body.width), theme);
    pane.max = lines.len().saturating_sub(page);
    pane.back = pane.back.min(pane.max);
    let top = pane.max - pane.back;
    let shown: Vec<_> = lines.into_iter().skip(top).take(page).collect();
    frame.render_widget(Paragraph::new(shown), body);
    let footer = Rect {
        x: inner.x,
        y: body.bottom(),
        width: inner.width,
        height: 1,
    };
    let position = if pane.back == 0 {
        "Latest".to_string()
    } else {
        format!("↑{}", pane.back)
    };
    let hint = if pane.max > 0 {
        format!("Alt+PgUp/PgDn · {position}")
    } else {
        "f Full screen".to_owned()
    };
    frame.render_widget(Paragraph::new(hint).style(theme.muted_style()), footer);
    let review = Rect {
        x: chat.right(),
        width: area.width - chat.width,
        ..area
    };
    (review, pane)
}
