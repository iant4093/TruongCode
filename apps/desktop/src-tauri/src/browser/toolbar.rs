//! Browser chrome sends the exact visible tab and document with each action.
//! Agent requests have their own explicit/implicit targets and consent rules.
use super::{
    browser_address, frame, resolve_page_index, BrowserInner, BrowserManager, BrowserPanelState,
    BrowserTarget, NO_WINDOW_ERROR,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const CHANGED: &str = "The browser tab or page changed. Try the action again.";

/// Only the site and an ephemeral tab/document handle may leave the
/// browser as a page note. The title and path can both carry private data.
#[derive(Debug, Serialize)]
pub struct BrowserPageReference {
    tab_id: String,
    navigation: u64,
    origin: String,
}

#[derive(Deserialize)]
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
