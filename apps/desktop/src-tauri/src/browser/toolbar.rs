//! Browser chrome sends the exact visible tab and document with each action.
//! Agent requests have their own explicit/implicit targets and consent rules.
use super::{
    browser_address, frame, resolve_page_index, BrowserInner, BrowserManager, BrowserPanelState,
    BrowserTarget, NO_WINDOW_ERROR,
};
use serde::{Deserialize, Serialize};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tauri::Url;

const CHANGED: &str = "The browser tab or page changed. Try the action again.";

/// Only the site and an ephemeral tab/document handle may leave the
/// browser as a page note. The title and path can both carry private data.
#[derive(Debug, Serialize)]
pub struct BrowserPageReference {
    tab_id: String,
    navigation: u64,
    origin: String,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserControl {
    pub(super) tab_id: String,
    navigation: u64,
    sequence: u64,
    url: String,
    page_open: bool,
    loading: bool,
}

impl BrowserControl {
    pub(super) fn verify(&self, inner: &BrowserInner) -> Result<(), String> {
        self.verify_tabs(inner)?;
        if inner.active_tab().is_some_and(super::BrowserTab::capturing) {
            return Err(CHANGED.to_owned());
        }
        Ok(())
    }

    pub(super) fn verify_diagnostics(
        &self,
        inner: &BrowserInner,
        actual: Option<&Url>,
    ) -> Result<(), String> {
        self.verify(inner)?;
        let tab = inner.active_tab().ok_or(CHANGED)?;
        if !tab.settled_document() || actual.is_some_and(|url| url.as_str() != self.url) {
            return Err(CHANGED.to_owned());
        }
        Ok(())
    }

    fn external_address(&self, inner: &BrowserInner) -> Result<Url, String> {
        self.verify(inner)?;
        let tab = inner.active_tab().ok_or(CHANGED)?;
        if !tab.settled_document() {
            return Err(
                "Wait for the page to finish loading before opening it externally.".to_owned(),
            );
        }
        super::validate_external_browser_url(&tab.state.url)
            .map_err(|_| "Only https:// or local http:// pages can open externally.".to_owned())
    }

    // Run this last check and the shell-free launch in the same critical
    // section. No webview method may be called while the lock is held.
    fn open_verified(
        &self,
        inner: &mut BrowserInner,
        actual: &Url,
        now: Instant,
        launch: impl FnOnce(&Url) -> Result<(), String>,
    ) -> Result<(), String> {
        let address = self.external_address(inner)?;
        if address != *actual {
            return Err(CHANGED.to_owned());
        }
        let tab = &mut inner.tabs[inner.active];
        if tab.last_external.is_some_and(|(revision, when)| {
            revision == tab.nav_generation
                && now.saturating_duration_since(when) < Duration::from_millis(500)
        }) {
            return Ok(());
        }
        launch(&address)?;
        tab.last_external = Some((tab.nav_generation, now));
        Ok(())
    }

    pub(super) fn page_reference(
        &self,
        inner: &BrowserInner,
    ) -> Result<BrowserPageReference, String> {
        self.verify(inner)?;
        let tab = inner.active_tab().ok_or(CHANGED)?;
        if !tab.state.page_open || tab.state.loading || tab.state.error.is_some() {
            return Err(CHANGED.to_owned());
        }
        let url = super::validate_browser_url(&tab.state.url).map_err(|_| CHANGED.to_owned())?;
        let origin = url.origin().ascii_serialization();
        if !matches!(url.scheme(), "http" | "https") || origin.len() > 320 {
            return Err(CHANGED.to_owned());
        }
        Ok(BrowserPageReference {
            tab_id: tab.id.clone(),
            navigation: tab.nav_generation,
            origin,
        })
    }

