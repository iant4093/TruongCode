//! A screenshot owns one reviewed document from planning through cleanup.
//! Cancellation drops the guard even while waiting for WebKit or a JS reply.
use super::{
    frame::{self, CaptureFrame},
    lock_inner, scroll_restore_script, BrowserInner, BrowserManager, BrowserSelectionPage,
    BrowserTarget, BrowserToolError,
};
use crate::browser_snapshot::SNAPSHOT_TIMEOUT;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub(crate) struct BrowserCapture<'a> {
    pub(super) manager: &'a BrowserManager,
    pub(super) target: &'a BrowserTarget,
    restore: Option<(CaptureFrame, Option<(f64, f64)>)>,
    _serial: tokio::sync::MutexGuard<'a, ()>,
}

impl BrowserManager {
    pub(crate) async fn begin_capture<'a>(
        &'a self,
        target: &'a BrowserTarget,
    ) -> Result<BrowserCapture<'a>, BrowserToolError> {
        let serial = tokio::time::timeout(SNAPSHOT_TIMEOUT, async {
            let serial = self.capture.lock().await;
            // A cancelled capture enqueues cleanup before releasing this
            // lock. Flush that UI work before measuring a subsequent page.
            if let Some(app) = &self.app {
                frame::on_main(app, || Ok(()))
                    .await
                    .map_err(BrowserToolError::Unavailable)?;
            }
            self.confirm_document(target)?;
            Ok::<_, BrowserToolError>(serial)
        })
        .await
        .map_err(|_| BrowserToolError::Timeout)??;
        Ok(BrowserCapture {
            manager: self,
            target,
            restore: None,
            _serial: serial,
        })
    }
}

impl BrowserInner {
    fn reserve_capture(
        &mut self,
        target: &BrowserTarget,
    ) -> Result<CaptureFrame, BrowserToolError> {
        target
            .verify(self, false)
            .map_err(BrowserToolError::InvalidInput)?;
        let index = target
            .id()
            .and_then(|id| self.tab_index(id))
            .ok_or(BrowserToolError::NoPage)?;
        let tab = &mut self.tabs[index];
        if tab.state.loading || !tab.state.page_open {
            return Err(BrowserToolError::NoPage);
        }
        let frame = CaptureFrame {
            page: BrowserSelectionPage::from_tab(tab),
            ticket: Uuid::new_v4(),
        };
        tab.capture = Some(frame.clone());
        Ok(frame)
    }

    /// A closed tab or replacement ticket cannot be touched. A new document
    /// in the old tab still needs its geometry restored, never its scroll.
    fn finish_capture(&mut self, owner: &CaptureFrame) -> Option<(usize, bool)> {
        let index = self.tab_index(&owner.page.tab_id)?;
        let tab = &mut self.tabs[index];
        if tab.capture.as_ref() != Some(owner) {
            return None;
        }
        tab.capture = None;
        Some((index, owner.page.matches(tab) && !tab.state.loading))
    }
}

// The ticket is also checked inside the document. A WebView can start a new
// navigation after a native generation check but before a queued eval runs.
// This marker never grants authority to a page or contains user content.
const MARK: &str = r#"(() => {
    const key = Symbol.for('truongcode.browser.capture');
    const mark = { ticket: '__TICKET__', x: window.scrollX, y: window.scrollY, parents: [] };
    Object.defineProperty(globalThis, key, { configurable: true, value: mark });
    return true;
})()"#;

const GUARDED: &str = r#"(() => {
    const key = Symbol.for('truongcode.browser.capture');
    const mark = globalThis[key];
    if (mark?.ticket !== '__TICKET__') return null;
    return (__SCRIPT__);
})()"#;

const RESTORE_ELEMENT: &str = r#"(() => {
    for (const parent of mark.parents) {
        const el = parent.ref.deref();
        if (!el?.isConnected || el.ownerDocument !== document) continue;
        // Leave any manual scroll since the captured position alone.
        if (el.scrollLeft === parent.toX && el.scrollTop === parent.toY) {
            el.scrollTo({ left: parent.x, top: parent.y, behavior: 'instant' });
        }
    }
    if (window.scrollX !== mark.toX || window.scrollY !== mark.toY) return;
    if (!Number.isFinite(mark.x) || !Number.isFinite(mark.y)) return;
    try { window.scrollTo({ left: mark.x, top: mark.y, behavior: 'instant' }); }
    catch (_) { window.scrollTo(mark.x, mark.y); }
})()"#;

impl CaptureFrame {
    fn mark_script(&self) -> String {
        MARK.replace("__TICKET__", &self.ticket.to_string())
    }

