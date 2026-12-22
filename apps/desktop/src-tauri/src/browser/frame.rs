//! Project the current dock state on the UI thread. Never enqueue a snapshot
//! of an active index, frame or tab list that can be stale by dispatch time.
use super::{
    lock_inner, publish_shared, BrowserBounds, BrowserInner, BrowserManager, BrowserSelectionPage,
    BrowserTab,
};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, LogicalPosition, LogicalSize, Webview};
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct CaptureFrame {
    pub(super) page: BrowserSelectionPage,
    pub(super) ticket: Uuid,
}

#[derive(Debug, PartialEq, Eq)]
enum Placement {
    Hide,
    Capture,
    Show(BrowserBounds),
}

impl BrowserTab {
    pub(super) fn capturing(&self) -> bool {
        self.capture
            .as_ref()
            .is_some_and(|owner| owner.page.matches(self))
    }
}

impl BrowserInner {
    fn placement(&self, index: usize) -> Placement {
        if !self.visible || index != self.active {
            Placement::Hide
        } else if self.tabs[index].capturing() {
            // Do not show an oversized snapshot viewport if a menu just
            // closed. The capture guard reapplies the latest frame on exit.
            Placement::Capture
        } else {
            Placement::Show(self.page_bounds(index))
        }
    }
}

pub(super) fn position(view: &Webview, bounds: BrowserBounds) -> tauri::Result<()> {
    view.set_position(LogicalPosition::new(
        f64::from(bounds.x),
        f64::from(bounds.y),
    ))?;
    view.set_size(LogicalSize::new(f64::from(bounds.w), f64::from(bounds.h)))
}

// Caller runs on the UI thread. Release the manager lock before touching any
// native view, as these calls can re-enter platform callbacks.
pub(super) fn project(shared: &Arc<Mutex<BrowserInner>>) -> Result<(), (String, String)> {
    let mut views = {
        let inner = lock_inner(shared);
        inner
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(index, tab)| {
                Some((tab.id.clone(), tab.webview.clone()?, inner.placement(index)))
            })
            .collect::<Vec<_>>()
    };
    // Retire old views before revealing the selected one.
    views.sort_by_key(|(_, _, placement)| matches!(placement, Placement::Show(_)));
    let mut failed = None;
    for (id, view, placement) in views {
        let result = match placement {
            Placement::Capture => continue,
            Placement::Hide => view.hide(),
            Placement::Show(bounds) => position(&view, bounds).and_then(|()| view.show()),
        };
        if let Err(error) = result {
            if lock_inner(shared).tab_index(&id).is_some() {
                failed = Some((id, format!("Could not position the browser view: {error}")));
            }
        }
    }
    failed.map_or(Ok(()), Err)
}

// Tab creation, selection and navigation need the most recent layout, even
// if the browser slot is idle and no further measurement will arrive.
pub(super) fn schedule(app: &AppHandle, shared: &Arc<Mutex<BrowserInner>>) {
    let shared = Arc::clone(shared);
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Err((id, message)) = project(&shared) {
            {
                let mut inner = lock_inner(&shared);
                if let Some(index) = inner.tab_index(&id) {
                    inner.tabs[index].state.error = Some(message);
                }
            }
            publish_shared(&handle, &shared);
        }
    });
}

impl BrowserManager {
    pub(super) fn sync_webviews(&self) {
        if let Some(app) = &self.app {
            schedule(app, &self.inner);
        }
    }
}

pub(super) async fn on_main<T: Send + 'static>(
    app: &AppHandle,
    task: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        if !send.is_closed() {
            let _ = send.send(task());
        }
    })
    .map_err(|error| format!("Could not update the browser view: {error}"))?;
    tokio::time::timeout(std::time::Duration::from_secs(2), receive)
        .await
        .map_err(|_| "The browser view did not respond in time.".to_owned())?
        .map_err(|_| "The browser view was closed.".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_or_inactive_always_wins_over_capture_and_restore_uses_latest_bounds() {
        let mut inner = BrowserInner::new();
        inner.new_tab();
        inner.new_tab();
        inner.tabs[0].state.page_open = true;
        let page = BrowserSelectionPage::from_tab(&inner.tabs[0]);
        inner.tabs[0].capture = Some(CaptureFrame {
            page: page.clone(),
            ticket: Uuid::new_v4(),
        });
        assert_eq!(inner.placement(0), Placement::Hide);
        inner.visible = true;
        assert_eq!(inner.placement(0), Placement::Capture);
        assert!(!page.focusable(&inner));
        inner.active = 1;
        assert_eq!(inner.placement(0), Placement::Hide);
        assert_eq!(inner.placement(1), Placement::Show(inner.bounds));
        inner.bounds = BrowserBounds {
            x: 41,
            y: 70,
            w: 600,
            h: 375,
        };
        inner.active = 0;
        assert_eq!(inner.placement(0), Placement::Capture);
        inner.visible = false;
        assert_eq!(inner.placement(0), Placement::Hide);
        inner.tabs[0].capture = None;
        assert_eq!(inner.placement(0), Placement::Hide);
        inner.visible = true;
        assert_eq!(inner.placement(0), Placement::Show(inner.bounds));
        assert!(page.focusable(&inner));
    }

    #[test]
    fn navigation_reprojects_an_active_capture_without_waiting_for_its_callback() {
        let mut inner = BrowserInner::new();
        inner.new_tab();
        inner.tabs[0].state.page_open = true;
        inner.visible = true;
        inner.tabs[0].capture = Some(CaptureFrame {
            page: BrowserSelectionPage::from_tab(&inner.tabs[0]),
            ticket: Uuid::new_v4(),
        });
        assert_eq!(inner.placement(0), Placement::Capture);
        inner.tabs[0].nav_generation += 1;
        assert_eq!(inner.placement(0), Placement::Show(inner.bounds));
        inner.visible = false;
        assert_eq!(inner.placement(0), Placement::Hide);
    }
}
