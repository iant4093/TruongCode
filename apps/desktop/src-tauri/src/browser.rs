//! T38/T45 — in-app browser: URL policy, native child-webview tabs and the Rust
//! side of the Browser panel.
//!
//! The desktop app embeds Tauri *child webviews* (WKWebView on macOS, WebView2
//! on Windows, WebKitGTK on Linux) inside the `main` window. It is a real
//! native browser view, not an iframe and not a CEF bundle. This module owns
//! everything about the browser that must not be trusted to the page:
//!
//! * **URL policy** ([`validate_browser_url`]) — only `https://` anywhere,
//!   `http://` for loopback / private-LAN / single-label dev hosts, and
//!   `about:blank`. `file:`, `javascript:`, `data:`, `blob:`, any other scheme,
//!   embedded credentials and over-long URLs are rejected. The same policy runs
//!   for URL-bar/tool input *and* in every webview's `on_navigation` handler, so
//!   a link click, redirect or script navigation cannot escape it.
//! * **Hostile surfaces disabled (per webview/tab)** — new windows/pop-ups are
//!   denied, every permission request (camera, microphone, geolocation,
//!   notifications, clipboard, …) is denied, each webview is incognito (no
//!   persistent cookies/storage) and devtools are never opened by this module.
//!   **Downloads (T95)** are no longer denied: every child webview's
//!   `on_download` hook hands requests to [`crate::browser_downloads`], which
//!   writes only into the managed `~/Downloads/TruongCode/` directory with
//!   sanitized/collision-safe names, tracks entries (manager-level, bounded
//!   history), emits `browser-download` to the main webview and lets the user
//!   explicitly Open / Reveal a verified file. The page never chooses a path.
//! * **T45 multi-tab model** — [`MAX_BROWSER_TABS`] (8) in-memory tabs. Each tab
//!   owns its own history, loading/title/url state and its own native child
//!   webview (label `browser-<n>`, never `main`), created lazily on the first
//!   navigation of that tab. New tabs start blank (no webview, HTML new-tab
//!   hint); only the active tab is positioned and shown — every other tab's
//!   webview is hidden and keeps its page state alive. Closing the last tab
//!   leaves one fresh blank tab (the panel stays open); closing a tab destroys
//!   its webview and selects its right neighbour (or the previous one when the
//!   last tab was closed). Tabs are in memory only (no persistence/reorder).
//! * **Diagnostics (T76)** — every child webview gets a self-contained
//!   initialization script ([`crate::browser_diag::DIAGNOSTICS_INIT_SCRIPT`])
//!   that captures console/exception and fetch/XHR/failed-resource entries in
//!   bounded per-document ring buffers behind a frozen `window.__tcDiag` API.
//!   The host reads them through an `eval` bridge ([`BrowserManager::console_diagnostics_in`]
//!   / [`BrowserManager::network_diagnostics_in`]) and re-validates, re-redacts
//!   and bounds everything in `browser_diag.rs`; no headers, cookies or
//!   request/response bodies are ever stored.
//! * **No IPC for page content** — child webviews are labelled `browser-<n>`,
//!   which match no capability (`capabilities/default.json` scopes to
//!   `webviews: ["main"]`), so page JavaScript cannot invoke app commands; in
//!   addition every page origin is a non-local http(s)/about:blank URL, so
//!   Tauri's `!is_local` check rejects app commands too.
//! * **Bounds/show ownership** — the frontend measures the panel content rect
//!   and calls [`browser_set_bounds`] with logical pixels + a `visible` flag.
//!   The native view is hidden whenever an HTML overlay could cover it; this
//!   module never guesses about DOM state. Only the active tab's webview is
//!   shown.
//! * **History** — [`History`] tracks back/forward entries per tab from
//!   explicit navigations and native top-level URL changes. Back/forward are
//!   implemented by re-navigating the recorded URL (the child WKWebView's
//!   `loadRequest` does not add WebKit history entries).
//!
//! Browser page content is untrusted data. Tools built on top of this module
//! (`browser_tools.rs`) label their output accordingly; this module itself
//! never executes page content.

#[cfg(any(windows, test))]
#[path = "browser_windows.rs"]
mod webview2_capture;

use std::fmt;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::webview::{DownloadEvent, NewWindowResponse, PermissionResponse};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, State, Url, Webview, WebviewUrl,
};
use uuid::Uuid;

use crate::browser_diag::{
    console_read_script, metadata_text, network_read_script, parse_console_diagnostics,
    parse_network_diagnostics, sanitize_url, ConsoleDiagnostics, ConsoleQuery, NetworkDiagnostics,
    NetworkQuery, DIAGNOSTICS_INIT_SCRIPT, MAX_NETWORK_ENTRIES, MAX_TITLE_CHARS,
};
use crate::browser_downloads::{
    BrowserDownload, BrowserDownloads, DownloadStore, BROWSER_DOWNLOAD_EVENT,
};
use crate::browser_har::{har_json, write_har_file_guarded};

mod capture;
mod find;
pub use find::BrowserFindRequest;
mod frame;
mod location;
mod navigation;
mod progress;
use navigation::{Destination, Dispatch};
pub(crate) use progress::NavigationReport;
use progress::Receipt;
mod selection;
mod stop;
use capture::BrowserCapture;
mod target;
pub(crate) mod terminal_link;
mod toolbar;
mod viewport;
pub(crate) use target::BrowserTarget;
use toolbar::{Action as ToolbarAction, Navigation, Page};
pub use toolbar::{BrowserControl, BrowserPageReference};

/// Tauri event carrying every [`BrowserState`] change (tabs + active page) to
/// the main webview. Deduplicated: identical consecutive states emit once.
pub const BROWSER_STATE_EVENT: &str = "browser-state";

/// Tauri event asking the workbench to show the Browser panel. Emitted by
/// agent tools when they navigate/open/focus a tab, so a tool-driven page is
/// visible to the user even if the panel was closed.
pub const BROWSER_SHOW_PANEL_EVENT: &str = "browser-show-panel";

/// Prefix of every in-app browser child webview label (`browser-1`, …).
/// Deliberately NOT `main`: only the main webview matches
/// `capabilities/default.json`'s `webviews: ["main"]` scope.
pub const BROWSER_WEBVIEW_LABEL_PREFIX: &str = "browser-";

/// Maximum number of open browser tabs (in memory; M1b).
pub const MAX_BROWSER_TABS: usize = 8;

/// Hard cap on URL-bar/tool input length (characters).
pub const MAX_URL_LENGTH: usize = 8192;

/// The child webview is created at most once per tab; these caps keep a hostile
/// frontend measurement from asking the platform for absurd frames.
const MAX_BOUND_DIMENSION: i32 = 10_000;
const MAX_BOUND_ORIGIN: i32 = 20_000;

/// Clean error text shared by every browser entry point that needs a page.
pub const NO_PAGE_ERROR: &str =
    "No page is loaded. Open the Browser panel and navigate to a URL first.";

/// Clean error text when the browser host is not attached to a Tauri window
/// (unit tests with a detached manager, or a window that failed to build).
pub const NO_WINDOW_ERROR: &str = "The in-app browser is not available in this window.";

/// Clean error when the tab limit is reached.
pub const TOO_MANY_TABS_ERROR: &str =
    "Too many tabs. Close one before opening another (max 8 tabs).";

/// Clean error for a tab id that is not open (closed, stale, or a typo).
pub const UNKNOWN_TAB_ERROR: &str =
    "Unknown browser tab. Use browser_tabs_list (or the tab strip) to see the open tabs.";

/// T53: page zoom bounds and discrete steps. Zoom is applied to the active
/// tab's native webview through Tauri's `Webview::set_zoom` (WKWebView
/// `pageZoom` on macOS), so it scales the real rendered page, not just CSS.
pub const BROWSER_MIN_ZOOM: f64 = 0.5;
pub const BROWSER_MAX_ZOOM: f64 = 2.0;
pub const BROWSER_ZOOM_STEPS: [f64; 11] =
    [0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];

/// Maximum characters accepted for an in-page find query.
pub const MAX_FIND_QUERY_CHARS: usize = 200;
/// Maximum occurrences tracked/highlighted by one find pass (counts are capped
/// at this many matches).
pub const MAX_FIND_MATCHES: usize = 500;
/// Maximum characters a page selection may contribute to a quote (including
/// the trailing ellipsis when truncated).
pub const MAX_SELECTION_CHARS: usize = 1200;

fn default_zoom() -> f64 {
    1.0
}

/// Next zoom stop from `current`: `direction > 0` zooms in, `< 0` zooms out,
/// `0` resets to 100%. Always returns one of [`BROWSER_ZOOM_STEPS`] clamped to
/// [`BROWSER_MIN_ZOOM`]..=[`BROWSER_MAX_ZOOM`]; non-finite input resets to 1.0.
pub fn next_browser_zoom(current: f64, direction: i32) -> f64 {
    let current = if current.is_finite() {
        current.clamp(BROWSER_MIN_ZOOM, BROWSER_MAX_ZOOM)
    } else {
        1.0
    };
    if direction > 0 {
        BROWSER_ZOOM_STEPS
            .iter()
            .copied()
            .find(|step| *step > current + 1e-6)
            .unwrap_or(BROWSER_MAX_ZOOM)
    } else if direction < 0 {
        BROWSER_ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|step| *step < current - 1e-6)
            .unwrap_or(BROWSER_MIN_ZOOM)
    } else {
        1.0
    }
}

/// Cap a page-selection string at [`MAX_SELECTION_CHARS`] characters, adding
/// `…` when truncated (and trimming the trailing whitespace left by the cut).
fn cap_selection_text(raw: &str) -> String {
    let trimmed = raw.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= MAX_SELECTION_CHARS {
        return trimmed.to_owned();
    }
    let mut out: String = chars[..MAX_SELECTION_CHARS.saturating_sub(1)]
        .iter()
        .collect();
    out.push('…');
    out.trim_end().to_owned()
}

/// Webview label for the `seq`-th created browser webview (`browser-1`, …).
/// Sequence numbers are monotonic for the manager's lifetime, so a closed
/// webview's label is never reused.
pub fn tab_webview_label(seq: usize) -> String {
    format!("{BROWSER_WEBVIEW_LABEL_PREFIX}{seq}")
}

// ---------------------------------------------------------------------------
// URL policy
// ---------------------------------------------------------------------------

/// Why a browser URL was rejected. Messages are user-facing and deliberately
/// concrete so URL-bar validation and tool errors can show them verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserUrlError {
    Empty,
    TooLong,
    ControlCharacters,
    Invalid(String),
    UnsupportedScheme(String),
    CredentialsNotAllowed,
    MissingHost,
    InsecureHttp(String),
}

impl fmt::Display for BrowserUrlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(formatter, "Enter a URL to open."),
            Self::TooLong => write!(
                formatter,
                "That URL is too long (limit {MAX_URL_LENGTH} characters)."
            ),
            Self::ControlCharacters => {
                write!(formatter, "That URL contains control characters.")
            }
            Self::Invalid(detail) => write!(formatter, "That is not a valid URL: {detail}"),
            Self::UnsupportedScheme(scheme) => write!(
                formatter,
                "Only https://, local http:// and about:blank can be opened in the in-app browser (not `{scheme}:`)."
            ),
            Self::CredentialsNotAllowed => write!(
                formatter,
                "URLs with an embedded username or password are not allowed."
            ),
            Self::MissingHost => write!(formatter, "That URL has no host name."),
            Self::InsecureHttp(host) => write!(
                formatter,
                "Plain http:// is only allowed for localhost and private network hosts (use https:// for `{host}`)."
            ),
        }
    }
}

impl std::error::Error for BrowserUrlError {}

/// Accept a local development port only from explicit address input or
/// reviewed navigation tools. Links, external launches and page navigation
/// must continue to use the ordinary absolute-URL policy.
pub(crate) fn browser_address(raw: &str) -> Result<Url, BrowserUrlError> {
    let value = raw.trim();
    let Some(rest) = value.strip_prefix(':') else {
        return validate_browser_url(raw);
    };
    if value.chars().count() > MAX_URL_LENGTH {
        return Err(BrowserUrlError::TooLong);
    }
    let port = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if port.len() > 5
        || !port.bytes().all(|byte| byte.is_ascii_digit())
        || !port.parse::<u16>().is_ok_and(|number| number > 0)
        || value.contains('\\')
    {
        return Err(BrowserUrlError::Invalid(
            "Use :port with a local port from 1 to 65535.".to_owned(),
        ));
    }
    validate_browser_url(&format!("http://localhost{value}"))
}

/// Validate and normalize one URL for the in-app browser.
///
/// Rules (all enforced in unit tests):
/// * `https://` — any host except embedded credentials; a host is required.
/// * `http://` — only loopback, private/LAN/link-local/single-label hosts and
///   `*.localhost` / `*.local`; public cleartext HTTP is rejected. This is what
///   keeps local dev servers (and the live QA fixture on `127.0.0.1`) working
///   without silently allowing public cleartext browsing.
/// * exactly `about:blank`.
/// * everything else — `file:`, `javascript:`, `data:`, `blob:`, `ftp:`, custom
///   app schemes, credentials, control characters, empty or > 8192 chars — is
///   rejected with a concrete [`BrowserUrlError`].
pub fn validate_browser_url(raw: &str) -> Result<Url, BrowserUrlError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(BrowserUrlError::Empty);
    }
    if trimmed.chars().count() > MAX_URL_LENGTH {
        return Err(BrowserUrlError::TooLong);
    }
    if trimmed.chars().any(|ch| ch.is_control()) {
        return Err(BrowserUrlError::ControlCharacters);
    }
    let parsed =
        Url::parse(trimmed).map_err(|error| BrowserUrlError::Invalid(error.to_string()))?;
    validate_parsed_url(&parsed)?;
    Ok(parsed)
}

/// Policy check for an already-parsed URL (the `on_navigation` hook uses this
/// so a page can never smuggle in a URL that the URL bar would have rejected).
pub fn validate_parsed_url(url: &Url) -> Result<(), BrowserUrlError> {
    if url.as_str().chars().count() > MAX_URL_LENGTH {
        return Err(BrowserUrlError::TooLong);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(BrowserUrlError::CredentialsNotAllowed);
    }
    match url.scheme() {
        "https" => {
            if url.host_str().map(str::is_empty).unwrap_or(true) {
                return Err(BrowserUrlError::MissingHost);
            }
            Ok(())
        }
        "http" => {
            let Some(host) = url.host_str().filter(|host| !host.is_empty()) else {
                return Err(BrowserUrlError::MissingHost);
            };
            if is_local_http_host(host) {
                Ok(())
            } else {
                Err(BrowserUrlError::InsecureHttp(host.to_owned()))
            }
        }
        "about" => {
            if url.as_str() == "about:blank" {
                Ok(())
            } else {
                Err(BrowserUrlError::UnsupportedScheme("about".to_owned()))
            }
        }
        scheme => Err(BrowserUrlError::UnsupportedScheme(scheme.to_owned())),
    }
}

/// True when `url` is allowed as a top-level in-app browser navigation.
pub fn is_allowed_browser_url(url: &Url) -> bool {
    validate_parsed_url(url).is_ok()
}

/// True when `host` is loopback, a private/LAN/link-local IP, an mDNS `.local`
/// name or a single-label development hostname (`localhost`, `devbox`, …).
///
/// Tailscale/CGNAT (`100.64.0.0/10`) is treated as private so LAN-style dev
/// servers on a tailnet work over `http://` too.
fn is_local_http_host(host: &str) -> bool {
    let host = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        return true;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => {
                let octets = v4.octets();
                v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || v4.is_unspecified()
                    || (octets[0] == 100 && (octets[1] & 0xc0) == 64)
            }
            IpAddr::V6(v6) => {
                if let Some(mapped) = v6.to_ipv4_mapped() {
                    return mapped.is_loopback() || mapped.is_private() || mapped.is_link_local();
                }
                let first = v6.segments()[0];
                v6.is_loopback()
                    || v6.is_unspecified()
                    || (first & 0xfe00) == 0xfc00
                    || (first & 0xffc0) == 0xfe80
            }
        };
    }
    // Single-label hostname (no dot): a local dev name such as `devbox:3000`.
    !host.contains('.')
}

/// Error banners can also be returned by a tool. Keep the reason, never
/// the rejected destination (which can itself contain a credential).
fn blocked_navigation(url: &Url) -> String {
    let reason = match validate_parsed_url(url) {
        Err(BrowserUrlError::UnsupportedScheme(_)) => "Unsupported address type.".to_owned(),
        Err(BrowserUrlError::InsecureHttp(_)) => "Use HTTPS for public hosts.".to_owned(),
        Err(error) => error.to_string(),
        Ok(()) => "Blocked by the browser URL policy.".to_owned(),
    };
    format!("Blocked navigation. {reason}")
}

// ---------------------------------------------------------------------------
// Bounds + state DTOs
// ---------------------------------------------------------------------------

/// Logical-pixel frame of the native webview relative to the window content
/// area (what `getBoundingClientRect()` reports in CSS pixels).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BrowserBounds {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Clamp a frontend-measured frame into a sane logical-pixel rectangle.
pub fn clamp_bounds(bounds: BrowserBounds) -> BrowserBounds {
    BrowserBounds {
        x: bounds.x.clamp(0, MAX_BOUND_ORIGIN),
        y: bounds.y.clamp(0, MAX_BOUND_ORIGIN),
        w: bounds.w.clamp(1, MAX_BOUND_DIMENSION),
        h: bounds.h.clamp(1, MAX_BOUND_DIMENSION),
    }
}

/// One open browser tab as exposed to the frontend tab strip and
/// `browser_tabs_list`. Titles/URLs are page-derived, untrusted data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct BrowserTabInfo {
    /// Stable id `tab_<uuid>`; accepted by `browser_tabs_focus` /
    /// `browser_tabs_close` and the optional `tab_id` page-tool argument.
    pub id: String,
    /// `document.title` (empty for a blank/new tab or before load finishes).
    pub title: String,
    /// Current top-level URL (empty for a blank tab that never navigated).
    pub url: String,
    /// True while this tab is loading.
    pub loading: bool,
    /// True once this tab has a native child webview (a page was opened).
    pub page_open: bool,
    /// True for the single active tab.
    pub active: bool,
    /// T53: this tab's page zoom scale (1.0 = 100%, 0.5..=2.0).
    #[serde(default = "default_zoom")]
    pub zoom: f64,
}

/// Everything the Browser panel chrome + tab strip need to render; serialized
/// snake_case to the frontend and emitted on [`BROWSER_STATE_EVENT`].
///
/// The top-level `page_open/url/title/loading/can_go_back/can_go_forward/error`
/// fields are the projection of the **active tab** (kept so T38 callers and the
/// toolbar logic keep working); `tabs` + `active_tab_id` describe the full tab
/// inventory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserState {
    /// True once the active tab has a native child webview (a page was opened).
    pub page_open: bool,
    /// Active tab's current top-level URL (empty before the first navigation).
    pub url: String,
    /// Active tab's `document.title` (bounded; empty before the first load).
    pub title: String,
    /// True between navigation start and page-load finish (or until stop).
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// Active tab's last blocked navigation / pop-up / download / load error,
    /// clearable by the next accepted navigation. `None` when healthy.
    pub error: Option<String>,
    /// T53: active tab's page zoom scale (1.0 = 100%, 0.5..=2.0).
    #[serde(default = "default_zoom")]
    pub zoom: f64,
    /// All open tabs in creation order (0..=MAX_BROWSER_TABS).
    pub tabs: Vec<BrowserTabInfo>,
    /// Active tab id; `None` only when no tab exists (fresh manager).
    pub active_tab_id: Option<String>,
}

impl Default for BrowserState {
    fn default() -> Self {
        Self {
            page_open: false,
            url: String::new(),
            title: String::new(),
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            error: None,
            zoom: default_zoom(),
            tabs: Vec::new(),
            active_tab_id: None,
        }
    }
}

/// T53: result of an in-page find pass over the active tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct BrowserFindResult {
    /// Total occurrences of the query in the page's visible text nodes (capped
    /// at [`MAX_FIND_MATCHES`]).
    pub count: usize,
    /// More text remains beyond the bounded pass.
    #[serde(default)]
    pub limited: bool,
    /// 1-based index of the currently highlighted match; 0 when `count == 0`.
    pub index: usize,
    /// Page URL/title at the time of the search (for stale-result detection).
    pub url: String,
    pub title: String,
}

/// T53: selected page text read from the active tab (`window.getSelection`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct BrowserSelection {
    /// One-use acknowledgement for clearing this exact DOM selection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture: Option<Uuid>,
    /// Selected text, trimmed and capped at [`MAX_SELECTION_CHARS`].
    pub text: String,
    pub url: String,
    pub title: String,
}

/// Per-tab state; the top-level [`BrowserState`] projects the active one.
#[derive(Debug, Clone, PartialEq)]
struct TabState {
    page_open: bool,
    url: String,
    title: String,
    loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
    error: Option<String>,
    /// T53: page zoom for this tab (1.0 = 100%). Applied natively on navigation
    /// creation; kept per tab across tab switches and navigations.
    zoom: f64,
}

impl Default for TabState {
    fn default() -> Self {
        Self {
            page_open: false,
            url: String::new(),
            title: String::new(),
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            error: None,
            zoom: default_zoom(),
        }
    }
}

// ---------------------------------------------------------------------------
// History model (pure, unit-tested)
// ---------------------------------------------------------------------------

// Bound both short-link churn and long query strings per open tab.
const MAX_HISTORY_ENTRIES: usize = 100;
const MAX_HISTORY_BYTES: usize = 256 * 1024;

/// Back/forward stack for one tab. Entries are normalized URL strings;
/// duplicates of the current entry are ignored (reload / same-URL navigation do
/// not grow the stack). Navigating after going back truncates the forward
/// entries, as a browser does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    // A synchronous native navigation holds a short-lived rollback snapshot.
    // Share existing strings with it instead of copying every previous URL.
    entries: Vec<Arc<str>>,
    index: usize,
}

impl History {
    /// Replace the whole stack with one URL (used when the webview is created).
    pub fn reset(&mut self, url: &str) {
        self.clear();
        self.record(url);
    }

    /// Record a top-level navigation to `url` unless it is already current.
    pub fn record(&mut self, url: &str) {
        if url.len() > MAX_HISTORY_BYTES || self.current() == Some(url) {
            return;
        }
        let keep = self.index.saturating_add(1).min(self.entries.len());
        self.entries.truncate(keep);
        self.entries.push(Arc::from(url));
        let mut bytes: usize = self.entries.iter().map(|entry| entry.len()).sum();
        let mut evict = 0;
        while self.entries.len() - evict > MAX_HISTORY_ENTRIES || bytes > MAX_HISTORY_BYTES {
            bytes -= self.entries[evict].len();
            evict += 1;
        }
        self.entries.drain(..evict);
        self.index = self.entries.len() - 1;
    }

    /// Move back one entry and return its URL (`None` at the start).
    pub fn back(&mut self) -> Option<String> {
        if self.index == 0 {
            return None;
        }
        self.index -= 1;
        self.current().map(str::to_owned)
    }