    fn guard_script(&self, script: &str) -> String {
        GUARDED
            .replace("__TICKET__", &self.ticket.to_string())
            .replace("__SCRIPT__", script)
    }

    fn restore_script(&self, offset: Option<(f64, f64)>) -> String {
        let scroll = match offset {
            Some((x, y)) => scroll_restore_script(x, y),
            None => RESTORE_ELEMENT.to_owned(),
        };
        self.guard_script(&format!(
            "(() => {{ delete globalThis[key]; return {scroll}; }})()"
        ))
    }
}

impl BrowserCapture<'_> {
    pub(super) async fn arm(&mut self, offset: Option<(f64, f64)>) -> Result<(), BrowserToolError> {
        let frame = lock_inner(&self.manager.inner).reserve_capture(self.target)?;
        let script = frame.mark_script();
        self.restore = Some((frame, offset));
        let result = tokio::time::timeout(
            SNAPSHOT_TIMEOUT,
            self.manager.eval_reviewed(self.target, &script),
        )
        .await
        .map_err(|_| BrowserToolError::Timeout)??;
        if result != Value::Bool(true) {
            return Err(BrowserToolError::Unavailable(
                "Could not prepare the browser view for capture.".to_owned(),
            ));
        }
        self.manager.confirm_document(self.target)
    }

    pub(crate) async fn element(&mut self, script: &str) -> Result<Value, BrowserToolError> {
        self.arm(None).await?;
        self.probe(script).await
    }

    pub(super) async fn probe(&self, script: &str) -> Result<Value, BrowserToolError> {
        let (owner, _) = self.restore.as_ref().ok_or(BrowserToolError::NoPage)?;
        let script = owner.guard_script(script);
        let result = self.manager.eval_reviewed(self.target, &script).await?;
        self.manager.confirm_document(self.target)?;
        if result.is_null() {
            return Err(BrowserToolError::Unavailable(
                "The browser document changed while capturing.".to_owned(),
            ));
        }
        Ok(result)
    }

    #[cfg(target_os = "macos")]
    pub(super) async fn resize(&self, width: f64, height: f64) -> Result<(), BrowserToolError> {
        let app = self.manager.app.as_ref().ok_or(BrowserToolError::NoPage)?;
        let owner = self
            .restore
            .as_ref()
            .ok_or(BrowserToolError::NoPage)?
            .0
            .clone();
        let shared = Arc::clone(&self.manager.inner);
        let resize = frame::on_main(app, move || {
            let view = {
                let inner = lock_inner(&shared);
                inner
                    .target_tab(Some(&owner.page.tab_id))
                    .filter(|tab| {
                        tab.capture.as_ref() == Some(&owner)
                            && tab.capturing()
                            && !tab.state.loading
                    })
                    .and_then(|tab| tab.webview.clone())
            }
            .ok_or_else(|| "The browser page changed before capture.".to_owned())?;
            view.set_size(tauri::LogicalSize::new(width, height))
                .map_err(|error| {
                    format!("Could not resize the browser view for a full-page screenshot: {error}")
                })
        });
        tokio::time::timeout(SNAPSHOT_TIMEOUT, resize)
            .await
            .map_err(|_| BrowserToolError::Timeout)?
            .map_err(BrowserToolError::Unavailable)
    }
}

fn restore(shared: &Arc<Mutex<BrowserInner>>, owner: &CaptureFrame, offset: Option<(f64, f64)>) {
    let (view, bounds, scroll) = {
        let mut inner = lock_inner(shared);
        let Some((index, scroll)) = inner.finish_capture(owner) else {
            return;
        };
        (
            inner.tabs[index].webview.clone(),
            inner.page_bounds(index),
            scroll,
        )
    };
    if let Some(view) = view {
        // Also shrink a now-inactive viewport. Never show it here.
        let _ = frame::position(&view, bounds);
        if scroll {
            let _ = view.eval(owner.restore_script(offset));
        }
    }
    let _ = frame::project(shared);
}

