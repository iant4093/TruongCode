//! Stop through the engine, independent of any code running in the document.
//! A stop can synchronously report a failed provisional navigation. Hold that
//! report until the engine has accepted or rejected the stop, never the lock.

use super::{
    lock_inner, navigation, publish_shared, validate_browser_url, BrowserInner, BrowserManager,
    BrowserSelectionPage, BrowserState, BrowserTab, Page, NO_PAGE_ERROR,
};
use std::{
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::webview::PlatformWebview;

const CHANGED: &str = "The browser tab or load changed. Try the action again.";
const FAILED: &str = "Could not stop loading the page.";

pub(super) struct Reservation {
    navigation: u64,
    // At most one matching, already validated native completion.
    idle: Option<(u64, Option<String>, Option<bool>)>,
}

impl BrowserTab {
    pub(super) fn stopping(&self) -> bool {
        self.stop
            .as_ref()
            .is_some_and(|stop| stop.navigation == self.nav_generation)
    }

    pub(super) fn defer_idle(
        &mut self,
        key: u64,
        current: Option<&str>,
        success: Option<bool>,
    ) -> bool {
        let Some(stop) = self
            .stop
            .as_mut()
            .filter(|s| s.navigation == self.nav_generation)
        else {
            return false;
        };
        stop.idle = Some((key, current.map(str::to_owned), success));
        true
    }
}

pub(super) struct Ticket {
    page: BrowserSelectionPage,
    label: String,
    last_inactive: u64,
    deadline: Instant,
}

impl Ticket {
    pub(super) fn new(tab: &BrowserTab, deadline: Instant) -> Self {
        Self {
            page: BrowserSelectionPage::from_tab(tab),
            label: tab.label.clone(),
            last_inactive: tab.last_inactive,
            deadline,
        }
    }

    pub(super) fn dispatch(
        self,
        shared: &Arc<Mutex<BrowserInner>>,
        current: Option<&str>,
        stop: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let actual = current
            .filter(|url| !url.is_empty())
            .map(validate_browser_url)
            .transpose()
            .map_err(|_| CHANGED)?;
        let actual = actual.as_ref().map(tauri::Url::as_str);
        {
            let mut inner = lock_inner(shared);
            let index = inner.active;
            if !inner.visible {
                return Err(CHANGED.to_owned());
            }
            let tab = inner.tabs.get_mut(index).ok_or(CHANGED)?;
            // During provisional navigation the native Source may still
            // identify the last committed page, including an empty child.
            let same_load = actual == Some(self.page.url.as_str())
                || tab
                    .provisional_page()
                    .is_some_and(|previous| previous.was_showing(actual));
            if !self.page.matches(tab)
                || !same_load
                || tab.label != self.label
                || tab.last_inactive != self.last_inactive
                || !tab.state.loading
                || tab.dispatching.is_some()
                || tab.stopping()
                || tab.capturing()
                || Instant::now() >= self.deadline
            {
                return Err(CHANGED.to_owned());
            }
            tab.stop = Some(Reservation {
                navigation: self.page.navigation,
                idle: None,
            });
        }

        // WebKit KVO and WebView2 completion handlers can run inside this call.
        let result = stop();
        let mut inner = lock_inner(shared);
        let index = inner.tab_index(&self.page.tab_id).ok_or(CHANGED)?;
        let tab = &mut inner.tabs[index];
        if tab
            .stop
            .as_ref()
            .is_none_or(|r| r.navigation != self.page.navigation)
        {
            return Err(CHANGED.to_owned());
        }
        let pending = tab.stop.take().and_then(|r| r.idle);
        if !self.page.matches(tab) {
            return Err(CHANGED.to_owned());
        }
        if let Err(error) = result {
            if let Some((key, address, success)) = pending {
                tab.observe_idle(key, address.as_deref(), success);
            }
            return Err(error);
        }
        navigation::finish_stop(&mut inner, &self.page)
    }
}

#[cfg(target_os = "macos")]
fn native(
    view: PlatformWebview,
    shared: &Arc<Mutex<BrowserInner>>,
    ticket: Ticket,
) -> Result<(), String> {
    use objc2_foundation::MainThreadMarker;
    use objc2_web_kit::WKWebView;

    let _main = MainThreadMarker::new().ok_or(FAILED)?;
    // SAFETY: Tauri supplies the live WKWebView for this main-thread
    // callback. The borrow and all WebKit calls stay inside the callback.
    let page = unsafe { view.inner().cast::<WKWebView>().as_ref() }.ok_or(FAILED)?;
    // SAFETY: These are read-only queries on the same live main-thread view.
    let (loading, address) = unsafe { (page.isLoading(), page.URL()) };
    if !loading {
        return Err(CHANGED.to_owned());
    }
    let address = address
        .and_then(|url| url.absoluteString())
        .map(|url| url.to_string());
    ticket.dispatch(shared, address.as_deref(), || {
        // SAFETY: This call is synchronous on the owning UI thread.
        unsafe { page.stopLoading() };
        Ok(())
    })
}

#[cfg(windows)]
fn native(
    view: PlatformWebview,
    shared: &Arc<Mutex<BrowserInner>>,
    ticket: Ticket,
) -> Result<(), String> {
    // SAFETY: Tauri owns this controller on the current UI thread. The
    // CoreWebView2 handle never leaves its callback.
    let page = unsafe { view.controller().CoreWebView2() }.map_err(|_| FAILED)?;
    let mut source = Default::default();
    // SAFETY: Source writes a new string to this local out parameter. Consume
    // that successful allocation exactly once with take_pwstr.
    unsafe { page.Source(&mut source) }.map_err(|_| FAILED)?;
    let address = webview2_com::take_pwstr(source);
    ticket.dispatch(shared, Some(&address), || {
        // SAFETY: The same live interface remains on its owning UI thread.
        unsafe { page.Stop() }.map_err(|_| FAILED.to_owned())
    })
}

#[cfg(not(any(target_os = "macos", windows)))]
fn native(
    _view: PlatformWebview,
    shared: &Arc<Mutex<BrowserInner>>,
    ticket: Ticket,
) -> Result<(), String> {
    ticket.dispatch(shared, None, || Err(FAILED.to_owned()))
}

impl BrowserManager {
    pub(super) fn stop_page(&self, page: Page<'_>) -> Result<BrowserState, String> {
        let (webview, ticket) = {
            let inner = lock_inner(&self.inner);
            let index = page.index(&inner)?;
            let tab = &inner.tabs[index];
            let view = tab.webview.clone().ok_or(NO_PAGE_ERROR)?;
            if index != inner.active || tab.label != view.label() {
                return Err(CHANGED.to_owned());
            }
            (
                view,
                Ticket::new(tab, Instant::now() + Duration::from_secs(2)),
            )
        };
        let deadline = ticket.deadline;
        let shared = Arc::clone(&self.inner);
        let app = self.app.clone();
        let (send, receive) = mpsc::sync_channel(1);
        // Toolbar calls already run on the UI thread. Wry executes these
        // inline. A worker may enqueue the callback, so also expire the
        // ticket inside dispatch before touching the engine.
        webview
            .with_webview(move |platform| {
                let result = native(platform, &shared, ticket);
                if let Some(app) = app {
                    publish_shared(&app, &shared);
                }
                let _ = send.send(result);
            })
            .map_err(|_| FAILED)?;
        receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| FAILED)??;
        Ok(self.state())
    }
}