    /// Move forward one entry and return its URL (`None` at the end).
    pub fn forward(&mut self) -> Option<String> {
        if self.index + 1 >= self.entries.len() {
            return None;
        }
        self.index += 1;
        self.current().map(str::to_owned)
    }

    pub fn current(&self) -> Option<&str> {
        self.entries.get(self.index).map(AsRef::as_ref)
    }

    pub fn can_go_back(&self) -> bool {
        self.index > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.index + 1 < self.entries.len()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.index = 0;
    }
}

// ---------------------------------------------------------------------------
// Manager
// ---------------------------------------------------------------------------

/// One open browser tab: its own native child webview (lazily created), URL
/// history and page state.
struct BrowserTab {
    /// Stable public id `tab_<uuid>`.
    id: String,
    /// Child-webview label `browser-<seq>` (unique, monotonic, never reused).
    label: String,
    webview: Option<Webview>,
    /// Set before webview construction. Remains with this tab across
    /// redirects, history moves, failed dispatches and tab switches.
    terminal_site: Option<terminal_link::Site>,
    history: History,
    state: TabState,
    /// Bumped on every accepted top-level navigation so a late `document.title`
    /// callback from the previous page cannot overwrite the new page's title.
    nav_generation: u64,
    /// (navigation, first snapshot sequence) lets the native host validate a
    /// suggested tab without sending the page address back through IPC.
    first_snapshot: Option<(u64, u64)>,
    /// A synchronous native navigation is still awaiting dispatch. Do not
    /// snapshot an unconfirmed destination as another command's starting page.
    dispatching: Option<u64>,
    load: location::Phase,
    request: Option<progress::Request>,
    stop: Option<stop::Reservation>,
    last_external: Option<(u64, std::time::Instant)>,
    viewport: Option<viewport::Size>,
    /// A temporary full-page viewport only suppresses sizing for this document.
    capture: Option<frame::CaptureFrame>,
    find: find::FindCursor,
    /// Ignore controls from before a tab switch, even after switching back.
    last_inactive: u64,
}

impl BrowserTab {
    fn set_error(&mut self, message: String) {
        self.state.error = Some(message);
        self.state.loading = false;
    }

    fn sync_history_flags(&mut self) {
        self.state.can_go_back = self.history.can_go_back();
        self.state.can_go_forward = self.history.can_go_forward();
    }
}

/// Ordered snapshot for the desktop. A command response and an event can
/// cross in transit. Allocate both under the same native lock, keeping the
/// ordinary tool-facing state free of delivery metadata.
#[derive(Clone, Serialize)]
pub struct BrowserPanelState {
    #[serde(flatten)]
    state: BrowserState,
    sequence: u64,
    navigation: Option<u64>,
    /// Present only on a panel startup reply. An existing tab, even a
    /// still-blank one reserved by an opener, must keep its focus.
    #[serde(skip_serializing_if = "Option::is_none")]
    initial_tab: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    viewport: Option<viewport::Dimensions>,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserSelectionPage {
    tab_id: String,
    navigation: u64,
    url: String,
}

const CHANGED_SELECTION: &str =
    "The browser page changed. Select text on the current page and try again.";

impl BrowserSelectionPage {
    fn from_tab(tab: &BrowserTab) -> Self {
        Self {
            tab_id: tab.id.clone(),
            navigation: tab.nav_generation,
            url: tab.state.url.clone(),
        }
    }

    fn matches(&self, tab: &BrowserTab) -> bool {
        tab.state.page_open
            && tab.id == self.tab_id
            && tab.nav_generation == self.navigation
            && tab.state.url == self.url
    }

    fn current(&self, inner: &BrowserInner) -> bool {
        inner
            .active_tab()
            .is_some_and(|tab| self.matches(tab) && !tab.state.loading)
    }

    // Toolbar navigation hands off focus as loading starts. Unlike quoting,
    // this does not require a settled document, but it does require a visible
    // frame that is not temporarily owned by full-page capture.
    fn focusable(&self, inner: &BrowserInner) -> bool {
        inner.visible
            && inner
                .active_tab()
                .is_some_and(|tab| self.matches(tab) && !tab.capturing())
    }
}

struct BrowserInner {
    retired: bool,
    tabs: Vec<BrowserTab>,
    /// Index of the active tab in `tabs` (0 when empty).
    active: usize,
    /// Desired visibility of the active tab's native webview (frontend-owned).
    visible: bool,
    bounds: BrowserBounds,
    /// Monotonic webview label sequence (`browser-<n>`), never reused.
    next_tab_seq: usize,
    /// Coalesce bursts of same-document updates before publishing to the shell.
    location_update_pending: bool,
    /// Last emitted snapshot, so equal consecutive states do not re-emit.
    last_published: BrowserState,
    last_navigations: Vec<u64>,
    last_viewport: Option<viewport::Dimensions>,
    panel_sequence: u64,
}

impl BrowserInner {
    fn new() -> Self {
        Self {
            retired: false,
            tabs: Vec::new(),
            active: 0,
            visible: false,
            bounds: clamp_bounds(BrowserBounds::default()),
            next_tab_seq: 0,
            location_update_pending: false,
            last_published: BrowserState::default(),
            last_navigations: Vec::new(),
            last_viewport: None,
            panel_sequence: 0,
        }
    }

    /// Append a blank tab (no webview) and return its id. Does not change the
    /// active tab.
    fn new_tab(&mut self) -> String {
        self.next_tab_seq = self.next_tab_seq.wrapping_add(1);
        let id = format!("tab_{}", Uuid::new_v4());
        self.tabs.push(BrowserTab {
            id: id.clone(),
            label: tab_webview_label(self.next_tab_seq),
            webview: None,
            terminal_site: None,
            history: History::default(),
            state: TabState::default(),
            nav_generation: 0,
            first_snapshot: None,
            dispatching: None,
            load: location::Phase::Idle,
            request: None,
            stop: None,
            last_external: None,
            viewport: None,
            capture: None,
            find: find::FindCursor::default(),
            last_inactive: 0,
        });
        id
    }

    fn tab_index(&self, id: &str) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    fn active_tab(&self) -> Option<&BrowserTab> {
        self.tabs.get(self.active)
    }

    // Two switches may complete between publish events. Invalidate tickets
    // from the old selection before releasing the same lock as the switch.
    fn leaving_active_tab(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.last_inactive = self.panel_sequence;
            // Also issue a fresh stamp when a failed open rolls back to
            // an otherwise identical snapshot or two switches overlap.
            self.last_navigations.clear();
        }
    }

    fn ordered(&mut self, state: BrowserState) -> BrowserPanelState {
        self.panel_sequence = self.panel_sequence.saturating_add(1);
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            if tab
                .first_snapshot
                .is_none_or(|(navigation, _)| navigation != tab.nav_generation)
            {
                tab.first_snapshot = Some((tab.nav_generation, self.panel_sequence));
            }
            if index != self.active {
                tab.last_inactive = self.panel_sequence;
            }
        }
        BrowserPanelState {
            state,
            sequence: self.panel_sequence,
            navigation: self.active_tab().map(|tab| tab.nav_generation),
            initial_tab: None,
            viewport: self.viewport_dimensions(),
        }
    }

    fn target_tab(&self, tab_id: Option<&str>) -> Option<&BrowserTab> {
        match tab_id {
            Some(id) => self.tabs.iter().find(|tab| tab.id == id),
            None => self.active_tab(),
        }
    }

    /// Snapshot for frontend/tool consumption: active tab projection + tab list.
    fn snapshot(&self) -> BrowserState {
        self.snapshot_for(None)
    }

    fn snapshot_for(&self, tab_id: Option<&str>) -> BrowserState {
        let target = self.target_tab(tab_id);
        BrowserState {
            page_open: target.map(|tab| tab.state.page_open).unwrap_or(false),
            url: target.map(|tab| tab.state.url.clone()).unwrap_or_default(),
            title: target
                .map(|tab| tab.state.title.clone())
                .unwrap_or_default(),
            loading: target.map(|tab| tab.state.loading).unwrap_or(false),
            can_go_back: target.map(|tab| tab.state.can_go_back).unwrap_or(false),
            can_go_forward: target.map(|tab| tab.state.can_go_forward).unwrap_or(false),
            error: target.and_then(|tab| tab.state.error.clone()),
            zoom: target.map(|tab| tab.state.zoom).unwrap_or(1.0),
            tabs: self
                .tabs
                .iter()
                .enumerate()
                .map(|(index, tab)| BrowserTabInfo {
                    id: tab.id.clone(),
                    title: tab.state.title.clone(),
                    url: tab.state.url.clone(),
                    loading: tab.state.loading,
                    page_open: tab.state.page_open,
                    active: index == self.active,
                    zoom: tab.state.zoom,
                })
                .collect(),
            active_tab_id: self.active_tab().map(|tab| tab.id.clone()),
        }
    }
}

/// Resolve `tab_id` (or the active tab when omitted) to a tab index whose
/// native webview exists. Error text is command-facing and clean:
/// * no tabs / active tab has no page → [`NO_PAGE_ERROR`]
/// * explicit unknown id → [`UNKNOWN_TAB_ERROR`]
/// * explicit tab that exists but has no page → clear per-tab message
fn resolve_page_index(inner: &BrowserInner, tab_id: Option<&str>) -> Result<usize, String> {
    match tab_id {
        Some(id) => {
            let Some(index) = inner.tab_index(id) else {
                return Err(UNKNOWN_TAB_ERROR.to_owned());
            };
            if inner.tabs[index].webview.is_none() {
                return Err(format!(
                    "No page is loaded in tab {id}. Call browser_navigate with that tab_id first."
                ));
            }
            Ok(index)
        }
        None => {
            if inner.tabs.is_empty() {
                return Err(NO_PAGE_ERROR.to_owned());
            }
            if inner
                .tabs
                .get(inner.active)
                .map(|tab| tab.webview.is_some())
                == Some(true)
            {
                Ok(inner.active)
            } else {
                Err(NO_PAGE_ERROR.to_owned())
            }
        }
    }
}

/// Owns every in-app browser tab, its child webview and its state.
///
/// Stored as `Arc<BrowserManager>` in Tauri state. `app` is `None` only for the
/// detached manager used by command-level unit tests: every entry point that
/// would need a real window then returns [`NO_WINDOW_ERROR`] cleanly instead of
/// panicking, which is also what happens on a platform where the main window is
/// unavailable. Blank-tab creation, focus, close, the 8-tab limit and state
/// projection work with no window (so those are unit-tested directly).
pub struct BrowserManager {
    app: Option<AppHandle>,
    inner: Arc<Mutex<BrowserInner>>,
    /// T95: manager-level download history + managed destination. Separate from
    /// the per-tab state so downloads survive tab switches, tab close and
    /// `browser_close_all` (history is in memory only; files live on disk).
    downloads: Arc<Mutex<DownloadStore>>,
    /// Serializes child-webview creation so two concurrent commands can never
    /// race `add_child` with the same label.
    creation: Mutex<()>,
    /// T80: serializes native screenshot captures. Full-page capture temporarily
    /// resizes the child webview and element capture scrolls the page, so two
    /// overlapping screenshots must never interleave those mutations.
    capture: tokio::sync::Mutex<()>,
}

impl fmt::Debug for BrowserManager {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = lock_inner(&self.inner);
        formatter
            .debug_struct("BrowserManager")
            .field("attached", &self.app.is_some())
            .field("tabs", &inner.tabs.len())
            .field("active", &inner.active)
            .field("visible", &inner.visible)
            .field("bounds", &inner.bounds)
            .field(
                "downloads",
                &lock_downloads(&self.downloads).entries().len(),
            )
            .finish()
    }
}

fn lock_inner(shared: &Arc<Mutex<BrowserInner>>) -> MutexGuard<'_, BrowserInner> {
    shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn lock_downloads(shared: &Arc<Mutex<DownloadStore>>) -> MutexGuard<'_, DownloadStore> {
    shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Emit one download entry to the app webview only (never to child pages).
fn emit_download(app: &AppHandle, entry: &BrowserDownload) {
    let _ = app.emit_to(
        tauri::EventTarget::webview("main"),
        BROWSER_DOWNLOAD_EVENT,
        entry,
    );
}

/// Human display label for a child webview label (`browser-3` → `Tab 3`),
/// stored on download entries so history stays meaningful after tab close.
fn browser_tab_display_label(label: &str) -> String {
    match label.strip_prefix(BROWSER_WEBVIEW_LABEL_PREFIX) {
        Some(number) if !number.is_empty() => format!("Tab {number}"),
        _ => "Tab".to_owned(),
    }
}

fn emit_state(app: &AppHandle, state: &BrowserPanelState) {
    // Emit ONLY to the app webview. `AppHandle::emit` broadcasts to every
    // webview, including the child browser pages; the page must not receive app
    // events (and emitting into a child from its own navigation-policy callback
    // is re-entrant WebKit). The page has no capability to listen anyway.
    let _ = app.emit_to(
        tauri::EventTarget::webview("main"),
        BROWSER_STATE_EVENT,
        state,
    );
}

/// Snapshot the manager state and mark it published; returns `None` when it is
/// identical to the last published state (prevents duplicate event storms).
fn take_publish_snapshot(shared: &Arc<Mutex<BrowserInner>>) -> Option<BrowserPanelState> {
    let mut inner = lock_inner(shared);
    let state = inner.snapshot();
    // A same-address reload in the background retires any pending
    // suggestion even when the displayed strings have not changed.
    let same_pages = inner
        .last_navigations
        .iter()
        .copied()
        .eq(inner.tabs.iter().map(|tab| tab.nav_generation));
    // Dock resizing can affect the CSS viewport without changing the page.
    // Publish only when a displayed dimension actually changes.
    let viewport = inner.viewport_dimensions();
    if state == inner.last_published && same_pages && viewport == inner.last_viewport {
        return None;
    }
    inner.last_published = state.clone();
    inner.last_navigations = inner.tabs.iter().map(|tab| tab.nav_generation).collect();
    inner.last_viewport = viewport;
    Some(inner.ordered(state))
}

fn publish_shared(app: &AppHandle, shared: &Arc<Mutex<BrowserInner>>) {
    if let Some(state) = take_publish_snapshot(shared) {
        emit_state(app, &state);
    }
}

/// Parse a value returned by `eval_with_callback`. Platforms differ on whether
/// the callback receives the JSON value directly or a JSON-encoded string.
fn parse_eval_value(raw: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(raw).ok()?;
    match value {
        Value::String(inner) => serde_json::from_str(&inner).ok(),
        other => Some(other),
    }
}

/// Diagnostics for live QA only: set `T38_BROWSER_DEBUG=1` to print webview
/// lifecycle callbacks to stderr. Off by default; only shortened URLs are
/// logged (never page content or titles).
fn debug_log(message: &str) {
    if std::env::var_os("T38_BROWSER_DEBUG").is_some() {
        eprintln!("[t38-browser] {message}");
    }
}

/// Check every request, including subframes. Only native top-level
/// observations can commit a location, change history or complete a load.
fn handle_navigation(
    shared: &Arc<Mutex<BrowserInner>>,
    app: &AppHandle,
    tab_id: &str,
    url: &Url,
) -> bool {
    let mut inner = lock_inner(shared);
    let Some(index) = inner.tab_index(tab_id) else {
        return false;
    };
    if inner.tabs[index].allow_request(url) {
        return true;
    }
    drop(inner);
    location::schedule_update(shared, app);
    false
}

impl BrowserManager {
    /// Build the manager for the real application window. No tab or webview is
    /// created until the frontend/tool opens one.
    pub fn new(app: AppHandle) -> Self {
        Self {
            app: Some(app),
            inner: Arc::new(Mutex::new(BrowserInner::new())),
            downloads: Arc::new(Mutex::new(DownloadStore::new())),
            creation: Mutex::new(()),
            capture: tokio::sync::Mutex::new(()),
        }
    }

    /// Detached manager used by command-level tests: tab bookkeeping, focus,
    /// close, the tab limit and state projection work; real webview operations
    /// return [`NO_WINDOW_ERROR`] cleanly.
    #[cfg(test)]
    pub(crate) fn detached() -> Self {
        Self {
            app: None,
            inner: Arc::new(Mutex::new(BrowserInner::new())),
            downloads: Arc::new(Mutex::new(DownloadStore::new())),
            creation: Mutex::new(()),
            capture: tokio::sync::Mutex::new(()),
        }
    }

    // Do not stamp the cached result of an earlier operation with a later
    // number. Project the current active tab at the moment of the stamp.
    fn panel_state(&self) -> BrowserPanelState {
        let mut inner = lock_inner(&self.inner);
        let state = inner.snapshot();
        inner.ordered(state)
    }

    /// Snapshot of the current browser state (active tab projection + tabs).
    pub fn state(&self) -> BrowserState {
        lock_inner(&self.inner).snapshot()
    }

    /// Snapshot whose top-level page fields describe `tab_id` (or the active
    /// tab when omitted). `tabs`/`active_tab_id` still describe the real
    /// active tab. Used by tools that target an explicit tab.
    pub fn state_of(&self, tab_id: Option<&str>) -> BrowserState {
        lock_inner(&self.inner).snapshot_for(tab_id)
    }

    /// T95: newest-first managed download history (manager-level: survives tab
    /// switches, tab close and `browser_close_all`; in memory only).
    pub fn downloads(&self) -> BrowserDownloads {
        lock_downloads(&self.downloads).snapshot()
    }

    /// T95: clear finished download history (completed + failed entries). Files
    /// are never deleted, in-flight downloads keep running and stay listed.
    pub fn clear_downloads(&self) -> BrowserDownloads {
        lock_downloads(&self.downloads).clear_finished()
    }

    /// T95: open a completed managed download with the OS default handler.
    /// Only an entry id is accepted; the store resolves the path and applies
    /// the managed-directory / regular-file / no-symlink guard before spawning.
    pub fn open_download(&self, id: &str) -> Result<(), String> {
        let path = lock_downloads(&self.downloads).openable_path(id)?;
        crate::browser_downloads::open_download_path(&path)
    }

    /// T95: reveal a completed managed download in the system file manager
    /// (same id-only containment guard as [`Self::open_download`]).
    pub fn reveal_download(
        &self,
        id: &str,
    ) -> Result<Option<crate::open_in::LaunchNotice>, String> {
        let path = lock_downloads(&self.downloads).openable_path(id)?;
        crate::browser_downloads::reveal_download_path(&path)
    }

    /// All open tabs in creation order (active flag included).
    pub fn list_tabs(&self) -> Vec<BrowserTabInfo> {
        lock_inner(&self.inner).snapshot().tabs
    }

    /// Id of `tab_id` when it exists, else the active tab id (`None` when no
    /// tabs are open).
    pub fn tab_id_for(&self, tab_id: Option<&str>) -> Option<String> {
        let inner = lock_inner(&self.inner);
        match tab_id {
            Some(id) => inner.tab_index(id).map(|_| id.to_owned()),
            None => inner.active_tab().map(|tab| tab.id.clone()),
        }
    }

    /// True when `tab_id` is open and has a native page; used by tools before
    /// asking permission? No — tools validate/precondition after the gate, this
    /// just reports the state.
    pub fn ensure_page(&self, tab_id: Option<&str>) -> Result<(), BrowserToolError> {
        let inner = lock_inner(&self.inner);
        resolve_page_index(&inner, tab_id)
            .map(|_| ())
            .map_err(|error| {
                if error == NO_PAGE_ERROR {
                    BrowserToolError::NoPage
                } else {
                    BrowserToolError::InvalidInput(error)
                }
            })
    }

    fn publish(&self) {
        let Some(app) = &self.app else {
            return;
        };
        if let Some(state) = take_publish_snapshot(&self.inner) {
            emit_state(app, &state);
        }
    }

    fn emit_show_panel(&self) {
        if let Some(app) = &self.app {
            let _ = app.emit_to(
                tauri::EventTarget::webview("main"),
                BROWSER_SHOW_PANEL_EVENT,
                (),
            );
        }
    }

    /// Set (or hide) the active tab's native webview frame. The frontend calls
    /// this on every measured rectangle change and with `visible: false`
    /// whenever an HTML overlay could cover the panel, the panel is closed, or
    /// the view leaves the workbench. Inactive tabs stay hidden either way.
    pub fn apply_frame(
        &self,
        visible: bool,
        bounds: BrowserBounds,
    ) -> Result<BrowserState, String> {
        let bounds = clamp_bounds(bounds);
        {
            let mut inner = lock_inner(&self.inner);
            let changed = inner.visible != visible || inner.bounds != bounds;
            inner.visible = visible;
            inner.bounds = bounds;
            if changed {
                debug_log(&format!(
                    "apply_frame visible={visible} bounds=({},{},{}x{}) tabs={}",
                    bounds.x,
                    bounds.y,
                    bounds.w,
                    bounds.h,
                    inner.tabs.len()
                ));
            }
        }
        frame::project(&self.inner).map_err(|(_, error)| error)?;
        self.publish();
        Ok(self.state())
    }

    /// Open a new tab (blank when `url` is omitted) and make it active.
    ///
    /// * A blank tab has no native webview yet; the first navigation creates it.
    /// * `url` is validated before any tab is created; a failed navigation
    ///   rolls the fresh tab back so a failed open changes nothing.
    /// * At [`MAX_BROWSER_TABS`] returns [`TOO_MANY_TABS_ERROR`].
    pub fn open_tab(&self, url: Option<&str>) -> Result<BrowserState, String> {
        self.open_tab_id(url)?;
        Ok(self.state())
    }

    fn open_tab_id(&self, url: Option<&str>) -> Result<String, String> {
        self.open_tab_guarded(url, None)
            .map(|receipt| receipt.tab_id)
    }

    fn open_tab_guarded(
        &self,
        url: Option<&str>,
        owner: Option<&BrowserControl>,
    ) -> Result<Receipt, String> {
        let parsed = match url.map(str::trim).filter(|raw| !raw.is_empty()) {
            Some(raw) => Some(validate_browser_url(raw).map_err(|error| error.to_string())?),
            None => None,
        };
        let reserved = self.reserve_tab(owner, None)?;
        self.open_reserved(reserved, parsed)
    }

    fn open_panel_tab(
        &self,
        url: Option<&str>,
        owner: Option<&BrowserControl>,
        only_if_empty: bool,
    ) -> Result<BrowserPanelState, String> {
        if !only_if_empty {
            self.open_tab_guarded(url, owner)?;
            return Ok(self.panel_state());
        }
        if url.is_some() || owner.is_some() {
            return Err("Only a blank tab can initialize the Browser panel.".to_owned());
        }
        // A page can have been reserved before its first browser-state
        // event reaches the dock. Test and allocate under the same lock.
        let created = {
            let mut inner = lock_inner(&self.inner);
            if inner.retired {
                return Err("The browser is shutting down.".to_owned());
            }
            inner.tabs.is_empty().then(|| inner.new_tab())
        };
        if created.is_some() {
            self.sync_webviews();
            self.publish();
        }
        let mut panel = self.panel_state();
        panel.initial_tab = Some(
            created.is_some()
                && created == panel.state.active_tab_id
                && panel.state.tabs.len() == 1
                && panel.navigation == Some(0),
        );
        Ok(panel)
    }

