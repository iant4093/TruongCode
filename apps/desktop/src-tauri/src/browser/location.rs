//! Reconcile only top-level native events. In particular WKWebView delivers
//! policy requests for subframes too, and JS can forge a returned location.
use super::{
    find, frame, lock_inner, parse_eval_value, publish_shared, validate_browser_url, BrowserInner,
    BrowserSelectionPage, BrowserTab, DIAGNOSTICS_INIT_SCRIPT,
};
use std::sync::{Arc, Mutex};
use tauri::{webview::PageLoadEvent, AppHandle, Url, Webview};

#[cfg(any(target_os = "macos", windows))]
enum NativeChange {
    Started(u64, String),
    Ended(u64, Option<String>, Option<bool>),
    SameDocument(String),
}

#[cfg(target_os = "macos")]
#[path = "location_mac.rs"]
mod platform;
#[cfg(windows)]
#[path = "location_windows.rs"]
mod platform;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Phase {
    #[default]
    Idle,
    AwaitingStart,
    Fragment,
    Committed,
}

impl Phase {
    pub(super) fn for_request(previous: &str, next: Option<&Url>) -> Self {
        if let Some(next) = next {
            let old_base = previous.split_once('#').map_or(previous, |(base, _)| base);
            let new_base = next
                .as_str()
                .split_once('#')
                .map_or(next.as_str(), |(base, _)| base);
            if old_base == new_base && (next.fragment().is_some() || previous.contains('#')) {
                return Self::Fragment;
            }
        }
        Self::AwaitingStart
    }
}

impl BrowserTab {
    pub(super) fn allow_request(&mut self, url: &Url) -> bool {
        if let Err(message) = self.check_terminal_site(url) {
            self.state.error = Some(message);
            return false;
        }
        if super::is_allowed_browser_url(url) {
            return true;
        }
        // This may be a blocked child frame. Show the policy notice without
        // marking the top-level load finished or changing its document.
        self.state.error = Some(super::blocked_navigation(url));
        false
    }

    pub(super) fn start_document(&mut self, url: &Url) -> bool {
        if !self.allows_url(url) {
            return false;
        }
        self.accept_navigation(url.to_string());
        self.load = Phase::Committed;
        self.state.title.clear();
        self.state.loading = true;
        true
    }

    pub(super) fn finish_document(&mut self, url: &Url) -> Option<BrowserSelectionPage> {
        if self.load != Phase::Committed || self.state.url != url.as_str() || !self.allows_url(url)
        {
            return None;
        }
        self.load = Phase::Idle;
        self.state.loading = false;
        Some(BrowserSelectionPage::from_tab(self))
    }

    pub(super) fn same_document(&mut self, url: &Url) -> bool {
        if !self.state.page_open || !self.allows_url(url) {
            return false;
        }
        match self.load {
            // Never complete an unrelated provisional load, even on the
            // same origin or when reloading the exact same address.
            Phase::AwaitingStart => return false,
            Phase::Fragment if self.state.url != url.as_str() => return false,
            Phase::Fragment => {
                self.state.loading = false;
                self.load = Phase::Idle;
            }
            Phase::Idle | Phase::Committed => {
                if self.state.url == url.as_str() {
                    return false;
                }
                let Ok(current) = validate_browser_url(&self.state.url) else {
                    return false;
                };
                if current.origin() != url.origin() {
                    return false;
                }
            }
        }
        // Keep the title on a hash change. Invalidate all outstanding
        // selection, permission and capture owners even within one document.
        self.accept_navigation(url.to_string());
        true
    }
}

const TITLE_SCRIPT: &str = "({title: document.title.slice(0, 600)})";

