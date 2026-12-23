//! One ephemeral receipt per tab. The request revision survives its own
//! native commit and redirects, but never an unrelated navigation or close.
use super::{
    location::Phase, lock_inner, navigation::Pending, BrowserInner, BrowserManager, BrowserState,
    BrowserTab, BrowserToolError,
};
use std::time::Duration;

const NO_DOCUMENT: &str =
    "No page opened. The navigation may have failed, returned no content or become a download.";
const LOAD_ERROR: &str = "The browser reported an error while loading the page.";
const REPLACED: &str = "The tab closed or another navigation replaced this request.";

#[derive(Debug)]
pub(crate) struct Receipt {
    pub(crate) tab_id: String,
    revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Waiting,
    Committed,
    Failed,
    Stopped,
    ErrorPage,
}

pub(super) struct Request {
    revision: u64,
    document: u64,
    native: Option<u64>,
    awaiting_first_event: bool,
    outcome: Outcome,
    previous: Option<Pending>,
}

#[derive(Debug)]
pub(crate) enum NavigationReport {
    Waiting,
    Committed(BrowserState),
}

impl Receipt {
    pub(super) fn new(tab: &BrowserTab) -> Self {
        Self {
            tab_id: tab.id.clone(),
            revision: tab.nav_generation,
        }
    }

    pub(super) fn for_page(page: &super::BrowserSelectionPage) -> Self {
        Self {
            tab_id: page.tab_id.clone(),
            revision: page.navigation,
        }
    }

    pub(super) fn blank(tab_id: String) -> Self {
        Self {
            tab_id,
            revision: 0,
        }
    }

    fn snapshot(
        &self,
        inner: &BrowserInner,
        deadline_reached: bool,
    ) -> Result<Option<NavigationReport>, BrowserToolError> {
        let changed = || BrowserToolError::Unavailable(REPLACED.to_owned());
        let tab = inner.target_tab(Some(&self.tab_id)).ok_or_else(changed)?;
        let request = tab
            .request
            .as_ref()
            .filter(|request| {
                request.revision == self.revision && request.document == tab.nav_generation
            })
            .ok_or_else(changed)?;
        if tab.stopping() {
            return Ok(deadline_reached.then_some(NavigationReport::Waiting));
        }
        match request.outcome {
            Outcome::ErrorPage => Err(BrowserToolError::Unavailable(LOAD_ERROR.to_owned())),
            Outcome::Failed => Err(BrowserToolError::Unavailable(NO_DOCUMENT.to_owned())),
            Outcome::Stopped => Err(BrowserToolError::Unavailable(
                "The page load was stopped.".to_owned(),
            )),
            Outcome::Waiting => Ok(deadline_reached.then_some(NavigationReport::Waiting)),
            Outcome::Committed => {
                // Wry's load-finished callback can precede the native
                // NavigationCompleted callback carrying WebView2 IsSuccess.
                let loading = tab.state.loading || request.native.is_some();
                if loading && !deadline_reached {
                    return Ok(None);
                }
                // The state includes all tabs. Only copy it on the final read.
                let mut page = inner.snapshot_for(Some(&self.tab_id));
                page.loading = loading;
                Ok(Some(NavigationReport::Committed(page)))
            }
        }
    }
}

impl BrowserManager {
    pub(crate) async fn wait_for_navigation(
        &self,
        receipt: &Receipt,
        timeout: Duration,
    ) -> Result<NavigationReport, BrowserToolError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let now = tokio::time::Instant::now();
            if let Some(state) = receipt.snapshot(&lock_inner(&self.inner), now >= deadline)? {
                return Ok(state);
            }
            tokio::time::sleep_until(deadline.min(now + Duration::from_millis(50))).await;
        }
    }
}

impl BrowserTab {
    pub(super) fn issue(&mut self, previous: Pending) {
        self.request = Some(Request {
            revision: self.nav_generation,
            document: self.nav_generation,
            native: None,
            awaiting_first_event: self.nav_generation == 1 && previous.was_showing(None),
            outcome: Outcome::Waiting,
            previous: Some(previous),
        });
    }

