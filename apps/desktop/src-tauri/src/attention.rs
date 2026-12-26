//! Dock and taskbar status for the main local document. Never retain chat
//! identifiers or request text here. Native teardown supersedes queued paints.
use std::sync::Mutex;
use tauri::{AppHandle, Manager, Runtime};

const LIMIT: u8 = 99;
const UNAVAILABLE: &str = "The workbench indicator is unavailable.";

#[derive(Default)]
pub(crate) struct Attention(Mutex<Badge>);

#[derive(Default)]
struct Badge {
    count: u8,
    revision: u64,
    used: bool,
    retired: bool,
}

impl Badge {
    fn change(&mut self, count: u8, force: bool, shutdown: bool) -> Option<u64> {
        if self.retired || count > LIMIT || (!force && self.count == count) {
            return None;
        }
        self.count = count;
        self.used |= count > 0;
        self.retired = shutdown;
        self.revision = self.revision.wrapping_add(1);
        self.used.then_some(self.revision)
    }

    fn current(&self, revision: u64) -> Option<u8> {
        (self.revision == revision).then_some(self.count)
    }
}

fn update<R: Runtime>(
    app: &AppHandle<R>,
    count: Option<u8>,
    force: bool,
    shutdown: bool,
) -> Result<(), String> {
    let state = app.try_state::<Attention>().ok_or(UNAVAILABLE)?;
    let revision = {
        let mut badge = state.0.lock().map_err(|_| UNAVAILABLE)?;
        let count = count.unwrap_or(badge.count);
        badge.change(count, force, shutdown)
    };
    let Some(revision) = revision else {
        return Ok(());
    };
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let Some(state) = handle.try_state::<Attention>() else {
            return;
        };
        let count = state
            .0
            .lock()
            .ok()
            .and_then(|badge| badge.current(revision));
        if let Some(count) = count {
            paint(&handle, count);
        }
    })
    .map_err(|_| UNAVAILABLE.to_owned())
}

#[tauri::command]
pub(crate) fn set_taskbar_attention<R: Runtime>(
    webview: tauri::Webview<R>,
    count: u8,
) -> Result<(), String> {
    if count > LIMIT
        || webview.label() != "main"
        || webview.window().label() != "main"
        || !webview
            .url()
            .is_ok_and(|url| crate::settings_window::local_document(&url))
    {
        return Err(UNAVAILABLE.into());
    }
    update(webview.app_handle(), Some(count), false, false)
}

pub(crate) fn clear<R: Runtime>(app: &AppHandle<R>, shutdown: bool) {
    let _ = update(app, Some(0), true, shutdown);
}

#[cfg(windows)]
pub(crate) fn restore<R: Runtime>(app: &AppHandle<R>) {
    // Explorer may have discarded the original taskbar button in the tray.
    let _ = update(app, None, true, false);
}

#[cfg(all(not(test), target_os = "macos"))]
fn paint<R: Runtime>(app: &AppHandle<R>, count: u8) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_badge_count((count > 0).then_some(i64::from(count)));
    }
}

#[cfg(all(not(test), windows))]
fn paint<R: Runtime>(app: &AppHandle<R>, count: u8) {
    if let Some(window) = app.get_webview_window("main") {
        // tao 0.38 initializes the shell COM object with unwrap. A shell
        // without that service must not bring down the workbench.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = window.set_overlay_icon(overlay(count));
        }));
    }
}

#[cfg(any(test, not(any(windows, target_os = "macos"))))]
fn paint<R: Runtime>(_: &AppHandle<R>, _: u8) {}

// Draw the count at twice the standard 16px overlay size. High contrast
// glyphs and a light outline keep the badge legible on either taskbar.
#[cfg(any(windows, test))]
fn overlay(count: u8) -> Option<tauri::image::Image<'static>> {
    if count == 0 || count > LIMIT {
        return None;
    }
    const DIGITS: [[u8; 5]; 10] = [
        [7, 5, 5, 5, 7],
        [2, 6, 2, 2, 7],
        [7, 1, 7, 4, 7],
        [7, 1, 7, 1, 7],
        [5, 5, 7, 1, 1],
        [7, 4, 7, 1, 7],
        [7, 4, 7, 5, 7],
        [7, 1, 2, 2, 2],
        [7, 5, 7, 5, 7],
        [7, 5, 7, 1, 7],
    ];
    let mut rgba = vec![0u8; 32 * 32 * 4];
    let mut set = |x: usize, y: usize, color: [u8; 4]| {
        let pos = 4 * (32 * y + x);
        rgba[pos..pos + 4].copy_from_slice(&color);
    };
    for y in 0..32 {
        for x in 0..32 {
            let r = (2 * x as i32 - 31).pow(2) + (2 * y as i32 - 31).pow(2);
            if r <= 1024 {
                set(
                    x,
                    y,
                    if r < 900 {
                        [192, 40, 54, 255]
                    } else {
                        [255; 4]
                    },
                );
            }
        }
    }
    let digits = count.to_string();
    let start = if count < 10 { 11 } else { 5 };
    for (i, digit) in digits.bytes().enumerate() {
        for (y, row) in DIGITS[usize::from(digit - b'0')].iter().enumerate() {
            for x in 0..3 {
                if row & (4 >> x) != 0 {
                    for a in 0..3 {
                        for b in 0..3 {
                            set(start + i * 12 + x * 3 + a, 8 + y * 3 + b, [255; 4]);
                        }
                    }
                }
            }
        }
    }
    Some(tauri::image::Image::new_owned(rgba, 32, 32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attention_suppresses_duplicates_and_revokes_queued_updates() {
        let mut state = Badge::default();
        assert!(state.change(0, false, false).is_none());
        assert!(state.change(100, false, false).is_none());
        let pending = state.change(2, false, false).unwrap();
        assert!(state.change(2, false, false).is_none());
        let shown = state.change(2, true, false).unwrap();
        assert_eq!(state.current(pending), None);
        assert_eq!(state.current(shown), Some(2));
        let reload = state.change(0, true, false).unwrap();
        assert_eq!(state.current(shown), None);
        assert_eq!(state.current(reload), Some(0));
        let latest = state.change(9, false, false).unwrap();
        let shutdown = state.change(0, true, true).unwrap();
        assert_eq!(state.current(latest), None);
        assert_eq!(state.current(shutdown), Some(0));
        assert!(state.change(3, false, false).is_none());
    }

    #[test]
    fn attention_renders_every_supported_overlay_without_reading_assets() {
        assert!(overlay(0).is_none());
        assert!(overlay(100).is_none());
        let mut images = std::collections::HashSet::new();
        for n in 1..=LIMIT {
            let image = overlay(n).unwrap();
            assert_eq!((image.width(), image.height()), (32, 32));
            assert_eq!(image.rgba().len(), 32 * 32 * 4);
            assert_eq!(image.rgba()[3], 0);
            assert!(images.insert(image.rgba().to_vec()));
        }
    }
}