fn title_result(inner: &mut BrowserInner, owner: &BrowserSelectionPage, raw: &str) -> bool {
    let Some(index) = inner.tab_index(&owner.tab_id) else {
        return false;
    };
    let tab = &mut inner.tabs[index];
    if !owner.matches(tab) || tab.state.loading || raw.len() > 8192 {
        return false;
    }
    let Some(value) = parse_eval_value(raw) else {
        return false;
    };
    let Some(title) = value.get("title").and_then(serde_json::Value::as_str) else {
        return false;
    };
    tab.state.title = title
        .chars()
        .filter(|ch| {
            !ch.is_control() && !matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(300)
        .collect();
    true
}

pub(super) fn page_load(
    shared: &Arc<Mutex<BrowserInner>>,
    app: &AppHandle,
    tab_id: &str,
    view: &Webview,
    event: PageLoadEvent,
    url: &Url,
) {
    let (finished, interrupted, outgoing_find) = {
        let mut inner = lock_inner(shared);
        let Some(index) = inner.tab_index(tab_id) else {
            return;
        };
        let tab = &mut inner.tabs[index];
        if tab.label != view.label() {
            return;
        }
        match event {
            PageLoadEvent::Started => {
                if !tab.start_document(url) {
                    return;
                }
                (None, tab.capture.is_some(), tab.retire_find())
            }
            PageLoadEvent::Finished => {
                let Some(owner) = tab.finish_document(url) else {
                    return;
                };
                (Some(owner), false, None)
            }
        }
    };
    find::retire(outgoing_find);
    if interrupted {
        frame::schedule(app, shared);
    }
    publish_shared(app, shared);
    if let Some(owner) = finished {
        // Fallback for pages where document-start diagnostics were skipped.
        let _ = view.eval(DIAGNOSTICS_INIT_SCRIPT);
        let shared = Arc::clone(shared);
        let app = app.clone();
        let _ = view.eval_with_callback(TITLE_SCRIPT, move |raw| {
            if title_result(&mut lock_inner(&shared), &owner, &raw) {
                publish_shared(&app, &shared);
            }
        });
    }
}

// Never re-enter the engine from a policy callback or URL observer. A
// pushState loop can change the native URL many times in a single frame.
// Apply every change under the tab lock but publish one current snapshot.
pub(super) fn schedule_update(shared: &Arc<Mutex<BrowserInner>>, app: &AppHandle) {
    if std::mem::replace(&mut lock_inner(shared).location_update_pending, true) {
        return;
    }
    let shared = Arc::clone(shared);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(16)).await;
        lock_inner(&shared).location_update_pending = false;
        publish_shared(&app, &shared);
    });
}

// Keep non-Send KVO/COM handles on the same UI thread for registration,
// callbacks and teardown. Native closures retain no manager or app handles.
#[cfg(any(target_os = "macos", windows))]
mod observers {
    use super::*;
    use std::{cell::RefCell, collections::HashMap, sync::Weak};
    use tauri::Manager;

    thread_local! {
        static WATCHES: RefCell<HashMap<String, platform::Watch>> = RefCell::new(HashMap::new());
    }

    fn changed(weak: &Weak<Mutex<BrowserInner>>, id: &str, event: NativeChange) {
        let Some(shared) = weak.upgrade() else { return };
        let (view, interrupted, outgoing_find) = {
            let mut inner = lock_inner(&shared);
            let Some(index) = inner.tab_index(id) else {
                return;
            };
            let tab = &mut inner.tabs[index];
            let Some(view) = tab.webview.clone() else {
                return;
            };
            let interrupted = tab.capturing();
            let updated = match event {
                NativeChange::Started(key, target) => {
                    tab.observe_start(key, &target);
                    false
                }
                NativeChange::Ended(key, actual, success) => {
                    tab.observe_idle(key, actual.as_deref(), success)
                }
                NativeChange::SameDocument(raw) => {
                    validate_browser_url(&raw).is_ok_and(|url| tab.same_document(&url))
                }
            };
            if !updated {
                return;
            }
            (view, interrupted, tab.retire_find())
        };
        schedule_update(&shared, view.app_handle());
        if interrupted || outgoing_find.is_some() {
            tauri::async_runtime::spawn(async move {
                find::retire(outgoing_find);
                if interrupted {
                    frame::schedule(view.app_handle(), &shared);
                }
            });
        }
    }

    pub(super) fn attach(shared: &Arc<Mutex<BrowserInner>>, id: &str, view: &Webview) {
        let weak = Arc::downgrade(shared);
        let id = id.to_owned();
        let label = view.label().to_owned();
        let _ = view.with_webview(move |platform| {
            let Some(shared) = weak.upgrade() else { return };
            if !lock_inner(&shared)
                .target_tab(Some(&id))
                .is_some_and(|tab| tab.label == label && tab.state.page_open)
            {
                return;
            }
            let Some(watch) =
                platform::Watch::install(platform, move |event| changed(&weak, &id, event))
            else {
                return;
            };
            WATCHES.with_borrow_mut(|watches| watches.insert(label, watch));
        });
    }

    pub(super) fn detach(view: &Webview) {
        let label = view.label().to_owned();
        let _ = view.run_on_main_thread(move || {
            WATCHES.with_borrow_mut(|watches| watches.remove(&label));
        });
    }
}

pub(super) fn attach(shared: &Arc<Mutex<BrowserInner>>, id: &str, view: &Webview) {
    #[cfg(any(target_os = "macos", windows))]
    observers::attach(shared, id, view);
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = (shared, id, view);
}

