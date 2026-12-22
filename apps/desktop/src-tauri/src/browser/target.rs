//! Native ownership for tools that may wait for permission or a page reply.
//! An omitted tab means the active tab at review time, never a late fallback.

use super::{
    lock_inner, resolve_page_index, BrowserInner, BrowserManager, BrowserSelectionPage,
    BrowserState, BrowserToolError, NO_PAGE_ERROR, UNKNOWN_TAB_ERROR,
};

const CHANGED: &str =
    "The browser tab or page changed. Review the current page before trying again.";

pub(crate) struct BrowserTarget {
    page: Option<BrowserSelectionPage>,
    implicit: bool,
    open: bool,
    // Explicit agent targets can finish in the background. Actions made
    // from the visible diagnostics sheet must keep that presentation too.
    pub(super) toolbar: Option<super::BrowserControl>,
}

impl BrowserTarget {
    pub(crate) fn id(&self) -> Option<&str> {
        self.page.as_ref().map(|page| page.tab_id.as_str())
    }

    pub(crate) fn description(&self) -> Option<String> {
        let page = self.page.as_ref()?;
        let site = tauri::Url::parse(&page.url)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .map(|url| format!(" · {}", url.origin().ascii_serialization()))
            .unwrap_or_default();
        Some(format!("Browser tab {}{site}", page.tab_id))
    }

    pub(super) fn verify(&self, inner: &BrowserInner, at_consent: bool) -> Result<(), String> {
        if let Some(control) = &self.toolbar {
            if self.id() != Some(control.tab_id.as_str()) {
                return Err(CHANGED.to_owned());
            }
            control.verify_diagnostics(inner, None)?;
        }
        let Some(page) = self.page.as_ref() else {
            // A missing explicit id never becomes the default tab. An empty
            // manager can only be used for a first navigation if still empty.
            return match (self.implicit, inner.tabs.is_empty()) {
                (false, _) => Err(UNKNOWN_TAB_ERROR.to_owned()),
                (true, false) => Err(CHANGED.to_owned()),
                (true, true) => Ok(()),
            };
        };
        let index = inner
            .tab_index(&page.tab_id)
            .ok_or_else(|| CHANGED.to_owned())?;
        let tab = &inner.tabs[index];
        if (at_consent && self.implicit && inner.active != index)
            || tab.nav_generation != page.navigation
            || tab.state.url != page.url
            || tab.state.page_open != self.open
        {
            return Err(CHANGED.to_owned());
        }
        Ok(())
    }
}

impl BrowserManager {
    pub(crate) fn review_target(&self, id: Option<&str>) -> BrowserTarget {
        let inner = lock_inner(&self.inner);
        let tab = inner.target_tab(id);
        BrowserTarget {
            page: tab.map(BrowserSelectionPage::from_tab),
            implicit: id.is_none(),
            open: tab.is_some_and(|tab| tab.state.page_open),
            toolbar: None,
        }
    }

    pub(super) fn diagnostics_target(
        &self,
        id: Option<&str>,
        owner: Option<super::BrowserControl>,
    ) -> Result<BrowserTarget, String> {
        let mut target = self.review_target(id);
        // Preserve the existing blank/unknown-tab errors for old clients,
        // but never let a bare tab ID grant access to a live document.
        self.confirm_target(&target, true)
            .map_err(super::diagnostics_command_error)?;
        target.toolbar = Some(owner.ok_or(CHANGED)?);
        self.confirm_target(&target, true)
            .map_err(super::diagnostics_command_error)?;
        Ok(target)
    }

    /// Check selection and document together after consent, before any
    /// operation. Preserve the distinct implicit/explicit blank-tab errors.
    pub(crate) fn confirm_target(
        &self,
        target: &BrowserTarget,
        require_page: bool,
    ) -> Result<(), BrowserToolError> {
        let inner = lock_inner(&self.inner);
        target
            .verify(&inner, true)
            .map_err(BrowserToolError::InvalidInput)?;
        if require_page {
            let requested = if target.implicit { None } else { target.id() };
            resolve_page_index(&inner, requested).map_err(|error| {
                if error == NO_PAGE_ERROR {
                    BrowserToolError::NoPage
                } else {
                    BrowserToolError::InvalidInput(error)
                }
            })?;
        }
        Ok(())
    }

    /// Once dispatched, work may finish in the background on the same
    /// document. Never consume a result from a replacement document.
    pub(crate) fn confirm_document(&self, target: &BrowserTarget) -> Result<(), BrowserToolError> {
        target
            .verify(&lock_inner(&self.inner), false)
            .map_err(BrowserToolError::InvalidInput)
    }

    /// Remove a pending evaluation on cancellation or timeout. Only a host
    /// generated UUID is interpolated, never the script or page content.
    pub(crate) fn discard_evaluation(&self, target: &BrowserTarget, key: uuid::Uuid) {
        let view = {
            let inner = lock_inner(&self.inner);
            if target.verify(&inner, false).is_err() {
                return;
            }
            target
                .id()
                .and_then(|id| inner.tab_index(id))
                .and_then(|index| inner.tabs[index].webview.clone())
        };
        if let Some(view) = view {
            let _ = view.eval(format!(
                "(() => {{ const k = '__tcEval_{key}'; const box = globalThis[k]; delete globalThis[k]; if (box) box.result = null; }})()"
            ));
        }
    }

