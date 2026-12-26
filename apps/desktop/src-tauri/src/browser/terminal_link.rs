//! An explicit second action can open a terminal or preview documentation link.
//! Navigation URLs are restricted to the approved HTTPS origin. This cannot police
//! DNS resolution, rebinding or subresource requests inside a web page.

use super::{is_allowed_browser_url, validate_browser_url, BrowserManager, BrowserTab};
use crate::app::AppRuntime;
use crate::terminal::{TerminalChat, TerminalLinks, TerminalManager};
use std::sync::Arc;
use tauri::{State, Url};

const DENIED: &str = "This terminal link cannot open in the browser.";
const OUTSIDE: &str =
    "This tab is restricted to the original site. Use the address bar to open another site.";

pub(super) struct Site(String);

// Keep the initial host and path rules in sync with browserTerminalLink.ts.
// No literal IPs, dev domains, common IP aliases, ambiguous authorities,
// unreviewable long names, Unicode lookalikes or URL-carried parameters.
fn documentation_host(host: &str) -> bool {
    let Some((_, tld)) = host.rsplit_once('.') else {
        return false;
    };
    if host.len() > 128
        || !(2..=24).contains(&tld.len())
        || !tld.bytes().all(|b| b.is_ascii_lowercase())
        || matches!(
            tld,
            "localhost"
                | "local"
                | "lan"
                | "internal"
                | "private"
                | "home"
                | "corp"
                | "intranet"
                | "test"
                | "invalid"
                | "example"
                | "onion"
                | "arpa"
        )
    {
        return false;
    }
    if [
        "nip.io",
        "sslip.io",
        "xip.io",
        "lvh.me",
        "localhost.direct",
        "localtest.me",
        "local.gd",
        "vcap.me",
    ]
    .into_iter()
    .any(|suffix| {
        host.strip_suffix(suffix)
            .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('.'))
    }) {
        return false;
    }
    host.split('.').all(|part| {
        (1..=63).contains(&part.len())
            && !part.starts_with('-')
            && !part.ends_with('-')
            && !part.starts_with("xn--")
            && part != "localhost"
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

pub(super) fn destination(raw: &str) -> Result<(Url, Site), String> {
    if raw.len() > 2048 || !raw.starts_with("https://") {
        return Err(DENIED.into());
    }
    let url = validate_browser_url(raw).map_err(|_| DENIED)?;
    let host = url.domain().ok_or(DENIED)?;
    if url.as_str() != raw
        || !documentation_host(host)
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url
            .path()
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'.' | b'~'))
        || url.path().contains("//")
    {
        return Err(DENIED.into());
    }
    let site = Site(host.to_owned());
    Ok((url, site))
}

impl BrowserTab {
    pub(super) fn check_terminal_site(&self, url: &Url) -> Result<(), String> {
        if self.terminal_site.as_ref().is_some_and(|site| {
            url.scheme() != "https"
                || url.domain() != Some(site.0.as_str())
                || url.port().is_some()
                || !is_allowed_browser_url(url)
        }) {
            return Err(OUTSIDE.into());
        }
        Ok(())
    }

    pub(super) fn allows_url(&self, url: &Url) -> bool {
        is_allowed_browser_url(url) && self.check_terminal_site(url).is_ok()
    }
}

// A separate IPC cannot degrade into the ordinary tab command on older hosts.
// The main-window command gate runs before argument deserialization.
#[tauri::command]
pub(crate) async fn browser_open_terminal_link(
    manager: State<'_, Arc<BrowserManager>>,
    runtime: State<'_, Arc<AppRuntime>>,
    terminals: State<'_, Arc<TerminalManager>>,
    url: String,
    id: String,
    workspace: String,
    chat: Option<TerminalChat>,
) -> Result<(), String> {
    let (url, site) = destination(&url)?;
    // Register a constrained tab while the display is still locked. Perform
    // all native webview operations after releasing the runtime lock.
    let reserved = runtime
        .with_terminal_directory(&workspace, chat, |_, _, project| {
            terminals.verify_web_link(project, &id)?;
            manager.reserve_tab(None, Some(site))
        })
        .await?;
    manager.open_reserved(reserved, Some(url)).map(|_| ())
}