    fn reserve_tab(
        &self,
        owner: Option<&BrowserControl>,
        terminal_site: Option<terminal_link::Site>,
    ) -> Result<(String, Option<String>), String> {
        let (tab_id, previous_active) = {
            let mut inner = lock_inner(&self.inner);
            if inner.retired {
                return Err("The browser is shutting down.".to_owned());
            }
            if let Some(owner) = owner {
                owner.verify_tabs(&inner)?;
            }
            if inner.tabs.len() >= MAX_BROWSER_TABS {
                return Err(TOO_MANY_TABS_ERROR.to_owned());
            }
            let previous_active = inner.active_tab().map(|tab| tab.id.clone());
            inner.leaving_active_tab();
            let id = inner.new_tab();
            inner.active = inner.tabs.len() - 1;
            let index = inner.active;
            inner.tabs[index].terminal_site = terminal_site;
            (id, previous_active)
        };
        Ok((tab_id, previous_active))
    }

    fn open_reserved(
        &self,
        (tab_id, previous_active): (String, Option<String>),
        parsed: Option<Url>,
    ) -> Result<Receipt, String> {
        let receipt = if let Some(url) = parsed {
            let url_string = url.as_str().to_owned();
            self.navigate_tab(&tab_id, url, url_string, None)
                .inspect_err(|_| {
                    self.rollback_open(&tab_id, previous_active.as_deref());
                })?
        } else {
            Receipt::blank(tab_id)
        };
        self.sync_webviews();
        self.publish();
        Ok(receipt)
    }

    /// Only remove the tab this operation created. Another open, focus or
    /// close can finish while a native child is being constructed.
    fn rollback_open(&self, tab_id: &str, previous: Option<&str>) {
        let removed = {
            let mut inner = lock_inner(&self.inner);
            let Some(index) = inner.tab_index(tab_id) else {
                return;
            };
            if inner.tabs[index].webview.is_some() {
                return;
            }
            let keep = if inner.active == index {
                previous.map(str::to_owned)
            } else {
                inner.active_tab().map(|tab| tab.id.clone())
            };
            let removed = inner.tabs.remove(index);
            inner.active = keep
                .as_deref()
                .and_then(|id| inner.tab_index(id))
                .unwrap_or_else(|| index.min(inner.tabs.len().saturating_sub(1)));
            removed.webview
        };
        if let Some(webview) = removed {
            location::close(webview);
        }
        self.sync_webviews();
        self.publish();
    }

    /// Make `tab_id` the active tab: hide the previous tab's webview, show the
    /// new active tab's page if it has one, and return the new state.
    ///
    /// T53: switching tabs clears the in-page find highlight/selection on the
    /// tab being left. The frontend keeps each tab's query in memory.
    pub fn focus_tab(&self, tab_id: &str) -> Result<BrowserState, String> {
        self.focus_tab_guarded(tab_id, None)
    }

    fn focus_tab_guarded(
        &self,
        tab_id: &str,
        owner: Option<&BrowserControl>,
    ) -> Result<BrowserState, String> {
        self.focus_tab_when(tab_id, |inner| {
            owner.map_or(Ok(()), |owner| owner.verify_tabs(inner))
        })
    }

    fn focus_tab_when(
        &self,
        tab_id: &str,
        verify: impl FnOnce(&BrowserInner) -> Result<(), String>,
    ) -> Result<BrowserState, String> {
        let outgoing_find = {
            let mut inner = lock_inner(&self.inner);
            verify(&inner)?;
            let Some(index) = inner.tab_index(tab_id) else {
                return Err(UNKNOWN_TAB_ERROR.to_owned());
            };
            let changed = inner.active != index;
            let previous = if changed {
                inner.leaving_active_tab();
                let active = inner.active;
                inner.tabs.get_mut(active).and_then(BrowserTab::retire_find)
            } else {
                None
            };
            inner.active = index;
            previous
        };
        find::retire(outgoing_find);
        self.sync_webviews();
        self.publish();
        Ok(self.state())
    }

    /// T53: zoom the active tab's page using the native webview zoom. `action`
    /// is `in`, `out` or `reset`; steps are browser-style stops in
    /// [`BROWSER_ZOOM_STEPS`]. Returns the new state (tab `zoom` included).
    pub fn zoom(&self, action: &str) -> Result<BrowserState, String> {
        self.zoom_page(Page::Tab(None), action)
    }

    fn zoom_page(&self, page: Page<'_>, action: &str) -> Result<BrowserState, String> {
        let action = action.trim();
        let direction = match action {
            "in" => 1,
            "out" => -1,
            "reset" => 0,
            other => {
                return Err(format!(
                    "Unknown zoom action `{other}`. Use in, out or reset."
                ))
            }
        };
        let (webview, tab_id, new_zoom) = {
            let inner = lock_inner(&self.inner);
            let index = page.index(&inner)?;
            let tab = &inner.tabs[index];
            let new_zoom = next_browser_zoom(tab.state.zoom, direction);
            let Some(webview) = tab.webview.clone() else {
                return Err(NO_PAGE_ERROR.to_owned());
            };
            (webview, tab.id.clone(), new_zoom)
        };
        if webview.set_zoom(new_zoom).is_err() {
            let detail = "Could not zoom the page.".to_owned();
            let mut inner = lock_inner(&self.inner);
            if let Some(index) = inner.tab_index(&tab_id) {
                inner.tabs[index].set_error(detail.clone());
            }
            drop(inner);
            self.publish();
            return Err(detail);
        }
        let resized = {
            let mut inner = lock_inner(&self.inner);
            inner.tab_index(&tab_id).is_some_and(|index| {
                inner.tabs[index].state.zoom = new_zoom;
                inner.tabs[index].viewport.is_some()
            })
        };
        if resized {
            self.sync_webviews();
        }
        self.publish();
        Ok(self.state())
    }

    /// T53: read the active page's current text selection (`window.getSelection`)
    /// for the "Quote selection" action. Text is trimmed and capped at
    /// [`MAX_SELECTION_CHARS`]; an empty selection returns an empty `text`.
    pub async fn read_selection(&self) -> Result<BrowserSelection, String> {
        self.read_selection_for(None).await
    }

    async fn read_selection_for(
        &self,
        expected: Option<BrowserSelectionPage>,
    ) -> Result<BrowserSelection, String> {
        let page = {
            let inner = lock_inner(&self.inner);
            let index = resolve_page_index(&inner, None)?;
            let page =
                expected.unwrap_or_else(|| BrowserSelectionPage::from_tab(&inner.tabs[index]));
            if !page.current(&inner) || !page.focusable(&inner) {
                return Err(CHANGED_SELECTION.to_owned());
            }
            page
        };
        let capture = Uuid::new_v4();
        let value = self
            .eval_json_in(Some(&page.tab_id), &selection::read_script(capture))
            .await
            .map_err(|_| "The selected text could not be read. Select it again.".to_owned())?;
        let inner = lock_inner(&self.inner);
        if !page.current(&inner) || !page.focusable(&inner) {
            return Err(CHANGED_SELECTION.to_owned());
        }
        selection::parse(&value, &page, capture)
    }

    /// Unowned dismissals cannot clear a later selection. Direct and legacy
    /// callers without a capture receipt safely leave the selection intact.
    pub async fn clear_selection(&self) -> Result<(), String> {
        self.clear_selection_for(None, None)
    }

    fn clear_selection_for(
        &self,
        expected: Option<&BrowserSelectionPage>,
        capture: Option<Uuid>,
    ) -> Result<(), String> {
        let (Some(page), Some(capture)) = (expected, capture) else {
            return Ok(());
        };
        let webview = {
            let inner = lock_inner(&self.inner);
            if !page.current(&inner) || !page.focusable(&inner) {
                return Err(CHANGED_SELECTION.to_owned());
            }
            inner.active_tab().and_then(|tab| tab.webview.clone())
        };
        if let Some(webview) = webview {
            let _ = webview.eval(selection::clear_script(capture));
        }
        Ok(())
    }

    /// Close `tab_id`, destroying its webview. The active tab becomes its right
    /// neighbour, or the previous tab when the last tab was closed. Closing the
    /// last remaining tab leaves one fresh blank tab (the panel stays open).
    pub fn close_tab(&self, tab_id: &str) -> Result<BrowserState, String> {
        self.close_tab_guarded(tab_id, None)
    }

    fn close_tab_guarded(
        &self,
        tab_id: &str,
        owner: Option<&BrowserControl>,
    ) -> Result<BrowserState, String> {
        let removed = {
            let mut inner = lock_inner(&self.inner);
            if let Some(owner) = owner {
                owner.verify_tabs(&inner)?;
            }
            let Some(index) = inner.tab_index(tab_id) else {
                return Err(UNKNOWN_TAB_ERROR.to_owned());
            };
            let was_active = index == inner.active;
            let removed = inner.tabs.remove(index);
            if inner.tabs.is_empty() {
                // Closing the last tab leaves a fresh blank tab.
                let _ = inner.new_tab();
                inner.active = 0;
            } else if was_active {
                inner.active = index.min(inner.tabs.len() - 1);
            } else if index < inner.active {
                inner.active -= 1;
            }
            removed.webview
        };
        if let Some(webview) = removed {
            location::close(webview);
        }
        self.sync_webviews();
        self.publish();
        Ok(self.state())
    }

    /// Destroy every tab/webview and reset the manager (leaving the workbench,
    /// workspace switch, or `browser_close_all`). Idempotent.
    pub fn close_all(&self) {
        let webviews = {
            let mut inner = lock_inner(&self.inner);
            let webviews: Vec<Webview> = inner
                .tabs
                .drain(..)
                .filter_map(|mut tab| tab.webview.take())
                .collect();
            inner.active = 0;
            webviews
        };
        for webview in webviews {
            location::close(webview);
        }
        self.publish();
    }

    /// Navigate `tab_id` (or the active tab; creates a blank tab first when no
    /// tabs exist) after validating the URL. Validation happens before any side
    /// effect. On a tab without a webview this creates the child webview.
    pub fn navigate_in(&self, tab_id: Option<&str>, raw: &str) -> Result<BrowserState, String> {
        self.navigate_bound(tab_id, raw, None)?;
        Ok(self.state())
    }

    fn navigate_bound(
        &self,
        tab_id: Option<&str>,
        raw: &str,
        expected: Option<Navigation<'_>>,
    ) -> Result<Receipt, String> {
        let url = validate_browser_url(raw).map_err(|error| error.to_string())?;
        let url_string = url.as_str().to_owned();
        let (id, created) = {
            let mut inner = lock_inner(&self.inner);
            if inner.retired {
                return Err("The browser is shutting down.".to_owned());
            }
            if let Some(expected) = expected {
                expected.verify(&inner)?;
            }
            match tab_id {
                Some(id) => (id.to_owned(), false),
                None => match inner.active_tab() {
                    Some(tab) => (tab.id.clone(), false),
                    None => {
                        let id = inner.new_tab();
                        inner.active = 0;
                        (id, true)
                    }
                },
            }
        };
        self.navigate_tab(&id, url, url_string, expected.filter(|_| !created))
            .inspect_err(|_| {
                if created {
                    self.rollback_open(&id, None);
                }
            })
    }

    /// Navigate the active tab (creating a blank tab first when none exist).
    pub fn navigate(&self, raw: &str) -> Result<BrowserState, String> {
        self.navigate_in(None, raw)
    }

    fn navigate_tab(
        &self,
        tab_id: &str,
        url: Url,
        url_string: String,
        expected: Option<Navigation<'_>>,
    ) -> Result<Receipt, String> {
        // Existing page: record history, update this tab's state synchronously,
        // then ask the platform webview to load the URL.
        {
            let mut inner = lock_inner(&self.inner);
            if let Some(expected) = expected {
                expected.verify(&inner)?;
            }
            let index = inner
                .tab_index(tab_id)
                .ok_or_else(|| UNKNOWN_TAB_ERROR.to_owned())?;
            let tab = &mut inner.tabs[index];
            tab.check_terminal_site(&url)?;
            if tab.webview.is_some() {
                let dispatch = Dispatch::prepare(tab, Destination::Address(url))?;
                drop(inner);
                return dispatch.send(self);
            }
        }
        self.create_webview_for_tab(tab_id, url, url_string, expected)
    }

    fn create_webview_for_tab(
        &self,
        tab_id: &str,
        url: Url,
        url_string: String,
        expected: Option<Navigation<'_>>,
    ) -> Result<Receipt, String> {
        let Some(app) = self.app.clone() else {
            return Err(NO_WINDOW_ERROR.to_owned());
        };
        let Some(window) = app.get_window("main") else {
            return Err(NO_WINDOW_ERROR.to_owned());
        };
        // Serialize creation; held only for this synchronous section.
        let _creation = self
            .creation
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let (label, bounds, receipt) = {
            let mut inner = lock_inner(&self.inner);
            if let Some(expected) = expected {
                expected.verify(&inner)?;
            }
            let Some(index) = inner.tab_index(tab_id) else {
                return Err("The browser tab was closed.".to_owned());
            };
            inner.tabs[index].check_terminal_site(&url)?;
            if inner.tabs[index].webview.is_some() {
                (String::new(), inner.bounds, None)
            } else {
                let tab = &mut inner.tabs[index];
                tab.history.reset(&url_string);
                tab.load = location::Phase::AwaitingStart;
                tab.state = TabState {
                    page_open: false,
                    url: url_string.clone(),
                    title: String::new(),
                    loading: true,
                    can_go_back: false,
                    can_go_forward: false,
                    error: None,
                    // A freshly created webview starts at 100%.
                    zoom: 1.0,
                };
                tab.nav_generation = tab.nav_generation.wrapping_add(1);
                tab.issue(navigation::Pending::empty(tab));
                (
                    tab.label.clone(),
                    inner.page_bounds(index),
                    Some(Receipt::new(&inner.tabs[index])),
                )
            }
        };
        let Some(receipt) = receipt else {
            // Another command created the webview while we waited for the guard.
            drop(_creation);
            return self.navigate_tab(tab_id, url, url_string, expected);
        };

        let app_nav = app.clone();
        let shared_nav = Arc::clone(&self.inner);
        let tab_nav = tab_id.to_owned();
        let app_popup = app.clone();
        let shared_popup = Arc::clone(&self.inner);
        let tab_popup = tab_id.to_owned();
        let app_download = app.clone();
        let shared_download = Arc::clone(&self.inner);
        let tab_download = tab_id.to_owned();
        let downloads_store = Arc::clone(&self.downloads);
        let label_download = browser_tab_display_label(&label);
        let app_load = app.clone();
        let shared_load = Arc::clone(&self.inner);
        let tab_load = tab_id.to_owned();

        let builder = tauri::webview::WebviewBuilder::new(
            &label,
            WebviewUrl::External(url.clone()),
        )
        // Only an explicit focus request for a visible page may take focus.
        .focused(false)
        // Policy is enforced for every top-level navigation of this tab
        // (link click, redirect, script navigation, form submit, navigate()).
        .on_navigation(move |target| handle_navigation(&shared_nav, &app_nav, &tab_nav, target))
        .on_new_window(move |_target, _features| {
            debug_log(&format!("on_new_window blocked [{tab_popup}]"));
            {
                let mut inner = lock_inner(&shared_popup);
                if let Some(index) = inner.tab_index(&tab_popup) {
                    inner.tabs[index].set_error("Pop-up blocked.".to_owned());
                }
            }
            publish_shared(&app_popup, &shared_popup);
            NewWindowResponse::Deny
        })
        .on_download(move |_webview, event| {
            // T95: every download request goes through the manager-level
            // DownloadStore — the page never chooses a destination. The
            // platform suggestion (wry's `destination` file name, which covers
            // Content-Disposition / the `download` attribute) is sanitized;
            // the destination is always managed_dir + safe filename.
            match event {
                DownloadEvent::Requested { url, destination } => {
                    // A download may bypass a normal page-load callback.
                    if !lock_inner(&shared_download)
                        .tabs
                        .iter()
                        .any(|tab| tab.id == tab_download && tab.check_terminal_site(&url).is_ok())
                    {
                        return false;
                    }
                    let suggested = destination
                        .file_name()
                        .and_then(|name| name.to_str())
                        .map(str::to_owned);
                    let outcome = {
                        let mut store = lock_downloads(&downloads_store);
                        store.request(
                            Some(&tab_download),
                            Some(&label_download),
                            &url,
                            suggested.as_deref(),
                        )
                    };
                    match outcome {
                        Ok((entry, path)) => {
                            *destination = path;
                            debug_log(&format!("download requested [{tab_download}]"));
                            emit_download(&app_download, &entry);
                            true
                        }
                        Err(reason) => {
                            debug_log(&format!("download denied [{tab_download}] {reason}"));
                            {
                                let mut inner = lock_inner(&shared_download);
                                if let Some(index) = inner.tab_index(&tab_download) {
                                    inner.tabs[index]
                                        .set_error(format!("Download blocked: {reason}"));
                                }
                            }
                            publish_shared(&app_download, &shared_download);
                            false
                        }
                    }
                }
                DownloadEvent::Finished { url, path, success } => {
                    // The store resolves only this tab's requests. WebKit
                    // and failed WebView2 downloads may omit the path.
                    let updates = lock_downloads(&downloads_store).finish_in(
                        &tab_download,
                        &url,
                        path.as_deref(),
                        success,
                    );
                    for entry in updates {
                        debug_log(&format!(
                            "download finished [{tab_download}] {:?}",
                            entry.status
                        ));
                        emit_download(&app_download, &entry);
                    }
                    true
                }
                // `DownloadEvent` is #[non_exhaustive]: future events do not
                // cancel an in-progress download.
                _ => true,
            }
        })
        .on_permission_request(|_webview, _kind| {
            // Camera, microphone, geolocation, notifications, clipboard,
            // display capture, MIDI, … — never granted to embedded pages.
            PermissionResponse::Deny
        })
        .on_page_load(move |webview, payload| {
            location::page_load(
                &shared_load,
                &app_load,
                &tab_load,
                &webview,
                payload.event(),
                payload.url(),
            );
        })
        // No persistent cookies/localStorage across launches: each tab is a
        // disposable, unauthenticated-by-default incognito view.
        .incognito(true)
        .initialization_script(
            "(() => { try { window.__truongcodeEmbeddedBrowser = true; } catch (_) {} })();",
        )
        // T76: bounded, redacted console + network capture (document start).
        // The same script is re-evaluated on page-load finish as a fallback.
        .initialization_script(DIAGNOSTICS_INIT_SCRIPT);

        debug_log(&format!(
            "creating child webview [{tab_id}] label={label} at ({}, {}) {}x{}",
            bounds.x, bounds.y, bounds.w, bounds.h
        ));
        let created = window.add_child(
            builder,
            LogicalPosition::new(bounds.x as f64, bounds.y as f64),
            LogicalSize::new(bounds.w as f64, bounds.h as f64),
        );
        let webview = match created {
            Ok(webview) => webview,
            Err(_) => {
                {
                    let mut inner = lock_inner(&self.inner);
                    if let Some(index) = inner.tab_index(tab_id) {
                        let tab = &mut inner.tabs[index];
                        tab.history.clear();
                        tab.load = location::Phase::Idle;
                        tab.request = None;
                        tab.state = TabState {
                            page_open: false,
                            error: Some("Could not open the in-app browser view.".to_owned()),
                            ..TabState::default()
                        };
                    }
                }
                self.publish();
                return Err("Could not open the in-app browser view.".to_owned());
            }
        };

        {
            let mut inner = lock_inner(&self.inner);
            let Some(index) = inner.tab_index(tab_id) else {
                drop(inner);
                location::close(webview);
                return Err("The browser tab was closed while it was opening.".to_owned());
            };
            inner.tabs[index].webview = Some(webview.clone());
            inner.tabs[index].state.page_open = true;
        }
        location::attach(&self.inner, tab_id, &webview);
        // The dock may have moved, closed or changed tabs during add_child.
        self.sync_webviews();
        self.publish();
        Ok(receipt)
    }

    /// Navigate one entry back in the active tab.
    pub fn back(&self) -> Result<BrowserState, String> {
        self.move_history(Page::Tab(None), true)
    }

    /// Navigate one entry forward in the active tab.
    pub fn forward(&self) -> Result<BrowserState, String> {
        self.move_history(Page::Tab(None), false)
    }

    pub fn back_in(&self, tab_id: Option<&str>) -> Result<BrowserState, String> {
        self.move_history(Page::Tab(tab_id), true)
    }

    pub fn forward_in(&self, tab_id: Option<&str>) -> Result<BrowserState, String> {
        self.move_history(Page::Tab(tab_id), false)
    }

    pub(crate) fn back_bound(&self, target: &BrowserTarget) -> Result<Receipt, String> {
        self.dispatch_page(Page::Agent(target), Destination::Back)
    }

    pub(crate) fn forward_bound(&self, target: &BrowserTarget) -> Result<Receipt, String> {
        self.dispatch_page(Page::Agent(target), Destination::Forward)
    }

    fn move_history(&self, page: Page<'_>, going_back: bool) -> Result<BrowserState, String> {
        // WKWebView's URL-bar loadRequest omits entries from WebKit history.
        // Always re-navigate our validated per-tab record on both platforms.
        let destination = if going_back {
            Destination::Back
        } else {
            Destination::Forward
        };
        self.dispatch_page(page, destination)?;
        Ok(self.state())
    }

    fn dispatch_page(&self, page: Page<'_>, destination: Destination) -> Result<Receipt, String> {
        let dispatch = {
            let mut inner = lock_inner(&self.inner);
            let index = page.index(&inner)?;
            Dispatch::prepare(&mut inner.tabs[index], destination)?
        };
        dispatch.send(self)
    }

    /// Reload the active tab's page (same history entry).
    pub fn reload(&self) -> Result<BrowserState, String> {
        self.reload_in(None)
    }

    pub fn reload_in(&self, tab_id: Option<&str>) -> Result<BrowserState, String> {
        self.reload_page(Page::Tab(tab_id))
    }

    pub(crate) fn reload_bound(&self, target: &BrowserTarget) -> Result<Receipt, String> {
        self.dispatch_page(Page::Agent(target), Destination::Reload)
    }

    fn reload_page(&self, page: Page<'_>) -> Result<BrowserState, String> {
        self.dispatch_page(page, Destination::Reload)?;
        Ok(self.state())
    }

    /// Ask the native engine to stop the active load. Scripts may keep running.
    pub fn stop(&self) -> Result<BrowserState, String> {
        self.stop_in(None)
    }

    pub fn stop_in(&self, tab_id: Option<&str>) -> Result<BrowserState, String> {
        self.stop_page(Page::Tab(tab_id))
    }

