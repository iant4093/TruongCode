//! Responsive sizing changes the native child rectangle only. Each tab keeps
//! its own requested CSS dimensions and zoom. The toolbar always measures
//! the full dock slot, including when a smaller viewport is centered in it.

use super::{frame, lock_inner, BrowserBounds, BrowserControl, BrowserInner, BrowserManager};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Size {
    width: i32,
    height: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Dimensions {
    width: i32,
    height: i32,
    rendered_width: i32,
    rendered_height: i32,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Layout {
    Slot {
        visible: bool,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    },
    Set {
        owner: BrowserControl,
        viewport: Size,
    },
    Reset {
        owner: BrowserControl,
        reset: bool,
    },
}

impl Layout {
    pub(super) fn apply(self, manager: &BrowserManager) -> Result<(), String> {
        match self {
            Self::Slot {
                visible,
                x,
                y,
                w,
                h,
            } => {
                manager.apply_frame(visible, BrowserBounds { x, y, w, h })?;
                Ok(())
            }
            Self::Set { owner, viewport } => manager.resize_page(owner, Some(viewport)),
            Self::Reset { owner, reset: true } => manager.resize_page(owner, None),
            Self::Reset { reset: false, .. } => Err("Choose a viewport size or reset it.".into()),
        }
    }
}

impl Size {
    fn valid(self) -> bool {
        (1..=4096).contains(&self.width) && (1..=4096).contains(&self.height)
    }

    fn project(self, outer: BrowserBounds, zoom: f64) -> (BrowserBounds, Dimensions) {
        // All native zoom stops are integral percentages. WKWebView floors
        // innerWidth/Height, so round its logical surface up to avoid
        // unexpectedly crossing a breakpoint. WebView2 rounds to nearest.
        let percent = ((zoom * 100.).round() as i32).clamp(50, 200);
        let axis = |requested: i32, available: i32| {
            let want = if cfg!(target_os = "macos") {
                (requested * percent + 99) / 100
            } else {
                (requested * percent + 50) / 100
            };
            let length = want.clamp(1, available.max(1));
            let css = if cfg!(target_os = "macos") {
                length * 100 / percent
            } else {
                (length * 100 + percent / 2) / percent
            };
            (length, css.max(1))
        };
        let (w, rendered_width) = axis(self.width, outer.w);
        let (h, rendered_height) = axis(self.height, outer.h);
        (
            BrowserBounds {
                x: outer.x + (outer.w - w) / 2,
                y: outer.y + (outer.h - h) / 2,
                w,
                h,
            },
            Dimensions {
                width: self.width,
                height: self.height,
                rendered_width,
                rendered_height,
            },
        )
    }
}

impl BrowserInner {
    pub(super) fn page_bounds(&self, index: usize) -> BrowserBounds {
        let tab = &self.tabs[index];
        tab.viewport.map_or(self.bounds, |size| {
            size.project(self.bounds, tab.state.zoom).0
        })
    }

    pub(super) fn viewport_dimensions(&self) -> Option<Dimensions> {
        let tab = self.active_tab()?;
        Some(tab.viewport?.project(self.bounds, tab.state.zoom).1)
    }
}

impl BrowserManager {
    fn resize_page(&self, owner: BrowserControl, viewport: Option<Size>) -> Result<(), String> {
        if viewport.is_some_and(|size| !size.valid()) {
            return Err("Choose whole pixel sizes from 1 to 4096.".to_owned());
        }
        let previous = {
            let mut inner = lock_inner(&self.inner);
            owner.verify(&inner)?;
            let index = inner.active;
            std::mem::replace(&mut inner.tabs[index].viewport, viewport)
        };
        // Project while on the UI thread and outside the state lock. A
        // failed native resize must not leave a fictitious size in the bar.
        if frame::project(&self.inner).is_err() {
            {
                let mut inner = lock_inner(&self.inner);
                if let Some(index) = inner.tab_index(&owner.tab_id) {
                    if inner.tabs[index].viewport == viewport {
                        inner.tabs[index].viewport = previous;
                    }
                }
            }
            let _ = frame::project(&self.inner);
            self.publish();
            return Err("Could not resize the browser page.".to_owned());
        }
        self.publish();
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::{BrowserSelectionPage, BROWSER_ZOOM_STEPS};
    use serde_json::json;

    fn owner(manager: &BrowserManager) -> BrowserControl {
        let panel = manager.panel_state();
        serde_json::from_value(json!({
            "tab_id":panel.state.active_tab_id, "url":panel.state.url,
            "navigation":panel.navigation, "sequence":panel.sequence,
            "page_open":panel.state.page_open, "loading":panel.state.loading,
        }))
        .unwrap()
    }

    #[test]
    fn responsive_viewport_is_centered_and_clamped_at_every_zoom_stop() {
        let size = Size {
            width: 390,
            height: 844,
        };
        let mut slot = BrowserBounds {
            x: 37,
            y: 116,
            w: 800,
            h: 730,
        };
        let (bounds, metrics) = size.project(slot, 1.);
        assert_eq!(
            bounds,
            BrowserBounds {
                x: 242,
                y: 116,
                w: 390,
                h: 730
            }
        );
        assert_eq!(
            metrics,
            Dimensions {
                width: 390,
                height: 844,
                rendered_width: 390,
                rendered_height: 730
            }
        );
        let (small, metrics) = size.project(slot, 0.5);
        assert_eq!(
            small,
            BrowserBounds {
                x: 339,
                y: 270,
                w: 195,
                h: 422
            }
        );
        assert_eq!(
            (metrics.rendered_width, metrics.rendered_height),
            (390, 844)
        );
        for zoom in BROWSER_ZOOM_STEPS {
            for (w, h) in [(1, 1), (334, 509), (1023, 821), (4096, 4102), (9999, 9999)] {
                slot.w = w;
                slot.h = h;
                for size in [
                    size,
                    Size {
                        width: 1,
                        height: 1,
                    },
                    Size {
                        width: 4096,
                        height: 4096,
                    },
                ] {
                    let (rect, rendered) = size.project(slot, zoom);
                    assert!(rect.w > 0 && rect.h > 0);
                    assert!(rect.x >= slot.x && rect.x + rect.w <= slot.x + slot.w);
                    assert!(rect.y >= slot.y && rect.y + rect.h <= slot.y + slot.h);
                    assert!(rendered.rendered_width > 0 && rendered.rendered_height > 0);
                    assert!((rect.w as f64 / zoom - rendered.rendered_width as f64).abs() <= 1.0);
                    assert!((rect.h as f64 / zoom - rendered.rendered_height as f64).abs() <= 1.0);
                }
            }
        }
    }

    #[test]
    fn dock_resize_only_publishes_changes_to_the_displayed_size() {
        use super::super::take_publish_snapshot;

        let manager = BrowserManager::detached();
        manager.open_tab(None).unwrap();
        let mut slot = BrowserBounds {
            x: 42,
            y: 185,
            w: 790,
            h: 630,
        };
        manager.apply_frame(true, slot).unwrap();
        let read = || take_publish_snapshot(&manager.inner);
        assert!(read().unwrap().viewport.is_none());
        manager
            .resize_page(
                owner(&manager),
                Some(Size {
                    width: 390,
                    height: 844,
                }),
            )
            .unwrap();
        assert_eq!(read().unwrap().viewport.unwrap().rendered_height, 630);
        slot.w = 530;
        slot.x += 260;
        manager.apply_frame(true, slot).unwrap();
        assert!(read().is_none());
        slot.h = 706;
        manager.apply_frame(true, slot).unwrap();
        assert_eq!(read().unwrap().viewport.unwrap().rendered_height, 706);
        assert!(read().is_none());
        manager.resize_page(owner(&manager), None).unwrap();
        assert!(read().unwrap().viewport.is_none());
        assert!(read().is_none());
    }

    #[test]
    fn requests_follow_the_tab_and_cannot_override_visibility_or_capture() {
        let manager = BrowserManager::detached();
        let first = manager.open_tab(None).unwrap().active_tab_id.unwrap();
        let slot = BrowserBounds {
            x: 41,
            y: 177,
            w: 720,
            h: 620,
        };
        manager.apply_frame(true, slot).unwrap();
        let initial = owner(&manager);
        let phone = Size {
            width: 390,
            height: 844,
        };
        let tablet = Size {
            width: 820,
            height: 1180,
        };
        manager.resize_page(initial.clone(), Some(phone)).unwrap();
        let second = manager.open_tab(None).unwrap().active_tab_id.unwrap();
        assert!(manager.panel_state().viewport.is_none());
        assert!(manager.resize_page(initial.clone(), None).is_err());
        manager.resize_page(owner(&manager), Some(tablet)).unwrap();
        {
            let mut inner = lock_inner(&manager.inner);
            assert_eq!(inner.bounds, slot);
            assert_eq!(inner.page_bounds(0).w, 390);
            assert_eq!(inner.page_bounds(1), slot);
            inner.tabs[1].state.zoom = 0.5;
            assert_eq!(inner.page_bounds(1).w, 410);
            assert!(inner.tabs.iter().all(|tab| tab.state.url.is_empty()));
        }
        manager.focus_tab(&first).unwrap();
        assert!(manager.resize_page(initial, None).is_err());
        let current = owner(&manager);
        assert_eq!(manager.panel_state().viewport.unwrap().width, 390);
        manager.apply_frame(false, slot).unwrap();
        assert!(manager.resize_page(current, None).is_err());
        manager.apply_frame(true, slot).unwrap();
        {
            let mut inner = lock_inner(&manager.inner);
            inner.tabs[0].state.page_open = true;
            inner.tabs[0].capture = Some(frame::CaptureFrame {
                page: BrowserSelectionPage::from_tab(&inner.tabs[0]),
                ticket: uuid::Uuid::new_v4(),
            });
        }
        assert!(manager.resize_page(owner(&manager), Some(tablet)).is_err());
        lock_inner(&manager.inner).tabs[0].capture = None;
        manager.resize_page(owner(&manager), None).unwrap();
        assert!(manager.panel_state().viewport.is_none());
        manager.focus_tab(&second).unwrap();
        assert_eq!(manager.panel_state().viewport.unwrap().width, 820);
        manager.close_tab(&second).unwrap();
        assert!(manager.panel_state().viewport.is_none());
    }
}