pub(super) fn close(view: Webview) {
    #[cfg(any(target_os = "macos", windows))]
    observers::detach(&view);
    let _ = view.close();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> Url {
        Url::parse(raw).unwrap()
    }

    fn live() -> BrowserInner {
        let mut inner = BrowserInner::new();
        inner.new_tab();
        let tab = &mut inner.tabs[0];
        tab.state.page_open = true;
        assert!(tab.start_document(&url("https://example.invalid/start")));
        inner
    }

    #[test]
    fn subframe_policy_never_commits_the_child_address_or_finishes_the_parent() {
        let mut inner = live();
        let tab = &mut inner.tabs[0];
        let owner = BrowserSelectionPage::from_tab(tab);
        let history = tab.history.clone();
        for request in [
            "https://frame.invalid/",
            "https://example.invalid/start#ad",
            "about:blank",
        ] {
            assert!(tab.allow_request(&url(request)));
            assert!(owner.matches(tab) && tab.state.loading && tab.state.error.is_none());
        }
        let denied = url("https://private:canary@frame.invalid/");
        assert!(!tab.allow_request(&denied));
        assert!(!tab.state.error.as_deref().unwrap().contains("canary"));
        assert!(owner.matches(tab) && tab.state.loading);
        assert!(!tab.start_document(&denied));
        assert!(tab.finish_document(&denied).is_none());
        assert_eq!(tab.history, history);
        assert!(tab.finish_document(&url(&owner.url)).is_some());
        assert!(!tab.state.loading);
    }

    #[test]
    fn redirects_and_mismatched_completions_do_not_resurrect_an_old_page() {
        let mut inner = live();
        let tab = &mut inner.tabs[0];
        let prior = BrowserSelectionPage::from_tab(tab);
        let final_url = url("https://redirect.invalid/landing");
        assert!(tab.allow_request(&final_url));
        assert!(prior.matches(tab));
        assert!(tab.start_document(&final_url));
        assert!(!prior.matches(tab));
        assert!(tab.finish_document(&url(&prior.url)).is_none());
        assert!(tab.state.loading);
        let owner = tab.finish_document(&final_url).unwrap();
        assert!(tab.finish_document(&final_url).is_none());
        assert_eq!(tab.history.current(), Some(final_url.as_str()));
        assert_eq!(tab.state.url, final_url.as_str());
        assert!(tab.start_document(&final_url));
        assert!(!title_result(&mut inner, &owner, r#"{"title":"late"}"#));
        let current = inner.tabs[0].finish_document(&final_url).unwrap();
        assert!(!title_result(&mut inner, &owner, r#"{"title":"reloaded"}"#));
        assert!(title_result(&mut inner, &current, r#"{"title":"correct"}"#));
        inner.tabs.clear();
        inner.new_tab();
        assert!(!title_result(&mut inner, &current, r#"{"title":"closed"}"#));
    }

    #[test]
    fn script_metadata_cannot_set_an_address_or_change_history() {
        let mut inner = live();
        let original = url(&inner.tabs[0].state.url);
        let owner = inner.tabs[0].finish_document(&original).unwrap();
        let history = inner.tabs[0].history.clone();
        assert!(!TITLE_SCRIPT.contains("location"));
        for fake in [
            "file:///tmp/fake",
            "https://spoof.invalid/",
            "https://u:private@other.invalid/",
        ] {
            let raw =
                serde_json::json!({"url":fake,"title":"\u{202e}A\nB".repeat(300)}).to_string();
            assert!(title_result(&mut inner, &owner, &raw));
            let tab = &inner.tabs[0];
            assert_eq!(tab.state.title, "AB".repeat(150));
            assert!(owner.matches(tab));
            assert_eq!(tab.history, history);
        }
        for bad in [
            r#"{"url":"https://fake.invalid/"}"#,
            r#"{"title":false}"#,
            "invalid json",
            &"x".repeat(8193),
        ] {
            assert!(!title_result(&mut inner, &owner, bad));
        }
        assert!(owner.matches(&inner.tabs[0]));
    }

    #[test]
    fn native_history_changes_preserve_title_and_retire_prior_document_handles() {
        let mut inner = live();
        let tab = &mut inner.tabs[0];
        let initial = url(&tab.state.url);
        let owner = tab.finish_document(&initial).unwrap();
        tab.state.title = "Original".to_owned();
        for denied in [
            "https://other.invalid/",
            "javascript:alert(0)",
            "https://private@example.invalid/start",
        ] {
            assert!(!tab.same_document(&url(denied)));
            assert!(owner.matches(tab));
        }
        for suffix in ["#a", "#b", "?arg=2", "/path", ""] {
            let target = url(&format!("{initial}{suffix}"));
            let old = BrowserSelectionPage::from_tab(tab);
            assert!(tab.same_document(&target));
            assert!(!old.matches(tab) && !owner.matches(tab));
            assert!(!tab.state.loading);
            assert_eq!(tab.state.title, "Original");
            assert_eq!(tab.state.url, target.as_str());
            assert_eq!(tab.history.current(), Some(target.as_str()));
            let navigation = tab.nav_generation;
            assert!(!tab.same_document(&target));
            assert_eq!(tab.nav_generation, navigation);
        }
    }
}