/// A visible Markdown link already belongs to the reviewed preview in the
/// main window. Accept no filename or contents. Reuse the displayed chat
/// check, including the blank-draft case, before allocating a restricted tab.
#[tauri::command]
pub(crate) async fn browser_open_preview_link(
    manager: State<'_, Arc<BrowserManager>>,
    runtime: State<'_, Arc<AppRuntime>>,
    url: String,
    workspace: String,
    chat: Option<TerminalChat>,
) -> Result<(), String> {
    let (url, site) =
        destination(&url).map_err(|_| "This preview link cannot open in the browser.")?;
    let reserved = runtime
        .with_terminal_directory(&workspace, chat, |_, _, _| {
            manager.reserve_tab(None, Some(site))
        })
        .await?;
    manager.open_reserved(reserved, Some(url)).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::lock_inner;

    #[test]
    fn public_documentation_addresses_require_an_explicit_unambiguous_origin() {
        for url in [
            "https://docs.example.com/",
            "https://docs.example.com/reference/v1.2/_guide~-3",
        ] {
            assert!(destination(url).is_ok());
        }
        for raw in [
            "http://docs.example.com/",
            "http://127.0.0.1/",
            "https://localhost/",
            "https://dev/",
            "https://service.localhost./",
            "https://example.corp/",
            "https://foo.local/",
            "https://foo.internal/",
            "https://foo.home.arpa/",
            "https://localhost.example.com/",
            "https://gateway.localtest.me/",
            "https://127-0-0-1.nip.io/",
            "https://10.0.1.2.sslip.io/",
            "https://x.lvh.me/",
            "https://127.1/",
            "https://0x7f000001/",
            "https://[::ffff:127.0.0.1]/",
            "https://93.184.216.34/",
            "https://127.0.0.1/",
            "https://[::1]/",
            "https://example..com/",
            "https://xn--bcher-kva.com/",
            "https://docs.example.com:8080/",
            "https://docs.example.com:443/",
            "https://user:private@docs.example.com/",
            "https://@docs.example.com/",
            "https://docs.example.com/?q=private",
            "https://docs.example.com/#private",
            "https://docs.example.com/path/../x",
            "https://docs.example.com/%2f",
            "https://docs.example.com//elsewhere",
            "https://docs.example.com/secret=canary",
            "https://docs.example.com/\n",
            "file:///etc/",
            "about:blank",
        ] {
            assert!(
                matches!(destination(raw), Err(reason) if reason == DENIED),
                "{raw}"
            );
        }
        assert!(destination(&format!("https://docs.example.com/{}", "a".repeat(2048))).is_err());
    }

    #[test]
    fn redirects_frames_commits_and_tab_switches_cannot_change_the_approved_site() {
        let manager = BrowserManager::detached();
        let (url, site) = destination("https://docs.example.com/start").unwrap();
        let (id, _) = manager.reserve_tab(None, Some(site)).unwrap();
        {
            let mut inner = lock_inner(&manager.inner);
            let tab = &mut inner.tabs[0];
            tab.state.page_open = true;
            assert!(tab.allow_request(&url));
            assert!(tab.start_document(&url));
            let history = tab.history.clone();
            let generation = tab.nav_generation;
            for target in [
                "http://localhost:8080/private",
                "https://10.0.0.1/private",
                "https://evil.example.com/private",
                "https://docs.example.com.evil.com/",
                "https://docs.example.com:8000/",
                "https://private@docs.example.com/",
                "about:blank",
            ] {
                let blocked = Url::parse(target).unwrap();
                assert!(!tab.allow_request(&blocked));
                assert!(!tab.start_document(&blocked));
                assert!(tab.finish_document(&blocked).is_none());
                assert!(!tab.same_document(&blocked));
                assert_eq!(tab.state.error.as_deref(), Some(OUTSIDE));
                assert_eq!(tab.history, history);
                assert_eq!(tab.nav_generation, generation);
            }
            let redirected = Url::parse("https://docs.example.com/reference").unwrap();
            assert!(tab.allow_request(&redirected));
            assert!(tab.start_document(&redirected));
            assert!(tab.finish_document(&redirected).is_some());
            assert!(tab.same_document(&redirected.join("#usage").unwrap()));
        }
        let local = "http://localhost:3000/";
        let (fresh, _) = manager.reserve_tab(None, None).unwrap();
        assert!(manager
            .navigate_in(Some(&id), local)
            .is_err_and(|reason| reason == OUTSIDE));
        let mut inner = lock_inner(&manager.inner);
        assert_eq!(inner.active_tab().unwrap().id, fresh);
        assert!(inner.tabs[1].allow_request(&Url::parse(local).unwrap()));
        assert!(!inner.tabs[0].allow_request(&Url::parse(local).unwrap()));
    }
}