    pub(super) fn settled_document(&self) -> bool {
        self.state.page_open
            && !self.state.loading
            && self.state.error.is_none()
            && self.load == Phase::Idle
            && !self.stopping()
            && self.dispatching.is_none()
            && self.request.as_ref().is_none_or(|request| {
                request.outcome == Outcome::Committed
                    && request.document == self.nav_generation
                    && request.native.is_none()
            })
    }

    pub(super) fn provisional_page(&self) -> Option<&Pending> {
        self.request
            .as_ref()
            .filter(|request| {
                request.outcome == Outcome::Waiting && request.revision == self.nav_generation
            })
            .and_then(|request| request.previous.as_ref())
    }

    pub(super) fn commit_request(&mut self) {
        let Some(request) = self.request.as_mut() else {
            return;
        };
        if request.revision == self.nav_generation && request.outcome == Outcome::Waiting {
            request.outcome = Outcome::Committed;
            request.document = self.nav_generation.wrapping_add(1);
            request.previous = None;
        } else {
            // A later in-page navigation is a different document, even at
            // the same URL. Do not report it to the earlier caller.
            self.request = None;
        }
    }

    pub(super) fn stop_request(&mut self) {
        if let Some(request) = &mut self.request {
            request.outcome = Outcome::Stopped;
            if let Some(previous) = request.previous.take() {
                request.document = self.nav_generation.wrapping_add(1);
                previous.restore(self);
                self.state.error = None;
            }
        }
    }

    pub(super) fn observe_start(&mut self, key: u64, raw: &str) {
        if self.load != Phase::AwaitingStart
            || !super::validate_browser_url(raw).is_ok_and(|url| {
                url.as_str() == self.state.url && self.check_terminal_site(&url).is_ok()
            })
        {
            return;
        }
        if let Some(request) = &mut self.request {
            if request.revision == self.nav_generation && request.outcome == Outcome::Waiting {
                request.native = Some(key);
                request.awaiting_first_event = false;
            }
        }
    }

    // WKWebView gives us its live URL and loading state on the UI thread.
    // WebView2 also identifies the exact navigation. A late or unrelated
    // signal must never restore history over a subsequent document.
    pub(super) fn observe_idle(
        &mut self,
        key: u64,
        current: Option<&str>,
        success: Option<bool>,
    ) -> bool {
        let Some(request) = &self.request else {
            return false;
        };
        // A new native child can start its first request before installation.
        // No earlier request can own that child.
        let first = request.awaiting_first_event;
        if request.document != self.nav_generation || (!first && request.native != Some(key)) {
            return false;
        }
        // Native engines can spell hosts and default ports differently.
        // A rejected address must never be mistaken for an empty child.
        let Ok(normalized) = current
            .filter(|raw| !raw.is_empty())
            .map(super::validate_browser_url)
            .transpose()
        else {
            return false;
        };
        if normalized.as_ref().is_some_and(|url| {
            url.as_str() != "about:blank" && self.check_terminal_site(url).is_err()
        }) {
            return false;
        }
        let current = normalized.as_ref().map(tauri::Url::as_str);
        let expected = match request.outcome {
            Outcome::Committed => current == Some(self.state.url.as_str()),
            Outcome::Waiting => {
                self.load == Phase::AwaitingStart
                    && request
                        .previous
                        .as_ref()
                        .is_some_and(|previous| previous.was_showing(current))
            }
            _ => false,
        };
        if !expected || self.defer_idle(key, current, success) {
            return false;
        }
        let Some(request) = &mut self.request else {
            return false;
        };
        if request.outcome == Outcome::Committed {
            request.native = None;
            request.awaiting_first_event = false;
            if success == Some(false) {
                request.outcome = Outcome::ErrorPage;
                self.state.error = Some(LOAD_ERROR.to_owned());
                self.state.loading = false;
                self.load = Phase::Idle;
                return true;
            }
            return false;
        }
        request.outcome = Outcome::Failed;
        request.document = self.nav_generation.wrapping_add(1);
        if let Some(previous) = request.previous.take() {
            previous.restore(self);
        }
        self.load = Phase::Idle;
        self.state.loading = false;
        self.state.error = Some(NO_DOCUMENT.to_owned());
        true
    }
}