    /// Give keyboard focus to the active tab's native page (used after the user
    /// submits the URL bar or presses a toolbar navigation button). Tools never
    /// call this, so agent-driven navigation cannot steal composer focus.
    fn focus(&self, page: Option<&BrowserSelectionPage>) -> Result<(), String> {
        let webview = {
            let inner = lock_inner(&self.inner);
            if !page.is_some_and(|expected| expected.focusable(&inner)) {
                return Ok(());
            }
            inner.active_tab().and_then(|tab| tab.webview.clone())
        };
        match webview {
            Some(webview) => webview
                .set_focus()
                .map_err(|error| format!("Could not focus the browser page: {error}")),
            None => Ok(()),
        }
    }

    /// Close every child webview and reset state (app exit). Idempotent.
    pub fn shutdown(&self) {
        let webviews = {
            let mut inner = lock_inner(&self.inner);
            inner.retired = true;
            let webviews: Vec<Webview> = inner
                .tabs
                .drain(..)
                .filter_map(|mut tab| tab.webview.take())
                .collect();
            inner.active = 0;
            inner.visible = false;
            inner.last_published = BrowserState::default();
            inner.last_navigations.clear();
            inner.last_viewport = None;
            webviews
        };
        for webview in webviews {
            location::close(webview);
        }
    }

    /// Test-only: seed a tab's url/title/loading so state projection can be
    /// tested without a native window. Never affects `webview`/`page_open`.
    #[cfg(test)]
    pub(crate) fn seed_tab_state_for_test(
        &self,
        tab_id: &str,
        url: &str,
        title: &str,
        loading: bool,
    ) {
        let mut inner = lock_inner(&self.inner);
        if let Some(index) = inner.tab_index(tab_id) {
            let tab = &mut inner.tabs[index];
            tab.state.url = url.to_owned();
            tab.state.title = title.to_owned();
            tab.state.loading = loading;
            tab.history.reset(url);
        }
    }
}

/// Validate a URL for the "open in external browser" action: only http/https
/// (no `about:blank`, no credentials, no public cleartext http) and the same
/// scheme/credential rules as the in-app browser.
pub fn validate_external_browser_url(raw: &str) -> Result<Url, BrowserUrlError> {
    let url = validate_browser_url(raw)?;
    match url.scheme() {
        "http" | "https" => Ok(url),
        scheme => Err(BrowserUrlError::UnsupportedScheme(scheme.to_owned())),
    }
}

/// Platform opener argv for a validated external URL (no shell involved). Kept
/// as a pure function so all three platforms' argv are unit-testable.
pub fn external_open_plan(url: &Url, linux: bool, windows: bool) -> (String, Vec<String>) {
    let target = url.as_str().to_owned();
    if windows {
        ("explorer".to_owned(), vec![target])
    } else if linux {
        ("xdg-open".to_owned(), vec![target])
    } else {
        ("open".to_owned(), vec![target])
    }
}

// ---------------------------------------------------------------------------
// Tauri commands (IPC surface used by the Browser panel)
// ---------------------------------------------------------------------------

/// Current browser state (called on panel mount / after reconnects).
#[tauri::command]
pub async fn browser_state(
    manager: State<'_, Arc<BrowserManager>>,
) -> Result<BrowserPanelState, String> {
    Ok(manager.panel_state())
}

/// Set the active tab's native webview logical-pixel frame and show/hide it.
/// The frontend owns visibility: `visible: false` whenever an HTML overlay
/// could cover the panel, the panel is closed, or the app left the workbench.
#[tauri::command]
pub async fn browser_set_bounds(
    manager: State<'_, Arc<BrowserManager>>,
    request: tauri::ipc::Request<'_>,
) -> Result<BrowserPanelState, String> {
    // Slot measurements are independent of tab-specific viewport changes.
    // Never accept a combined request that could also change visibility.
    const INVALID: &str = "Invalid browser bounds or viewport.";
    let tauri::ipc::InvokeBody::Json(fields) = request.body() else {
        return Err(INVALID.into());
    };
    let layout = viewport::Layout::deserialize(fields).map_err(|_| INVALID)?;
    let manager = Arc::clone(manager.inner());
    let app = manager.app.clone();
    let apply = move || {
        layout.apply(&manager)?;
        Ok(manager.panel_state())
    };
    match app {
        Some(handle) => frame::on_main(&handle, apply).await,
        None => apply(),
    }
}

/// Navigate the exact tab and document that owned the address bar. Invalid
/// URLs and stale navigation requests are rejected before any side effect.
#[tauri::command]
pub async fn browser_navigate(
    manager: State<'_, Arc<BrowserManager>>,
    url: String,
    owner: Option<BrowserControl>,
) -> Result<BrowserPanelState, String> {
    manager.toolbar_navigate(owner.as_ref(), &url)?;
    Ok(manager.panel_state())
}

#[tauri::command]
pub async fn browser_back(
    manager: State<'_, Arc<BrowserManager>>,
    owner: Option<BrowserControl>,
) -> Result<BrowserPanelState, String> {
    manager.toolbar_action(owner, ToolbarAction::Back).await
}

#[tauri::command]
pub async fn browser_forward(
    manager: State<'_, Arc<BrowserManager>>,
    owner: Option<BrowserControl>,
) -> Result<BrowserPanelState, String> {
    manager.toolbar_action(owner, ToolbarAction::Forward).await
}

#[tauri::command]
pub async fn browser_reload(
    manager: State<'_, Arc<BrowserManager>>,
    owner: Option<BrowserControl>,
) -> Result<BrowserPanelState, String> {
    manager.toolbar_action(owner, ToolbarAction::Reload).await
}

#[tauri::command]
pub async fn browser_stop(
    manager: State<'_, Arc<BrowserManager>>,
    owner: Option<BrowserControl>,
) -> Result<BrowserPanelState, String> {
    manager.toolbar_action(owner, ToolbarAction::Stop).await
}

/// Focus the active tab's native page (after user-driven URL-bar/toolbar
/// navigation or tab switching).
#[tauri::command]
pub async fn browser_focus(
    manager: State<'_, Arc<BrowserManager>>,
    page: Option<BrowserSelectionPage>,
) -> Result<(), String> {
    let manager = Arc::clone(manager.inner());
    let (Some(app), Some(page)) = (manager.app.clone(), page) else {
        // Older clients sent no identity. That cannot authorize a handoff.
        return Ok(());
    };
    // Validate at UI dispatch time. A hidden tab, a navigation, a focus
    // change to another window or a stalled UI must not redirect typing.
    let (send, receive) = tokio::sync::oneshot::channel();
    app.clone()
        .run_on_main_thread(move || {
            if send.is_closed() {
                return;
            }
            let focused = app
                .get_window("main")
                .is_some_and(|window| window.is_focused().unwrap_or(false));
            let result = if focused {
                manager.focus(Some(&page))
            } else {
                Ok(())
            };
            let _ = send.send(result);
        })
        .map_err(|error| format!("Could not focus the browser page: {error}"))?;
    match tokio::time::timeout(Duration::from_millis(500), receive).await {
        Ok(Ok(result)) => result,
        _ => Ok(()),
    }
}

/// Open the current page in the system default browser through a validated,
/// shell-free OS launcher (the scoped `openExternalUrl` helper only allows the
/// fixed GitHub/docs allowlist, which arbitrary pages must not widen).
#[tauri::command]
pub async fn browser_open_external(
    manager: State<'_, Arc<BrowserManager>>,
    owner: Option<BrowserControl>,
    url: Option<String>,
) -> Result<(), String> {
    // Legacy calls get a policy error or a request to retry with a live
    // page. Never accept their standalone URL as a destination.
    if let Some(raw) = url {
        validate_external_browser_url(&raw)
            .map_err(|_| "Only https:// or local http:// pages can open externally.")?;
        return Err("Open the current page from the Browser panel.".to_owned());
    }
    manager.inner().open_external_page(owner).await
}

/// Open a new browser tab (blank when `url` is omitted) and make it active.
#[tauri::command]
pub async fn browser_tabs_open(
    manager: State<'_, Arc<BrowserManager>>,
    url: Option<String>,
    owner: Option<BrowserControl>,
    only_if_empty: Option<bool>,
) -> Result<BrowserPanelState, String> {
    manager.open_panel_tab(url.as_deref(), owner.as_ref(), only_if_empty == Some(true))
}

/// Make an existing tab active (its hidden webview is shown, the previous
/// active tab's webview is hidden; page state is preserved).
#[tauri::command]
pub async fn browser_tabs_focus(
    manager: State<'_, Arc<BrowserManager>>,
    tab_id: String,
    owner: Option<BrowserControl>,
    suggested_at: Option<u64>,
) -> Result<BrowserPanelState, String> {
    if let Some(sequence) = suggested_at {
        manager.focus_suggested_tab(tab_id, owner, sequence).await?;
    } else {
        manager.focus_tab_guarded(&tab_id, owner.as_ref())?;
    }
    Ok(manager.panel_state())
}

/// Close a tab (destroys its webview). Closing the active tab selects its right
/// neighbour (or the previous tab); closing the last tab leaves a fresh blank
/// tab so the panel stays open.
#[tauri::command]
pub async fn browser_tabs_close(
    manager: State<'_, Arc<BrowserManager>>,
    tab_id: String,
    owner: Option<BrowserControl>,
) -> Result<BrowserPanelState, String> {
    manager.close_tab_guarded(&tab_id, owner.as_ref())?;
    Ok(manager.panel_state())
}

/// Destroy every browser tab/webview (leaving the workbench, workspace switch,
/// or an explicit reset). Idempotent.
#[tauri::command]
pub async fn browser_close_all(
    manager: State<'_, Arc<BrowserManager>>,
) -> Result<BrowserPanelState, String> {
    manager.close_all();
    Ok(manager.panel_state())
}

/// T53: in-page find over the active tab's visible text. `step` is `new`
/// (default), `next` or `prev`; returns the match count and 1-based current
/// index. An exact page and request are required before highlighting.
#[tauri::command]
pub async fn browser_find(
    manager: State<'_, Arc<BrowserManager>>,
    query: String,
    step: Option<String>,
    owner: Option<BrowserFindRequest>,
) -> Result<BrowserFindResult, String> {
    manager.find_in_page(&query, step.as_deref(), owner).await
}

/// T53: clear the in-page find highlight/selection and find cursor (closing the
/// find bar, navigating, switching tabs). No-op without a page.
#[tauri::command]
pub async fn browser_find_clear(
    manager: State<'_, Arc<BrowserManager>>,
    owner: Option<BrowserFindRequest>,
) -> Result<(), String> {
    manager.clear_find(owner)
}

/// T53: zoom the active tab's page natively (`in` / `out` / `reset`; browser
/// style steps 50%..=200%). Returns the updated state including `zoom`.
#[tauri::command]
pub async fn browser_zoom(
    manager: State<'_, Arc<BrowserManager>>,
    action: String,
    owner: Option<BrowserControl>,
) -> Result<BrowserPanelState, String> {
    manager
        .toolbar_action(owner, ToolbarAction::Zoom(action))
        .await
}

/// Attach a site reference without reading page content, taking focus,
/// changing navigation or exposing the full address in a chat.
#[tauri::command]
pub async fn browser_page_reference(
    manager: State<'_, Arc<BrowserManager>>,
    owner: BrowserControl,
) -> Result<BrowserPageReference, String> {
    let inner = lock_inner(&manager.inner);
    resolve_page_index(&inner, None)?;
    owner.page_reference(&inner)
}

/// T53: read the active page's selected text (window.getSelection) plus its
/// URL/title for the "Quote selection" composer card.
#[tauri::command]
pub async fn browser_selection(
    manager: State<'_, Arc<BrowserManager>>,
    page: Option<BrowserSelectionPage>,
) -> Result<BrowserSelection, String> {
    match page {
        Some(page) => manager.read_selection_for(Some(page)).await,
        None => manager.read_selection().await,
    }
}

/// T53: clear the active page's text selection (after a quote capture).
#[tauri::command]
pub async fn browser_clear_selection(
    manager: State<'_, Arc<BrowserManager>>,
    page: Option<BrowserSelectionPage>,
    capture: Option<Uuid>,
) -> Result<(), String> {
    manager.clear_selection_for(page.as_ref(), capture)
}

/// T76: read (or clear) the active tab's bounded console diagnostics for the
/// Browser dock. `clear: true` empties the console ring buffer and returns the
/// removed count; `limit` is 1..=400 (default 100); `level` filters one of
/// `log|info|warn|error|debug|exception` (`all`/omitted = all). Entry text,
/// sources, stacks and URLs are already sanitized/bounded by the host parser.
#[tauri::command]
pub async fn browser_console(
    manager: State<'_, Arc<BrowserManager>>,
    tab_id: Option<String>,
    clear: Option<bool>,
    limit: Option<i64>,
    level: Option<String>,
    owner: Option<BrowserControl>,
) -> Result<ConsoleDiagnostics, String> {
    let query = ConsoleQuery::new(clear, limit, level.as_deref())?;
    let target = manager.diagnostics_target(tab_id.as_deref(), owner)?;
    manager
        .console_diagnostics_reviewed(&target, &query)
        .await
        .map_err(diagnostics_command_error)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NetworkRead {
    owner: Option<BrowserControl>,
    tab_id: Option<String>,
    clear: Option<bool>,
    limit: Option<i64>,
    failed_only: Option<bool>,
    include_bodies: Option<bool>,
    max_body_chars: Option<i64>,
}

/// T76/T88: read (or clear) the active tab's bounded network diagnostics for
/// the Browser dock. `clear: true` empties the network ring buffer; `limit` is
/// 1..=250 (default 100); `failedOnly: true` keeps only settled failed requests
/// (network error/timeout or non-2xx), never pending ones. `includeBodies: true`
/// opts into the sanitized, redacted, bounded response-body snippet fields
/// (default false — the T76 payload shape is unchanged); `maxBodyChars` caps
/// each snippet at 1..=2000 chars (default 2000).
#[tauri::command]
pub async fn browser_network(
    manager: State<'_, Arc<BrowserManager>>,
    request: tauri::ipc::Request<'_>,
) -> Result<NetworkDiagnostics, String> {
    const INVALID: &str =
        "Network diagnostics options contain an invalid type or unsupported field.";
    let tauri::ipc::InvokeBody::Json(fields) = request.body() else {
        return Err(INVALID.into());
    };
    let input = NetworkRead::deserialize(fields).map_err(|_| INVALID)?;
    let query = NetworkQuery::new(
        input.clear,
        input.limit,
        input.failed_only,
        input.include_bodies,
        input.max_body_chars,
    )?;
    let target = manager.diagnostics_target(input.tab_id.as_deref(), input.owner)?;
    manager
        .network_diagnostics_reviewed(&target, &query)
        .await
        .map_err(diagnostics_command_error)
}

/// T88: the full-ring network query used for HAR exports: all 250 entries,
/// no failed-only filter, body snippets included (already host-redacted and
/// bounded by the diagnostics parser).
fn har_network_query() -> Result<NetworkQuery, String> {
    NetworkQuery::new(
        Some(false),
        Some(MAX_NETWORK_ENTRIES as i64),
        Some(false),
        Some(true),
        None,
    )
}

/// T88: materialize a deterministic HAR 1.2 document for the active tab's
/// captured network requests (optional `tabId`). Entries include the current
/// ring (up to 250), body snippets only where captured, and failed requests
/// with `status: 0` + `_error`; no request headers/cookies/bodies and only a
/// re-validated `content-type` response header are exported. Used by
/// **Copy HAR**; the same JSON is written by [`export_browser_har`].
#[tauri::command]
pub async fn browser_har(
    manager: State<'_, Arc<BrowserManager>>,
    tab_id: Option<String>,
    owner: Option<BrowserControl>,
) -> Result<String, String> {
    let target = manager.diagnostics_target(tab_id.as_deref(), owner)?;
    build_reviewed_har(&manager, &target).await
}

async fn build_reviewed_har(
    manager: &BrowserManager,
    target: &BrowserTarget,
) -> Result<String, String> {
    let diag = manager
        .network_diagnostics_reviewed(target, &har_network_query()?)
        .await
        .map_err(diagnostics_command_error)?;
    if diag.entries.is_empty() {
        return Err("No network activity to export yet.".to_owned());
    }
    let json = har_json(&diag, env!("CARGO_PKG_VERSION"))?;
    manager
        .confirm_document(target)
        .map_err(diagnostics_command_error)?;
    Ok(json)
}

/// T88: build the current tab's HAR 1.2 document and atomically write it to
/// the `.har` path chosen in the native save dialog. The path must be
/// absolute, name a file (`.har` appended when omitted; other extensions
/// rejected) and live in an existing directory; the payload is validated as
/// HAR 1.2, size-capped and written through a same-directory temp file +
/// fsync + rename. Resolves with the final absolute path.
#[tauri::command]
pub async fn export_browser_har(
    manager: State<'_, Arc<BrowserManager>>,
    path: String,
    tab_id: Option<String>,
    owner: Option<BrowserControl>,
) -> Result<String, String> {
    let target = manager.diagnostics_target(tab_id.as_deref(), owner)?;
    let json = build_reviewed_har(&manager, &target).await?;
    let saved = write_har_file_guarded(&path, &json, || {
        let inner = lock_inner(&manager.inner);
        target.verify(&inner, true)?;
        Ok(inner)
    })?;
    Ok(saved.to_string_lossy().into_owned())
}

/// T95: list managed browser downloads, newest first. Manager-level (not
/// per-tab): the history survives tab switches, tab close and `browser_close_all`
/// and is in memory only. Entries carry a sanitized/redacted URL and a managed
/// destination path; history is capped at 100 entries (`max_entries`).
#[tauri::command]
pub async fn browser_downloads(
    manager: State<'_, Arc<BrowserManager>>,
) -> Result<BrowserDownloads, String> {
    Ok(manager.downloads())
}

/// T95: clear finished download history (completed + failed entries) and return
/// the updated snapshot. Files are never deleted; in-flight downloads keep
/// running (there is no platform cancel hook) and stay listed.
#[tauri::command]
pub async fn clear_browser_downloads(
    manager: State<'_, Arc<BrowserManager>>,
) -> Result<BrowserDownloads, String> {
    Ok(manager.clear_downloads())
}

/// T95: open a completed managed download with the OS default handler. Only an
/// entry id is accepted (never a path); the host re-verifies that the file is a
/// regular file directly inside `~/Downloads/TruongCode/` (no symlinks) before
/// launching a shell-free argv. User-triggered only — nothing is auto-opened.
#[tauri::command]
pub async fn open_browser_download(
    manager: State<'_, Arc<BrowserManager>>,
    id: String,
) -> Result<(), String> {
    manager.open_download(&id)
}

/// T95: reveal a completed managed download in the system file manager (Finder
/// `open -R` / Windows Shell item ID / `xdg-open` the containing folder). Same
/// id-only containment guard as [`open_browser_download`].
#[tauri::command]
pub async fn reveal_browser_download(
    manager: State<'_, Arc<BrowserManager>>,
    id: String,
) -> Result<Option<crate::open_in::LaunchNotice>, String> {
    let manager = Arc::clone(&manager);
    tokio::task::spawn_blocking(move || manager.reveal_download(&id))
        .await
        .map_err(|_| "Could not reveal the download.".to_owned())?
}

/// T76: command-facing diagnostics error text. No page is a calm "open a page
/// first" message (not an internal failure); unknown tabs/limits keep their
/// clean validation text.
fn diagnostics_command_error(error: BrowserToolError) -> String {
    match error {
        BrowserToolError::NoPage => {
            "No page is loaded. Open a page in the Browser tab first.".to_owned()
        }
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Browser tools bridge helpers
// ---------------------------------------------------------------------------

/// Error type used by the agent browser tools (kept here so the tool layer
/// does not need to know about Tauri internals).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserToolError {
    /// No page is open in the in-app browser.
    NoPage,
    /// A tool argument was missing or malformed (or an unknown tab id).
    InvalidInput(String),
    /// A script/snapshot/find operation timed out waiting for the page.
    Timeout,
    /// The page is not available for another reason (closed, blocked, …).
    Unavailable(String),
}

impl fmt::Display for BrowserToolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPage => write!(formatter, "Open the Browser panel first. {NO_PAGE_ERROR}"),
            Self::InvalidInput(detail) => write!(formatter, "{detail}"),
            Self::Timeout => write!(formatter, "The page did not respond in time."),
            Self::Unavailable(detail) => write!(formatter, "{detail}"),
        }
    }
}

impl std::error::Error for BrowserToolError {}

/// Maximum time a page script may take before the tool gives up.
pub const BROWSER_EVAL_TIMEOUT: Duration = Duration::from_secs(15);

impl BrowserManager {
    /// Evaluate `script` in the tab's page (`tab_id` or the active tab) and
    /// return its JSON result.
    ///
    /// Used by `browser_snapshot`, `browser_find`, `browser_evaluate`,
    /// `browser_click`, `browser_fill`, `browser_press` and `browser_scroll`.
    /// The script is authored by this crate or passed through a node-only
    /// expression; page content is never concatenated into code.
    pub async fn eval_json_in(
        &self,
        tab_id: Option<&str>,
        script: &str,
    ) -> Result<Value, BrowserToolError> {
        self.eval_document(tab_id, None, script).await
    }

    pub(crate) async fn eval_reviewed(
        &self,
        target: &BrowserTarget,
        script: &str,
    ) -> Result<Value, BrowserToolError> {
        self.eval_document(target.id(), Some(target), script).await
    }

    async fn eval_document(
        &self,
        tab_id: Option<&str>,
        expected: Option<&BrowserTarget>,
        script: &str,
    ) -> Result<Value, BrowserToolError> {
        let webview = {
            let inner = lock_inner(&self.inner);
            if let Some(expected) = expected {
                expected
                    .verify(&inner, false)
                    .map_err(BrowserToolError::InvalidInput)?;
            }
            match resolve_page_index(&inner, tab_id) {
                Ok(index) => inner.tabs[index]
                    .webview
                    .clone()
                    .ok_or(BrowserToolError::NoPage),
                Err(error) => Err(if error == NO_PAGE_ERROR {
                    BrowserToolError::NoPage
                } else {
                    BrowserToolError::InvalidInput(error)
                }),
            }
        }?;
        let (sender, receiver) = tokio::sync::oneshot::channel::<String>();
        let sender = std::sync::Mutex::new(Some(sender));
        let toolbar = expected.and_then(|target| target.toolbar.clone());
        let on_main = toolbar.is_some();
        let shared = Arc::clone(&self.inner);
        let script = script.to_owned();
        let dispatch = move || {
            if let Some(owner) = toolbar {
                // Resolve the actual native URL before locking. A clear must
                // not be dispatched to a new page while the UI thread is busy.
                let actual = webview
                    .url()
                    .map_err(|_| "Could not check the current page.")?;
                owner.verify_diagnostics(&lock_inner(&shared), Some(&actual))?;
            }
            webview
                .eval_with_callback(script, move |raw| {
                    if let Ok(mut guard) = sender.lock() {
                        if let Some(sender) = guard.take() {
                            let _ = sender.send(raw);
                        }
                    }
                })
                .map_err(|_| "Could not run the page script.".to_owned())
        };
        match &self.app {
            Some(app) if on_main => frame::on_main(app, dispatch).await,
            _ => dispatch(),
        }
        .map_err(BrowserToolError::Unavailable)?;
        match tokio::time::timeout(BROWSER_EVAL_TIMEOUT, receiver).await {
            Ok(Ok(raw)) => parse_eval_value(&raw).ok_or_else(|| {
                BrowserToolError::Unavailable(
                    "The page returned a value that could not be read as JSON.".to_owned(),
                )
            }),
            Ok(Err(_)) => Err(BrowserToolError::Unavailable(
                "The page closed before answering the script.".to_owned(),
            )),
            Err(_) => Err(BrowserToolError::Timeout),
        }
    }

