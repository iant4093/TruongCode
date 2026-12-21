//! The OS supplies physical screen rectangles. Remember the normal client
//! size and its offset within that screen in logical units. This avoids
//! scaling an absolute desktop coordinate across a mixed-DPI boundary.

use serde::{Deserialize, Serialize};

pub(super) const DEFAULT: [u32; 2] = [1280, 820];
pub(super) const MINIMUM: [u32; 2] = [940, 620];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Screen {
    pub origin: [i32; 2],
    pub work: [i32; 2],
    pub size: [u32; 2],
    pub scale: f64,
}

impl Screen {
    fn usable(self) -> bool {
        (0.25..=16.).contains(&self.scale)
            && (0..2).all(|i| {
                self.size[i] > 0 && self.work[i].checked_add_unsigned(self.size[i]).is_some()
            })
    }

    fn has_window(self, bounds: Bounds) -> bool {
        (0..2).all(|i| {
            i64::from(bounds.position[i]) < i64::from(self.work[i]) + i64::from(self.size[i])
                && i64::from(bounds.position[i]) + i64::from(bounds.outer[i])
                    > i64::from(self.work[i])
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Bounds {
    pub position: [i32; 2],
    pub inner: [u32; 2],
    pub outer: [u32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Mode {
    Normal,
    Maximized,
    // Hidden to tray, minimized or in a transient native full-screen space.
    Ignore,
}

/// The v1 record contains geometry alone. There are no session IDs, paths,
/// display names, drafts or commands to interpret at startup.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Frame {
    monitor: [i32; 2],
    offset: [i32; 2],
    client: [u32; 2],
    chrome: [u32; 2],
    maximized: bool,
}

impl Frame {
    pub fn valid(&self) -> bool {
        (0..2).all(|i| {
            self.client[i] > 0
                && self.client[i] <= 65536
                && self.chrome[i] <= 256
                && self.offset[i].unsigned_abs() <= 65536
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Plan {
    pub position: [i32; 2],
    pub scale: f64,
    pub client: [u32; 2],
    pub minimum: [f64; 2],
    pub maximized: bool,
}

pub(super) fn observe(
    previous: Option<Frame>,
    mode: Mode,
    screen: Screen,
    bounds: Bounds,
) -> Option<Frame> {
    if mode == Mode::Ignore || !screen.usable() {
        return None;
    }
    if mode == Mode::Maximized {
        // A maximized window can move between monitors. Remember which
        // monitor it is on, without overwriting its restore dimensions.
        let mut frame = previous.unwrap_or(Frame {
            monitor: screen.origin,
            offset: [0, 0],
            client: DEFAULT,
            chrome: [0, 0],
            maximized: true,
        });
        frame.maximized = true;
        frame.monitor = screen.origin;
        return Some(frame);
    }
    if !screen.has_window(bounds) || bounds.inner.contains(&0) {
        return None;
    }
    let frame = Frame {
        monitor: screen.origin,
        offset: std::array::from_fn(|i| {
            ((f64::from(bounds.position[i]) - f64::from(screen.work[i])) / screen.scale).round()
                as i32
        }),
        client: bounds
            .inner
            .map(|value| (f64::from(value) / screen.scale).round() as u32),
        chrome: std::array::from_fn(|i| {
            (f64::from(bounds.outer[i].saturating_sub(bounds.inner[i])) / screen.scale).ceil()
                as u32
        }),
        maximized: false,
    };
    frame.valid().then_some(frame)
}

/// Screens are supplied primary first. A disconnected display gets a
/// centered fallback. Every axis fits the usable area, including frames
/// saved before the taskbar, Dock, scaling or resolution changed.
pub(super) fn fit(saved: Option<Frame>, screens: &[Screen]) -> Option<Plan> {
    fit_for(saved, screens, MINIMUM)
}

pub(super) fn fit_for(
    saved: Option<Frame>,
    screens: &[Screen],
    minimum_size: [u32; 2],
) -> Option<Plan> {
    let saved = saved.filter(Frame::valid);
    let exact = saved.and_then(|frame| {
        screens
            .iter()
            .find(|s| s.usable() && s.origin == frame.monitor)
    });
    let screen = exact.or_else(|| screens.iter().find(|s| s.usable()))?;
    let desired = saved.map_or(DEFAULT, |f| f.client);
    let mut plan = Plan {
        position: screen.work,
        scale: screen.scale,
        client: [0, 0],
        minimum: [0., 0.],
        maximized: saved.is_some_and(|f| f.maximized),
    };
    for i in 0..2 {
        let scale = screen.scale;
        let chrome = saved.map_or(0, |f| (f64::from(f.chrome[i]) * scale).ceil() as u32);
        // Even an old frame from a differently decorated window must
        // leave enough client area to reach the controls.
        let available = screen.size[i] - chrome.min(screen.size[i] / 4);
        let minimum = (f64::from(minimum_size[i]) * scale).ceil() as u32;
        let client = ((f64::from(desired[i]) * scale).round() as u32)
            .clamp(minimum.min(available), available);
        plan.client[i] = client;
        plan.minimum[i] = f64::from(minimum.min(available)) / scale;
        let free = available - client;
        let inset = match (exact, saved) {
            (Some(_), Some(frame)) => {
                ((f64::from(frame.offset[i]) * scale).round() as u32).min(free)
            }
            _ => free / 2,
        };
        plan.position[i] = screen.work[i].checked_add_unsigned(inset)?;
    }
    Some(plan)
}
