//! Pointer interaction uses only the painted track and wrapped row count.
//! No transcript, row index or terminal state is reconstructed on mouse input.
use super::AppState;
use crate::tui::display::TranscriptDisplay;
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::{buffer::Buffer, layout::Rect};
use uuid::Uuid;

pub(in crate::tui) const THUMB: &str = "┃";

#[derive(Debug, Clone, Copy)]
pub(in crate::tui) struct Track {
    area: Rect,
    rows: usize,
    start: u16,
    length: u16,
}

impl Track {
    /// Use the actual thumb, even when the terminal can only show one cell
    /// for thousands of rows. This visits only the scrollbar's column.
    pub(in crate::tui) fn painted(buffer: &Buffer, area: Rect, rows: usize) -> Option<Self> {
        let x = area.right().checked_sub(1)?;
        let thumb = |y: &u16| {
            buffer
                .cell((x, *y))
                .is_some_and(|cell| cell.symbol() == THUMB)
        };
        let first = (area.y..area.bottom()).find(thumb)?;
        let length = (first..area.bottom()).take_while(thumb).count() as u16;
        (length > 0 && length < area.height).then_some(Self {
            area,
            rows,
            start: first - area.y,
            length,
        })
    }

    fn max(&self) -> usize {
        self.rows.saturating_sub(usize::from(self.area.height))
    }

    /// Invert Ratatui's rounded row-to-track projection. The two endpoints
    /// must reach the absolute start and end even for a one-cell thumb.
    fn top(&self, requested: u16) -> usize {
        if requested == 0 {
            return 0;
        }
        if requested >= self.area.height - self.length {
            return self.max();
        }
        let height = usize::from(self.area.height);
        let numerator = self
            .rows
            .saturating_mul(usize::from(requested))
            .saturating_add(height / 2);
        (numerator / height).min(self.max())
    }
}

#[derive(Debug, Clone, Copy)]
struct Grip {
    offset: u16,
    last_row: u16,
}

#[derive(Debug, Clone, Copy)]
pub(in crate::tui) struct Pointer {
    session: Uuid,
    epoch: u64,
    view: TranscriptDisplay,
    track: Track,
    grip: Option<Grip>,
}

impl AppState {
    pub(in crate::tui) fn accepts_scrollbar(&self) -> bool {
        self.view.scrollbar
            && self.view.mouse_capture
            && self.session_id.is_some()
            && self.overlay.is_none()
            && self.prompt_available()
            && !self.quit_armed
            && self.leader_at.is_none()
            && !self.composer.rejected_setup
    }

    fn current_scrollbar(&self) -> Option<Pointer> {
        self.scrollbar_input.filter(|bar| {
            self.accepts_scrollbar()
                && Some(bar.session) == self.session_id
                && bar.epoch == self.transcript_epoch
                && bar.view == self.view
        })
    }

    pub(in crate::tui) fn bind_scrollbar(&mut self, track: Option<Track>) {
        let Some((session, track)) = self
            .session_id
            .zip(track)
            .filter(|_| self.accepts_scrollbar())
        else {
            self.scrollbar_input = None;
            return;
        };
        let grip = self
            .current_scrollbar()
            .filter(|bar| bar.track.area == track.area)
            .and_then(|bar| bar.grip)
            .filter(|grip| grip.offset < track.length);
        self.scrollbar_input = Some(Pointer {
            session,
            epoch: self.transcript_epoch,
            view: self.view,
            track,
            grip,
        });
    }

    /// True only when the viewport actually moved. A drag is captured by a
    /// plain left press on the thumb. Release anywhere ends it.
    pub(in crate::tui) fn scrollbar_pointer(&mut self, mouse: MouseEvent) -> bool {
        let Some(mut bar) = self.current_scrollbar() else {
            self.scrollbar_input = None;
            return false;
        };
        let previous = bar.grip.take();
        self.scrollbar_input = Some(bar);
        if !mouse.modifiers.is_empty() {
            return false;
        }
        let track = bar.track;
        let height = usize::from(track.area.height);
        let row = mouse.row.saturating_sub(track.area.y);
        let current = track.max().saturating_sub(self.scroll_back);
        let next = match mouse.kind {
            MouseEventKind::Down(MouseButton::Left)
                if mouse.column == track.area.right() - 1
                    && mouse.row >= track.area.y
                    && mouse.row < track.area.bottom() =>
            {
                self.reset_interrupt();
                if row < track.start {
                    current.saturating_sub(height)
                } else if row >= track.start + track.length {
                    current.saturating_add(height).min(track.max())
                } else {
                    bar.grip = Some(Grip {
                        offset: row - track.start,
                        last_row: mouse.row,
                    });
                    self.scrollbar_input = Some(bar);
                    return false;
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let Some(mut grip) = previous else {
                    return false;
                };
                let moved = grip.last_row != mouse.row;
                grip.last_row = mouse.row;
                bar.grip = Some(grip);
                self.scrollbar_input = Some(bar);
                if !moved {
                    return false;
                }
                track.top(row.saturating_sub(grip.offset))
            }
            _ => return false,
        };
        if next > current {
            self.scroll_down(next - current);
        } else if next < current {
            self.scroll_up(current - next);
        } else if next == track.max() && !self.follow_latest {
            self.follow_latest();
        } else {
            return false;
        }
        true
    }
}