    /// T76: read (or clear) one tab's bounded console diagnostics. `tab_id`
    /// defaults to the active tab. Runs the constant `window.__tcDiag.read({…})`
    /// bridge in the page and re-validates, re-redacts and bounds the payload
    /// in [`parse_console_diagnostics`] — page data is never trusted.
    ///
    /// Clean errors: no page / no tabs → [`BrowserToolError::NoPage`]; unknown
    /// tab → [`BrowserToolError::InvalidInput`] (unknown-tab text); a page that
    /// closed or timed out → the matching typed error.
    pub async fn console_diagnostics_in(
        &self,
        tab_id: Option<&str>,
        query: &ConsoleQuery,
    ) -> Result<ConsoleDiagnostics, BrowserToolError> {
        let target = self.review_target(tab_id);
        self.confirm_target(&target, true)?;
        self.console_diagnostics_reviewed(&target, query).await
    }

    pub(crate) async fn console_diagnostics_reviewed(
        &self,
        target: &BrowserTarget,
        query: &ConsoleQuery,
    ) -> Result<ConsoleDiagnostics, BrowserToolError> {
        let value = self
            .eval_reviewed(target, &console_read_script(query))
            .await?;
        let mut result = parse_console_diagnostics(&value, target.id().unwrap_or_default(), query);
        if result.url.is_empty() {
            let state = self.tool_state(target.id())?;
            result.url = sanitize_url(&state.url);
            result.title = metadata_text(&state.title, MAX_TITLE_CHARS);
        }
        self.confirm_document(target)?;
        Ok(result)
    }

    /// T76: read (or clear) one tab's bounded network diagnostics. Same bridge,
    /// trust model and clean errors as [`Self::console_diagnostics_in`].
    pub async fn network_diagnostics_in(
        &self,
        tab_id: Option<&str>,
        query: &NetworkQuery,
    ) -> Result<NetworkDiagnostics, BrowserToolError> {
        let target = self.review_target(tab_id);
        self.confirm_target(&target, true)?;
        self.network_diagnostics_reviewed(&target, query).await
    }

    pub(crate) async fn network_diagnostics_reviewed(
        &self,
        target: &BrowserTarget,
        query: &NetworkQuery,
    ) -> Result<NetworkDiagnostics, BrowserToolError> {
        let value = self
            .eval_reviewed(target, &network_read_script(query))
            .await?;
        let mut result = parse_network_diagnostics(&value, target.id().unwrap_or_default(), query);
        if result.url.is_empty() {
            let state = self.tool_state(target.id())?;
            result.url = sanitize_url(&state.url);
            result.title = metadata_text(&state.title, MAX_TITLE_CHARS);
        }
        self.confirm_document(target)?;
        Ok(result)
    }

    /// Internal (non-command) navigation used by agent tools; returns the state
    /// or a typed tool error. On success it asks the frontend to show the
    /// Browser panel (tool-driven pages must be visible to the user). When
    /// `tab_id` is omitted the active tab is used (a blank tab is created when
    /// none exist); an explicit tab id must exist.
    pub fn tool_navigate_in(
        &self,
        tab_id: Option<&str>,
        raw: &str,
    ) -> Result<BrowserState, BrowserToolError> {
        match validate_browser_url(raw) {
            Ok(_) => match self.navigate_in(tab_id, raw) {
                Ok(state) => {
                    self.emit_show_panel();
                    Ok(state)
                }
                Err(error) => Err(if error == NO_WINDOW_ERROR {
                    BrowserToolError::Unavailable(error)
                } else {
                    BrowserToolError::InvalidInput(error)
                }),
            },
            Err(error) => Err(BrowserToolError::InvalidInput(error.to_string())),
        }
    }

    /// Navigate the active tab (T38-compatible wrapper).
    pub fn tool_navigate(&self, raw: &str) -> Result<BrowserState, BrowserToolError> {
        self.tool_navigate_in(None, raw)
    }

    pub(crate) fn tool_navigate_bound(
        &self,
        expected: &BrowserTarget,
        raw: &str,
    ) -> Result<Receipt, BrowserToolError> {
        self.tool_show_tab(self.navigate_bound(
            expected.id(),
            raw,
            Some(Navigation::Agent(expected)),
        ))
    }

    fn tool_show_tab(&self, result: Result<Receipt, String>) -> Result<Receipt, BrowserToolError> {
        match result {
            Ok(id) => {
                self.emit_show_panel();
                Ok(id)
            }
            Err(error) if error == NO_WINDOW_ERROR => Err(BrowserToolError::Unavailable(error)),
            Err(error) => Err(BrowserToolError::InvalidInput(error)),
        }
    }

    pub(crate) fn tool_open_tab_id(&self, url: Option<&str>) -> Result<Receipt, BrowserToolError> {
        self.tool_show_tab(self.open_tab_guarded(url, None))
    }

    /// Open a tab from the agent tool (validates the optional URL first) and
    /// show the Browser panel.
    pub fn tool_open_tab(&self, url: Option<&str>) -> Result<BrowserState, BrowserToolError> {
        self.tool_open_tab_id(url)?;
        Ok(self.state())
    }

    /// Focus a tab from the agent tool and show the Browser panel.
    pub fn tool_focus_tab(&self, tab_id: &str) -> Result<BrowserState, BrowserToolError> {
        match self.focus_tab(tab_id) {
            Ok(state) => {
                self.emit_show_panel();
                Ok(state)
            }
            Err(error) => Err(BrowserToolError::InvalidInput(error)),
        }
    }

    /// Close a tab from the agent tool (unknown ids are clean input errors).
    pub fn tool_close_tab(&self, tab_id: &str) -> Result<BrowserState, BrowserToolError> {
        self.close_tab(tab_id)
            .map_err(BrowserToolError::InvalidInput)
    }

    /// Wait until the tab's page finishes loading or `timeout` elapses. Returns
    /// the latest browser state; `Ok(state)` even on timeout (tools report
    /// `loading`). Closed/unknown tabs are treated as not loading.
    pub async fn wait_for_idle_in(&self, tab_id: Option<&str>, timeout: Duration) -> BrowserState {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            {
                let inner = lock_inner(&self.inner);
                let loading = inner
                    .target_tab(tab_id)
                    .is_some_and(|tab| tab.state.loading);
                if !loading || tokio::time::Instant::now() >= deadline {
                    return inner.snapshot_for(tab_id);
                }
            }
            tokio::time::sleep_until(
                deadline.min(tokio::time::Instant::now() + Duration::from_millis(50)),
            )
            .await;
        }
    }

    /// Wait for the active tab to finish loading (T38-compatible wrapper).
    pub async fn wait_for_idle(&self, timeout: Duration) -> BrowserState {
        self.wait_for_idle_in(None, timeout).await
    }

    /// T80 — current logical-pixel view size for the screenshot planner.
    ///
    /// Resolves `tab_id` (active tab by default) to a page with a native
    /// webview and returns the frontend-measured bounds. A 1×1 default means the
    /// Browser panel has never been laid out; the planner converts CSS pixels
    /// to view points only after the panel is measurable.
    pub fn screenshot_bounds_in(
        &self,
        tab_id: Option<&str>,
    ) -> Result<(f64, f64), BrowserToolError> {
        let inner = lock_inner(&self.inner);
        let index = resolve_page_index(&inner, tab_id).map_err(|error| {
            if error == NO_PAGE_ERROR {
                BrowserToolError::NoPage
            } else {
                BrowserToolError::InvalidInput(error)
            }
        })?;
        if inner.tabs[index].webview.is_none() {
            return Err(BrowserToolError::NoPage);
        }
        let bounds = inner.page_bounds(index);
        if bounds.w < 2 || bounds.h < 2 {
            return Err(BrowserToolError::Unavailable(
                "The browser view has not been laid out yet — open the Browser panel and try again."
                    .to_owned(),
            ));
        }
        Ok((f64::from(bounds.w), f64::from(bounds.h)))
    }

    /// Wait briefly for a still-loading page, then resolve the target page's
    /// native webview and measured bounds. A page that is still loading after
    /// the short grace period is refused cleanly instead of captured
    /// half-rendered.
    #[cfg(any(windows, target_os = "macos"))]
    async fn ready_screenshot_target(
        &self,
        target: &BrowserTarget,
        timeout: Duration,
    ) -> Result<(Webview, BrowserBounds), BrowserToolError> {
        let tab_id = target.id();
        let settle = timeout.min(Duration::from_millis(1_500));
        let state = self.wait_for_idle_in(tab_id, settle).await;
        if state.loading {
            return Err(BrowserToolError::InvalidInput(
                "The page is still loading. Wait for it to finish, then take the screenshot again."
                    .to_owned(),
            ));
        }
        let (webview, bounds) = {
            let inner = lock_inner(&self.inner);
            target
                .verify(&inner, false)
                .map_err(BrowserToolError::InvalidInput)?;
            let index = resolve_page_index(&inner, tab_id).map_err(|error| {
                if error == NO_PAGE_ERROR {
                    BrowserToolError::NoPage
                } else {
                    BrowserToolError::InvalidInput(error)
                }
            })?;
            let webview = inner.tabs[index]
                .webview
                .clone()
                .ok_or(BrowserToolError::NoPage)?;
            (webview, inner.page_bounds(index))
        };
        if bounds.w < 2 || bounds.h < 2 {
            return Err(BrowserToolError::Unavailable(
                "The browser view has not been laid out yet — open the Browser panel and try again."
                    .to_owned(),
            ));
        }
        Ok((webview, bounds))
    }

    #[cfg(windows)]
    async fn webview2_snapshot(
        &self,
        target: &BrowserTarget,
        clip: Option<crate::browser_snapshot::SnapshotClip>,
        full: bool,
        timeout: Duration,
    ) -> Result<crate::browser_snapshot::BrowserScreenshot, BrowserToolError> {
        let (view, bounds) = self.ready_screenshot_target(target, timeout).await?;
        let size = (f64::from(bounds.w), f64::from(bounds.h));
        tokio::time::timeout(timeout, webview2_capture::capture(&view, size, clip, full))
            .await
            .map_err(|_| BrowserToolError::Timeout)?
            .map_err(BrowserToolError::Unavailable)
    }

    /// Run one native snapshot on `webview` and await the oneshot result with
    /// `timeout`. macOS WebKit path.
    #[cfg(target_os = "macos")]
    async fn native_snapshot(
        &self,
        webview: &Webview,
        snapshot_width_points: Option<f64>,
        clip: Option<crate::browser_snapshot::SnapshotClip>,
        timeout: Duration,
    ) -> Result<crate::browser_snapshot::BrowserScreenshot, BrowserToolError> {
        use crate::browser_snapshot::{start_snapshot, BrowserScreenshot};
        let (sender, receiver) =
            tokio::sync::oneshot::channel::<Result<BrowserScreenshot, String>>();
        let webview = webview.clone();
        webview
            .with_webview(move |platform| {
                start_snapshot(platform.inner(), snapshot_width_points, clip, sender);
            })
            .map_err(|error| {
                BrowserToolError::Unavailable(format!(
                    "Could not access the browser view for a screenshot: {error}"
                ))
            })?;
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(Ok(screenshot))) => Ok(screenshot),
            Ok(Ok(Err(message))) => Err(BrowserToolError::Unavailable(message)),
            Ok(Err(_)) => Err(BrowserToolError::Unavailable(
                "The browser snapshot was cancelled before it finished.".to_owned(),
            )),
            Err(_) => Err(BrowserToolError::Timeout),
        }
    }
}

impl BrowserCapture<'_> {
    /// Capture the reviewed tab as a native PNG screenshot.
    ///
    /// macOS only: the tab's `WKWebView` is asked for a snapshot through
    /// `crate::browser_snapshot::start_snapshot` from inside
    /// `Webview::with_webview` (main thread). The image is encoded to PNG in
    /// the completion handler and delivered over a oneshot channel; the whole
    /// operation is bounded by `timeout` and by
    /// [`crate::browser_snapshot::MAX_SCREENSHOT_BYTES`]. This is the unchanged
    /// T75 viewport capture and the default `browser_screenshot` mode.
    ///
    /// Clean errors: unknown/blank tab (`InvalidInput`/`NoPage`), a page that
    /// is still loading after a short settle wait, a native snapshot error or
    /// timeout, or unsupported host. Windows uses the bound WebView2 controller.
    pub(crate) async fn screenshot_in(
        &mut self,
        timeout: Duration,
    ) -> Result<crate::browser_snapshot::BrowserScreenshot, BrowserToolError> {
        #[cfg(windows)]
        {
            self.manager
                .webview2_snapshot(self.target, None, false, timeout)
                .await
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = timeout;
            Err(BrowserToolError::Unavailable(
                crate::browser_snapshot::UNSUPPORTED_CAPTURE_MESSAGE.to_owned(),
            ))
        }
        #[cfg(target_os = "macos")]
        {
            let (webview, bounds) = self
                .manager
                .ready_screenshot_target(self.target, timeout)
                .await?;
            let snapshot_width = (f64::from(bounds.w)
                > crate::browser_snapshot::MAX_SNAPSHOT_WIDTH_POINTS)
                .then_some(crate::browser_snapshot::MAX_SNAPSHOT_WIDTH_POINTS);
            self.manager
                .native_snapshot(&webview, snapshot_width, None, timeout)
                .await
        }
    }

    /// T80 — capture one view-coordinate rectangle (an element box or a
    /// viewport region) with `WKSnapshotConfiguration.rect`.
    ///
    /// The planner in [`crate::browser_screenshot`] already scrolled the target
    /// into view and converted CSS pixels to view points; `clip` is validated
    /// again by `crate::browser_snapshot::start_snapshot` before it reaches
    /// WebKit. `snapshot_width_points` is `Some(1024)` only when the clip is
    /// wider than the 1024 pt cap (output is scaled down, never up).
    pub(crate) async fn screenshot_clip_in(
        &mut self,
        clip: crate::browser_snapshot::SnapshotClip,
        snapshot_width_points: Option<f64>,
        timeout: Duration,
    ) -> Result<crate::browser_snapshot::BrowserScreenshot, BrowserToolError> {
        #[cfg(windows)]
        {
            let _ = snapshot_width_points;
            self.manager
                .webview2_snapshot(self.target, Some(clip), false, timeout)
                .await
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (clip, snapshot_width_points, timeout);
            Err(BrowserToolError::Unavailable(
                crate::browser_snapshot::UNSUPPORTED_CAPTURE_MESSAGE.to_owned(),
            ))
        }
        #[cfg(target_os = "macos")]
        {
            let (webview, _bounds) = self
                .manager
                .ready_screenshot_target(self.target, timeout)
                .await?;
            self.manager
                .native_snapshot(&webview, snapshot_width_points, Some(clip), timeout)
                .await
        }
    }

    /// T80 — full-page capture by temporarily resizing the target tab's native
    /// webview to the measured content height (viewport width kept), taking one
    /// native snapshot, then restoring the measured bounds/position and the
    /// original scroll offset.
    ///
    /// The page is never resized in the DOM and no page JavaScript scrolls it:
    /// WebKit lays the document out at the taller viewport and the native
    /// snapshot includes every offscreen section. `height_points` is bounded by
    /// [`crate::browser_screenshot::MAX_FULL_PAGE_HEIGHT_POINTS`] (defense in
    /// depth; the planner only routes pages ≤ 6000 CSS px here — taller pages
    /// use [`Self::screenshot_tiled_full_page_in`]). Restoration runs
    /// even when the snapshot errors or times out; `sync_webviews` re-applies the
    /// manager's frame afterwards.
    pub(crate) async fn screenshot_full_page_in(
        &mut self,
        height_points: f64,
        snapshot_width_points: Option<f64>,
        restore_scroll: (f64, f64),
        timeout: Duration,
    ) -> Result<crate::browser_snapshot::BrowserScreenshot, BrowserToolError> {
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (
                height_points,
                snapshot_width_points,
                restore_scroll,
                timeout,
            );
            Err(BrowserToolError::Unavailable(
                crate::browser_snapshot::UNSUPPORTED_CAPTURE_MESSAGE.to_owned(),
            ))
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            if !height_points.is_finite()
                || !(1.0..=crate::browser_screenshot::MAX_FULL_PAGE_HEIGHT_POINTS + 0.5)
                    .contains(&height_points)
            {
                return Err(BrowserToolError::InvalidInput(
                    crate::browser_screenshot::FULL_PAGE_TOO_TALL_ERROR.to_owned(),
                ));
            }
            #[cfg(windows)]
            {
                let _ = (snapshot_width_points, restore_scroll);
                self.manager
                    .webview2_snapshot(self.target, None, true, timeout)
                    .await
            }
            #[cfg(target_os = "macos")]
            {
                let (webview, bounds) = self
                    .manager
                    .ready_screenshot_target(self.target, timeout)
                    .await?;
                self.arm(Some(restore_scroll)).await?;
                self.resize(f64::from(bounds.w), height_points).await?;
                tokio::time::sleep(Duration::from_millis(120)).await;
                self.manager.confirm_document(self.target)?;
                self.manager
                    .native_snapshot(&webview, snapshot_width_points, None, timeout)
                    .await
            }
        }
    }

    /// T106 — tiled full-page capture for pages taller than 6000 CSS px.
    ///
    /// Each [`crate::browser_screenshot::TileSpan`] is captured by resizing
    /// the target tab's native webview to `(width_points, view_height_css ×
    /// view_scale_y)` points, scrolling it to the tile's CSS document offset
    /// (horizontal scroll reset to 0 so a horizontally scrolled page still
    /// captures from the document's left edge), waiting a short settle plus a
    /// bounded wait for images that are loading in the tile, and taking one
    /// native snapshot. The tile PNGs are stitched on the main thread by
    /// `crate::browser_snapshot::stitch_full_page_tiles` using the pure
    /// [`crate::browser_screenshot::plan_stitch`] seam plan.
    ///
    /// The capture guard suspends frame sync for the tab and restores
    /// the latest stored bounds/position, the original scroll offset and
    /// `sync_webviews` on **every** exit path (success, error, timeout,
    /// cancellation). `capture` serializes overlapping screenshot calls.
    pub(crate) async fn screenshot_tiled_full_page_in(
        &mut self,
        request: crate::browser_screenshot::TiledFullPageRequest,
        timeout: Duration,
    ) -> Result<crate::browser_snapshot::BrowserScreenshot, BrowserToolError> {
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (request, timeout);
            Err(BrowserToolError::Unavailable(
                crate::browser_snapshot::UNSUPPORTED_CAPTURE_MESSAGE.to_owned(),
            ))
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            #[cfg(target_os = "macos")]
            use crate::browser_screenshot::format_css;
            use crate::browser_screenshot::{
                FULL_PAGE_TOO_TALL_ERROR, MAX_FULL_PAGE_HEIGHT_CSS, MAX_FULL_PAGE_HEIGHT_POINTS,
                MAX_FULL_PAGE_TILES,
            };
            let crate::browser_screenshot::TiledFullPageRequest {
                tiles,
                width_points,
                view_scale_y,
                snapshot_width_points,
                restore_scroll,
            } = request;
            // Validate the tile request before touching the native view.
            if tiles.is_empty()
                || tiles.len() > MAX_FULL_PAGE_TILES
                || !width_points.is_finite()
                || width_points < 1.0
                || !view_scale_y.is_finite()
                || !(0.05..=8.0).contains(&view_scale_y)
            {
                return Err(BrowserToolError::InvalidInput(
                    "The full-page tile request is invalid.".to_owned(),
                ));
            }
            for tile in &tiles {
                if !tile.top_css.is_finite()
                    || tile.top_css < 0.0
                    || !tile.view_height_css.is_finite()
                    || tile.view_height_css <= 0.0
                    || tile.view_height_css > MAX_FULL_PAGE_HEIGHT_POINTS
                    || tile.top_css + tile.view_height_css > MAX_FULL_PAGE_HEIGHT_CSS + 2.0
                {
                    return Err(BrowserToolError::InvalidInput(
                        FULL_PAGE_TOO_TALL_ERROR.to_owned(),
                    ));
                }
            }
            #[cfg(windows)]
            {
                let _ = (
                    tiles,
                    width_points,
                    view_scale_y,
                    snapshot_width_points,
                    restore_scroll,
                );
                self.manager
                    .webview2_snapshot(self.target, None, true, timeout)
                    .await
            }
            #[cfg(target_os = "macos")]
            {
                let (webview, _) = self
                    .manager
                    .ready_screenshot_target(self.target, timeout)
                    .await?;
                self.arm(Some(restore_scroll)).await?;
                let deadline = tokio::time::Instant::now() + TILED_FULL_PAGE_TIMEOUT;
                let mut captured = Vec::with_capacity(tiles.len());
                let mut measured_view_heights: Vec<f64> = Vec::with_capacity(tiles.len());
                let mut measured_tops: Vec<f64> = Vec::with_capacity(tiles.len());
                for (index, tile) in tiles.iter().enumerate() {
                    let view_height_points = tile.view_height_css * view_scale_y;
                    if !view_height_points.is_finite()
                        || view_height_points <= 0.0
                        || view_height_points > MAX_FULL_PAGE_HEIGHT_POINTS + 0.5
                    {
                        return Err(BrowserToolError::InvalidInput(
                            FULL_PAGE_TOO_TALL_ERROR.to_owned(),
                        ));
                    }
                    self.resize(width_points, view_height_points).await?;
                    // Scroll to the tile's document offset and verify the page
                    // really is at the expected scroll position / viewport height
                    // before spending a snapshot on it.
                    let scroll_probe = self
                        .tiled_probe(&tile_scroll_script(tile.top_css), deadline)
                        .await?;
                    let is_last = index + 1 == tiles.len();
                    verify_tile_probe(&scroll_probe, tile, index, is_last)
                        .map_err(BrowserToolError::Unavailable)?;
                    let mut last_probe = scroll_probe;
                    tokio::time::sleep(FULL_PAGE_TILE_SETTLE).await;
                    // Lazy images that just entered this tile's viewport started
                    // loading on the scroll: wait briefly (bounded) for them.
                    for attempt in 0..FULL_PAGE_IMAGE_WAIT_POLLS {
                        let probe = self.tiled_probe(JS_TILE_SETTLE_PROBE, deadline).await?;
                        verify_tile_probe(&probe, tile, index, is_last)
                            .map_err(BrowserToolError::Unavailable)?;
                        let pending = probe.get("pending").and_then(Value::as_u64).unwrap_or(0);
                        last_probe = probe;
                        if pending == 0 || attempt + 1 >= FULL_PAGE_IMAGE_WAIT_POLLS {
                            break;
                        }
                        if tokio::time::Instant::now() >= deadline {
                            return Err(BrowserToolError::Timeout);
                        }
                        tokio::time::sleep(FULL_PAGE_IMAGE_WAIT_STEP).await;
                    }
                    let now = tokio::time::Instant::now();
                    if now >= deadline {
                        return Err(BrowserToolError::Timeout);
                    }
                    self.manager.confirm_document(self.target)?;
                    let shot = self
                        .manager
                        .native_snapshot(
                            &webview,
                            snapshot_width_points,
                            None,
                            timeout.min(deadline.saturating_duration_since(now)),
                        )
                        .await?;
                    self.manager.confirm_document(self.target)?;
                    // Seam maths use the CSS viewport height that was actually
                    // rendered (sub-pixel visualViewport height when available):
                    // browser zoom rounds `innerHeight`, so the planned 3002 CSS
                    // px may be rendered as 3004 CSS px.
                    let measured_view_height =
                        probe_view_height_css(&last_probe).unwrap_or(tile.view_height_css);
                    // The last tile may be clamped slightly below its planned top
                    // when browser zoom rounds the temporary viewport taller than
                    // the remaining CSS height; its real top is the measured
                    // scrollY and the stitcher uses it as the seam coordinate.
                    let measured_top = last_probe
                        .get("sy")
                        .and_then(Value::as_f64)
                        .filter(|value| value.is_finite() && *value >= 0.0)
                        .unwrap_or(tile.top_css);
                    debug_log(&format!(
                    "full-page tile {}/{} top={} measured_top={} view_height={} measured_css_height={} captured={}x{}",
                    index + 1,
                    tiles.len(),
                    format_css(tile.top_css),
                    format_css(measured_top),
                    format_css(tile.view_height_css),
                    format_css(measured_view_height),
                    shot.width,
                    shot.height
                ));
                    captured.push(shot);
                    measured_view_heights.push(measured_view_height);
                    measured_tops.push(measured_top);
                }
                // Stitch on the main thread (AppKit bitmap/PNG encoding). The
                // actual tile sizes and measured CSS view heights are re-validated
                // by `plan_stitch`; a mismatch is a clean error and the guard
                // still restores the view.
                let (sender, receiver) = tokio::sync::oneshot::channel::<
                    Result<crate::browser_snapshot::BrowserScreenshot, String>,
                >();
                let spans: Vec<crate::browser_screenshot::TileSpan> = tiles
                    .iter()
                    .zip(measured_tops.iter().zip(measured_view_heights.iter()))
                    .map(
                        |(tile, (top, measured))| crate::browser_screenshot::TileSpan {
                            top_css: if tile.top_css == 0.0 { 0.0 } else { *top },
                            view_height_css: *measured,
                        },
                    )
                    .collect();
                webview
                .with_webview(move |_platform| {
                    let outcome =
                        crate::browser_snapshot::stitch_full_page_tiles(captured, &spans);
                    let _ = sender.send(outcome);
                })
                .map_err(|error| {
                    BrowserToolError::Unavailable(format!(
                        "Could not access the browser view to stitch the full-page screenshot: {error}"
                    ))
                })?;
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    return Err(BrowserToolError::Timeout);
                }
                match tokio::time::timeout(remaining, receiver).await {
                    Ok(Ok(Ok(shot))) => Ok(shot),
                    Ok(Ok(Err(message))) => Err(BrowserToolError::Unavailable(message)),
                    Ok(Err(_)) => Err(BrowserToolError::Unavailable(
                        "The full-page stitch was cancelled before it finished.".to_owned(),
                    )),
                    Err(_) => Err(BrowserToolError::Timeout),
                }
            }
        }
    }

    /// T106 — run one tile probe script, bounded by the tiled-capture deadline.
    #[cfg(target_os = "macos")]
    async fn tiled_probe(
        &self,
        script: &str,
        deadline: tokio::time::Instant,
    ) -> Result<Value, BrowserToolError> {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(BrowserToolError::Timeout);
        }
        match tokio::time::timeout(remaining, self.probe(script)).await {
            Ok(result) => result,
            Err(_) => Err(BrowserToolError::Timeout),
        }
    }
}

