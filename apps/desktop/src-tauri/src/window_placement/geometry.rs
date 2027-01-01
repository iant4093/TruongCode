//! The OS supplies physical screen rectangles. Remember the normal client
//! size and its offset within that screen in logical units. This avoids
//! scaling an absolute desktop coordinate across a mixed-DPI boundary.

use serde::{Deserialize, Serialize};

pub(super) const DEFAULT: [u32; 2] = [1280, 820];
pub(super) const MINIMUM: [u32; 2] = [940, 620];
pub(crate) const CHAT_MINIMUM: [u32; 2] = [480, 360];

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

/// The builder centers a new child in logical units. Bound its minimum
/// too, or the native constraints can undo a smaller initial size.
pub(super) fn child_size(
    screen: Option<Screen>,
    mut client: [f64; 2],
    minimum: [u32; 2],
) -> ([f64; 2], [f64; 2]) {
    let mut minimum = minimum.map(f64::from);
    if let Some(screen) = screen.filter(|s| s.usable()) {
        for i in 0..2 {
            let available = f64::from(screen.size[i]) / screen.scale;
            minimum[i] = minimum[i].min(available);
            client[i] = client[i].clamp(minimum[i], available);
        }
    }
    (client, minimum)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Bounds {
    pub position: [i32; 2],
    pub inner: [u32; 2],
    pub outer: [u32; 2],
}

/// Keep the entire display rectangle, including areas reserved for the
/// taskbar or Dock. A window in one of those areas is still connected.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Display {
    pub screen: Screen,
    pub position: [i32; 2],
    pub size: [u32; 2],
}

impl Display {
    fn clear_of(self, bounds: Bounds, scale: f64, appkit: bool) -> bool {
        if !self.screen.usable() {
            return false;
        }
        // AppKit uses each object's own backing factor for desktop
        // coordinates. Windows already provides one physical space.
        let (display_unit, window_unit) = if appkit {
            (self.screen.scale, scale)
        } else {
            (1., 1.)
        };
        let mut separate = false;
        for i in 0..2 {
            let Some(end) = self.position[i].checked_add_unsigned(self.size[i]) else {
                return false;
            };
            if self.screen.work[i] < self.position[i]
                || self.screen.work[i].saturating_add_unsigned(self.screen.size[i]) > end
            {
                return false;
            }
            separate |= f64::from(end) / display_unit
                <= f64::from(bounds.position[i]) / window_unit
                || f64::from(self.position[i]) / display_unit
                    >= (f64::from(bounds.position[i]) + f64::from(bounds.outer[i])) / window_unit;
        }
        separate
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Placement {
    pub bounds: Bounds,
    pub scale: f64,
    pub current: Option<Display>,
    pub primary: Display,
    pub displays: Vec<Display>,
}

/// Explicit activation only. A failed read, changing layout or even a
/// sliver on another monitor takes precedence over repositioning.
pub(super) fn recover(
    mut sample: impl FnMut() -> Option<Placement>,
    minimum: [u32; 2],
    appkit: bool,
) -> Option<Plan> {
    let placement = sample()?;
    let Placement {
        bounds,
        scale,
        primary,
        ref displays,
        current,
    } = placement;
    if !(0.25..=16.).contains(&scale)
        || bounds.position.contains(&i32::MIN)
        || bounds.position == [-32000; 2]
        || bounds.inner.contains(&0)
        || (0..2).any(|i| {
            bounds.inner[i] > bounds.outer[i]
                || bounds.position[i]
                    .checked_add_unsigned(bounds.outer[i])
                    .is_none()
        })
        || !displays.contains(&primary)
    {
        return None;
    }
    // Windows reports the nearest monitor even with no overlap. AppKit
    // ties a screen to an intersection, so leave any such window alone.
    match (appkit, current) {
        (false, Some(display)) if displays.contains(&display) && display.screen.scale == scale => {}
        (true, None) => {}
        _ => return None,
    }
    for (i, display) in displays.iter().enumerate() {
        if !display.clear_of(bounds, scale, appkit)
            || displays[..i]
                .iter()
                .any(|other| other.screen.origin == display.screen.origin && other != display)
        {
            return None;
        }
    }
    let frame = normal_frame(bounds, scale, primary.screen.origin, [0; 2])?;
    // A live window still has its measured native border and title bar.
    let chrome = frame.physical_chrome(primary.screen.scale);
    let plan = fit_on(&primary.screen, Some(frame), None, chrome, minimum)?;
    (sample()? == placement).then_some(plan)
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
    fn physical_chrome(self, scale: f64) -> [u32; 2] {
        self.chrome
            .map(|value| (f64::from(value) * scale).ceil() as u32)
    }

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
    let offset = std::array::from_fn(|i| {
        ((f64::from(bounds.position[i]) - f64::from(screen.work[i])) / screen.scale).round() as i32
    });
    normal_frame(bounds, screen.scale, screen.origin, offset)
}

fn normal_frame(bounds: Bounds, scale: f64, monitor: [i32; 2], offset: [i32; 2]) -> Option<Frame> {
    let frame = Frame {
        monitor,
        offset,
        client: bounds
            .inner
            .map(|value| (f64::from(value) / scale).round() as u32),
        chrome: std::array::from_fn(|i| {
            (f64::from(bounds.outer[i].saturating_sub(bounds.inner[i])) / scale).ceil() as u32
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
    // A saved frame may come from a differently decorated window. Keep
    // its estimated border from crowding out the controls.
    let chrome = saved.map_or([0; 2], |f| f.physical_chrome(screen.scale));
    fit_on(
        screen,
        saved,
        exact.and(saved).map(|frame| frame.offset),
        std::array::from_fn(|i| chrome[i].min(screen.size[i] / 4)),
        minimum_size,
    )
}

fn fit_on(
    screen: &Screen,
    saved: Option<Frame>,
    offset: Option<[i32; 2]>,
    chrome: [u32; 2],
    minimum_size: [u32; 2],
) -> Option<Plan> {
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
        let available = screen.size[i]
            .checked_sub(chrome[i])
            .filter(|size| *size > 0)?;
        let minimum = (f64::from(minimum_size[i]) * scale).ceil() as u32;
        let client = ((f64::from(desired[i]) * scale).round() as u32)
            .clamp(minimum.min(available), available);
        plan.client[i] = client;
        plan.minimum[i] = f64::from(minimum.min(available)) / scale;
        let free = available - client;
        let inset = match offset {
            Some(offset) => ((f64::from(offset[i]) * scale).round() as u32).min(free),
            None => free / 2,
        };
        plan.position[i] = screen.work[i].checked_add_unsigned(inset)?;
    }
    Some(plan)
}
