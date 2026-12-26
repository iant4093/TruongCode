//! A temporary chat-local failure row, independent of terminal alerts.
use crate::tui::{markdown::truncate_display, state::AppState, tabs::Unread, theme::Theme};
use ratatui::{
    layout::{Rect, Size},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
    Frame,
};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) struct Target {
    pub(in crate::tui) button: Rect,
    pub(in crate::tui) slot: usize,
    pub(in crate::tui) screen: Size,
}

#[derive(Debug)]
pub(in crate::tui) struct Banner {
    pub(in crate::tui) id: Uuid,
    pub(in crate::tui) created: i64,
    pub(in crate::tui) until: Instant,
    detail: Option<String>,
    pub(in crate::tui) painted: Option<Target>,
    pub(in crate::tui) pressed: Option<Target>,
}

impl Banner {
    pub(in crate::tui) fn new(id: Uuid, created: i64, detail: Option<String>) -> Self {
        Self {
            id,
            created,
            until: Instant::now() + Duration::from_secs(8),
            detail,
            painted: None,
            pressed: None,
        }
    }

    pub(in crate::tui) fn keep_origin_only(&mut self) {
        self.detail = None;
        self.painted = None;
        self.pressed = None;
    }

    // A deleted, replaced or visited tab cannot retain an Open action.
    pub(in crate::tui) fn matches(&self, state: &AppState) -> bool {
        self.slot(state).is_some()
    }

    pub(in crate::tui) fn slot(&self, state: &AppState) -> Option<usize> {
        let active = state.session_id?;
        state
            .tabs
            .open
            .iter()
            .position(|tab| {
                tab.matches_primary(self.id, self.created)
                    && (active == self.id
                        || (tab.unread_kind == Some(Unread::Failed)
                            && !state.tabs.running.contains_key(&self.id)))
            })
            .map(|i| i + 1)
    }

    pub(in crate::tui) fn visible(&self, state: &AppState) -> bool {
        state.overlay.is_none()
            && state.tab_switch_ready()
            && !state.leader_pending()
            && !state.quit_armed
            && !state.selection.active()
            && !state.debug.panel
            && state.pip.is_none()
            && !state.terminals.visible()
            && !state.composer.rejected_setup
            && state.worker_parent.is_none()
            && Instant::now() < self.until
    }

    pub(in crate::tui) fn moved_screen(&self, size: Size) -> bool {
        self.painted.is_some_and(|p| p.screen != size)
            || self.pressed.is_some_and(|p| p.screen != size)
    }
}

// Take space only from the transcript, before scroll and selection hit
// testing. Nothing under the button should be selectable or clickable.
pub(super) fn draw(
    frame: &mut Frame,
    state: &AppState,
    area: &mut Rect,
    theme: &Theme,
) -> Option<Target> {
    let banner = state.failure.as_ref()?;
    if area.width < 18 || area.height < 4 || !banner.visible(state) {
        return None;
    }
    let slot = banner.slot(state)?;
    let hidden = state.session_id != Some(banner.id);
    let available = usize::from(area.width);
    let title = if hidden && available >= 38 {
        format!(" Session failed · Tab {slot}")
    } else {
        " Session failed".to_owned()
    };
    let button = if hidden {
        let with_key = format!(" Open · {} ", state.live_tab_key(slot));
        let choices = [with_key, " Open ".to_owned()];
        choices.into_iter().find(|action| {
            Span::raw(action.as_str()).width() + Span::raw(title.as_str()).width() + 2 <= available
        })
    } else {
        None
    };
    // Never show the provider response or another conversation's content in the foreground.
    let detail = banner
        .detail
        .as_deref()
        .filter(|_| !hidden && !state.quiet_mini());
    let height = if detail.is_some() || hidden && button.is_none() {
        2
    } else {
        1
    };
    let row = Rect { height, ..*area };
    area.y += height;
    area.height -= height;
    frame.render_widget(Block::new().style(Style::new().bg(theme.surface)), row);
    let bold = Style::new().fg(theme.error).add_modifier(Modifier::BOLD);
    frame.render_widget(
        Paragraph::new(Line::styled(title, bold)),
        Rect { height: 1, ..row },
    );
    let mut hit = None;
    if let Some(action) = button {
        let width = Span::raw(action.as_str()).width() as u16;
        let button = Rect::new(row.right() - 1 - width, row.y, width, 1);
        let style = Style::new()
            .fg(theme.ink)
            .bg(theme.accent)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        frame.render_widget(Paragraph::new(action).style(style), button);
        if state.view.mouse_capture {
            hit = Some(Target {
                screen: frame.area().as_size(),
                button,
                slot,
            });
        }
    } else if hidden {
        let key = format!("Open · {}", state.live_tab_key(slot));
        frame.render_widget(
            Paragraph::new(truncate_display(&key, available - 2))
                .style(Style::new().fg(theme.accent)),
            Rect::new(row.x + 1, row.y + 1, row.width - 2, 1),
        );
        return None;
    }
    if let Some(text) = detail {
        frame.render_widget(
            Paragraph::new(truncate_display(text, available - 2))
                .style(Style::new().fg(theme.text)),
            Rect::new(row.x + 1, row.y + 1, row.width - 2, 1),
        );
    }
    hit
}