    // A capture locks the page, but closing or leaving its tab must still work.
    pub(super) fn verify_tabs(&self, inner: &BrowserInner) -> Result<(), String> {
        let tab = inner.active_tab().ok_or(CHANGED)?;
        if !inner.visible
            || self.sequence <= tab.last_inactive
            || self.sequence > inner.panel_sequence
            || self.tab_id != tab.id
            || self.navigation != tab.nav_generation
            || self.url != tab.state.url
            || self.page_open != tab.state.page_open
            || self.loading != tab.state.loading
        {
            return Err(CHANGED.to_owned());
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) enum Navigation<'a> {
    Agent(&'a BrowserTarget),
    Toolbar(&'a BrowserControl),
}

impl Navigation<'_> {
    pub(super) fn verify(self, inner: &BrowserInner) -> Result<(), String> {
        match self {
            Self::Agent(target) => target.verify(inner, true),
            Self::Toolbar(owner) => owner.verify(inner),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Page<'a> {
    Agent(&'a BrowserTarget),
    Tab(Option<&'a str>),
    Toolbar(Option<&'a BrowserControl>),
}

impl Page<'_> {
    pub(super) fn index(self, inner: &BrowserInner) -> Result<usize, String> {
        match self {
            Self::Agent(target) => {
                target.verify(inner, true)?;
                resolve_page_index(inner, Some(target.id().ok_or(CHANGED)?))
            }
            Self::Tab(id) => resolve_page_index(inner, id),
            Self::Toolbar(owner) => {
                let index = resolve_page_index(inner, None)?;
                owner.ok_or(CHANGED)?.verify(inner)?;
                Ok(index)
            }
        }
    }
}

pub(super) enum Action {
    Back,
    Forward,
    Reload,
    Stop,
    Zoom(String),
}

impl BrowserManager {
    pub(super) async fn open_external_page(
        self: &Arc<Self>,
        owner: Option<BrowserControl>,
    ) -> Result<(), String> {
        let owner = owner.ok_or(CHANGED)?;
        let manager = Arc::clone(self);
        let run = move || {
            let view = {
                let inner = super::lock_inner(&manager.inner);
                owner.external_address(&inner)?;
                inner
                    .active_tab()
                    .and_then(|tab| tab.webview.clone())
                    .ok_or(CHANGED)?
            };
            // On the UI thread, compare the actual top-level address with
            // the committed one. A provisional navigation can already have
            // changed the native address before the next page-load event.
            let actual = view.url().map_err(|_| CHANGED)?;
            owner.open_verified(
                &mut super::lock_inner(&manager.inner),
                &actual,
                Instant::now(),
                crate::open_in::open_browser_page,
            )
        };
        if let Some(app) = &self.app {
            frame::on_main(app, run).await
        } else {
            run()
        }
    }

    /// Existing native views can be changed on the UI thread. Validate their
    /// identity at dispatch, not when the shortcut was initially received.
    pub(super) async fn toolbar_action(
        self: &Arc<Self>,
        owner: Option<BrowserControl>,
        action: Action,
    ) -> Result<BrowserPanelState, String> {
        let manager = Arc::clone(self);
        let run = move || {
            let page = Page::Toolbar(owner.as_ref());
            match action {
                Action::Back => manager.move_history(page, true),
                Action::Forward => manager.move_history(page, false),
                Action::Reload => manager.reload_page(page),
                Action::Stop => manager.stop_page(page),
                Action::Zoom(value) => manager.zoom_page(page, &value),
            }?;
            Ok(manager.panel_state())
        };
        if let Some(app) = &self.app {
            frame::on_main(app, run).await
        } else {
            run()
        }
    }

    /// Creating a child may block on the UI thread on Windows. Stay in the
    /// asynchronous command and repeat ownership checks after the creation lock.
    pub(super) fn toolbar_navigate(
        &self,
        owner: Option<&BrowserControl>,
        url: &str,
    ) -> Result<(), String> {
        let url = browser_address(url).map_err(|error| error.to_string())?;
        let Some(owner) = owner else {
            // Never navigate an implicit tab, even if the input was valid.
            return Err(if self.app.is_none() {
                NO_WINDOW_ERROR
            } else {
                CHANGED
            }
            .to_owned());
        };
        self.navigate_bound(
            Some(&owner.tab_id),
            url.as_str(),
            Some(Navigation::Toolbar(owner)),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::{
        frame::CaptureFrame, lock_inner, take_publish_snapshot, BrowserBounds, BrowserSelectionPage,
    };

    fn owner(inner: &BrowserInner) -> BrowserControl {
        let tab = inner.active_tab().expect("active tab");
        BrowserControl {
            tab_id: tab.id.clone(),
            navigation: tab.nav_generation,
            sequence: inner.panel_sequence,
            url: tab.state.url.clone(),
            page_open: tab.state.page_open,
            loading: tab.state.loading,
        }
    }

    fn external_page() -> (BrowserInner, BrowserControl, Url) {
        let mut inner = BrowserInner::new();
        inner.new_tab();
        inner.visible = true;
        let url = Url::parse("https://example.invalid/one?q=private#anchor").unwrap();
        let tab = &mut inner.tabs[0];
        tab.state.page_open = true;
        assert!(tab.start_document(&url));
        assert!(tab.finish_document(&url).is_some());
        inner.ordered(inner.snapshot());
        let control = owner(&inner);
        (inner, control, url)
    }

    #[test]
    fn diagnostics_verify_visible_document_at_dispatch_and_before_consuming_results() {
        let manager = BrowserManager::detached();
        let (inner, control, url) = external_page();
        *lock_inner(&manager.inner) = inner;
        let agent = manager.review_target(Some(&control.tab_id));
        let mut sheet = manager.review_target(Some(&control.tab_id));
        sheet.toolbar = Some(control.clone());
        assert!(manager.confirm_document(&sheet).is_ok());
        {
            let mut inner = lock_inner(&manager.inner);
            let other = Url::parse("https://example.invalid/other").unwrap();
            assert!(control.verify_diagnostics(&inner, Some(&other)).is_err());
            assert!(control.verify_diagnostics(&inner, Some(&url)).is_ok());
            inner.visible = false;
            assert!(sheet.verify(&inner, false).is_err());
            assert!(agent.verify(&inner, false).is_ok());
            inner.visible = true;
            inner.tabs[0].dispatching = Some(inner.tabs[0].nav_generation);
            assert!(sheet.verify(&inner, false).is_err());
            inner.tabs[0].dispatching = None;
            inner.new_tab();
            inner.leaving_active_tab();
            inner.active = 1;
            assert!(sheet.verify(&inner, false).is_err());
            assert!(agent.verify(&inner, false).is_ok());
            inner.active = 0;
            let snapshot = inner.snapshot();
            inner.ordered(snapshot);
            assert!(sheet.verify(&inner, false).is_err());
            sheet.toolbar = Some(owner(&inner));
            assert!(sheet.verify(&inner, false).is_ok());
            assert!(inner.tabs[0].start_document(&url));
            assert!(inner.tabs[0].finish_document(&url).is_some());
        }
        assert!(manager.confirm_document(&sheet).is_err());
        assert!(manager.confirm_document(&agent).is_err());
    }

    #[test]
    fn external_open_rechecks_the_native_location_and_suppresses_double_activation() {
        let (mut inner, control, url) = external_page();
        let now = Instant::now();
        let actual = Url::parse("https://example.invalid/other").unwrap();
        let mut opened = Vec::new();
        let mut fake = |destination: &Url| {
            opened.push(destination.clone());
            Ok(())
        };
        assert!(control
            .open_verified(&mut inner, &actual, now, &mut fake)
            .is_err());
        assert!(control
            .open_verified(&mut inner, &url, now, |_| Err("failed".into()))
            .is_err());
        control
            .open_verified(&mut inner, &url, now, &mut fake)
            .unwrap();
        control
            .open_verified(
                &mut inner,
                &url,
                now + Duration::from_millis(499),
                &mut fake,
            )
            .unwrap();
        control
            .open_verified(
                &mut inner,
                &url,
                now + Duration::from_millis(500),
                &mut fake,
            )
            .unwrap();
        assert_eq!(opened, vec![url.clone(), url]);
    }

    #[test]
    fn external_open_rejects_hidden_changed_captured_incomplete_and_unsupported_pages() {
        let (mut inner, control, url) = external_page();
        let refuse = |panel: &mut BrowserInner, owner: &BrowserControl| {
            let error = owner
                .open_verified(panel, &url, Instant::now(), |_| panic!("unexpected launch"))
                .unwrap_err();
            assert!(!error.contains("private"));
        };
        inner.visible = false;
        refuse(&mut inner, &control);
        inner.visible = true;
        inner.tabs[0].capture = Some(CaptureFrame {
            page: BrowserSelectionPage::from_tab(&inner.tabs[0]),
            ticket: uuid::Uuid::new_v4(),
        });
        refuse(&mut inner, &control);
        inner.tabs[0].capture = None;
        inner.tabs[0].dispatching = Some(inner.tabs[0].nav_generation);
        refuse(&mut inner, &control);
        inner.tabs[0].dispatching = None;
        inner.tabs[0].state.error = Some("failed".to_owned());
        refuse(&mut inner, &control);
        inner.tabs[0].state.error = None;
        assert!(inner.tabs[0].start_document(&url));
        let loading = owner(&inner);
        refuse(&mut inner, &loading);
        assert!(inner.tabs[0].finish_document(&url).is_some());
        refuse(&mut inner, &control);
        let before_switch = owner(&inner);
        inner.new_tab();
        inner.leaving_active_tab();
        inner.active = 1;
        refuse(&mut inner, &before_switch);
        inner.active = 0;
        refuse(&mut inner, &before_switch);
        for blocked in [
            "about:blank",
            "file:///tmp/test",
            "https://a:b@example.invalid/",
            "http://public.invalid/",
        ] {
            inner.tabs[0].state.url = blocked.to_owned();
            inner.ordered(inner.snapshot());
            assert!(owner(&inner).external_address(&inner).is_err());
        }
        inner.tabs.clear();
        refuse(&mut inner, &control);
    }

    #[test]
    fn page_notes_include_only_the_verified_origin_and_live_tab_identity() {
        let mut inner = BrowserInner::new();
        inner.new_tab();
        inner.visible = true;
        inner.tabs[0].state.page_open = true;
        inner.tabs[0].state.title = "DEMO_PRIVATE_TITLE".into();
        inner.tabs[0].state.url =
            "https://example.test:8443/private/path?query=hidden#token".into();
        inner.ordered(inner.snapshot());
        let current = owner(&inner);
        let note = current.page_reference(&inner).unwrap();
        assert_eq!(
            serde_json::to_value(note).unwrap(),
            serde_json::json!({
                "tab_id": current.tab_id,
                "navigation": current.navigation,
                "origin": "https://example.test:8443"
            })
        );
        inner.tabs[0].state.url = "http://[::1]:4173/app".into();
        assert_eq!(
            owner(&inner).page_reference(&inner).unwrap().origin,
            "http://[::1]:4173"
        );
        for url in [
            "about:blank",
            "https://user:private@example.test/",
            "http://example.test/",
            "file:///private",
        ] {
            inner.tabs[0].state.url = url.into();
            assert_eq!(owner(&inner).page_reference(&inner).unwrap_err(), CHANGED);
        }
    }

    #[test]
    fn page_notes_reject_inactive_hidden_loading_failed_and_replaced_documents() {
        let mut inner = BrowserInner::new();
        inner.new_tab();
        inner.new_tab();
        inner.visible = true;
        inner.tabs[0].state.page_open = true;
        inner.tabs[0].state.url = "https://example.test/".into();
        inner.ordered(inner.snapshot());
        let current = owner(&inner);
        assert!(current.page_reference(&inner).is_ok());
        inner.visible = false;
        assert!(current.page_reference(&inner).is_err());
        inner.visible = true;
        inner.active = 1;
        assert!(current.page_reference(&inner).is_err());
        inner.active = 0;
        inner.tabs[0].state.loading = true;
        assert!(owner(&inner).page_reference(&inner).is_err());
        inner.tabs[0].state.loading = false;
        inner.tabs[0].state.error = Some("DEMO".into());
        assert!(owner(&inner).page_reference(&inner).is_err());
        inner.tabs[0].state.error = None;
        inner.tabs[0].nav_generation += 1;
        assert!(current.page_reference(&inner).is_err());
        assert!(owner(&inner).page_reference(&inner).is_ok());
    }

    #[test]
    fn controls_reject_hidden_stale_or_reloaded_pages_including_same_url() {
        let mut inner = BrowserInner::new();
        inner.new_tab();
        inner.new_tab();
        inner.visible = true;
        for tab in &mut inner.tabs {
            tab.state.page_open = true;
            tab.state.url = "https://example.invalid/".to_owned();
        }
        inner.ordered(inner.snapshot());
        let mut current = owner(&inner);
        inner.ordered(inner.snapshot());
        assert!(current.verify(&inner).is_ok());
        inner.visible = false;
        assert!(current.verify(&inner).is_err());
        inner.visible = true;
        inner.active = 1;
        assert!(current.verify(&inner).is_err());
        inner.active = 0;
        inner.tabs[0].state.url.push('#');
        assert!(current.verify(&inner).is_err());
        inner.tabs[0].state.url.clone_from(&current.url);
        inner.tabs[0].state.loading = true;
        assert!(current.verify(&inner).is_err());
        inner.tabs[0].state.loading = false;
        inner.tabs[0].state.page_open = false;
        assert!(current.verify(&inner).is_err());
        inner.tabs[0].state.page_open = true;
        inner.tabs[0].nav_generation += 1;
        assert!(current.verify(&inner).is_err());
        current.navigation += 1;
        assert!(current.verify(&inner).is_ok());
        current.sequence = inner.panel_sequence + 1;
        assert!(current.verify(&inner).is_err());
        current.sequence = inner.panel_sequence;
        inner.tabs[0].capture = Some(CaptureFrame {
            page: BrowserSelectionPage::from_tab(&inner.tabs[0]),
            ticket: uuid::Uuid::new_v4(),
        });
        assert!(current.verify(&inner).is_err());
        assert!(current.verify_tabs(&inner).is_ok());
    }

    #[test]
    fn delayed_tab_actions_cannot_change_focus_open_close_or_navigate_after_a_round_trip() {
        let manager = BrowserManager::detached();
        manager.apply_frame(true, BrowserBounds::default()).unwrap();
        let first = manager.open_tab_id(None).unwrap();
        let second = manager.open_tab_id(None).unwrap();
        let state = take_publish_snapshot(&manager.inner).unwrap();
        let old = owner(&lock_inner(&manager.inner));
        manager.focus_tab_guarded(&first, Some(&old)).unwrap();
        manager.focus_tab(&second).unwrap();
        assert_eq!(state.state, manager.state());
        let fresh = take_publish_snapshot(&manager.inner).unwrap();
        assert!(fresh.sequence > state.sequence);
        assert!(take_publish_snapshot(&manager.inner).is_none());
        assert!(manager.focus_tab_guarded(&first, Some(&old)).is_err());
        assert!(manager.close_tab_guarded(&second, Some(&old)).is_err());
        assert!(manager.open_tab_guarded(None, Some(&old)).is_err());
        let url = "https://example.invalid/";
        assert_eq!(
            manager.toolbar_navigate(Some(&old), url).unwrap_err(),
            CHANGED
        );
        assert_eq!(
            manager.toolbar_navigate(Some(&old), ":5173").unwrap_err(),
            CHANGED
        );
        assert_eq!(state.state, manager.state());
        let current = owner(&lock_inner(&manager.inner));
        assert_eq!(
            manager.toolbar_navigate(Some(&current), url).unwrap_err(),
            NO_WINDOW_ERROR
        );
        assert_eq!(
            manager
                .toolbar_navigate(Some(&current), ":5173")
                .unwrap_err(),
            NO_WINDOW_ERROR
        );
        manager.close_tab_guarded(&first, Some(&current)).unwrap();
        manager.open_tab_guarded(None, Some(&current)).unwrap();
        assert_eq!(manager.state().tabs.len(), 2);
        assert_ne!(manager.state().active_tab_id, Some(second));
    }
}