/// T106 — how long a tile's temporary webview is allowed to lay out and paint
/// after the resize + scroll before the snapshot (T80 used 120 ms for its
/// single full-height resize; each tile is a fresh scroll position).
#[cfg(target_os = "macos")]
pub(crate) const FULL_PAGE_TILE_SETTLE: Duration = Duration::from_millis(150);
/// T106 — extra wait step for images that are still loading inside a tile.
#[cfg(target_os = "macos")]
pub(crate) const FULL_PAGE_IMAGE_WAIT_STEP: Duration = Duration::from_millis(100);
/// T106 — maximum number of settle probes per tile (150 ms + 5×100 ms max).
#[cfg(target_os = "macos")]
pub(crate) const FULL_PAGE_IMAGE_WAIT_POLLS: u32 = 5;
/// T106 — overall budget for a tiled full-page capture (all tile snapshots +
/// stitching). Each tile's snapshot is additionally capped by the caller's
/// per-snapshot timeout (`SNAPSHOT_TIMEOUT`, 5 s).
#[cfg(target_os = "macos")]
pub(crate) const TILED_FULL_PAGE_TIMEOUT: Duration = Duration::from_secs(30);

/// T80 — JS that restores the page's scroll position after an element scroll
/// (and after a full-page resize). Finite numbers are embedded as JSON, never as
/// raw string input.
pub(crate) fn scroll_restore_script(x: f64, y: f64) -> String {
    let x = if x.is_finite() { x.max(0.0) } else { 0.0 };
    let y = if y.is_finite() { y.max(0.0) } else { 0.0 };
    let left = serde_json::to_string(&x).unwrap_or_else(|_| "0".to_owned());
    let top = serde_json::to_string(&y).unwrap_or_else(|_| "0".to_owned());
    format!(
        "(() => {{ try {{ window.scrollTo({{ left: {left}, top: {top}, behavior: \"instant\" }}); }} catch (_) {{ window.scrollTo({left}, {top}); }} return true; }})()"
    )
}

/// T106 — template for the per-tile scroll probe. `__TOP__` is replaced with a
/// JSON number (never raw code). It scrolls to the tile's document offset with
/// horizontal scroll reset to 0, then reports `scrollY/scrollX/innerHeight/
/// innerWidth/scrollHeight` (all numbers) and `pending` — how many images that
/// intersect the new viewport are still loading (lazy images below the fold
/// start loading when their tile is scrolled into view).
#[cfg(any(target_os = "macos", test))]
const TILE_SCROLL_SCRIPT: &str = r#"(() => {
  const top = __TOP__;
  try { window.scrollTo({ left: 0, top: top, behavior: "instant" }); } catch (_) { window.scrollTo(0, top); }
  const d = document.documentElement || {};
  const b = document.body;
  const ih = Number(window.innerHeight || 0);
  let pending = 0;
  try {
    for (const img of Array.from(document.images || [])) {
      if (img.complete) continue;
      const r = img.getBoundingClientRect();
      if (r.bottom > 0 && r.top < ih && r.width > 0 && r.height > 0) pending += 1;
    }
  } catch (_) {}
  return JSON.stringify({
    sy: Number(window.scrollY || 0), sx: Number(window.scrollX || 0),
    ih: ih, iw: Number(window.innerWidth || 0),
    vvh: window.visualViewport ? Number(window.visualViewport.height || 0) : 0,
    vvw: window.visualViewport ? Number(window.visualViewport.width || 0) : 0,
    sh: Math.max(d.scrollHeight || 0, b ? b.scrollHeight || 0 : 0, ih),
    pending: pending
  });
})()"#;

/// T106 — settle probe run after the initial tile settle and between image
/// wait steps: same state shape as [`TILE_SCROLL_SCRIPT`] without scrolling.
#[cfg(any(target_os = "macos", test))]
const JS_TILE_SETTLE_PROBE: &str = r#"(() => {
  const d = document.documentElement || {};
  const b = document.body;
  const ih = Number(window.innerHeight || 0);
  let pending = 0;
  try {
    for (const img of Array.from(document.images || [])) {
      if (img.complete) continue;
      const r = img.getBoundingClientRect();
      if (r.bottom > 0 && r.top < ih && r.width > 0 && r.height > 0) pending += 1;
    }
  } catch (_) {}
  return JSON.stringify({
    sy: Number(window.scrollY || 0), sx: Number(window.scrollX || 0),
    ih: ih, iw: Number(window.innerWidth || 0),
    vvh: window.visualViewport ? Number(window.visualViewport.height || 0) : 0,
    vvw: window.visualViewport ? Number(window.visualViewport.width || 0) : 0,
    sh: Math.max(d.scrollHeight || 0, b ? b.scrollHeight || 0 : 0, ih),
    pending: pending
  });
})()"#;

/// T106 — JS that scrolls to one tile's top offset.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn tile_scroll_script(top_css: f64) -> String {
    let top = if top_css.is_finite() {
        top_css.max(0.0)
    } else {
        0.0
    };
    let top_json = serde_json::to_string(&top).unwrap_or_else(|_| "0".to_owned());
    TILE_SCROLL_SCRIPT.replace("__TOP__", &top_json)
}

/// T106 — validate the probe returned after resizing/scrolling a tile: the
/// page must really be scrolled to the tile's document offset and the native
/// view must have taken the tile height.
///
/// Non-final tiles must be at `scrollY == top_css` (±1 CSS px). The final tile
/// may be clamped up to 8 CSS px below its planned top: browser zoom can round
/// the temporary viewport slightly taller than the remaining CSS height (e.g.
/// 1000.8 CSS instead of 1000), so `scrollTo(total - tile)` clamps at
/// `content − actualView`; the stitcher then uses the measured `scrollY` as
/// the seam coordinate. The height check tolerates 8 CSS px for the same zoom
/// rounding (`innerHeight` 3004 vs planned 3002); the stitcher uses the
/// measured `visualViewport.height` so the pixel scale stays exact. A larger
/// mismatch means the layout changed mid-capture (scroll clamped, `vh`-driven
/// height, window-clamped view) — fail cleanly instead of stitching misaligned
/// bands. The guard restores the view.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn verify_tile_probe(
    probe: &Value,
    tile: &crate::browser_screenshot::TileSpan,
    index: usize,
    is_last: bool,
) -> Result<(), String> {
    use crate::browser_screenshot::format_css;
    let sy = probe.get("sy").and_then(Value::as_f64);
    let scroll_ok = sy
        .map(|value| {
            value.is_finite()
                && if is_last {
                    value >= tile.top_css - 8.0 && value <= tile.top_css + 1.0
                } else {
                    (value - tile.top_css).abs() <= 1.0
                }
        })
        .unwrap_or(false);
    if !scroll_ok {
        let got = sy
            .filter(|value| value.is_finite())
            .map(format_css)
            .unwrap_or_else(|| "?".to_owned());
        return Err(format!(
            "Could not scroll the page to full-page tile {} at y={} (got y={}); the page may have changed while capturing. Try again or capture a region instead.",
            index + 1,
            format_css(tile.top_css),
            got
        ));
    }
    let ih = probe.get("ih").and_then(Value::as_f64);
    let height_ok = ih
        .map(|value| value.is_finite() && (value - tile.view_height_css).abs() <= 8.0)
        .unwrap_or(false);
    if !height_ok {
        let got = ih
            .filter(|value| value.is_finite())
            .map(format_css)
            .unwrap_or_else(|| "?".to_owned());
        return Err(format!(
            "The browser view did not resize to full-page tile {} height ({} CSS px) — got {} CSS px; the page may have changed while capturing. Try again or capture a region instead.",
            index + 1,
            format_css(tile.view_height_css),
            got
        ));
    }
    Ok(())
}