impl Drop for BrowserCapture<'_> {
    fn drop(&mut self) {
        let Some((owner, offset)) = self.restore.take() else {
            return;
        };
        if let Some(app) = &self.manager.app {
            let shared = Arc::clone(&self.manager.inner);
            let token = owner.clone();
            if app
                .run_on_main_thread(move || restore(&shared, &token, offset))
                .is_ok()
            {
                return;
            }
        }
        // Even if the view or event loop went away, release just our lease.
        lock_inner(&self.manager.inner).finish_capture(&owner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> (BrowserManager, BrowserTarget, String) {
        let manager = BrowserManager::detached();
        let id = manager.open_tab(None).unwrap().active_tab_id.unwrap();
        manager.seed_tab_state_for_test(&id, "https://example.invalid/", "A", false);
        lock_inner(&manager.inner).tabs[0].state.page_open = true;
        let target = manager.review_target(None);
        (manager, target, id)
    }

    #[tokio::test(start_paused = true)]
    async fn wait_for_capture_is_bounded_and_revalidates_the_reviewed_document() {
        let (manager, target, _) = page();
        let first = manager.begin_capture(&target).await.unwrap();
        let start = tokio::time::Instant::now();
        assert!(matches!(
            manager.begin_capture(&target).await,
            Err(BrowserToolError::Timeout)
        ));
        assert_eq!(start.elapsed(), SNAPSHOT_TIMEOUT);
        let waiter = manager.begin_capture(&target);
        tokio::pin!(waiter);
        tokio::select! {
            _ = &mut waiter => panic!("the first capture still holds the lock"),
            _ = tokio::time::sleep(std::time::Duration::from_millis(10)) => {}
        }
        lock_inner(&manager.inner).tabs[0].nav_generation += 1;
        drop(first);
        assert!(matches!(
            waiter.await,
            Err(BrowserToolError::InvalidInput(_))
        ));
        let current = manager.review_target(None);
        assert!(manager.begin_capture(&current).await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_and_failed_restore_release_the_frame_and_the_capture_lock() {
        let (manager, target, _) = page();
        let cancelled = async {
            let mut lease = manager.begin_capture(&target).await.unwrap();
            let owner = lock_inner(&manager.inner).reserve_capture(&target).unwrap();
            lease.restore = Some((owner, None));
            assert!(lock_inner(&manager.inner).tabs[0].capturing());
            std::future::pending::<()>().await;
        };
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(5), cancelled)
                .await
                .is_err()
        );
        assert!(!lock_inner(&manager.inner).tabs[0].capturing());
        {
            let mut retry = manager.begin_capture(&target).await.unwrap();
            // Detached manager has no webview to mark or restore.
            assert!(retry.arm(Some((12.0, 34.0))).await.is_err());
        }
        assert!(!lock_inner(&manager.inner).tabs[0].capturing());
        assert!(manager.begin_capture(&target).await.is_ok());
    }

    #[test]
    fn late_restore_never_clears_a_new_owner_or_scrolls_a_new_document() {
        let (manager, target, id) = page();
        let old = lock_inner(&manager.inner).reserve_capture(&target).unwrap();
        let current = lock_inner(&manager.inner).reserve_capture(&target).unwrap();
        assert_ne!(old.ticket, current.ticket);
        restore(&manager.inner, &old, Some((1.0, 42.0)));
        {
            let mut inner = lock_inner(&manager.inner);
            assert!(inner.tabs[0].capture.as_ref() == Some(&current));
            inner.tabs[0].nav_generation += 1;
            assert_eq!(inner.finish_capture(&current), Some((0, false)));
            assert!(inner.tabs[0].capture.is_none());
            assert!(inner.reserve_capture(&target).is_err());
        }
        let next = manager.review_target(None);
        let owner = lock_inner(&manager.inner).reserve_capture(&next).unwrap();
        manager.seed_tab_state_for_test(&id, "https://other.invalid/", "B", false);
        assert_eq!(
            lock_inner(&manager.inner).finish_capture(&owner),
            Some((0, false))
        );
        let next = manager.review_target(None);
        let owner = lock_inner(&manager.inner).reserve_capture(&next).unwrap();
        let other = manager.open_tab(None).unwrap().active_tab_id.unwrap();
        assert_eq!(
            lock_inner(&manager.inner).finish_capture(&owner),
            Some((0, true))
        );
        let owner = lock_inner(&manager.inner).reserve_capture(&next).unwrap();
        manager.close_tab(&id).unwrap();
        assert!(lock_inner(&manager.inner).finish_capture(&owner).is_none());
        assert_eq!(manager.tab_id_for(None), Some(other));
    }

    #[test]
    fn document_mark_is_single_use_and_checks_the_ticket_before_scroll() {
        let (manager, target, _) = page();
        let owner = lock_inner(&manager.inner).reserve_capture(&target).unwrap();
        let ticket = owner.ticket.to_string();
        assert!(owner.mark_script().contains(&ticket));
        for offset in [None, Some((f64::NAN, 52.0))] {
            let script = owner.restore_script(offset);
            assert!(script.contains(&ticket) && !script.contains("NaN"));
            assert!(script.find(&ticket).unwrap() < script.find("delete globalThis").unwrap());
            assert!(
                script.find("delete globalThis").unwrap() < script.find("window.scrollTo").unwrap()
            );
        }
        let probe = owner.guard_script("window.scrollTo(0, 100)");
        assert!(probe.find(&ticket).unwrap() < probe.find("window.scrollTo").unwrap());
    }
}
