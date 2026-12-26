//! Numbered attachment cards live entirely in the unused header columns.
//! Never ask for another preview or include another attachment's name.
use super::{AppState, MediaViewer, Source, Thumbnail};
use ratatui::layout::Rect;
use std::sync::Arc;

pub(in crate::tui) fn visible(state: &AppState, menu: &MediaViewer) -> bool {
    state.transcript_epoch == menu.opened_epoch
        && state.media_visible()
        && !menu.removing()
        && menu.panel.is_none()
        && !menu.rows.iter().any(|row| match row.source {
            Source::Tool(..) => state.view.hide_tool_details,
            Source::Staged(_) => state.worker_parent.is_some(),
            Source::User(_) => false,
        })
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::tui) struct Strip {
    first: usize,
    count: u16,
    width: u16,
    row: Rect,
}

impl Strip {
    pub(in crate::tui) fn new(
        inner: Rect,
        used: usize,
        selected: usize,
        length: usize,
    ) -> Option<Self> {
        // Keep both metadata lines, a two-cell gutter and all image pixels.
        if inner.height < 20 || length < 2 || selected >= length {
            return None;
        }
        let free = inner
            .width
            .checked_sub(u16::try_from(used).ok()?)?
            .checked_sub(2)?;
        let count = (free.saturating_add(1) / 13)
            .min(u16::try_from(length).ok()?)
            .min(6);
        if count < 2 {
            return None;
        }
        let width = ((free + 1) / count - 1).min(18);
        let total = count * (width + 1) - 1;
        let first = selected
            .saturating_sub(usize::from(count) / 2)
            .min(length - usize::from(count));
        Some(Self {
            first,
            count,
            width,
            row: Rect::new(inner.right() - total, inner.y, total, 2),
        })
    }

    pub(in crate::tui) fn cards(self) -> impl Iterator<Item = (usize, Rect)> {
        (0..self.count).map(move |slot| {
            (
                self.first + usize::from(slot),
                Rect::new(
                    self.row.x + slot * (self.width + 1),
                    self.row.y,
                    self.width,
                    self.row.height,
                ),
            )
        })
    }
}

pub(in crate::tui) fn cached<'a>(
    state: &'a AppState,
    menu: &MediaViewer,
    index: usize,
) -> Option<&'a Arc<Thumbnail>> {
    if index == menu.selected || menu.staged_batch != state.pending_files.batch_id() {
        return None;
    }
    let Source::Staged(slot) = menu.rows.get(index)?.source else {
        return None;
    };
    state.staged_thumbnail(slot)
}

pub(in crate::tui) fn kind(mime: &str) -> &'static str {
    match mime {
        "image/png" => "PNG",
        "image/jpeg" => "JPEG",
        "image/webp" => "WebP",
        "image/gif" => "GIF",
        "application/pdf" => "PDF",
        mime if mime.starts_with("audio/") => "Audio",
        mime if mime.starts_with("video/") => "Video",
        _ => "File",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_fit_the_remaining_header_without_clipping_or_overwriting_metadata() {
        for width in [1, 40, 58, 73, 91, 98] {
            let inner = Rect::new(3, 4, width, 20);
            for used in [0, 3, 33, 48, 71, 98, usize::MAX] {
                for selected in [0, 1, 44, 129] {
                    let strip = Strip::new(inner, used, selected, 130);
                    if used.saturating_add(27) > usize::from(width) {
                        assert!(strip.is_none());
                        continue;
                    }
                    let cards: Vec<_> = strip.unwrap().cards().collect();
                    assert!((2..=6).contains(&cards.len()));
                    assert!(cards.iter().any(|(index, _)| *index == selected));
                    assert!(cards
                        .windows(2)
                        .all(|pair| pair[0].1.right() < pair[1].1.left()));
                    for (index, rect) in cards {
                        assert!(index < 130 && (12..=18).contains(&rect.width));
                        assert!(rect.left() >= inner.left() + used as u16 + 2);
                        assert!(rect.right() <= inner.right() && rect.bottom() <= inner.y + 2);
                    }
                }
            }
        }
        assert!(Strip::new(Rect::new(0, 0, 98, 19), 20, 0, 2).is_none());
        assert!(Strip::new(Rect::new(0, 0, 98, 20), 20, 0, 1).is_none());
    }
}
