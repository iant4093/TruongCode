//! Reserve one dispatch while holding the tab lock, then release the lock
//! before WebKit or WebView2 can synchronously call back into the manager.
use super::location::Phase;
use super::{
    find, lock_inner, validate_browser_url, BrowserInner, BrowserManager, BrowserSelectionPage,
    BrowserTab, History, Receipt, NO_PAGE_ERROR,
};
use tauri::{Manager, Url, Webview};

pub(super) enum Destination {
    Address(Url),
    Back,
    Forward,
    Reload,
}

impl BrowserTab {
    // Only a committed top-level or a same-document native observation
    // supersedes a dispatch. A frame policy request never owns the tab.
    pub(super) fn accept_navigation(&mut self, url: String) {
        self.commit_request();
        self.state.error = None;
        self.history.record(&url);
        self.state.url = url;
        self.sync_history_flags();
        self.nav_generation = self.nav_generation.wrapping_add(1);
    }
}

#[derive(Clone)]
pub(super) struct Pending {
    previous_phase: Phase,
    owner: BrowserSelectionPage,
    previous: History,
    url: String,
    title: String,
    loading: bool,
    failure: &'static str,
}

impl Pending {
    pub(super) fn empty(tab: &BrowserTab) -> Self {
        Self {
            previous_phase: Phase::Idle,
            owner: BrowserSelectionPage::from_tab(tab),
            previous: History::default(),
            url: String::new(),
            title: String::new(),
            loading: false,
            failure: "Could not open the page.",
        }
    }

    pub(super) fn was_showing(&self, current: Option<&str>) -> bool {
        if self.url.is_empty() {
            return matches!(current, None | Some("" | "about:blank"));
        }
        current == Some(self.url.as_str())
    }

    fn begin(
        tab: &mut BrowserTab,
        destination: Destination,
    ) -> Result<(Self, Option<Url>), String> {
        if tab.dispatching == Some(tab.nav_generation)
            || tab.load == Phase::Fragment
            || tab.stopping()
        {
            return Err("A browser navigation is starting. Try again.".to_owned());
        }
        // Validate before changing the live cursor. Neither a missing entry
        // nor a rejected URL may consume Back/Forward or retire the page.
        // A second request can replace an uncommitted first one. Its
        // recovery page must still be the last real document.
        let baseline = tab.provisional_page().cloned();
        let mut next = tab.history.clone();
        let history_url = |target: String| {
            validate_browser_url(&target).map_err(|_| "Could not restore the history entry.")
        };
        let (url, failure) = match destination {
            Destination::Address(url) => {
                if let Some(prior) = &baseline {
                    next = prior.previous.clone();
                }
                next.record(url.as_str());
                (Some(url), "Could not navigate to the page.")
            }
            Destination::Back => {
                let target = next
                    .back()
                    .ok_or("No previous page in the browser history.")?;
                (Some(history_url(target)?), "Could not go back to the page.")
            }
            Destination::Forward => {
                let target = next
                    .forward()
                    .ok_or("No next page in the browser history.")?;
                (
                    Some(history_url(target)?),
                    "Could not go forward to the page.",
                )
            }
            Destination::Reload => (None, "Could not reload the page."),
        };

        if tab.terminal_site.is_some() {
            match &url {
                Some(url) => tab.check_terminal_site(url)?,
                None => tab.check_terminal_site(&history_url(tab.state.url.clone())?)?,
            }
        }
        let previous = std::mem::replace(&mut tab.history, next);
        let previous_url = tab.state.url.clone();
        let previous_phase = tab.load;
        let source = baseline.as_ref().map_or(&previous_url, |prior| &prior.url);
        tab.load = Phase::for_request(source, url.as_ref());
        if let Some(target) = &url {
            tab.state.url = target.as_str().to_owned();
        }
        tab.state.error = None;
        tab.sync_history_flags();
        tab.nav_generation = tab.nav_generation.wrapping_add(1);
        tab.dispatching = Some(tab.nav_generation);
        let mut pending = Self {
            previous_phase,
            previous,
            url: previous_url,
            title: if tab.load == Phase::Fragment {
                tab.state.title.clone()
            } else {
                std::mem::take(&mut tab.state.title)
            },
            loading: std::mem::replace(&mut tab.state.loading, true),
            owner: BrowserSelectionPage::from_tab(tab),
            failure,
        };
        if let Some(prior) = baseline {
            pending.previous = prior.previous;
            pending.previous_phase = prior.previous_phase;
            pending.url = prior.url;
            pending.title = prior.title;
            pending.loading = prior.loading;
        }
        tab.issue(pending.clone());
        Ok((pending, url))
    }

    pub(super) fn restore(&self, tab: &mut BrowserTab) {
        tab.history = self.previous.clone();
        tab.load = self.previous_phase;
        tab.state.url.clone_from(&self.url);
        tab.state.title.clone_from(&self.title);
        tab.state.loading = self.loading;
        tab.state.error = Some(self.failure.to_owned());
        tab.sync_history_flags();
        // Both pre-dispatch and attempted page tickets must stay stale.
        tab.nav_generation = tab.nav_generation.wrapping_add(1);
    }

