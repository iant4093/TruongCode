//! Capture only unobscured, staged stills from the actual private frame.
//! The normal cell renderer owns geometry, hit testing and all fallbacks.
use super::{centered_rect, media, AppState, Color, Frame, Overlay, Rect, Theme};
use crate::tui::{
    media::{Preview, Source},
    terminal::graphics::Tile,
    thumbnail::{session::Painted, Thumbnail},
};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Targets {
    pub(super) hits: Vec<Painted>,
    pub(super) staged: Vec<(usize, Rect)>,
}

pub(in crate::tui) fn collect(frame: &mut Frame, state: &AppState) -> Vec<Tile> {
    let mut tiles = Vec::new();
    if state.monochrome()
        || !state.tab_idle()
        || state.terminals.visible()
        || state.selection.active()
        || state.quit_armed
        || state.worker_parent.is_some()
        || state.permission_note.is_some()
        || state.pending_permission.is_some()
        || state.pending_question.is_some()
        || state.pending_secret.is_some()
        || state.debug.panel
    {
        return tiles;
    }
    let screen = frame.area();
    if let Overlay::Media(menu) = &state.overlay {
        if !state.detail_visible()
            || !menu
                .frame
                .is_some_and(|shown| shown.screen == screen.as_size())
            || !menu
                .item()
                .is_some_and(|item| matches!(item.source, Source::Staged(_)))
            || menu.motion.frame().is_some()
        {
            return tiles;
        }
        if let Preview::Ready(image) = &menu.preview {
            let preview = media::preview_area(screen);
            if let Some(layout) = menu
                .view
                .layout(preview.as_size(), image.pixels.dimensions())
            {
                let size = layout.size();
                let rect = centered_rect(preview, size.width, size.height);
                if let Some(tile) = take(frame, image, rect, layout.crop(), true) {
                    tiles.push(tile);
                }
            }
        }
    } else if state.overlay.is_none() && !state.leader_pending() && state.can_preview_images() {
        if let Some(images) = &state.prompt_images {
            for &(slot, rect) in &images.drawn {
                if let Some(image) = state.staged_thumbnail(slot) {
                    let (width, height) = image.pixels.dimensions();
                    let crop = Rect::new(0, 0, width as u16, height as u16);
                    if let Some(tile) = take(frame, image, rect, crop, false) {
                        tiles.push(tile);
                    }
                }
            }
        }
    }
    tiles
}

fn take(
    frame: &mut Frame,
    image: &Arc<Thumbnail>,
    area: Rect,
    crop: Rect,
    viewer: bool,
) -> Option<Tile> {
    if image.still.is_none()
        || area.is_empty()
        || area.intersection(frame.area()) != area
        || crop.is_empty()
        || u32::from(crop.right()) > image.pixels.width()
        || u32::from(crop.bottom()) > image.pixels.height()
    {
        return None;
    }
    let theme = Theme::default();
    let Color::Rgb(r, g, b) = theme.surface else {
        return None;
    };
    let size = frame.area().as_size();
    let buffer = frame.buffer_mut();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            if buffer[(x, y)].symbol() != "▀" {
                return None;
            }
        }
    }
    // Do not leave a block-glyph layer behind when a viewer closes.
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &mut buffer[(x, y)];
            cell.set_symbol(" ");
            cell.fg = theme.surface;
            cell.bg = theme.surface;
        }
    }
    Some(Tile {
        image: image.clone(),
        size,
        area,
        crop,
        viewer,
        background: [r, g, b],
    })
}
