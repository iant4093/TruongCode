//! Map the already decoded thumbnail into a bounded grid of half-blocks.
//! Zoom never makes a larger bitmap. Only cells in the viewport are sampled.
use super::Preview;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Size;

const MAX_ZOOM: f64 = 32.0;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Fit,
    Fill,
    Zoom(f64),
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::tui) struct ImageView {
    mode: Mode,
    // Fractions of the source keep the center stable across terminal resizes.
    center: (f64, f64),
    pub(in crate::tui) painted: Option<Size>,
}

impl Default for ImageView {
    fn default() -> Self {
        Self {
            mode: Mode::Fit,
            center: (0.5, 0.5),
            painted: None,
        }
    }
}

#[derive(Clone, Copy)]
struct Axis {
    scaled: u32,
    visible: u32,
    start: u32,
}

impl Axis {
    fn new(extent: u32, limit: u32, scale: f64, center: f64) -> Self {
        let scaled = ((f64::from(extent) * scale).round() as u32).max(1);
        let visible = scaled.min(limit);
        let start = (center * f64::from(scaled) - f64::from(visible) / 2.0)
            .round()
            .clamp(0.0, f64::from(scaled - visible)) as u32;
        Self {
            scaled,
            visible,
            start,
        }
    }

    fn pan(self, direction: i32) -> f64 {
        let step = f64::from(self.visible.div_ceil(8));
        let start = (f64::from(self.start) + f64::from(direction) * step)
            .clamp(0.0, f64::from(self.scaled - self.visible));
        (start + f64::from(self.visible) / 2.0) / f64::from(self.scaled)
    }

    fn sample(self, cell: u32, source: u32) -> u32 {
        (u64::from(self.start + cell) * u64::from(source) / u64::from(self.scaled)) as u32
    }
}

pub(in crate::tui) struct Layout {
    x: Axis,
    y: Axis,
    source: (u32, u32),
    zoom: f64,
}

impl Layout {
    pub(in crate::tui) fn size(&self) -> Size {
        Size::new(self.x.visible as u16, self.y.visible.div_ceil(2) as u16)
    }

    pub(in crate::tui) fn pixel(&self, x: u16, y: u32) -> Option<(u32, u32)> {
        let x = u32::from(x);
        (x < self.x.visible && y < self.y.visible).then(|| {
            (
                self.x.sample(x, self.source.0),
                self.y.sample(y, self.source.1),
            )
        })
    }
}

impl ImageView {
    pub(in crate::tui) fn layout(self, area: Size, source: (u32, u32)) -> Option<Layout> {
        let (width, height) = (u32::from(area.width), u32::from(area.height) * 2);
        if width == 0 || height == 0 || source.0 == 0 || source.1 == 0 {
            return None;
        }
        let horizontal = f64::from(width) / f64::from(source.0);
        let vertical = f64::from(height) / f64::from(source.1);
        let fit = horizontal.min(vertical);
        let zoom = match self.mode {
            Mode::Fit => 1.0,
            Mode::Fill => (horizontal.max(vertical) / fit).min(MAX_ZOOM),
            Mode::Zoom(scale) => scale,
        };
        let scale = zoom * fit;
        Some(Layout {
            x: Axis::new(source.0, width, scale, self.center.0),
            y: Axis::new(source.1, height, scale, self.center.1),
            source,
            zoom,
        })
    }

    pub(in crate::tui) fn label(self) -> String {
        match self.mode {
            Mode::Fit => "Fit".into(),
            Mode::Fill => "Fill".into(),
            Mode::Zoom(scale) => format!("Zoom {:.0}%", scale * 100.0),
        }
    }

    pub(super) fn handle(&mut self, key: KeyEvent, preview: &Preview) -> bool {
        let Preview::Ready(image) = preview else {
            return false;
        };
        let panning = self.mode != Mode::Fit;
        let Some(layout) = self
            .painted
            .and_then(|size| self.layout(size, image.pixels.dimensions()))
        else {
            // While the frame is stale, a pan must never become navigation.
            return panning && matches!(key.code, KeyCode::Up | KeyCode::Down);
        };
        let plain = key.modifiers.is_empty();
        let shift = key.modifiers == KeyModifiers::SHIFT;
        if !plain && !shift {
            return false;
        }
        let mut movement = (0, 0);
        match key.code {
            KeyCode::Char('+' | '=') => self.mode = Mode::Zoom((layout.zoom * 1.5).min(MAX_ZOOM)),
            KeyCode::Char('-') if plain => {
                self.mode = if layout.zoom <= 1.5 {
                    Mode::Fit
                } else {
                    Mode::Zoom(layout.zoom / 1.5)
                };
            }
            KeyCode::Char('f' | 'F') => {
                self.mode = if self.mode == Mode::Fill {
                    Mode::Fit
                } else {
                    Mode::Fill
                };
            }
            KeyCode::Char('r' | 'R') => self.mode = Mode::Fit,
            KeyCode::Left if shift => movement.0 = -1,
            KeyCode::Right if shift => movement.0 = 1,
            KeyCode::Up if shift || panning => movement.1 = -1,
            KeyCode::Down if shift || panning => movement.1 = 1,
            _ => return false,
        }
        self.center = if self.mode == Mode::Fit {
            (0.5, 0.5)
        } else {
            (layout.x.pan(movement.0), layout.y.pan(movement.1))
        };
        true
    }
}