    pub(crate) fn tool_state(&self, id: Option<&str>) -> Result<BrowserState, BrowserToolError> {
        let id = id.ok_or(BrowserToolError::NoPage)?;
        let state = self.state_of(Some(id));
        if !state.tabs.iter().any(|tab| tab.id == id) {
            return Err(BrowserToolError::InvalidInput(CHANGED.to_owned()));
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank(manager: &BrowserManager) -> String {
        manager.open_tab(None).unwrap().active_tab_id.unwrap()
    }

    #[test]
    fn consent_checks_implicit_selection_but_explicit_background_page_remains_bound() {
        let manager = BrowserManager::detached();
        let id = blank(&manager);
        let url = "https://example.invalid:8443/work?token=private";
        manager.seed_tab_state_for_test(&id, url, "private page title", false);
        let implicit = manager.review_target(None);
        let explicit = manager.review_target(Some(&id));
        let label = implicit.description().unwrap();
        assert!(label.contains(&id) && label.contains("https://example.invalid:8443"));
        assert!(!label.contains("private"));
        assert!(manager.confirm_target(&implicit, false).is_ok());
        let second = blank(&manager);
        assert!(manager.confirm_target(&implicit, false).is_err());
        assert!(manager.confirm_target(&explicit, false).is_ok());
        assert!(manager.confirm_document(&implicit).is_ok());
        manager.seed_tab_state_for_test(&id, url, "renamed", false);
        assert!(manager.confirm_document(&explicit).is_ok());
        assert_eq!(manager.tool_state(explicit.id()).unwrap().title, "renamed");
        manager.close_tab(&id).unwrap();
        manager.seed_tab_state_for_test(&second, url, "unrelated", false);
        assert!(manager.confirm_document(&explicit).is_err());
        assert!(manager.tool_state(explicit.id()).is_err());
    }

    #[test]
    fn navigation_and_same_url_reload_invalidate_both_implicit_and_explicit_reviews() {
        let manager = BrowserManager::detached();
        let id = blank(&manager);
        manager.seed_tab_state_for_test(&id, "https://example.invalid/", "", false);
        let initial = manager.review_target(None);
        manager.seed_tab_state_for_test(&id, "https://example.invalid/#other", "", false);
        assert!(manager.confirm_target(&initial, false).is_err());
        let current = manager.review_target(Some(&id));
        lock_inner(&manager.inner).tabs[0].nav_generation += 1;
        assert!(manager.confirm_target(&current, false).is_err());
        assert!(manager.confirm_document(&current).is_err());
        let refreshed = manager.review_target(None);
        lock_inner(&manager.inner).tabs[0].state.page_open = true;
        assert!(manager.confirm_target(&refreshed, false).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn idle_wait_reports_the_background_owner_and_never_borrows_an_active_page() {
        let manager = BrowserManager::detached();
        let page = blank(&manager);
        let other = blank(&manager);
        manager.seed_tab_state_for_test(&page, "https://page.invalid/", "Page", false);
        manager.seed_tab_state_for_test(&other, "https://other.invalid/", "Other", true);
        let timeout = std::time::Duration::from_millis(65);
        let start = tokio::time::Instant::now();
        let state = manager.wait_for_idle_in(Some(&page), timeout).await;
        assert!(!state.loading);
        assert_eq!(state.title, "Page");
        assert_eq!(state.active_tab_id.as_deref(), Some(other.as_str()));
        assert_eq!(start.elapsed(), std::time::Duration::ZERO);
        manager.seed_tab_state_for_test(&page, "https://page.invalid/", "Loading", true);
        manager.seed_tab_state_for_test(&other, "https://other.invalid/", "Other", false);
        assert!(manager.wait_for_idle_in(Some(&page), timeout).await.loading);
        assert_eq!(start.elapsed(), timeout);
        manager.close_tab(&page).unwrap();
        let gone = manager.wait_for_idle_in(Some(&page), timeout).await;
        assert!(gone.url.is_empty() && gone.title.is_empty());
        assert!(manager.tool_state(Some(&page)).is_err());
    }

    #[test]
    fn first_navigation_and_failed_open_never_retarget_or_remove_concurrent_tabs() {
        let manager = BrowserManager::detached();
        let empty = manager.review_target(None);
        let earlier = blank(&manager);
        let blocked = manager
            .tool_navigate_bound(&empty, "https://example.invalid/")
            .unwrap_err();
        assert!(blocked.to_string().contains("changed"));
        let failed = blank(&manager);
        let later = blank(&manager);
        manager.rollback_open(&failed, Some(&earlier));
        assert_eq!(manager.tab_id_for(None), Some(later.clone()));
        assert_eq!(manager.list_tabs().len(), 2);
        let removed = blank(&manager);
        manager.close_tab(&removed).unwrap();
        manager.rollback_open(&removed, Some(&earlier));
        assert_eq!(manager.tab_id_for(None), Some(later.clone()));
        assert_eq!(manager.list_tabs().len(), 2);
        let last = blank(&manager);
        manager.close_tab(&earlier).unwrap();
        manager.rollback_open(&last, Some(&later));
        assert_eq!(manager.tab_id_for(None), Some(later));
        assert_eq!(manager.list_tabs().len(), 1);
    }
}