    fn waiting_fragment(&self, tab: &BrowserTab) -> bool {
        tab.load == Phase::Fragment && self.owner.matches(tab)
    }

    fn settle_fragment(&self, inner: &mut BrowserInner, actual: Option<&Url>) -> bool {
        let Some(index) = inner.tab_index(&self.owner.tab_id) else {
            return false;
        };
        let tab = &mut inner.tabs[index];
        if !self.waiting_fragment(tab) {
            return false;
        }
        if !actual.is_some_and(|url| tab.same_document(url)) {
            self.restore(tab);
            tab.request = None;
        }
        true
    }

    // An observer can be unavailable during creation or platform teardown.
    // Try one bounded native read for this command, never a background poll.
    fn watch_fragment(self, manager: &BrowserManager) {
        let weak = std::sync::Arc::downgrade(&manager.inner);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(750)).await;
            let Some(shared) = weak.upgrade() else { return };
            let view = {
                let inner = lock_inner(&shared);
                inner
                    .target_tab(Some(&self.owner.tab_id))
                    .filter(|tab| self.waiting_fragment(tab))
                    .and_then(|tab| tab.webview.clone())
            };
            let Some(view) = view else { return };
            let app = view.app_handle().clone();
            let actual = super::frame::on_main(&app, move || {
                view.url()
                    .map_err(|_| "The page is unavailable.".to_owned())
            })
            .await
            .ok();
            if self.settle_fragment(&mut lock_inner(&shared), actual.as_ref()) {
                super::publish_shared(&app, &shared);
            }
        });
    }

    fn finish(self, inner: &mut BrowserInner, succeeded: bool) -> Result<(), String> {
        if let Some(index) = inner.tab_index(&self.owner.tab_id) {
            let tab = &mut inner.tabs[index];
            if tab.dispatching == Some(self.owner.navigation) {
                tab.dispatching = None;
                if !succeeded && self.owner.matches(tab) {
                    self.restore(tab);
                    tab.request = None;
                }
            }
        }
        if succeeded {
            Ok(())
        } else {
            Err(self.failure.to_owned())
        }
    }
}

pub(super) struct Dispatch {
    pending: Pending,
    url: Option<Url>,
    webview: Webview,
    outgoing_find: Option<(Webview, (u64, u64))>,
    interrupted_capture: bool,
}

impl Dispatch {
    pub(super) fn prepare(tab: &mut BrowserTab, destination: Destination) -> Result<Self, String> {
        let webview = tab.webview.clone().ok_or(NO_PAGE_ERROR)?;
        let interrupted_capture = tab.capturing();
        let (pending, url) = Pending::begin(tab, destination)?;
        Ok(Self {
            pending,
            url,
            webview,
            outgoing_find: tab.retire_find(),
            interrupted_capture,
        })
    }

    pub(super) fn send(self, manager: &BrowserManager) -> Result<Receipt, String> {
        let receipt = Receipt::for_page(&self.pending.owner);
        // A hash-only navigation can keep the outgoing document alive.
        find::retire(self.outgoing_find);
        let result = match self.url {
            Some(url) => self.webview.navigate(url),
            None => self.webview.reload(),
        };
        let status = {
            let mut inner = lock_inner(&manager.inner);
            if result.is_ok()
                && inner
                    .target_tab(Some(&self.pending.owner.tab_id))
                    .is_some_and(|tab| self.pending.waiting_fragment(tab))
            {
                self.pending.clone().watch_fragment(manager);
            }
            self.pending.finish(&mut inner, result.is_ok())
        };
        if self.interrupted_capture {
            manager.sync_webviews();
        }
        manager.publish();
        status?;
        Ok(receipt)
    }
}