/// T106 — the CSS viewport height actually used for a tile snapshot, in CSS
/// pixels with sub-pixel precision when `visualViewport` is available (falling
/// back to `innerHeight`). Browser zoom makes the planned CSS height round to
/// a different integer `innerHeight`; the stitcher must use the measured CSS
/// height so `h_px / css_height` is the exact pixel scale.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn probe_view_height_css(probe: &Value) -> Option<f64> {
    for key in ["vvh", "ih"] {
        if let Some(value) = probe.get(key).and_then(Value::as_f64) {
            if value.is_finite() && value > 0.0 {
                return Some(value);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_port_shorthand_only_expands_an_explicit_address() {
        for (raw, expected) in [
            (":1", "http://localhost:1/"),
            (
                " :5173/app?v=1#example ",
                "http://localhost:5173/app?v=1#example",
            ),
            (":80?lang=en", "http://localhost/?lang=en"),
            (":65535#top", "http://localhost:65535/#top"),
            (":3000/a b", "http://localhost:3000/a%20b"),
            (":3000//example.com", "http://localhost:3000//example.com"),
        ] {
            assert_eq!(browser_address(raw).unwrap().as_str(), expected);
            assert!(validate_browser_url(raw).is_err());
            assert!(validate_external_browser_url(raw).is_err());
        }
        assert!(matches!(
            browser_address(&format!(":8080/{}", " ".repeat(MAX_URL_LENGTH / 2) + "x")),
            Err(BrowserUrlError::TooLong)
        ));
        for blocked in [
            ":",
            ":0",
            ":65536",
            ":000001",
            ":+80",
            ":-1",
            ":1.5",
            ":１２",
            ":8080@example.com",
            ":8080\\@example.com",
            ":123:456",
            ":123#x\ny",
            "::1",
            ":8080 /",
            "javascript:alert(1)",
            "http://example.com/",
            "file:///tmp",
            "https://user:password@example.com/",
        ] {
            assert!(browser_address(blocked).is_err(), "{blocked}");
        }
    }

    #[test]
    fn allows_https_anywhere_and_local_http_only() {
        for allowed in [
            "https://example.com",
            "https://example.com/path?q=1#frag",
            "https://localhost:8443",
            "https://sub.example.com:443/a",
            "http://localhost",
            "http://localhost:3000/page",
            "http://127.0.0.1:8080/fixture.html",
            "http://[::1]:3000/",
            "http://192.168.1.20:5173/",
            "http://10.0.0.5/",
            "http://172.16.4.2/",
            "http://169.254.1.2/",
            "http://100.64.0.7/",
            "http://devbox:3000/",
            "http://app.local/",
            "http://foo.localhost:8080/",
            "about:blank",
        ] {
            assert!(
                validate_browser_url(allowed).is_ok(),
                "expected allowed: {allowed}"
            );
        }
    }

    #[test]
    fn blocked_navigation_does_not_quote_private_destinations() {
        for raw in [
            "https://user:fixture-canary@fixture.invalid/?token=fixture-canary",
            "http://fixture.invalid/path?code=fixture-canary",
            "file:///private/fixture-canary",
            "javascript:fixture-canary",
            "data:text/plain,fixture-canary",
            "fixture-canary:do-not-open",
        ] {
            let url = Url::parse(raw).expect("synthetic URL");
            assert!(!is_allowed_browser_url(&url));
            let notice = blocked_navigation(&url);
            assert!(notice.starts_with("Blocked navigation"));
            assert!(!notice.contains("fixture-canary"));
        }
    }

    #[test]
    fn rejects_insecure_schemes_credentials_and_public_http() {
        let cases = [
            ("", "Enter a URL"),
            ("   ", "Enter a URL"),
            ("file:///etc/passwd", "Only https://"),
            ("javascript:alert(1)", "Only https://"),
            ("data:text/html,<h1>hi</h1>", "Only https://"),
            ("blob:https://example.com/abc", "Only https://"),
            ("ftp://example.com/file", "Only https://"),
            ("chrome://settings", "Only https://"),
            ("about:srcdoc", "Only https://"),
            (
                "https://user:pass@example.com/",
                "embedded username or password",
            ),
            ("https://user@example.com/", "embedded username or password"),
            (
                "http://user:pass@localhost:3000/",
                "embedded username or password",
            ),
            ("http://example.com/", "Plain http:// is only allowed"),
            ("http://8.8.8.8/", "Plain http:// is only allowed"),
            ("http://172.32.0.1/", "Plain http:// is only allowed"),
            ("not a url", "not a valid URL"),
            ("//example.com/path", "not a valid URL"),
            ("https://", "not a valid URL"),
        ];
        for (raw, expected) in cases {
            let error = validate_browser_url(raw).expect_err(raw);
            assert!(
                error.to_string().contains(expected),
                "{raw:?} => {error} (expected to contain {expected:?})"
            );
        }
    }

    #[test]
    fn rejects_control_characters_and_overlong_urls() {
        let control = validate_browser_url("https://example.com/\nnext").expect_err("control");
        assert!(matches!(control, BrowserUrlError::ControlCharacters));
        let long = format!("https://example.com/{}", "a".repeat(MAX_URL_LENGTH));
        let error = validate_browser_url(&long).expect_err("too long");
        assert!(matches!(error, BrowserUrlError::TooLong));
    }

    #[test]
    fn navigation_hook_policy_matches_input_policy() {
        for allowed in [
            "https://example.com/",
            "http://127.0.0.1:3000/",
            "about:blank",
        ] {
            let url = Url::parse(allowed).expect("parse allowed");
            assert!(is_allowed_browser_url(&url), "{allowed}");
        }
        for blocked in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hi",
            "http://example.com/",
            "https://user:pass@example.com/",
        ] {
            let url = Url::parse(blocked).expect("parse blocked");
            assert!(!is_allowed_browser_url(&url), "{blocked}");
        }
    }

    #[test]
    fn bounds_are_clamped_into_a_sane_logical_rectangle() {
        assert_eq!(
            clamp_bounds(BrowserBounds {
                x: 120,
                y: 80,
                w: 520,
                h: 600
            }),
            BrowserBounds {
                x: 120,
                y: 80,
                w: 520,
                h: 600
            }
        );
        assert_eq!(
            clamp_bounds(BrowserBounds {
                x: -50,
                y: -1,
                w: 0,
                h: -20
            }),
            BrowserBounds {
                x: 0,
                y: 0,
                w: 1,
                h: 1
            }
        );
        assert_eq!(
            clamp_bounds(BrowserBounds {
                x: 99_999,
                y: 99_999,
                w: 99_999,
                h: 99_999
            }),
            BrowserBounds {
                x: MAX_BOUND_ORIGIN,
                y: MAX_BOUND_ORIGIN,
                w: MAX_BOUND_DIMENSION,
                h: MAX_BOUND_DIMENSION
            }
        );
        assert_eq!(
            clamp_bounds(BrowserBounds {
                x: 30,
                y: 40,
                w: 500,
                h: 500
            }),
            BrowserBounds {
                x: 30,
                y: 40,
                w: 500,
                h: 500
            }
        );
    }

    #[test]
    fn history_tracks_back_forward_and_truncates_on_new_navigation() {
        let mut history = History::default();
        assert_eq!(history.current(), None);
        assert!(!history.can_go_back());
        assert!(!history.can_go_forward());

        history.reset("https://a.example/");
        history.record("https://a.example/"); // duplicate ignored
        history.record("https://b.example/");
        history.record("https://c.example/");
        assert_eq!(history.current(), Some("https://c.example/"));
        assert!(history.can_go_back());
        assert!(!history.can_go_forward());

        assert_eq!(history.back(), Some("https://b.example/".to_owned()));
        assert_eq!(history.back(), Some("https://a.example/".to_owned()));
        assert_eq!(history.back(), None);
        assert_eq!(history.current(), Some("https://a.example/"));

        assert_eq!(history.forward(), Some("https://b.example/".to_owned()));
        assert_eq!(history.forward(), Some("https://c.example/".to_owned()));
        assert_eq!(history.forward(), None);

        // Going back then navigating truncates the forward entries.
        assert_eq!(history.back(), Some("https://b.example/".to_owned()));
        history.record("https://d.example/");
        assert_eq!(history.current(), Some("https://d.example/"));
        assert!(!history.can_go_forward());
        assert_eq!(history.back(), Some("https://b.example/".to_owned()));
        assert_eq!(history.forward(), Some("https://d.example/".to_owned()));
    }

    #[test]
    fn tab_webview_labels_are_browser_prefixed_and_never_main() {
        assert_eq!(tab_webview_label(1), "browser-1");
        assert_eq!(tab_webview_label(8), "browser-8");
        assert_eq!(tab_webview_label(42), "browser-42");
        for seq in 0..MAX_BROWSER_TABS * 4 {
            let label = tab_webview_label(seq);
            assert!(label.starts_with(BROWSER_WEBVIEW_LABEL_PREFIX), "{label}");
            assert_ne!(label, "main");
        }
    }

    #[test]
    fn shutdown_permanently_rejects_new_tabs_and_implicit_navigation() {
        let manager = BrowserManager::detached();
        manager.open_tab(None).unwrap();
        manager.shutdown();
        assert_eq!(manager.state(), BrowserState::default());
        for result in [
            manager.open_tab(None),
            manager.open_tab(Some("https://example.com/")),
            manager.navigate("https://example.com/"),
        ] {
            assert_eq!(result.unwrap_err(), "The browser is shutting down.");
        }
        manager.shutdown();
        assert_eq!(manager.state(), BrowserState::default());
    }

    #[test]
    fn detached_manager_reports_clean_errors_and_never_panics() {
        let manager = BrowserManager::detached();
        assert_eq!(manager.state(), BrowserState::default());

        // Validation happens before any window access.
        let invalid = manager
            .navigate("javascript:alert(1)")
            .expect_err("invalid");
        assert!(invalid.contains("Only https://"), "{invalid}");
        assert_eq!(manager.state(), BrowserState::default());

        // A valid URL needs a real window: clean, stable error; the temporary
        // tab is rolled back so a failed navigate changes nothing.
        let unavailable = manager
            .navigate("https://example.com/")
            .expect_err("no window");
        assert_eq!(unavailable, NO_WINDOW_ERROR);
        assert_eq!(manager.state(), BrowserState::default());

        assert_eq!(manager.back().expect_err("back"), NO_PAGE_ERROR);
        assert_eq!(manager.forward().expect_err("forward"), NO_PAGE_ERROR);
        assert_eq!(manager.reload().expect_err("reload"), NO_PAGE_ERROR);
        assert_eq!(manager.stop().expect_err("stop"), NO_PAGE_ERROR);
        assert!(manager.focus(None).is_ok());
        manager.shutdown();

        // Bounds/visibility are still stored (and clamped) without a webview.
        let state = manager
            .apply_frame(
                true,
                BrowserBounds {
                    x: -5,
                    y: 12,
                    w: 0,
                    h: 800,
                },
            )
            .expect("frame");
        assert_eq!(state, BrowserState::default());
        let inner = lock_inner(&manager.inner);
        assert_eq!(
            inner.bounds,
            BrowserBounds {
                x: 0,
                y: 12,
                w: 1,
                h: 800
            }
        );
        assert!(inner.visible);
    }

    #[test]
    fn tab_lifecycle_open_focus_close_neighbour_and_last_tab() {
        let manager = BrowserManager::detached();
        assert!(manager.state().tabs.is_empty());
        assert_eq!(manager.state().active_tab_id, None);

        // First tab: blank, active, no webview.
        let state = manager.open_tab(None).expect("first tab");
        assert_eq!(state.tabs.len(), 1);
        let first = state.tabs[0].id.clone();
        assert!(first.starts_with("tab_"));
        assert!(state.tabs[0].active);
        assert_eq!(state.active_tab_id.as_deref(), Some(first.as_str()));
        assert!(!state.page_open);
        assert_eq!(state.url, "");

        // Second/third tabs append and become active.
        let state = manager.open_tab(None).expect("second tab");
        let second = state.tabs[1].id.clone();
        assert_ne!(first, second);
        assert_eq!(state.active_tab_id.as_deref(), Some(second.as_str()));
        assert!(state.tabs[1].active && !state.tabs[0].active);
        let state = manager.open_tab(None).expect("third tab");
        let third = state.tabs[2].id.clone();
        assert_eq!(state.tabs.len(), 3);

        // Focus switches the active projection.
        let state = manager.focus_tab(&first).expect("focus first");
        assert_eq!(state.active_tab_id.as_deref(), Some(first.as_str()));
        assert!(state.tabs[0].active);
        assert_eq!(
            manager.list_tabs().iter().filter(|tab| tab.active).count(),
            1
        );

        // Closing the active tab selects its right neighbour (index 0 → old second).
        let state = manager.close_tab(&first).expect("close first");
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.active_tab_id.as_deref(), Some(second.as_str()));
        assert!(state.tabs[0].active);

        // Closing an inactive tab keeps the active tab.
        let state = manager.close_tab(&third).expect("close third");
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.active_tab_id.as_deref(), Some(second.as_str()));

        // Closing the last tab leaves one fresh blank tab (new id, no webview).
        let state = manager.close_tab(&second).expect("close last");
        assert_eq!(state.tabs.len(), 1);
        let fresh = state.active_tab_id.clone().expect("fresh tab");
        assert_ne!(fresh, second);
        assert!(state.tabs[0].active && !state.tabs[0].page_open);
        assert_eq!(state.url, "");
        assert_eq!(state.active_tab_id.as_deref(), Some(fresh.as_str()));

        // Closing an inactive left neighbour when active is on the right.
        let a = fresh;
        let state = manager.open_tab(None).expect("tab b");
        let b = state.active_tab_id.clone().expect("b active");
        let state = manager.focus_tab(&b).expect("focus b");
        assert_eq!(state.active_tab_id.as_deref(), Some(b.as_str()));
        let state = manager.close_tab(&a).expect("close left inactive");
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.active_tab_id.as_deref(), Some(b.as_str()));
        assert!(state.tabs[0].active);
    }

    #[test]
    fn closing_active_tab_prefers_right_then_previous_neighbour() {
        let manager = BrowserManager::detached();
        let _ = manager.open_tab(None).expect("a");
        let state = manager.open_tab(None).expect("b");
        let b = state.active_tab_id.clone().expect("b");
        let state = manager.open_tab(None).expect("c");
        let c = state.active_tab_id.clone().expect("c");

        // Active is c (last): closing it selects the previous tab (b).
        let state = manager.close_tab(&c).expect("close c");
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.active_tab_id.as_deref(), Some(b.as_str()));

        // Open d, focus b (middle index 1), close it: its right neighbour d
        // becomes active.
        let state = manager.open_tab(None).expect("d");
        let d = state.active_tab_id.clone().expect("d");
        manager.focus_tab(&b).expect("focus b");
        let state = manager.close_tab(&b).expect("close b");
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.active_tab_id.as_deref(), Some(d.as_str()));
        assert!(state.tabs[1].active);
        assert!(!state.tabs[0].active);
    }

    #[test]
    fn tab_limit_is_eight_and_too_many_tabs_is_clean() {
        let manager = BrowserManager::detached();
        for index in 0..MAX_BROWSER_TABS {
            let state = manager
                .open_tab(None)
                .unwrap_or_else(|error| panic!("tab {index}: {error}"));
            assert_eq!(state.tabs.len(), index + 1);
        }
        let error = manager.open_tab(None).expect_err("ninth tab");
        assert_eq!(error, TOO_MANY_TABS_ERROR);
        assert!(error.contains("Too many tabs."), "{error}");
        assert_eq!(manager.state().tabs.len(), MAX_BROWSER_TABS);

        // A URL open at the limit is refused before creating anything.
        let error = manager
            .open_tab(Some("https://example.com/"))
            .expect_err("ninth tab with url");
        assert_eq!(error, TOO_MANY_TABS_ERROR);
        assert_eq!(manager.state().tabs.len(), MAX_BROWSER_TABS);

        // Closing one makes room again.
        let first = manager.state().tabs[0].id.clone();
        manager.close_tab(&first).expect("close one");
        let state = manager.open_tab(None).expect("reopen");
        assert_eq!(state.tabs.len(), MAX_BROWSER_TABS);
    }

    #[test]
    fn opening_a_tab_with_a_url_validates_first_and_rolls_back_on_failure() {
        let manager = BrowserManager::detached();

        // Invalid URL: rejected before any tab is created.
        let error = manager
            .open_tab(Some("javascript:alert(1)"))
            .expect_err("blocked url");
        assert!(error.contains("Only https://"), "{error}");
        assert!(manager.state().tabs.is_empty());

        // Valid URL in the detached host: no window → error, tab rolled back.
        let error = manager
            .open_tab(Some("https://example.com/"))
            .expect_err("no window");
        assert_eq!(error, NO_WINDOW_ERROR);
        assert!(manager.state().tabs.is_empty());
        assert_eq!(manager.state().active_tab_id, None);

        // Existing blank tab: a failed URL-open keeps it active and unchanged.
        let state = manager.open_tab(None).expect("blank");
        let blank = state.active_tab_id.clone().expect("blank id");
        let error = manager
            .open_tab(Some("https://example.com/"))
            .expect_err("no window");
        assert_eq!(error, NO_WINDOW_ERROR);
        let state = manager.state();
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.active_tab_id.as_deref(), Some(blank.as_str()));
        assert!(!state.page_open);
    }

    #[test]
    fn tab_targeted_operations_report_unknown_tabs_and_missing_pages_cleanly() {
        let manager = BrowserManager::detached();
        // No tabs: active page ops are the clean NO_PAGE_ERROR; explicit ids are
        // unknown even when no tabs exist.
        assert_eq!(manager.back().expect_err("back"), NO_PAGE_ERROR);
        assert_eq!(
            manager
                .back_in(Some("tab_missing"))
                .expect_err("back unknown"),
            UNKNOWN_TAB_ERROR
        );
        assert_eq!(
            manager
                .navigate_in(Some("tab_missing"), "https://example.com/")
                .expect_err("nav unknown"),
            UNKNOWN_TAB_ERROR
        );
        assert!(
            manager.state().tabs.is_empty(),
            "unknown tab id creates nothing"
        );

        // A blank tab exists but has no page yet: active page ops still report
        // the no-page error; explicit targets get a per-tab clean error.
        let state = manager.open_tab(None).expect("blank");
        let blank = state.active_tab_id.clone().expect("blank");
        assert_eq!(manager.reload().expect_err("reload blank"), NO_PAGE_ERROR);
        assert_eq!(manager.stop().expect_err("stop blank"), NO_PAGE_ERROR);
        let per_tab = manager
            .reload_in(Some(&blank))
            .expect_err("reload blank explicit");
        assert!(per_tab.contains("No page is loaded in tab"), "{per_tab}");
        assert!(per_tab.contains(&blank), "{per_tab}");

        // Validation happens before touching the tab.
        let invalid = manager
            .navigate_in(Some(&blank), "file:///etc/passwd")
            .expect_err("blocked url");
        assert!(invalid.contains("Only https://"), "{invalid}");
        assert_eq!(manager.state().tabs.len(), 1);
    }

    #[test]
    fn automatic_blank_tab_keeps_a_reserved_link_and_manual_new_tabs_active() {
        let manager = BrowserManager::detached();
        let empty = manager.panel_state();
        let (_, site) = terminal_link::destination("https://docs.example.org/reference").unwrap();
        let (id, _) = manager.reserve_tab(None, Some(site)).unwrap();
        let pending = manager.open_panel_tab(None, None, true).unwrap();
        assert_eq!(pending.initial_tab, Some(false));
        assert_eq!(pending.state.tabs.len(), 1);
        assert_eq!(pending.state.active_tab_id.as_ref(), Some(&id));
        assert!(pending.sequence > empty.sequence);
        assert!(lock_inner(&manager.inner).tabs[0].terminal_site.is_some());
        let manual = manager.open_panel_tab(None, None, false).unwrap();
        assert_eq!(manual.state.tabs.len(), 2);
        assert_ne!(manual.state.active_tab_id.as_ref(), Some(&id));
        assert!(serde_json::to_value(&manual)
            .unwrap()
            .get("initial_tab")
            .is_none());
        let reused = manager.open_panel_tab(None, None, true).unwrap();
        assert_eq!(reused.initial_tab, Some(false));
        assert_eq!(reused.state, manual.state);
        assert!(reused.sequence > manual.sequence);
        for _ in 2..MAX_BROWSER_TABS {
            manager.open_tab(None).unwrap();
        }
        let full = manager.state();
        assert_eq!(
            manager.open_panel_tab(None, None, true).unwrap().state,
            full
        );
        assert!(manager.open_panel_tab(None, None, false).is_err());
    }

    #[test]
    fn auto_open_is_atomic_and_reports_creation_only_to_the_winning_panel() {
        let manager = Arc::new(BrowserManager::detached());
        let gate = Arc::new(std::sync::Barrier::new(3));
        let open = || {
            let manager = manager.clone();
            let gate = gate.clone();
            std::thread::spawn(move || {
                gate.wait();
                manager.open_panel_tab(None, None, true).unwrap()
            })
        };
        let first = open();
        let second = open();
        gate.wait();
        let one = first.join().unwrap();
        let two = second.join().unwrap();
        assert_ne!(one.sequence, two.sequence);
        assert_eq!(one.state, two.state);
        assert_eq!(one.state.tabs.len(), 1);
        assert_eq!(one.navigation, Some(0));
        assert_eq!(one.initial_tab, Some(!two.initial_tab.unwrap()));
        assert_eq!(
            serde_json::to_value(&one).unwrap()["initial_tab"],
            one.initial_tab.unwrap()
        );
        assert!(serde_json::to_value(manager.panel_state())
            .unwrap()
            .get("initial_tab")
            .is_none());
        manager.close_all();
        assert!(manager
            .open_panel_tab(Some("https://example.com/"), None, true)
            .is_err());
        assert!(manager.state().tabs.is_empty());
        lock_inner(&manager.inner).retired = true;
        assert!(manager.open_panel_tab(None, None, true).is_err());
        assert!(manager.state().tabs.is_empty());
    }

    #[test]
    fn panel_responses_and_events_share_an_order_without_defeating_event_deduplication() {
        let manager = BrowserManager::detached();
        let initial = manager.panel_state();
        assert!(take_publish_snapshot(&manager.inner).is_none());
        let id = manager.open_tab(None).unwrap().active_tab_id.unwrap();
        let event = take_publish_snapshot(&manager.inner).unwrap();
        let response = manager.panel_state();
        assert!(event.sequence > initial.sequence && response.sequence > event.sequence);
        assert!(take_publish_snapshot(&manager.inner).is_none());
        assert_eq!(response.state.active_tab_id.as_deref(), Some(id.as_str()));
        assert_eq!(response.navigation, Some(0));
        let wire = serde_json::to_value(&response).unwrap();
        assert_eq!(wire["active_tab_id"], id);
        assert_eq!(wire["sequence"], response.sequence);
        assert_eq!(wire["navigation"], 0);
        assert!(wire.get("state").is_none());
        lock_inner(&manager.inner).tabs[0].nav_generation += 1;
        let reload = take_publish_snapshot(&manager.inner).unwrap();
        assert_eq!(event.state, reload.state);
        assert_eq!(reload.navigation, Some(1));
        assert!(reload.sequence > response.sequence);
        assert!(take_publish_snapshot(&manager.inner).is_none());
        manager.close_all();
        let cleared = take_publish_snapshot(&manager.inner).unwrap();
        assert!(cleared.sequence > reload.sequence);
        assert_eq!(cleared.navigation, None);
        assert_eq!(cleared.state, BrowserState::default());
    }

    #[test]
    fn selection_checks_active_tab_url_and_same_url_navigation_on_read_and_clear() {
        let manager = BrowserManager::detached();
        let id = manager.open_tab(None).unwrap().active_tab_id.unwrap();
        manager.seed_tab_state_for_test(&id, "https://example.invalid/", "title", false);
        let page = {
            let mut inner = lock_inner(&manager.inner);
            inner.tabs[0].state.page_open = true;
            BrowserSelectionPage::from_tab(&inner.tabs[0])
        };
        let current = || page.current(&lock_inner(&manager.inner));
        assert!(current());
        let capture = Uuid::new_v4();
        assert!(manager
            .clear_selection_for(Some(&page), Some(capture))
            .is_err());
        assert!(manager.clear_selection_for(Some(&page), None).is_ok());
        lock_inner(&manager.inner).visible = true;
        assert!(manager
            .clear_selection_for(Some(&page), Some(capture))
            .is_ok());
        let other = manager.open_tab(None).unwrap().active_tab_id.unwrap();
        assert!(!current());
        assert!(manager
            .clear_selection_for(Some(&page), Some(Uuid::new_v4()))
            .is_err());
        manager.close_tab(&other).unwrap();
        assert!(current());
        manager.seed_tab_state_for_test(&id, "https://example.invalid/", "renamed", true);
        assert!(!current());
        manager.seed_tab_state_for_test(&id, "https://example.invalid/#other", "renamed", false);
        assert!(!current());
        manager.seed_tab_state_for_test(&id, "https://example.invalid/", "renamed", false);
        assert!(current());
        lock_inner(&manager.inner).tabs[0].nav_generation += 1;
        assert!(!current());
        assert!(manager
            .clear_selection_for(Some(&page), Some(Uuid::new_v4()))
            .is_err());
        manager.close_all();
        assert!(!current());
    }

    #[test]
    fn focus_requires_the_visible_expected_page_even_during_a_navigation() {
        let manager = BrowserManager::detached();
        let id = manager.open_tab(None).unwrap().active_tab_id.unwrap();
        manager.seed_tab_state_for_test(&id, "https://example.invalid/", "title", true);
        let page = {
            let mut inner = lock_inner(&manager.inner);
            inner.tabs[0].state.page_open = true;
            BrowserSelectionPage::from_tab(&inner.tabs[0])
        };
        let allowed = || page.focusable(&lock_inner(&manager.inner));
        assert!(!allowed());
        lock_inner(&manager.inner).visible = true;
        assert!(allowed());
        assert!(!page.current(&lock_inner(&manager.inner)));
        lock_inner(&manager.inner).tabs[0].capture = Some(frame::CaptureFrame {
            ticket: Uuid::new_v4(),
            page: page.clone(),
        });
        assert!(!allowed());
        lock_inner(&manager.inner).tabs[0].capture = None;
        let other = manager.open_tab(None).unwrap().active_tab_id.unwrap();
        assert!(!allowed());
        manager.close_tab(&other).unwrap();
        assert!(allowed());
        manager.seed_tab_state_for_test(&id, "https://example.invalid/#changed", "title", false);
        assert!(!allowed());
        manager.seed_tab_state_for_test(&id, "https://example.invalid/", "new", false);
        assert!(allowed());
        lock_inner(&manager.inner).tabs[0].nav_generation += 1;
        assert!(!allowed());
        manager.close_all();
        assert!(!allowed());
    }

    #[test]
    fn state_projection_follows_the_active_tab_and_state_of_targets_any_tab() {
        let manager = BrowserManager::detached();
        manager.open_tab(None).expect("a");
        let state = manager.open_tab(None).expect("b");
        let a = state.tabs[0].id.clone();
        let b = state.tabs[1].id.clone();
        manager.seed_tab_state_for_test(&a, "https://a.example/", "Page A", false);
        manager.seed_tab_state_for_test(&b, "https://b.example/", "Page B", true);

        // Active is b: top-level projection is b's page.
        let state = manager.state();
        assert_eq!(state.active_tab_id.as_deref(), Some(b.as_str()));
        assert_eq!(state.url, "https://b.example/");
        assert_eq!(state.title, "Page B");
        assert!(state.loading);
        assert_eq!(state.tabs[0].title, "Page A");
        assert_eq!(state.tabs[1].title, "Page B");
        assert_eq!(state.tabs[0].url, "https://a.example/");

        // state_of focuses the requested tab without changing the active tab.
        let viewed_a = manager.state_of(Some(&a));
        assert_eq!(viewed_a.url, "https://a.example/");
        assert_eq!(viewed_a.title, "Page A");
        assert!(!viewed_a.loading);
        assert_eq!(viewed_a.active_tab_id.as_deref(), Some(b.as_str()));
        assert_eq!(manager.state().active_tab_id.as_deref(), Some(b.as_str()));

        // Focus a: projection follows.
        manager.focus_tab(&a).expect("focus a");
        let state = manager.state();
        assert_eq!(state.url, "https://a.example/");
        assert_eq!(state.title, "Page A");
        assert!(!state.loading);
        assert!(state.tabs[0].active);
        assert_eq!(manager.state_of(None).title, "Page A");

        // Closing the inactive tab (b) preserves a's projection.
        manager.close_tab(&b).expect("close b");
        let state = manager.state();
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.url, "https://a.example/");
        assert_eq!(state.title, "Page A");
    }

    #[test]
    fn seeding_does_not_fake_a_page_and_ensure_page_reports_missing_pages() {
        let manager = BrowserManager::detached();
        let state = manager.open_tab(None).expect("blank");
        let blank = state.active_tab_id.clone().expect("blank");
        manager.seed_tab_state_for_test(&blank, "https://a.example/", "Page A", false);
        // No webview exists, so the tab is still "no page" for tool preconditions.
        assert!(!manager.state().page_open);
        assert!(matches!(
            manager.ensure_page(None),
            Err(BrowserToolError::NoPage)
        ));
        assert!(matches!(
            manager.ensure_page(Some(&blank)),
            Err(BrowserToolError::InvalidInput(_))
        ));
        assert!(matches!(
            manager.ensure_page(Some("tab_nope")),
            Err(BrowserToolError::InvalidInput(_))
        ));
        assert_eq!(manager.tab_id_for(None).as_deref(), Some(blank.as_str()));
        assert_eq!(manager.tab_id_for(Some("tab_nope")), None);
    }

    #[test]
    fn close_all_clears_tabs_and_is_idempotent() {
        let manager = BrowserManager::detached();
        manager.open_tab(None).expect("a");
        manager.open_tab(None).expect("b");
        assert_eq!(manager.state().tabs.len(), 2);
        manager.close_all();
        assert_eq!(manager.state(), BrowserState::default());
        manager.close_all();
        assert_eq!(manager.state(), BrowserState::default());
        // The manager still works after a reset.
        let state = manager.open_tab(None).expect("after reset");
        assert_eq!(state.tabs.len(), 1);
        let id = state.active_tab_id.clone().expect("id");
        assert!(id.starts_with("tab_"));
    }

    #[test]
    fn external_open_uses_validated_http_urls_and_shell_free_argv() {
        let url = validate_external_browser_url("https://example.com/docs?q=1").expect("valid");
        let (program, args) = external_open_plan(&url, false, false);
        assert_eq!(program, "open");
        assert_eq!(args, vec!["https://example.com/docs?q=1".to_owned()]);
        let (program, _) = external_open_plan(&url, true, false);
        assert_eq!(program, "xdg-open");
        assert_eq!(external_open_plan(&url, false, true).0, "explorer");

        // The external opener takes the same hardened policy: no JS/data/file,
        // no public cleartext http, no credentials, no about:blank.
        for blocked in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,hi",
            "http://example.com/",
            "https://user:pass@example.com/",
            "about:blank",
        ] {
            assert!(
                validate_external_browser_url(blocked).is_err(),
                "expected external open blocked: {blocked}"
            );
        }
    }

    #[test]
    fn eval_value_parser_accepts_direct_and_string_wrapped_json() {
        let direct = parse_eval_value("{\"url\":\"https://a.example/\",\"title\":\"A\"}")
            .expect("direct json");
        assert_eq!(direct["title"], "A");
        let wrapped = parse_eval_value("\"{\\\"title\\\":\\\"B\\\"}\"").expect("wrapped json");
        assert_eq!(wrapped["title"], "B");
        assert!(parse_eval_value("not json").is_none());
    }

    #[test]
    fn zoom_steps_clamp_to_browser_stops_and_reset_to_100_percent() {
        assert_eq!(next_browser_zoom(1.0, 1), 1.1);
        assert_eq!(next_browser_zoom(1.1, 1), 1.25);
        assert_eq!(next_browser_zoom(1.25, 1), 1.5);
        assert_eq!(next_browser_zoom(1.0, -1), 0.9);
        assert_eq!(next_browser_zoom(0.9, -1), 0.8);
        assert_eq!(next_browser_zoom(0.75, -1), 0.67);
        assert_eq!(next_browser_zoom(0.67, -1), 0.5);
        assert_eq!(next_browser_zoom(0.5, -1), BROWSER_MIN_ZOOM);
        assert_eq!(next_browser_zoom(2.0, 1), BROWSER_MAX_ZOOM);
        assert_eq!(next_browser_zoom(1.75, 1), 2.0);
        // Reset always lands on exactly 100%, regardless of the current stop.
        for current in [0.5, 0.67, 1.1, 2.0] {
            assert_eq!(next_browser_zoom(current, 0), 1.0);
        }
        // Unknown/dirty values are clamped/treated as 100%.
        assert_eq!(next_browser_zoom(99.0, 1), 2.0);
        assert_eq!(next_browser_zoom(0.01, -1), 0.5);
        assert_eq!(next_browser_zoom(f64::NAN, 0), 1.0);
        // Non-finite input is treated as 100%, so in steps to the next stop.
        assert_eq!(next_browser_zoom(f64::INFINITY, 1), 1.1);
        // Every returned stop is within range and part of the public step table.
        let mut current = BROWSER_MIN_ZOOM;
        for _ in 0..20 {
            assert!((BROWSER_MIN_ZOOM..=BROWSER_MAX_ZOOM).contains(&current));
            assert!(BROWSER_ZOOM_STEPS.contains(&current), "{current}");
            current = next_browser_zoom(current, 1);
        }
        assert_eq!(current, BROWSER_MAX_ZOOM);
        // Zoom state is per tab and starts at 100%.
        let manager = BrowserManager::detached();
        let state = manager.open_tab(None).expect("blank tab");
        assert_eq!(state.zoom, 1.0);
        assert_eq!(state.tabs[0].zoom, 1.0);
        let state = manager.open_tab(None).expect("second blank tab");
        assert_eq!(state.zoom, 1.0);
        assert!(state.tabs.iter().all(|tab| tab.zoom == 1.0));
    }

    #[tokio::test]
    async fn find_zoom_selection_reject_bad_inputs_and_need_a_page() {
        let manager = BrowserManager::detached();
        // No page: clean NO_PAGE errors, never a panic.
        assert_eq!(
            manager
                .find_in_page("hello", None, None)
                .await
                .expect_err("no page"),
            NO_PAGE_ERROR
        );
        assert_eq!(manager.zoom("in").expect_err("no page zoom"), NO_PAGE_ERROR);
        assert_eq!(
            manager
                .read_selection()
                .await
                .expect_err("no page selection"),
            NO_PAGE_ERROR
        );
        // Clear helpers are no-ops without a page.
        manager.clear_find(None).expect("clear find no page");
        manager
            .clear_selection()
            .await
            .expect("clear selection no page");

        // Input validation precedes the page lookup.
        assert_eq!(
            manager
                .find_in_page("   ", None, None)
                .await
                .expect_err("empty query"),
            "Enter text to find."
        );
        let too_long = "x".repeat(MAX_FIND_QUERY_CHARS + 1);
        assert!(manager
            .find_in_page(&too_long, None, None)
            .await
            .expect_err("long query")
            .contains("Search text is too long"));
        assert!(manager
            .find_in_page("hello", Some("sideways"), None)
            .await
            .expect_err("bad step")
            .contains("Unknown find step"));
        assert!(manager
            .zoom("sideways")
            .expect_err("bad zoom")
            .contains("Unknown zoom action"));

        // A blank tab exists but has no native page: still clean, no mutation.
        manager.open_tab(None).expect("blank tab");
        for error in [
            manager
                .find_in_page("hello", Some("new"), None)
                .await
                .expect_err("blank find"),
            manager.zoom("in").expect_err("blank zoom"),
            manager.read_selection().await.expect_err("blank selection"),
        ] {
            assert_eq!(error, NO_PAGE_ERROR);
        }
        manager.clear_find(None).expect("clear find blank");
        manager
            .clear_selection()
            .await
            .expect("clear selection blank");
        let state = manager.state();
        assert_eq!(state.zoom, 1.0);
        assert!(!state.page_open);
    }

    #[test]
    fn selection_cap_trims_and_bounds_quoted_page_text() {
        assert_eq!(cap_selection_text("  hello\n world  "), "hello\n world");
        let exact = "a".repeat(MAX_SELECTION_CHARS);
        assert_eq!(cap_selection_text(&exact), exact);
        let over = format!("{}   tail", "b".repeat(MAX_SELECTION_CHARS + 50));
        let capped = cap_selection_text(&over);
        assert_eq!(capped.chars().count(), MAX_SELECTION_CHARS);
        assert!(capped.ends_with('…'), "{capped}");
        // Multi-byte characters are capped by codepoints, never split.
        let unicode = "é".repeat(MAX_SELECTION_CHARS + 10);
        assert_eq!(
            cap_selection_text(&unicode).chars().count(),
            MAX_SELECTION_CHARS
        );
        // The find scripts embed page-derived values only as JSON/quoted data.
        let query_json = serde_json::to_string("'); alert(1); //").expect("json");
        assert_eq!(query_json, "\"'); alert(1); //\"");
        let script = find::FIND_IN_PAGE_SCRIPT
            .replace("__QUERY__", &query_json)
            .replace("__STEP__", "\"new\"");
        assert!(script.contains(&query_json));
        assert!(!script.contains("const query = ''); alert(1)"));
    }

    #[test]
    fn find_and_selection_result_shapes_round_trip_from_page_json() {
        let find = parse_eval_value(
            "{\"count\":7,\"index\":2,\"url\":\"http://127.0.0.1:9/p.html\",\"title\":\"P\"}",
        )
        .expect("find json");
        assert_eq!(find["count"], 7);
        assert_eq!(find["index"], 2);
        assert_eq!(find["title"], "P");
        let empty = parse_eval_value("{\"count\":0,\"index\":0,\"url\":\"\",\"title\":\"\"}")
            .expect("empty find json");
        assert_eq!(empty["count"], 0);
        let selection = parse_eval_value(
            "{\"text\":\"Selected page text\",\"url\":\"https://example.com/a\",\"title\":\"Example\"}",
        )
        .expect("selection json");
        assert_eq!(selection["text"], "Selected page text");
        assert_eq!(selection["url"], "https://example.com/a");
        // T53 result types serialize with the frontend's snake_case keys.
        let result = BrowserFindResult {
            limited: true,
            count: 7,
            index: 2,
            url: "https://example.com/".to_owned(),
            title: "Example".to_owned(),
        };
        let value = serde_json::to_value(&result).expect("serialize find result");
        assert_eq!(value["count"], 7);
        assert_eq!(value["index"], 2);
        assert_eq!(value["limited"], true);
        let selection = BrowserSelection {
            capture: Some(Uuid::new_v4()),
            text: "hello".to_owned(),
            url: "https://example.com/".to_owned(),
            title: "Example".to_owned(),
        };
        let value = serde_json::to_value(&selection).expect("serialize selection");
        assert_eq!(value["text"], "hello");
        assert_eq!(value["capture"], selection.capture.unwrap().to_string());
        // Older frontend payloads without `zoom` still deserialize (default 100%).
        let legacy: BrowserState = serde_json::from_value(
            serde_json::json!({"page_open": false, "tabs": [], "active_tab_id": null}),
        )
        .expect("legacy state");
        assert_eq!(legacy.zoom, 1.0);
        let legacy_tab: BrowserTabInfo =
            serde_json::from_value(serde_json::json!({"id": "tab_x"})).expect("legacy tab");
        assert_eq!(legacy_tab.zoom, 1.0);
    }

    #[tokio::test]
    async fn diagnostics_bridge_requires_a_page_and_valid_tab_ids() {
        let manager = BrowserManager::detached();
        let console = ConsoleQuery::new(None, None, None).expect("valid console query");
        let network =
            NetworkQuery::new(None, Some(5), Some(true), None, None).expect("valid network query");
        // No tabs / no page: clean typed NoPage for both streams.
        assert!(matches!(
            manager.console_diagnostics_in(None, &console).await,
            Err(BrowserToolError::NoPage)
        ));
        assert!(matches!(
            manager.network_diagnostics_in(None, &network).await,
            Err(BrowserToolError::NoPage)
        ));
        // Unknown explicit tab id: clean InvalidInput with the shared tab error.
        let unknown = manager
            .console_diagnostics_in(Some("tab_missing"), &console)
            .await
            .expect_err("unknown tab");
        assert!(
            matches!(&unknown, BrowserToolError::InvalidInput(message) if message == UNKNOWN_TAB_ERROR),
            "{unknown:?}"
        );
        let unknown = manager
            .network_diagnostics_in(Some("tab_missing"), &network)
            .await
            .expect_err("unknown tab");
        assert!(matches!(unknown, BrowserToolError::InvalidInput(_)));
        // A blank tab with no webview is its own clean error; the active tab
        // with no page is NoPage. Diagnostics never create pages or tabs.
        let state = manager.open_tab(None).expect("blank tab");
        let blank = state.active_tab_id.expect("active tab id");
        let error = manager
            .console_diagnostics_in(Some(&blank), &console)
            .await
            .expect_err("blank tab");
        assert!(
            matches!(&error, BrowserToolError::InvalidInput(message) if message.contains("No page is loaded in tab")),
            "{error:?}"
        );
        assert!(matches!(
            manager.console_diagnostics_in(None, &console).await,
            Err(BrowserToolError::NoPage)
        ));
        let state = manager.state();
        assert_eq!(state.tabs.len(), 1);
        assert!(!state.page_open);
    }

    #[test]
    fn diagnostics_command_errors_are_calm_and_actionable() {
        assert_eq!(
            diagnostics_command_error(BrowserToolError::NoPage),
            "No page is loaded. Open a page in the Browser tab first."
        );
        assert_eq!(
            diagnostics_command_error(BrowserToolError::InvalidInput(
                "limit must be between 1 and 400.".to_owned()
            )),
            "limit must be between 1 and 400."
        );
        assert_eq!(
            diagnostics_command_error(BrowserToolError::Timeout),
            "The page did not respond in time."
        );
    }

    // -----------------------------------------------------------------------
    // T80 — screenshot v2 helpers
    // -----------------------------------------------------------------------

    #[test]
    fn scroll_restore_script_embeds_finite_json_numbers_only() {
        let script = scroll_restore_script(12.5, 300.0);
        assert!(script.contains("scrollTo"), "{script}");
        assert!(script.contains("left: 12.5"), "{script}");
        assert!(script.contains("top: 300.0"), "{script}");
        assert!(script.contains("behavior: \"instant\""), "{script}");
        assert!(script.contains("return true;"), "{script}");
        // Non-finite / negative offsets are sanitised to 0, never embedded raw.
        let script = scroll_restore_script(f64::NAN, -40.0);
        assert!(!script.contains("NaN"), "{script}");
        assert!(script.contains("left: 0.0"), "{script}");
        assert!(script.contains("top: 0.0"), "{script}");
        assert!(!script.contains("-40"), "{script}");
    }

    #[test]
    fn screenshot_bounds_reports_clean_no_page_and_unknown_tab_errors() {
        let manager = BrowserManager::detached();
        assert!(matches!(
            manager.screenshot_bounds_in(None),
            Err(BrowserToolError::NoPage)
        ));
        manager.open_tab(None).expect("open blank tab");
        // A blank tab has no native webview yet.
        assert!(matches!(
            manager.screenshot_bounds_in(None),
            Err(BrowserToolError::NoPage)
        ));
        // Unknown explicit ids stay clean InvalidInput errors.
        let error = manager
            .screenshot_bounds_in(Some("tab_nope"))
            .expect_err("unknown tab");
        assert!(matches!(error, BrowserToolError::InvalidInput(_)));
        assert!(error.to_string().contains("Unknown browser tab"), "{error}");
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[tokio::test]
    async fn full_page_capture_rejects_an_unbounded_height_before_touching_the_view() {
        let manager = BrowserManager::detached();
        let target = manager.review_target(None);
        let mut capture = manager.begin_capture(&target).await.unwrap();
        let error = capture
            .screenshot_full_page_in(
                crate::browser_screenshot::MAX_FULL_PAGE_HEIGHT_POINTS + 100.0,
                None,
                (0.0, 0.0),
                Duration::from_secs(5),
            )
            .await
            .expect_err("height cap");
        assert!(matches!(error, BrowserToolError::InvalidInput(_)));
        assert_eq!(
            error.to_string(),
            crate::browser_screenshot::FULL_PAGE_TOO_TALL_ERROR
        );
        // NaN / zero heights are refused the same way.
        for bad in [f64::NAN, 0.0, -10.0, f64::INFINITY] {
            let error = capture
                .screenshot_full_page_in(bad, None, (0.0, 0.0), Duration::from_secs(5))
                .await
                .expect_err("bad height");
            assert!(matches!(error, BrowserToolError::InvalidInput(_)), "{bad}");
        }
    }

    #[tokio::test]
    async fn full_page_and_clip_captures_fail_cleanly_without_a_page() {
        let manager = BrowserManager::detached();
        let target = manager.review_target(None);
        let mut capture = manager.begin_capture(&target).await.unwrap();
        let clip = crate::browser_snapshot::SnapshotClip::new(0.0, 0.0, 10.0, 10.0);
        let error = capture
            .screenshot_clip_in(clip, None, Duration::from_secs(5))
            .await
            .expect_err("no page clip");
        if cfg!(any(windows, target_os = "macos")) {
            assert!(matches!(error, BrowserToolError::NoPage), "{error:?}");
        } else {
            assert!(error.to_string().contains("only available on macOS"));
        }
        let error = capture
            .screenshot_full_page_in(500.0, None, (0.0, 0.0), Duration::from_secs(5))
            .await
            .expect_err("no page full");
        if cfg!(any(windows, target_os = "macos")) {
            assert!(matches!(error, BrowserToolError::NoPage), "{error:?}");
        } else {
            assert!(error.to_string().contains("only available on macOS"));
        }
    }

    #[test]
    fn tile_scripts_embed_json_and_probe_validation_rejects_misaligned_tiles() {
        let script = tile_scroll_script(3000.0);
        assert!(script.contains("const top = 3000.0;"), "{script}");
        assert!(script.contains("window.scrollTo"), "{script}");
        assert!(script.contains("left: 0"), "{script}");
        assert!(script.contains("behavior: \"instant\""), "{script}");
        assert!(script.contains("pending"), "{script}");
        assert!(script.contains("getBoundingClientRect"), "{script}");
        assert!(!script.contains("__TOP__"));
        // Non-finite offsets are sanitised to 0 and never embedded raw.
        let nan = tile_scroll_script(f64::NAN);
        assert!(nan.contains("const top = 0.0;"), "{nan}");
        assert!(!nan.contains("NaN"));
        assert!(JS_TILE_SETTLE_PROBE.contains("JSON.stringify"));
        assert!(JS_TILE_SETTLE_PROBE.contains("window.scrollY"));
        assert!(JS_TILE_SETTLE_PROBE.contains("pending"));
        assert!(JS_TILE_SETTLE_PROBE.trim_end().ends_with("})()"));

        let tile = crate::browser_screenshot::TileSpan {
            top_css: 3000.0,
            view_height_css: 3002.0,
        };
        let good =
            serde_json::json!({"sy": 3000.0, "ih": 3002.0, "sx": 0.0, "iw": 519.0, "pending": 0});
        assert!(verify_tile_probe(&good, &tile, 1, false).is_ok());
        // Sub-pixel rounding at the scroll offset / view height is tolerated.
        let tolerant = serde_json::json!({"sy": 3000.8, "ih": 3001.0});
        assert!(verify_tile_probe(&tolerant, &tile, 1, false).is_ok());
        // 125% zoom rounds the CSS viewport: 3002 planned CSS renders as 3004
        // innerHeight; accepted (the stitcher uses the measured height).
        let zoomed = serde_json::json!({"sy": 3000.0, "ih": 3004.0, "vvh": 3004.8});
        assert!(verify_tile_probe(&zoomed, &tile, 1, false).is_ok());
        // Measured CSS view height prefers the sub-pixel visualViewport value.
        assert_eq!(
            probe_view_height_css(&serde_json::json!({"ih": 3004.0, "vvh": 3004.8})),
            Some(3004.8)
        );
        assert_eq!(
            probe_view_height_css(&serde_json::json!({"ih": 3004.0, "vvh": 0.0})),
            Some(3004.0)
        );
        assert_eq!(probe_view_height_css(&serde_json::json!({})), None);
        // Scroll clamped (page shrank) → clean error naming tile + offsets.
        let bad_scroll = verify_tile_probe(
            &serde_json::json!({"sy": 2500.0, "ih": 3002.0}),
            &tile,
            1,
            false,
        )
        .expect_err("clamped scroll");
        assert!(
            bad_scroll
                .contains("Could not scroll the page to full-page tile 2 at y=3000 (got y=2500)"),
            "{bad_scroll}"
        );
        // View stayed at the original viewport height → clean error.
        let bad_height = verify_tile_probe(
            &serde_json::json!({"sy": 3000.0, "ih": 588.0}),
            &tile,
            1,
            false,
        )
        .expect_err("height");
        assert!(
            bad_height.contains("did not resize to full-page tile 2 height (3002 CSS px)"),
            "{bad_height}"
        );
        let missing =
            verify_tile_probe(&serde_json::json!({}), &tile, 0, false).expect_err("missing");
        assert!(missing.contains("got y=?"), "{missing}");
        // The final tile may clamp slightly below its planned top when zoom
        // rounds the viewport taller than the remaining CSS height; a
        // non-final tile at the same offset is rejected.
        let last_tile = crate::browser_screenshot::TileSpan {
            top_css: 6000.0,
            view_height_css: 1000.0,
        };
        let clamped = serde_json::json!({"sy": 5994.0, "ih": 1000.0});
        assert!(verify_tile_probe(&clamped, &last_tile, 2, true).is_ok());
        assert!(verify_tile_probe(&clamped, &last_tile, 2, false).is_err());
        assert!(verify_tile_probe(
            &serde_json::json!({"sy": 5980.0, "ih": 1000.0}),
            &last_tile,
            2,
            true
        )
        .is_err());
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[tokio::test]
    async fn tiled_full_page_capture_validates_tiles_before_touching_the_view() {
        use crate::browser_screenshot::{TileSpan, MAX_FULL_PAGE_TILES};
        let manager = BrowserManager::detached();
        let target = manager.review_target(None);
        let mut capture = manager.begin_capture(&target).await.unwrap();
        let span = TileSpan {
            top_css: 0.0,
            view_height_css: 3002.0,
        };
        let too_many = vec![span; MAX_FULL_PAGE_TILES + 1];
        let bad_cases: Vec<(Vec<TileSpan>, f64, f64)> = vec![
            (Vec::new(), 519.0, 1.0),
            (too_many, 519.0, 1.0),
            (vec![span], 0.0, 1.0),
            (vec![span], f64::NAN, 1.0),
            (vec![span], 519.0, 0.0),
            (
                vec![TileSpan {
                    top_css: -1.0,
                    view_height_css: 3002.0,
                }],
                519.0,
                1.0,
            ),
            (
                vec![TileSpan {
                    top_css: 0.0,
                    view_height_css: 0.0,
                }],
                519.0,
                1.0,
            ),
            (
                vec![TileSpan {
                    top_css: 20_000.0,
                    view_height_css: 3002.0,
                }],
                519.0,
                1.0,
            ),
        ];
        for (tiles, width, scale) in bad_cases {
            let error = capture
                .screenshot_tiled_full_page_in(
                    crate::browser_screenshot::TiledFullPageRequest {
                        tiles,
                        width_points: width,
                        view_scale_y: scale,
                        snapshot_width_points: None,
                        restore_scroll: (0.0, 0.0),
                    },
                    Duration::from_secs(5),
                )
                .await
                .expect_err("invalid tile request");
            assert!(
                matches!(error, BrowserToolError::InvalidInput(_)),
                "width {width} scale {scale}: {error:?}"
            );
        }
        // A valid tile request with no page still fails cleanly with NoPage.
        let error = capture
            .screenshot_tiled_full_page_in(
                crate::browser_screenshot::TiledFullPageRequest {
                    tiles: vec![
                        span,
                        TileSpan {
                            top_css: 3000.0,
                            view_height_css: 3001.0,
                        },
                    ],
                    width_points: 519.0,
                    view_scale_y: 1.0,
                    snapshot_width_points: None,
                    restore_scroll: (0.0, 0.0),
                },
                Duration::from_secs(5),
            )
            .await
            .expect_err("no page");
        assert!(matches!(error, BrowserToolError::NoPage), "{error:?}");
    }

    // ---- T95 managed downloads (manager-level) -----------------------------

    #[test]
    fn browser_tab_display_labels_are_stable_and_safe() {
        assert_eq!(browser_tab_display_label("browser-1"), "Tab 1");
        assert_eq!(browser_tab_display_label("browser-42"), "Tab 42");
        assert_eq!(browser_tab_display_label("main"), "Tab");
        assert_eq!(browser_tab_display_label("browser-"), "Tab");
        assert_eq!(browser_tab_display_label("other-7"), "Tab");
    }

    #[tokio::test]
    async fn browser_downloads_are_manager_level_and_survive_tab_close_and_close_all() {
        let manager = BrowserManager::detached();
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path().join("Downloads").join("TruongCode");
        *lock_downloads(&manager.downloads) = DownloadStore::with_dir(dir.clone());

        // Empty detached manager: clean empty snapshot, no window/page needed.
        let empty = manager.downloads();
        assert!(empty.entries.is_empty());
        assert_eq!(
            empty.max_entries,
            crate::browser_downloads::MAX_DOWNLOAD_HISTORY
        );

        // A download requested by a real tab is tracked at manager level.
        let state = manager.open_tab(None).expect("open tab");
        let tab_id = state.active_tab_id.expect("tab id");
        let label = state.tabs[0].title.clone();
        assert_eq!(label, "");
        let url = Url::parse("http://127.0.0.1:4188/report.txt").expect("url");
        let (entry, destination) = {
            let mut store = lock_downloads(&manager.downloads);
            store
                .request(Some(&tab_id), Some("Tab 1"), &url, Some("report.txt"))
                .expect("request")
        };
        assert_eq!(entry.tab_id.as_deref(), Some(tab_id.as_str()));
        assert_eq!(manager.downloads().entries.len(), 1);
        std::fs::write(&destination, b"report bytes").expect("write file");
        {
            let mut store = lock_downloads(&manager.downloads);
            let completed = store
                .finish_in(&tab_id, &url, None, true)
                .pop()
                .expect("finish");
            assert_eq!(completed.id, entry.id);
        }

        // Closing the requesting tab and then every tab keeps the history/file.
        manager.close_tab(&tab_id).expect("close tab");
        manager.close_all();
        let after_close = manager.downloads();
        assert_eq!(after_close.entries.len(), 1);
        assert_eq!(after_close.entries[0].id, entry.id);
        assert_eq!(after_close.entries[0].tab_label.as_deref(), Some("Tab 1"));
        assert!(destination.exists(), "closing tabs never deletes files");
        assert_eq!(
            manager.downloads().entries[0].status,
            crate::browser_downloads::DownloadStatus::Completed
        );

        // Unknown / in-flight ids are clean errors (never panic, never launch).
        assert_eq!(
            manager.open_download("dl_nope").expect_err("unknown open"),
            crate::browser_downloads::UNKNOWN_DOWNLOAD_ERROR
        );
        assert_eq!(
            manager
                .reveal_download("dl_nope")
                .expect_err("unknown reveal"),
            crate::browser_downloads::UNKNOWN_DOWNLOAD_ERROR
        );

        // Clear history removes finished entries but never files.
        let cleared = manager.clear_downloads();
        assert!(cleared.entries.is_empty());
        assert!(destination.exists(), "clearing history never deletes files");
        assert!(manager.downloads().entries.is_empty());
    }

    #[tokio::test]
    async fn browser_downloads_clear_keeps_in_flight_entries_and_rejects_them_for_open() {
        let manager = BrowserManager::detached();
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path().join("Downloads").join("TruongCode");
        *lock_downloads(&manager.downloads) = DownloadStore::with_dir(dir);
        let url = Url::parse("http://127.0.0.1:4188/slow.bin").expect("url");
        let entry = {
            let mut store = lock_downloads(&manager.downloads);
            store
                .request(None, None, &url, Some("slow.bin"))
                .expect("request")
                .0
        };
        // Still downloading: not openable/revealable yet, and Clear keeps it.
        assert_eq!(
            manager
                .open_download(&entry.id)
                .expect_err("in flight open"),
            crate::browser_downloads::DOWNLOAD_IN_PROGRESS_ERROR
        );
        assert_eq!(
            manager
                .reveal_download(&entry.id)
                .expect_err("in flight reveal"),
            crate::browser_downloads::DOWNLOAD_IN_PROGRESS_ERROR
        );
        let snapshot = manager.clear_downloads();
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].id, entry.id);
        assert_eq!(
            snapshot.entries[0].status,
            crate::browser_downloads::DownloadStatus::Downloading
        );
    }
}
