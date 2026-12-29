//! Reserve space before laying out the transcript so a click on the
//! player can never activate a link, scrollbar or tool hidden behind it.
use super::{modal_block, render_thumbnail, AppState, Frame, Line, Paragraph, Rect, Style, Theme};
use crate::tui::media::{
    animation::Motion,
    pip::{Control, Paint},
};
use std::time::Duration;

pub(in crate::tui::render) fn fits(area: Rect) -> bool {
    area.width >= 60 && area.height >= 9
}

pub(in crate::tui::render) fn draw(
    frame: &mut Frame,
    state: &AppState,
    chat: &mut Rect,
    theme: &Theme,
) -> Option<Paint> {
    let player = state.pip.as_ref()?;
    if !fits(*chat) || !player.current(state) || player.screen != frame.area().as_size() {
        return None;
    }
    let motion = &player.viewer.motion;
    let image = motion.frame()?;
    let (playing, clock, sound) = motion.video_status(true)?;
    let width = (chat.width / 3).clamp(34, 48);
    let x = if player.left {
        chat.x
    } else {
        chat.right() - width
    };
    let area = Rect { x, width, ..*chat };
    let block = modal_block(format!("PiP · {clock}"), theme.accent, theme);
    let inner = block.inner(area);
    let mut paint = Paint {
        area,
        playing,
        buttons: [Rect::default(); 4],
        track: Rect::default(),
        repeat: Rect::default(),
    };
    let preview = Rect {
        height: inner.height - 3 - u16::from(state.view.mouse_capture),
        ..inner
    };
    frame.render_widget(block, area);
    render_thumbnail(frame, preview, image, theme);
    frame.render_widget(
        Paragraph::new(sound).centered().style(theme.muted_style()),
        Rect::new(inner.x, preview.bottom(), inner.width, 1),
    );
    if state.view.mouse_capture {
        paint.track = Rect::new(inner.x + 1, preview.bottom() + 1, inner.width - 11, 1);
        paint.repeat = Rect::new(paint.track.right() + 1, paint.track.y, 8, 1);
        let Motion::Loaded {
            clip,
            index,
            completed,
            looping,
            ..
        } = motion
        else {
            return None;
        };
        let total: Duration = clip.frames.iter().map(|(_, delay)| *delay).sum();
        let elapsed: Duration = clip
            .frames
            .iter()
            .take(*index)
            .map(|(_, delay)| *delay)
            .sum();
        let width = paint.track.width;
        let marker = if *completed > 0 {
            width - 1
        } else {
            (elapsed.as_nanos() * u128::from(width) / total.as_nanos().max(1)) as u16
        };
        let bar: String = (0..width)
            .map(|i| if i == marker { '●' } else { '─' })
            .collect();
        frame.render_widget(
            Paragraph::new(bar).style(Style::new().fg(theme.accent)),
            paint.track,
        );
        frame.render_widget(
            Paragraph::new("[Repeat]").style(Style::new().fg(if *looping {
                theme.accent
            } else {
                theme.secondary
            })),
            paint.repeat,
        );
    }
    for (i, control) in Control::ALL.into_iter().enumerate() {
        let width = inner.width / 2;
        let x = inner.x + (i as u16 % 2) * width;
        let y = inner.bottom() - 2 + i as u16 / 2;
        let label = Line::raw(control.label(&player.keys, playing));
        let len = label.width() as u16;
        // Keep the first cell fixed between Pause and Play so the
        // same physical click can resume a paused clip.
        let widest = len + u16::from(control == Control::Play && !playing);
        let hit = Rect::new(x + width.saturating_sub(widest) / 2, y, len, 1);
        paint.buttons[i] = hit;
        frame.render_widget(
            Paragraph::new(label).style(Style::new().fg(theme.secondary)),
            hit,
        );
    }
    chat.width -= width;
    if player.left {
        chat.x += width;
    }
    Some(paint)
}