pub(super) fn finish_stop(
    inner: &mut BrowserInner,
    owner: &BrowserSelectionPage,
) -> Result<(), String> {
    if let Some(index) = inner.tab_index(&owner.tab_id) {
        let tab = &mut inner.tabs[index];
        if owner.matches(tab) {
            tab.stop_request();
            tab.load = Phase::Idle;
            tab.state.loading = false;
            return Ok(());
        }
    }
    Err("The browser page changed. Try the action again.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::{
        frame::CaptureFrame, MAX_HISTORY_BYTES, MAX_HISTORY_ENTRIES, MAX_URL_LENGTH,
    };

    const A: &str = "https://example.invalid/one";
    const B: &str = "https://example.invalid/two";
    const C: &str = "https://example.invalid/three";
    const D: &str = "https://example.invalid/four?q=private";

    fn address(url: &str) -> Destination {
        Destination::Address(validate_browser_url(url).unwrap())
    }

    #[test]
    fn terminal_site_survives_failed_navigation_and_rechecks_every_history_target() {
        let (url, site) =
            crate::browser::terminal_link::destination("https://docs.example.com/guide").unwrap();
        let mut inner = BrowserInner::new();
        inner.new_tab();
        let tab = &mut inner.tabs[0];
        tab.terminal_site = Some(site);
        tab.state.page_open = true;
        assert!(tab.start_document(&url));
        assert!(tab.finish_document(&url).is_some());
        let previous = tab.history.clone();
        let (pending, _) = Pending::begin(tab, address("https://docs.example.com/next")).unwrap();
        pending.restore(tab);
        tab.dispatching = None;
        assert_eq!(tab.history, previous);
        assert!(Pending::begin(tab, address("https://evil.example.com/")).is_err());
        tab.history.reset("http://localhost:3000/");
        tab.history.record(url.as_str());
        tab.history.record("https://other.example.com/");
        assert_eq!(tab.history.back().as_deref(), Some(url.as_str()));
        let history = tab.history.clone();
        assert!(Pending::begin(tab, Destination::Back).is_err());
        assert!(Pending::begin(tab, Destination::Forward).is_err());
        assert_eq!(tab.history, history);
        tab.state.url = "https://other.example.com/".into();
        assert!(Pending::begin(tab, Destination::Reload).is_err());
        tab.state.url = url.to_string();
        assert!(Pending::begin(tab, Destination::Reload).is_ok());
    }

    fn opened() -> BrowserManager {
        let manager = BrowserManager::detached();
        {
            let mut inner = lock_inner(&manager.inner);
            inner.new_tab();
            let tab = &mut inner.tabs[0];
            tab.state.page_open = true;
            tab.state.url = B.to_owned();
            tab.state.title = "Second page".to_owned();
            for url in [A, B, C] {
                tab.history.record(url);
            }
            assert_eq!(tab.history.back().as_deref(), Some(B));
            tab.sync_history_flags();
        }
        manager
    }

    #[test]
    fn history_bounds_entries_and_bytes_without_losing_current_or_forward() {
        let mut history = History::default();
        for i in 0..MAX_HISTORY_ENTRIES + 10 {
            history.record(&format!("{A}/{i}"));
        }
        assert_eq!(history.entries.len(), MAX_HISTORY_ENTRIES);
        while history.can_go_back() {
            history.back();
        }
        assert_eq!(history.current(), Some(format!("{A}/10").as_str()));
        history.record(&format!("{A}/10"));
        assert_eq!(history.forward(), Some(format!("{A}/11")));
        history.record(B);
        assert!(!history.can_go_forward());

        history.clear();
        for i in 0..MAX_HISTORY_ENTRIES {
            let prefix = format!("{C}/{i}/");
            let url = prefix.clone() + &"a".repeat(MAX_URL_LENGTH - prefix.len());
            history.record(&url);
            assert_eq!(history.current(), Some(url.as_str()));
            assert!(
                history
                    .entries
                    .iter()
                    .map(|entry| entry.len())
                    .sum::<usize>()
                    <= MAX_HISTORY_BYTES
            );
        }
        assert_eq!(history.entries.len(), MAX_HISTORY_BYTES / MAX_URL_LENGTH);
        let entries = history.entries.len();
        for _ in 1..entries {
            assert!(history.back().is_some());
        }
        assert!(history.back().is_none());
        assert!(history.forward().is_some());
    }

    #[test]
    fn failed_dispatch_restores_display_and_forward_but_never_revives_page_tickets() {
        for action in [
            address(D),
            address(B),
            Destination::Back,
            Destination::Forward,
            Destination::Reload,
        ] {
            let manager = opened();
            let review = manager.review_target(None);
            let (pending, before, original) = {
                let mut inner = lock_inner(&manager.inner);
                let tab = &mut inner.tabs[0];
                tab.state.loading = true;
                let original = BrowserSelectionPage::from_tab(tab);
                tab.capture = Some(CaptureFrame {
                    page: original.clone(),
                    ticket: uuid::Uuid::new_v4(),
                });
                let before = tab.history.clone();
                let (pending, _) = Pending::begin(tab, action).unwrap();
                assert!(tab.state.loading && tab.state.title.is_empty());
                assert!(!tab.capturing());
                tab.state.zoom = 1.25;
                (pending, before, original)
            };
            let attempted = manager.review_target(Some(&original.tab_id));
            {
                let mut inner = lock_inner(&manager.inner);
                let error = pending.finish(&mut inner, false).unwrap_err();
                assert!(!error.contains("private"));
                let tab = &mut inner.tabs[0];
                assert_eq!(tab.history, before);
                assert_eq!(tab.state.url, B);
                assert_eq!(tab.state.title, "Second page");
                assert_eq!(tab.state.error.as_ref(), Some(&error));
                assert_eq!(tab.state.zoom, 1.25);
                assert!(tab.state.can_go_back && tab.state.can_go_forward && tab.state.loading);
                assert!(!original.matches(tab) && !tab.capturing());
                assert_eq!(tab.history.forward().as_deref(), Some(C));
            }
            assert!(manager.confirm_document(&review).is_err());
            assert!(manager.confirm_document(&attempted).is_err());
            assert!(manager
                .confirm_document(&manager.review_target(None))
                .is_ok());
        }
    }

    #[test]
    fn failed_eviction_restores_the_oldest_entry_and_success_commits_once() {
        let manager = opened();
        let mut inner = lock_inner(&manager.inner);
        let tab = &mut inner.tabs[0];
        tab.history.clear();
        for i in 0..MAX_HISTORY_ENTRIES {
            tab.history.record(&format!("{A}/{i}"));
        }
        tab.state.url = tab.history.current().unwrap().to_owned();
        let original = tab.history.clone();
        let (pending, _) = Pending::begin(tab, address(D)).unwrap();
        assert_ne!(tab.history.entries[0], original.entries[0]);
        pending.finish(&mut inner, false).unwrap_err();
        assert_eq!(inner.tabs[0].history, original);

        let (pending, target) = Pending::begin(&mut inner.tabs[0], address(D)).unwrap();
        assert_eq!(target.unwrap().as_str(), D);
        pending.finish(&mut inner, true).unwrap();
        let tab = &mut inner.tabs[0];
        let accepted = tab.history.clone();
        tab.accept_navigation(D.to_owned());
        assert_eq!(tab.history, accepted);
        assert_eq!(tab.history.entries.len(), MAX_HISTORY_ENTRIES);
        assert_eq!(tab.history.current(), Some(D));
        assert!(tab.state.error.is_none() && tab.dispatching.is_none());
    }

    #[test]
    fn late_errors_and_stop_cannot_touch_redirects_or_same_url_reloads() {
        for action in [
            address(D),
            Destination::Back,
            Destination::Forward,
            Destination::Reload,
        ] {
            let manager = opened();
            let mut inner = lock_inner(&manager.inner);
            let tab = &mut inner.tabs[0];
            let (old, _) = Pending::begin(tab, action).unwrap();
            let stopped = old.owner.clone();
            assert!(Pending::begin(tab, Destination::Reload).is_err());
            tab.accept_navigation(stopped.url.clone());
            tab.state.title = "Replacement".into();
            let replacement = tab.state.clone();
            assert!(finish_stop(&mut inner, &stopped).is_err());
            assert_eq!(inner.tabs[0].state, replacement);

            let tab = &mut inner.tabs[0];
            tab.accept_navigation("https://redirect.invalid/".into());
            let redirected = tab.history.clone();
            let (newer, _) = Pending::begin(tab, Destination::Back).unwrap();
            let current = tab.state.clone();
            old.finish(&mut inner, false).unwrap_err();
            assert_eq!(inner.tabs[0].state, current);
            assert_eq!(inner.tabs[0].dispatching, Some(newer.owner.navigation));
            newer.finish(&mut inner, false).unwrap_err();
            let tab = &inner.tabs[0];
            assert_eq!(tab.history, redirected);
            assert_eq!(tab.state.url, "https://redirect.invalid/");
            let stop = BrowserSelectionPage::from_tab(tab);
            finish_stop(&mut inner, &stop).unwrap();
            assert!(!inner.tabs[0].state.loading);
        }
    }

    #[test]
    fn late_failure_on_a_closed_tab_cannot_claim_its_replacement() {
        let manager = opened();
        let mut inner = lock_inner(&manager.inner);
        let (pending, _) = Pending::begin(&mut inner.tabs[0], address(D)).unwrap();
        let owner = pending.owner.clone();
        inner.tabs.clear();
        inner.new_tab();
        let tab = &mut inner.tabs[0];
        tab.state.page_open = true;
        tab.state.loading = true;
        tab.state.url = D.into();
        tab.nav_generation = owner.navigation;
        tab.dispatching = Some(tab.nav_generation);
        let before = inner.snapshot();
        pending.finish(&mut inner, false).unwrap_err();
        assert!(finish_stop(&mut inner, &owner).is_err());
        assert_eq!(inner.snapshot(), before);
        assert_eq!(inner.tabs[0].dispatching, Some(owner.navigation));
    }

    #[test]
    fn missing_or_rejected_history_never_consumes_the_cursor() {
        for blocked in [
            "file:///private",
            "https://user:private@example.invalid/",
            "http://example.com/",
            "bad input",
        ] {
            let manager = opened();
            let mut inner = lock_inner(&manager.inner);
            let tab = &mut inner.tabs[0];
            tab.history.reset(blocked);
            tab.history.record(B);
            tab.sync_history_flags();
            let state = tab.state.clone();
            let before = tab.history.clone();
            let owner = BrowserSelectionPage::from_tab(tab);
            for action in [Destination::Back, Destination::Forward] {
                let Err(error) = Pending::begin(tab, action) else {
                    panic!("accepted missing or rejected history")
                };
                assert!(!error.contains("private"));
                assert!(owner.matches(tab));
                assert_eq!(tab.history, before);
                assert_eq!(tab.state, state);
            }
            assert!(Dispatch::prepare(tab, address(D)).is_err());
            assert!(owner.matches(tab));
            assert_eq!(tab.history, before);
        }
    }

    #[test]
    fn tool_history_and_reload_recheck_the_review_at_dispatch() {
        let manager = opened();
        let review = manager.review_target(None);
        let explicit = manager.review_target(review.id());
        lock_inner(&manager.inner).tabs[0].accept_navigation(B.into());
        let before = manager.state();
        for target in [review, explicit] {
            for error in [
                manager.back_bound(&target).unwrap_err(),
                manager.forward_bound(&target).unwrap_err(),
                manager.reload_bound(&target).unwrap_err(),
            ] {
                assert!(error.contains("changed"), "{error}");
            }
        }
        assert_eq!(manager.state(), before);
    }
    #[test]
    fn fragment_dispatch_keeps_title_and_settles_without_a_page_load() {
        let manager = opened();
        let mut inner = lock_inner(&manager.inner);
        let hash = validate_browser_url(&format!("{B}#top")).unwrap();
        let (pending, _) =
            Pending::begin(&mut inner.tabs[0], Destination::Address(hash.clone())).unwrap();
        assert!(pending.waiting_fragment(&inner.tabs[0]));
        assert_eq!(inner.tabs[0].state.title, "Second page");
        assert!(!inner.tabs[0].same_document(&validate_browser_url(C).unwrap()));
        assert!(inner.tabs[0].same_document(&hash));
        assert!(!pending.settle_fragment(&mut inner, None));
        pending.finish(&mut inner, true).unwrap();
        let tab = &mut inner.tabs[0];
        assert_eq!(tab.history.current(), Some(hash.as_str()));
        assert!(!tab.state.loading && tab.state.can_go_back && !tab.state.can_go_forward);
        let (back, target) = Pending::begin(tab, Destination::Back).unwrap();
        back.clone().finish(&mut inner, true).unwrap();
        assert!(back.settle_fragment(&mut inner, target.as_ref()));
        let tab = &inner.tabs[0];
        assert_eq!(tab.state.url, B);
        assert!(!tab.state.loading && tab.state.can_go_forward);
    }

    #[test]
    fn missing_fragment_observer_recovers_and_late_probes_cannot_replace_a_newer_document() {
        for invalid in [None, Some(validate_browser_url(C).unwrap())] {
            let manager = opened();
            let mut inner = lock_inner(&manager.inner);
            let before = inner.tabs[0].history.clone();
            let hash = address(&format!("{B}#new"));
            let (pending, _) = Pending::begin(&mut inner.tabs[0], hash).unwrap();
            pending.clone().finish(&mut inner, true).unwrap();
            assert!(pending.settle_fragment(&mut inner, invalid.as_ref()));
            assert_eq!(inner.tabs[0].history, before);
            assert!(!inner.tabs[0].state.loading);
            assert_eq!(inner.tabs[0].state.url, B);
            assert!(!pending.settle_fragment(&mut inner, invalid.as_ref()));
            let (newer, _) =
                Pending::begin(&mut inner.tabs[0], address(&format!("{B}#second"))).unwrap();
            newer.clone().finish(&mut inner, true).unwrap();
            inner.tabs[0].accept_navigation(D.to_owned());
            assert!(!newer.settle_fragment(&mut inner, invalid.as_ref()));
            assert_eq!(inner.tabs[0].state.url, D);
        }
    }

    #[test]
    fn unrelated_navigation_and_reload_cannot_finish_from_same_document_notifications() {
        for action in [Destination::Reload, address(D)] {
            let manager = opened();
            let mut inner = lock_inner(&manager.inner);
            let tab = &mut inner.tabs[0];
            let (pending, _) = Pending::begin(tab, action).unwrap();
            assert_eq!(tab.load, Phase::AwaitingStart);
            assert!(!tab.same_document(&validate_browser_url(B).unwrap()));
            assert!(!tab.same_document(&validate_browser_url(D).unwrap()));
            assert!(tab.state.loading);
            pending.finish(&mut inner, false).unwrap_err();
            assert_eq!(inner.tabs[0].load, Phase::Idle);
        }
    }
    fn dispatched(manager: &BrowserManager, action: Destination) -> Receipt {
        let mut inner = lock_inner(&manager.inner);
        let (pending, _) = Pending::begin(&mut inner.tabs[0], action).unwrap();
        let receipt = Receipt::for_page(&pending.owner);
        pending.finish(&mut inner, true).unwrap();
        receipt
    }

    fn stopping(manager: &BrowserManager) -> crate::browser::stop::Ticket {
        let mut inner = lock_inner(&manager.inner);
        inner.visible = true;
        crate::browser::stop::Ticket::new(
            &inner.tabs[0],
            std::time::Instant::now() + std::time::Duration::from_secs(10),
        )
    }

    #[test]
    fn native_stop_rejects_expired_controls_hidden_pages_and_replaced_loads() {
        use crate::browser::stop::Ticket;
        let manager = opened();
        dispatched(&manager, address(D));
        let reject = |ticket: Ticket, source| {
            let before = manager.state();
            let err = ticket
                .dispatch(&manager.inner, source, || panic!("stale stop"))
                .unwrap_err();
            assert!(!err.contains("private"));
            assert_eq!(manager.state(), before);
        };
        for source in [
            None,
            Some(C),
            Some("javascript:void(0)"),
            Some("https://private@invalid.test/"),
        ] {
            reject(stopping(&manager), source);
        }
        let stale = Ticket::new(
            &lock_inner(&manager.inner).tabs[0],
            std::time::Instant::now(),
        );
        reject(stale, Some(D));
        let hidden = stopping(&manager);
        lock_inner(&manager.inner).visible = false;
        reject(hidden, Some(D));

        let away = stopping(&manager);
        let back = stopping(&manager);
        let id = manager.panel_state().state.active_tab_id.unwrap();
        manager.open_tab(None).unwrap();
        reject(away, Some(D));
        manager.focus_tab(&id).unwrap();
        reject(back, Some(D));

        let old = stopping(&manager);
        dispatched(&manager, Destination::Reload);
        reject(old, Some(D));
        let busy = stopping(&manager);
        {
            let mut inner = lock_inner(&manager.inner);
            let tab = &mut inner.tabs[0];
            tab.dispatching = Some(tab.nav_generation);
        }
        reject(busy, Some(D));
        lock_inner(&manager.inner).tabs[0].dispatching = None;
        let capture = stopping(&manager);
        {
            let mut inner = lock_inner(&manager.inner);
            let tab = &mut inner.tabs[0];
            tab.capture = Some(CaptureFrame {
                page: BrowserSelectionPage::from_tab(tab),
                ticket: uuid::Uuid::new_v4(),
            });
        }
        reject(capture, Some(D));
        lock_inner(&manager.inner).tabs[0].capture = None;
        let late = stopping(&manager);
        lock_inner(&manager.inner).tabs[0].state.loading = false;
        reject(late, Some(D));
    }

    #[tokio::test]
    async fn native_stop_restores_previous_page_once_and_cancels_agent_receipt() {
        for source in [B, D] {
            let manager = opened();
            let history = lock_inner(&manager.inner).tabs[0].history.clone();
            let receipt = dispatched(&manager, address(D));
            lock_inner(&manager.inner).tabs[0].observe_start(15, D);
            let duplicate = stopping(&manager);
            stopping(&manager)
                .dispatch(&manager.inner, Some(source), || {
                    assert!(duplicate
                        .dispatch(&manager.inner, Some(source), || panic!("duplicate"))
                        .is_err());
                    let mut inner = lock_inner(&manager.inner);
                    let tab = &mut inner.tabs[0];
                    assert!(Pending::begin(tab, Destination::Reload).is_err());
                    assert!(!tab.observe_idle(15, Some(B), Some(false)));
                    assert!(tab.state.loading);
                    Ok(())
                })
                .unwrap();
            {
                let mut inner = lock_inner(&manager.inner);
                let tab = &mut inner.tabs[0];
                assert!(!tab.observe_idle(15, Some(B), Some(false)));
                assert_eq!(tab.state.url, B);
                assert_eq!(tab.state.title, "Second page");
                assert_eq!(tab.history, history);
                assert!(!tab.state.loading && !tab.stopping());
                assert!(tab.state.error.is_none());
            }
            let err = manager
                .wait_for_navigation(&receipt, std::time::Duration::ZERO)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("stopped"));
        }
    }

    #[tokio::test]
    async fn synchronous_finish_during_stop_cannot_report_a_committed_success_to_the_agent() {
        use crate::browser::NavigationReport;
        use std::time::Duration;

        let manager = opened();
        let receipt = dispatched(&manager, address(D));
        let url = validate_browser_url(D).unwrap();
        {
            let mut inner = lock_inner(&manager.inner);
            let tab = &mut inner.tabs[0];
            tab.observe_start(42, D);
            assert!(tab.start_document(&url));
        }
        let stop = stopping(&manager);
        let shared = std::sync::Arc::clone(&manager.inner);
        let (started, wait) = tokio::sync::oneshot::channel();
        let (release, pending) = std::sync::mpsc::channel();
        let native = tokio::task::spawn_blocking(move || {
            stop.dispatch(&shared, Some(D), || {
                {
                    let mut inner = lock_inner(&shared);
                    let tab = &mut inner.tabs[0];
                    assert!(tab.finish_document(&url).is_some());
                    assert!(!tab.observe_idle(42, Some(D), Some(false)));
                    assert!(!tab.settled_document());
                }
                started.send(()).unwrap();
                pending.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok(())
            })
        });
        wait.await.unwrap();
        let in_flight = manager.wait_for_navigation(&receipt, Duration::ZERO).await;
        release.send(()).unwrap();
        native.await.unwrap().unwrap();
        assert!(matches!(in_flight, Ok(NavigationReport::Waiting)));
        let err = manager
            .wait_for_navigation(&receipt, Duration::ZERO)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("stopped"));
        let current = manager.state();
        assert_eq!(current.url, D);
        assert!(!current.loading && current.error.is_none());
    }

    #[test]
    fn rejected_native_stop_replays_only_matching_completion_and_can_retry() {
        let manager = opened();
        dispatched(&manager, address(D));
        lock_inner(&manager.inner).tabs[0].observe_start(23, D);
        let initial = manager.state();
        stopping(&manager)
            .dispatch(&manager.inner, Some(D), || {
                assert!(!lock_inner(&manager.inner).tabs[0].observe_idle(24, Some(B), Some(false)));
                Err("unavailable".to_owned())
            })
            .unwrap_err();
        assert_eq!(manager.state(), initial);
        stopping(&manager)
            .dispatch(&manager.inner, Some(D), || {
                assert!(!lock_inner(&manager.inner).tabs[0].observe_idle(23, Some(B), Some(false)));
                Err("unavailable".to_owned())
            })
            .unwrap_err();
        let current = manager.state();
        assert_eq!(current.url, B);
        assert!(current.error.is_some() && !current.loading);
        assert!(!lock_inner(&manager.inner).tabs[0].stopping());
    }

    #[test]
    fn reentrant_navigation_or_close_wins_over_late_stop_results() {
        for replacement in [Some(D), Some(C), None] {
            let manager = opened();
            dispatched(&manager, address(D));
            let stopped = stopping(&manager);
            let id = manager.state().active_tab_id.unwrap();
            let err = stopped
                .dispatch(&manager.inner, Some(D), || {
                    if let Some(url) = replacement {
                        let mut inner = lock_inner(&manager.inner);
                        let tab = &mut inner.tabs[0];
                        assert!(tab.start_document(&validate_browser_url(url).unwrap()));
                    } else {
                        manager.close_tab(&id).unwrap();
                    }
                    Ok(())
                })
                .unwrap_err();
            assert!(err.contains("changed"));
            let current = manager.state();
            if let Some(url) = replacement {
                assert_eq!(current.url, url);
                assert!(current.loading && current.error.is_none());
            } else {
                assert_ne!(current.active_tab_id.as_deref(), Some(id.as_str()));
            }
            assert!(!lock_inner(&manager.inner).tabs[0].stopping());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_distinguishes_a_provisional_request_from_a_committed_page_still_loading() {
        use crate::browser::NavigationReport;
        use std::time::Duration;
        let manager = opened();
        let ticket = dispatched(&manager, address(D));
        let timeout = Duration::from_millis(135);
        let start = tokio::time::Instant::now();
        assert!(matches!(
            manager.wait_for_navigation(&ticket, timeout).await.unwrap(),
            NavigationReport::Waiting
        ));
        assert_eq!(start.elapsed(), timeout);
        let redirect = validate_browser_url("https://redirect.invalid/final").unwrap();
        {
            let mut inner = lock_inner(&manager.inner);
            inner.tabs[0].observe_start(14, D);
            assert!(inner.tabs[0].start_document(&redirect));
            assert!(!inner.tabs[0].observe_idle(14, Some(B), Some(false)));
            assert!(!inner.tabs[0].observe_idle(14, Some(redirect.as_str()), Some(true)));
            inner.new_tab();
            inner.active = 1;
        }
        let NavigationReport::Committed(page) =
            manager.wait_for_navigation(&ticket, timeout).await.unwrap()
        else {
            panic!("the slow document was committed");
        };
        assert_eq!(start.elapsed(), timeout * 2);
        assert!(page.loading);
        assert_eq!(page.url, redirect.as_str());
        assert_ne!(page.active_tab_id.as_deref(), Some(ticket.tab_id.as_str()));
        assert!(lock_inner(&manager.inner).tabs[0]
            .finish_document(&redirect)
            .is_some());
        let NavigationReport::Committed(page) =
            manager.wait_for_navigation(&ticket, timeout).await.unwrap()
        else {
            panic!("the document finished");
        };
        assert!(!page.loading);
        assert_eq!(start.elapsed(), timeout * 2);
        assert!(lock_inner(&manager.inner).tabs[0].start_document(&redirect));
        let changed = manager
            .wait_for_navigation(&ticket, timeout)
            .await
            .unwrap_err()
            .to_string();
        assert!(changed.contains("replaced"));
    }

    #[tokio::test]
    async fn no_content_or_download_restores_previous_page_and_keeps_forward_history() {
        for action in [
            address(D),
            Destination::Back,
            Destination::Forward,
            Destination::Reload,
        ] {
            let manager = opened();
            let old = manager.review_target(None);
            let previous = lock_inner(&manager.inner).tabs[0].history.clone();
            let ticket = dispatched(&manager, action);
            {
                let mut inner = lock_inner(&manager.inner);
                let tab = &mut inner.tabs[0];
                let expected = tab.state.url.clone();
                tab.observe_start(9, &expected);
                assert!(!tab.observe_idle(8, Some(B), Some(false)));
                assert!(!tab.observe_idle(9, Some("https://other.invalid/"), Some(false)));
                assert!(tab.state.loading);
                assert!(tab.observe_idle(9, Some(B), Some(false)));
                assert!(!tab.observe_idle(9, Some(B), Some(false)));
                assert_eq!(tab.state.url, B);
                assert_eq!(tab.state.title, "Second page");
                assert!(tab.state.can_go_forward && !tab.state.loading);
                assert_eq!(tab.history, previous);
                assert!(!tab.state.error.as_ref().unwrap().contains("private"));
            }
            assert!(manager.confirm_document(&old).is_err());
            let error = manager
                .wait_for_navigation(&ticket, std::time::Duration::ZERO)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("No page opened") && error.contains("download"));
            assert!(!error.contains("private"));
        }
    }

    #[tokio::test]
    async fn initial_no_content_has_no_fabricated_location_and_preserves_the_tab_id() {
        for current in [None, Some("about:blank")] {
            let manager = BrowserManager::detached();
            let ticket = {
                let mut inner = lock_inner(&manager.inner);
                let id = inner.new_tab();
                let tab = &mut inner.tabs[0];
                tab.state.page_open = true;
                tab.state.loading = true;
                tab.state.url = D.to_owned();
                tab.history.reset(D);
                tab.nav_generation = 1;
                tab.load = Phase::AwaitingStart;
                tab.issue(Pending::empty(tab));
                let receipt = Receipt::new(tab);
                assert!(tab.observe_idle(4, current, None));
                assert_eq!(tab.id, id);
                assert!(tab.state.url.is_empty() && tab.history.current().is_none());
                assert!(tab.state.page_open && !tab.state.loading && !tab.state.can_go_back);
                receipt
            };
            assert!(manager
                .wait_for_navigation(&ticket, std::time::Duration::ZERO)
                .await
                .is_err());
        }
    }

    #[tokio::test]
    async fn newer_requests_stops_and_close_invalidate_the_exact_waiter() {
        let manager = opened();
        let timeout = std::time::Duration::ZERO;
        let first = dispatched(&manager, address(D));
        lock_inner(&manager.inner).tabs[0].observe_start(1, D);
        let second = dispatched(&manager, address(A));
        let replaced = manager
            .wait_for_navigation(&first, timeout)
            .await
            .unwrap_err()
            .to_string();
        assert!(replaced.contains("replaced"));
        {
            let mut inner = lock_inner(&manager.inner);
            let tab = &mut inner.tabs[0];
            tab.observe_start(2, A);
            assert!(!tab.observe_idle(1, Some(B), Some(false)));
            assert_eq!(tab.state.url, A);
            assert!(tab.observe_idle(2, Some(B), Some(false)));
            assert_eq!(tab.state.url, B);
            assert!(tab.state.can_go_forward);
        }
        assert!(manager.wait_for_navigation(&second, timeout).await.is_err());
        let stopped = dispatched(&manager, address(D));
        {
            let mut inner = lock_inner(&manager.inner);
            let owner = BrowserSelectionPage::from_tab(&inner.tabs[0]);
            finish_stop(&mut inner, &owner).unwrap();
            assert_eq!(inner.tabs[0].state.url, B);
            assert!(inner.tabs[0].state.can_go_forward);
        }
        assert!(manager
            .wait_for_navigation(&stopped, timeout)
            .await
            .unwrap_err()
            .to_string()
            .contains("stopped"));
        let closed = dispatched(&manager, address(C));
        manager.close_tab(&closed.tab_id).unwrap();
        assert!(manager
            .wait_for_navigation(&closed, timeout)
            .await
            .unwrap_err()
            .to_string()
            .contains("closed"));
    }
    #[tokio::test]
    async fn webview2_completion_owns_the_final_success_or_error_even_after_load_finished() {
        use crate::browser::NavigationReport;
        for success in [false, true] {
            let manager = opened();
            let ticket = dispatched(&manager, address(D));
            let page = validate_browser_url(D).unwrap();
            {
                let mut inner = lock_inner(&manager.inner);
                let tab = &mut inner.tabs[0];
                tab.observe_start(55, D);
                assert!(tab.start_document(&page));
                assert!(tab.finish_document(&page).is_some());
                assert!(!tab.observe_idle(54, Some(D), Some(!success)));
                assert!(!tab.observe_idle(55, Some(A), Some(!success)));
            }
            let timeout = std::time::Duration::ZERO;
            let NavigationReport::Committed(loading) =
                manager.wait_for_navigation(&ticket, timeout).await.unwrap()
            else {
                panic!("the document is visible")
            };
            assert!(loading.loading);
            {
                let mut inner = lock_inner(&manager.inner);
                let tab = &mut inner.tabs[0];
                assert_eq!(tab.observe_idle(55, Some(D), Some(success)), !success);
                assert!(!tab.observe_idle(55, Some(D), Some(!success)));
                assert_eq!(tab.state.error.is_none(), success);
            }
            let complete = manager.wait_for_navigation(&ticket, timeout).await;
            if success {
                let NavigationReport::Committed(page) = complete.unwrap() else {
                    panic!("confirmed page")
                };
                assert!(!page.loading);
            } else {
                assert!(complete
                    .unwrap_err()
                    .to_string()
                    .contains("error while loading"));
            }
        }
    }
    #[test]
    fn native_progress_matches_normalized_addresses_and_rejects_private_or_missing_sources() {
        let manager = opened();
        dispatched(&manager, address(A));
        let mut inner = lock_inner(&manager.inner);
        let tab = &mut inner.tabs[0];
        tab.observe_start(18, "https://EXAMPLE.INVALID:443/one");
        assert!(!tab.observe_idle(18, Some("https://private@example.invalid/two"), None));
        assert!(!tab.observe_idle(18, None, None));
        assert!(tab.state.loading);
        assert!(tab.observe_idle(18, Some("https://EXAMPLE.INVALID:443/two"), None));
        assert_eq!(tab.state.url, B);
        assert!(!tab.state.loading);
    }
}
