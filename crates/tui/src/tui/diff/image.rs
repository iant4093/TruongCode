//! A file card records metadata only. Image bytes can enter this
//! short-lived view after an explicit gesture on the selected, visible row.
use super::{
    AppState, Effect, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, Menu, Overlay, ReviewSource,
    Uuid,
};
use crate::{
    local_context::file::Stamp,
    tui::media::{ImageView, Preview},
};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use opencode_storage::repository::SessionRecord;
use ratatui::layout::Position;

#[derive(Clone, Copy, PartialEq)]
pub(in crate::tui) struct Raster {
    pub(in crate::tui) stamp: Stamp,
    pub(in crate::tui) parents: blake3::Hash,
    pub(in crate::tui) status: opencode_storage::review::ReviewFileStatus,
    pub(in crate::tui) mime: &'static str,
}

impl Raster {
    pub(in crate::tui) fn size(self) -> String {
        let kind = match self.mime {
            "image/jpeg" => "JPEG",
            "image/png" => "PNG",
            "image/webp" => "WebP",
            "image/gif" => "GIF",
            _ => "Image",
        };
        let bytes = self.stamp.length;
        if bytes < 1024 {
            format!("{kind} {bytes} B")
        } else {
            format!("{kind} {} KiB", bytes.div_ceil(1024))
        }
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Window {
    selection: usize,
    pub(in crate::tui) preview: Preview,
    pub(in crate::tui) view: ImageView,
}

impl Menu {
    fn image_row(&self) -> Option<(&str, Raster)> {
        if self.source != ReviewSource::Uncommitted
            || self.base.is_some()
            || self.bases.is_some()
            || self.help
            || self.limited
            || self.find.is_some()
            || self.filter.is_some()
            || self.choice.is_some()
            || self.confirm.is_some()
            || self.review_confirmation().is_some()
        {
            return None;
        }
        let file = self.current()?;
        if file.source != "Git" || file.hidden != 0 {
            return None;
        }
        Some((&file.path, file.raster?))
    }

    pub(in crate::tui) fn requested_image(
        &self,
        session: &SessionRecord,
        agent: &Option<String>,
    ) -> Option<(&str, Raster)> {
        let window = self.preview.as_ref()?;
        if window.selection != self.selected
            || !matches!(window.preview, Preview::Pending)
            || !self.owner.as_ref()?.current(session, agent)
        {
            return None;
        }
        self.image_row()
    }

    fn open_image(&mut self) -> Option<Uuid> {
        if self.preview.is_some()
            || self.loading.is_some()
            || self.pending.is_some()
            || self.page == 0
            || self.painted.image?.1 != self.selected
        {
            return None;
        }
        self.image_row()?;
        let ticket = Uuid::new_v4();
        self.pending = Some(ticket);
        self.preview = Some(Box::new(Window {
            selection: self.selected,
            preview: Preview::Pending,
            view: ImageView::default(),
        }));
        self.first_g = false;
        self.invalidate_files();
        Some(ticket)
    }

    pub(in crate::tui) fn image_pointer(&mut self, mouse: MouseEvent) -> Option<Uuid> {
        use MouseEventKind::*;
        let press = self.image_press.take();
        if !mouse.modifiers.is_empty() {
            return None;
        }
        let point = Position::new(mouse.column, mouse.row);
        if let Some(window) = &mut self.preview {
            if let Preview::Ready(image) = &window.preview {
                if matches!(mouse.kind, ScrollUp | ScrollDown) {
                    let area = self.painted.viewport.filter(|area| area.contains(point))?;
                    let mut view = window.view;
                    view.painted = Some(area.as_size());
                    window.view = view.wheel(
                        image.pixels.dimensions(),
                        (point.x - area.x, point.y - area.y),
                        mouse.kind == ScrollUp,
                    )?;
                    self.painted.viewport = None;
                }
            }
            return None;
        }
        let hit = self
            .painted
            .image
            .filter(|(area, _)| area.contains(point))?;
        match mouse.kind {
            Down(MouseButton::Left) => self.image_press = Some(hit),
            Up(MouseButton::Left) if press == Some(hit) => return self.open_image(),
            _ => {}
        }
        None
    }
}

impl AppState {
    pub(in crate::tui) fn diff_image_key(&mut self, key: KeyEvent) -> Option<Vec<Effect>> {
        self.displayed_diff()?;
        let Overlay::Diff(menu) = &mut self.overlay else {
            return None;
        };
        menu.image_press = None;
        let plain = key.modifiers.is_empty();
        let press = key.kind == KeyEventKind::Press;
        let Some(window) = &mut menu.preview else {
            if plain && press && key.code == KeyCode::Enter {
                let id = menu.open_image()?;
                self.suppress_repeat = true;
                return Some(vec![Effect::Diff(id)]);
            }
            return None;
        };
        if plain && key.code == KeyCode::F(7) {
            return None;
        }
        if plain && matches!(key.code, KeyCode::Esc | KeyCode::Char('q'))
            || key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            if press {
                self.suppress_repeat = true;
                menu.preview = None;
                menu.loading = None;
                menu.pending = None;
                menu.invalidate_files();
            }
        } else if let Some(area) = menu.painted.viewport {
            window.view.painted = Some(area.as_size());
            if window.view.handle(key, &window.preview) {
                menu.painted.viewport = None;
            }
        }
        Some(Vec::new())
    }
}
