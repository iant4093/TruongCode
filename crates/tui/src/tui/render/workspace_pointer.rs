//! Workspace gestures change the highlight only. The complete path or
//! chat ID still has to be painted and confirmed with a fresh key.
use super::tab_picker::Frame;
use crate::tui::{
    sessions,
    state::{AppState, Overlay},
    workspace::RECENT_CHAT_LIMIT,
};
use crossterm::event::{MouseButton::Left, MouseEvent, MouseEventKind::*};
use ratatui::{
    layout::{Position, Rect},
    text::Span,
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
};
use uuid::Uuid;

pub(super) fn capture(
    state: &AppState,
    area: Rect,
    inner: Rect,
    first: usize,
    rows: usize,
    query: &str,
) -> Option<Box<Frame>> {
    if rows == 0 || Span::raw(query).width() > usize::from(inner.width) {
        return None;
    }
    Frame::capture(state, area.as_size(), first..first + rows)
}

pub(super) fn stamp(state: &AppState, visible: Range<usize>) -> Option<u64> {
    let Overlay::Workspaces(menu) = &state.overlay else {
        return None;
    };
    if !state.view.mouse_capture
        || !state.tab_idle()
        || state.worker_parent.is_some()
        || state.selection.active()
        || state.leader_at.is_some()
        || state.picker_barrier
        || state.clipboard_barrier
        || state.history_barrier
        || state.session_id != Some(menu.session)
        || !menu.can_page()
        || menu.loading()
        || menu.scope_error.is_some()
        || !visible.contains(&menu.selected)
        || menu.matches.len() > RECENT_CHAT_LIMIT
        || !sessions::plain_filter(&menu.query, 256)
        || sessions::literal_id(&menu.query).is_some()
        || (menu.list.is_chats() && sessions::chat_literal_id(&menu.query).is_some())
        || Uuid::parse_str(menu.query.trim()).is_ok()
    {
        return None;
    }
    let selected = menu.selection()?;
    if menu.list.is_chats() {
        if menu.visible_chat.is_none() || menu.visible_chat != selected.target.session {
            return None;
        }
    } else if menu.visible_folder.as_deref() != Some(selected) {
        return None;
    }
    let mut stamp = DefaultHasher::new();
    state.workspace_root.hash(&mut stamp);
    state.transcript_epoch.hash(&mut stamp);
    state.mini_replay.hash(&mut stamp);
    state.mode.as_str().hash(&mut stamp);
    state.model_id.hash(&mut stamp);
    menu.session.hash(&mut stamp);
    menu.title().hash(&mut stamp);
    menu.query.hash(&mut stamp);
    menu.selected.hash(&mut stamp);
    menu.matches.hash(&mut stamp);
    // A wheel burst can go beyond the painted window. Pin the ordered
    // identities too, without retaining any labels, paths or query text.
    for (position, &index) in menu.matches.iter().enumerate() {
        let row = menu.rows.get(index)?;
        let target = &row.target;
        target.identity.device.hash(&mut stamp);
        target.identity.file.hash(&mut stamp);
        target.session.hash(&mut stamp);
        if menu.list.is_chats() {
            let chat = target.chat.as_ref()?;
            if chat.source.id != menu.session || Some(chat.destination.id) != target.session {
                return None;
            }
            chat.source.updated_at.hash(&mut stamp);
            chat.destination.created_at.hash(&mut stamp);
            chat.destination.updated_at.hash(&mut stamp);
        }
        if visible.contains(&position) {
            target.path.hash(&mut stamp);
            target.repository.hash(&mut stamp);
            row.label.hash(&mut stamp);
            row.current.hash(&mut stamp);
            row.resume.hash(&mut stamp);
        }
    }
    Some(stamp.finish())
}

impl AppState {
    pub(in crate::tui) fn workspace_mouse(
        &mut self,
        mouse: MouseEvent,
        frame: Option<Box<Frame>>,
    ) -> bool {
        let Overlay::Workspaces(menu) = &self.overlay else {
            return false;
        };
        if !self.view.mouse_capture || !menu.can_page() || menu.loading() {
            return false;
        }
        // Even an interrupted gesture cannot let a queued Enter act on
        // the old row. Ordinary pointer motion never schedules a redraw.
        let relevant = matches!(mouse.kind, Down(Left) | Up(Left) | ScrollUp | ScrollDown);
        if relevant {
            self.await_picker_frame();
        }
        let Some(mut frame) = frame else {
            return relevant;
        };
        let pressed = frame.workspace_press.take();
        if !relevant || !mouse.modifiers.is_empty() {
            if pressed.is_some() || frame.waiting() {
                return true;
            }
            self.tabs.picker = Some(frame);
            return relevant;
        }
        if !frame.current(self) {
            return true;
        }
        let point = Position::new(mouse.column, mouse.row);
        let Some(index) = frame.workspace_hit(point) else {
            return true;
        };
        match mouse.kind {
            ScrollUp | ScrollDown if pressed.is_none() => frame.wheel(self, mouse.kind == ScrollUp),
            Down(Left) if pressed.is_none() && !frame.waiting() => {
                frame.workspace_press = Some(point)
            }
            Up(Left) if pressed == Some(point) => {
                if let Overlay::Workspaces(menu) = &mut self.overlay {
                    menu.invalidate();
                    menu.selected = index;
                }
                return true;
            }
            _ => return true,
        }
        self.tabs.picker = Some(frame);
        true
    }
}
