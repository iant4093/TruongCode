//! T38 — in-app browser foundation: URL policy, native child-webview lifecycle
//! and the Rust side of the Browser panel.
//!
//! The desktop app embeds one Tauri *child webview* (WKWebView on macOS,
//! WebView2 on Windows, WebKitGTK on Linux) inside the `main` window. It is a
//! real native browser view, not an iframe and not a CEF bundle. This module
//! owns everything about it that must not be trusted to the page:
//!
//! * **URL policy** ([`validate_browser_url`]) — only `https://` anywhere,
//!   `http://` for loopback / private-LAN / single-label dev hosts, and
//!   `about:blank`. `file:`, `javascript:`, `data:`, `blob:`, any other scheme,
//!   embedded credentials and over-long URLs are rejected. The same policy runs
//!   for URL-bar/tool input *and* in the webview's `on_navigation` handler, so
//!   a link click, redirect or script navigation cannot escape it.
//! * **Hostile surfaces disabled** — new windows/pop-ups are denied, downloads
//!   are denied, every permission request (camera, microphone, geolocation,
//!   notifications, clipboard, …) is denied, the webview is incognito (no
//!   persistent cookies/storage) and devtools are never opened by this module.
//! * **Cleartext HTTP is local-only by default** — public `http://` sites are
//!   rejected (use `https://`); loopback/private-LAN `http://` still works for
//!   local dev servers, which is what the live QA fixture uses.
//! * **No IPC for page content** — the child webview is labelled `browser`,
//!   which matches no capability (`capabilities/default.json` scopes to
//!   `webviews: ["main"]`), so page JavaScript cannot invoke app commands.
//! * **Bounds/show ownership** — the frontend measures the panel content rect
//!   and calls [`browser_set_bounds`] with logical pixels + a `visible` flag.
//!   The native view is hidden whenever an HTML overlay could cover it; this
//!   module never guesses about DOM state.
//! * **History** — [`History`] tracks back/forward entries from explicit
//!   navigations and from `on_navigation` hooks, so the toolbar's back/forward
//!   buttons and `browser_back`/`browser_forward` tools agree.
//!
//! Browser page content is untrusted data. Tools built on top of this module
//! (`browser_tools.rs`) label their output accordingly; this module itself
//! never executes page content.

use std::fmt;
use std::net::IpAddr;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent, PermissionResponse};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, State, Url, Webview, WebviewUrl,
};

/// Tauri event carrying every [`BrowserState`] change to the main webview.
pub const BROWSER_STATE_EVENT: &str = "browser-state";

/// Tauri event asking the workbench to show the Browser panel. Emitted by
/// agent tools when they navigate, so a tool-opened page is visible to the
/// user even if the panel was closed. User-driven URL-bar navigation does not
/// need it (the panel is already open).
pub const BROWSER_SHOW_PANEL_EVENT: &str = "browser-show-panel";

/// Label of the child webview. Deliberately NOT `main`: only the main webview
/// matches `capabilities/default.json`'s `webviews` scope.
pub const BROWSER_WEBVIEW_LABEL: &str = "browser";

/// Hard cap on URL-bar/tool input length (characters).
pub const MAX_URL_LENGTH: usize = 8192;

/// The child webview is created at most once; these caps keep a hostile
/// frontend measurement from asking the platform for absurd frames.
const MAX_BOUND_DIMENSION: i32 = 10_000;
const MAX_BOUND_ORIGIN: i32 = 20_000;

/// Clean error text shared by every browser entry point that needs a page.
pub const NO_PAGE_ERROR: &str =
    "No page is loaded. Open the Browser panel and navigate to a URL first.";

/// Clean error text when the browser host is not attached to a Tauri window
/// (unit tests with a detached manager, or a window that failed to build).
pub const NO_WINDOW_ERROR: &str = "The in-app browser is not available in this window.";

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

/// A short, single-line form of a URL for error text (never full page data).
fn short_url(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(max_chars)
        .collect();
    if raw.chars().count() > max_chars {
        format!("{cleaned}…")
    } else {
        cleaned
    }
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

/// Everything the Browser panel chrome needs to render; serialized snake_case
/// to the frontend and emitted on [`BROWSER_STATE_EVENT`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct BrowserState {
    /// True once a native child webview exists (a page has been opened).
    pub page_open: bool,
    /// Current top-level URL (empty before the first navigation).
    pub url: String,
    /// Current `document.title` (bounded; empty before the first load).
    pub title: String,
    /// True between navigation start and page-load finish (or until stop).
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// Last blocked navigation / pop-up / download / load error, clearable by
    /// the next accepted navigation. `None` when healthy.
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------
// History model (pure, unit-tested)
// ---------------------------------------------------------------------------

/// Back/forward stack for the single active page. Entries are normalized URL
/// strings; duplicates of the current entry are ignored (reload / same-URL
/// navigation do not grow the stack). Navigating after going back truncates the
/// forward entries, as a browser does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    entries: Vec<String>,
    index: usize,
}

impl History {
    /// Replace the whole stack with one URL (used when the webview is created).
    pub fn reset(&mut self, url: &str) {
        self.entries = vec![url.to_owned()];
        self.index = 0;
    }

    /// Record a top-level navigation to `url` unless it is already current.
    pub fn record(&mut self, url: &str) {
        if self.current() == Some(url) {
            return;
        }
        let keep = self.index.saturating_add(1).min(self.entries.len());
        self.entries.truncate(keep);
        self.entries.push(url.to_owned());
        self.index = self.entries.len().saturating_sub(1);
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
        self.entries.get(self.index).map(String::as_str)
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

struct BrowserInner {
    webview: Option<Webview>,
    visible: bool,
    bounds: BrowserBounds,
    state: BrowserState,
    history: History,
    /// Bumped on every accepted top-level navigation so a late `document.title`
    /// callback from the previous page cannot overwrite the new page's title.
    nav_generation: u64,
}

impl BrowserInner {
    fn new() -> Self {
        Self {
            webview: None,
            visible: false,
            bounds: clamp_bounds(BrowserBounds::default()),
            state: BrowserState::default(),
            history: History::default(),
            nav_generation: 0,
        }
    }

    fn sync_history_flags(&mut self) {
        self.state.can_go_back = self.history.can_go_back();
        self.state.can_go_forward = self.history.can_go_forward();
    }

    fn set_error(&mut self, message: String) {
        self.state.error = Some(message);
        self.state.loading = false;
    }
}

/// Owns the single in-app browser child webview and its state.
///
/// Stored as `Arc<BrowserManager>` in Tauri state. `app` is `None` only for the
/// detached manager used by command-level unit tests: every entry point that
/// would need a real window then returns [`NO_WINDOW_ERROR`] cleanly instead of
/// panicking, which is also what happens on a platform where the main window is
/// unavailable.
pub struct BrowserManager {
    app: Option<AppHandle>,
    inner: Arc<Mutex<BrowserInner>>,
    /// Serializes child-webview creation so two concurrent commands can never
    /// race `add_child` with the same label.
    creation: Mutex<()>,
}

impl fmt::Debug for BrowserManager {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = lock_inner(&self.inner);
        formatter
            .debug_struct("BrowserManager")
            .field("attached", &self.app.is_some())
            .field("page_open", &inner.state.page_open)
            .field("visible", &inner.visible)
            .field("bounds", &inner.bounds)
            .finish()
    }
}

fn lock_inner(shared: &Arc<Mutex<BrowserInner>>) -> MutexGuard<'_, BrowserInner> {
    shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn publish(app: &AppHandle, state: &BrowserState) {
    // Emit ONLY to the app webview. `AppHandle::emit` broadcasts to every
    // webview, including the child browser page; emitting from inside the
    // child's own navigation-policy callback re-enters WebKit and cancels the
    // navigation (found in live QA: link clicks updated the URL bar but never
    // loaded the target). The page must not receive app events anyway — it has
    // no capability to listen for them.
    let _ = app.emit_to(
        tauri::EventTarget::webview("main"),
        BROWSER_STATE_EVENT,
        state,
    );
}

fn publish_shared(app: &AppHandle, shared: &Arc<Mutex<BrowserInner>>) {
    let state = lock_inner(shared).state.clone();
    publish(app, &state);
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

/// `on_navigation` policy + history/state bookkeeping. Returns whether the
/// navigation may proceed.
fn handle_navigation(shared: &Arc<Mutex<BrowserInner>>, app: &AppHandle, url: &Url) -> bool {
    debug_log(&format!("on_navigation {}", short_url(url.as_str(), 140)));
    if !is_allowed_browser_url(url) {
        let mut inner = lock_inner(shared);
        let reason = match validate_parsed_url(url) {
            Err(error) => error.to_string(),
            Ok(()) => "Blocked by the browser URL policy.".to_owned(),
        };
        inner.set_error(format!(
            "Blocked navigation to {}: {reason}",
            short_url(url.as_str(), 160)
        ));
        let state = inner.state.clone();
        drop(inner);
        publish(app, &state);
        return false;
    }
    let url_string = url.as_str().to_owned();
    let mut inner = lock_inner(shared);
    inner.state.error = None;
    if inner.history.current() != Some(url_string.as_str()) {
        inner.history.record(&url_string);
    }
    inner.state.url = url_string;
    inner.sync_history_flags();
    inner.nav_generation = inner.nav_generation.wrapping_add(1);
    let state = inner.state.clone();
    drop(inner);
    // Defer out of the WebKit navigation-policy callback: a synchronous event
    // emit evaluates JS in the main webview and can disturb the pending
    // navigation decision. The state snapshot is already updated, so the
    // event arrives a moment later with the same values.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        publish(&app, &state);
    });
    true
}

/// `on_page_load` hook: tracks loading state and refreshes the title/final URL
/// from the document after load finishes.
fn handle_page_load(
    shared: &Arc<Mutex<BrowserInner>>,
    app: &AppHandle,
    webview: &Webview,
    event: PageLoadEvent,
    url: &Url,
) {
    match event {
        PageLoadEvent::Started => {
            debug_log(&format!(
                "page load started {}",
                short_url(url.as_str(), 140)
            ));
            let url_string = url.as_str().to_owned();
            let mut inner = lock_inner(shared);
            inner.state.loading = true;
            inner.state.url = url_string;
            let state = inner.state.clone();
            drop(inner);
            publish(app, &state);
        }
        PageLoadEvent::Finished => {
            debug_log(&format!(
                "page load finished {}",
                short_url(url.as_str(), 140)
            ));
            let generation = {
                let mut inner = lock_inner(shared);
                inner.state.loading = false;
                inner.nav_generation
            };
            // `document.title` and the final (post-redirect) URL are only
            // accurate once the document finished loading; ask the page and
            // apply the answer only if no newer navigation started meanwhile.
            let shared_callback = Arc::clone(shared);
            let app_callback = app.clone();
            let _ = webview.eval_with_callback(
                "({ url: String(location.href), title: String(document.title || '') })",
                move |raw| {
                    debug_log(&format!("title callback raw={}", short_url(&raw, 200)));
                    let Some(value) = parse_eval_value(&raw) else {
                        return;
                    };
                    let page_url = value
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let title: String = value
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .chars()
                        .take(300)
                        .collect();
                    let mut inner = lock_inner(&shared_callback);
                    if inner.nav_generation != generation {
                        return;
                    }
                    if !page_url.is_empty() {
                        inner.state.url = page_url;
                    }
                    inner.state.title = title;
                    inner.state.loading = false;
                    let state = inner.state.clone();
                    drop(inner);
                    publish(&app_callback, &state);
                },
            );
            publish_shared(app, shared);
        }
    }
}

impl BrowserManager {
    /// Build the manager for the real application window. No webview is
    /// created until the first [`BrowserManager::navigate`] call.
    pub fn new(app: AppHandle) -> Self {
        Self {
            app: Some(app),
            inner: Arc::new(Mutex::new(BrowserInner::new())),
            creation: Mutex::new(()),
        }
    }

    /// Detached manager used by command-level tests: state/bounds/policy work,
    /// real webview operations return [`NO_WINDOW_ERROR`] cleanly.
    #[cfg(test)]
    pub(crate) fn detached() -> Self {
        Self {
            app: None,
            inner: Arc::new(Mutex::new(BrowserInner::new())),
            creation: Mutex::new(()),
        }
    }

    /// Snapshot of the current browser state.
    pub fn state(&self) -> BrowserState {
        lock_inner(&self.inner).state.clone()
    }

    /// Set (or hide) the native webview frame. The frontend calls this on every
    /// measured rectangle change and with `visible: false` whenever an HTML
    /// overlay could cover the panel, the panel is closed, or the view leaves
    /// the workbench.
    pub fn apply_frame(
        &self,
        visible: bool,
        bounds: BrowserBounds,
    ) -> Result<BrowserState, String> {
        let bounds = clamp_bounds(bounds);
        let webview = {
            let mut inner = lock_inner(&self.inner);
            let changed = inner.visible != visible || inner.bounds != bounds;
            inner.visible = visible;
            inner.bounds = bounds;
            if changed {
                debug_log(&format!(
                    "apply_frame visible={visible} bounds=({},{},{}x{}) page={}",
                    bounds.x,
                    bounds.y,
                    bounds.w,
                    bounds.h,
                    inner.webview.is_some()
                ));
            }
            inner.webview.clone()
        };
        if let Some(webview) = webview {
            let result = (|| -> tauri::Result<()> {
                webview.set_position(LogicalPosition::new(bounds.x as f64, bounds.y as f64))?;
                webview.set_size(LogicalSize::new(bounds.w as f64, bounds.h as f64))?;
                if visible {
                    webview.show()?;
                } else {
                    webview.hide()?;
                }
                Ok(())
            })();
            if let Err(error) = result {
                let mut inner = lock_inner(&self.inner);
                inner.set_error(format!("Could not position the browser view: {error}"));
                let state = inner.state.clone();
                drop(inner);
                self.publish(&state);
                return Ok(state);
            }
        }
        let state = self.state();
        self.publish(&state);
        Ok(state)
    }

    fn publish(&self, state: &BrowserState) {
        if let Some(app) = &self.app {
            publish(app, state);
        }
    }

    /// Create the child webview at `url` (first navigation), or navigate the
    /// existing page. Validation happens before any side effect.
    pub fn navigate(&self, raw: &str) -> Result<BrowserState, String> {
        let url = validate_browser_url(raw).map_err(|error| error.to_string())?;
        let url_string = url.as_str().to_owned();

        // Existing page: record history, update state synchronously, then ask
        // the platform webview to load the URL.
        let existing = {
            let mut inner = lock_inner(&self.inner);
            if let Some(webview) = inner.webview.clone() {
                inner.history.record(&url_string);
                inner.state.url = url_string.clone();
                inner.state.title.clear();
                inner.state.loading = true;
                inner.state.error = None;
                inner.sync_history_flags();
                inner.nav_generation = inner.nav_generation.wrapping_add(1);
                Some(webview)
            } else {
                None
            }
        };
        if let Some(webview) = existing {
            debug_log(&format!(
                "navigate existing {}",
                short_url(url.as_str(), 140)
            ));
            if let Err(error) = webview.navigate(url) {
                let mut inner = lock_inner(&self.inner);
                inner.set_error(format!("Could not navigate to the page: {error}"));
                let state = inner.state.clone();
                drop(inner);
                self.publish(&state);
                return Err(format!("Could not navigate to the page: {error}"));
            }
            let state = self.state();
            self.publish(&state);
            return Ok(state);
        }

        self.create_and_navigate(url, url_string)
    }

    fn create_and_navigate(&self, url: Url, url_string: String) -> Result<BrowserState, String> {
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
        {
            let inner = lock_inner(&self.inner);
            if inner.webview.is_some() {
                // Another command created it while we waited for the guard.
                drop(inner);
                return self.navigate(url.as_str());
            }
        }

        let bounds = {
            let mut inner = lock_inner(&self.inner);
            inner.history.reset(&url_string);
            inner.state = BrowserState {
                page_open: false,
                url: url_string.clone(),
                title: String::new(),
                loading: true,
                can_go_back: false,
                can_go_forward: false,
                error: None,
            };
            inner.nav_generation = inner.nav_generation.wrapping_add(1);
            inner.bounds
        };

        let app_nav = app.clone();
        let shared_nav = Arc::clone(&self.inner);
        let app_popup = app.clone();
        let shared_popup = Arc::clone(&self.inner);
        let app_download = app.clone();
        let shared_download = Arc::clone(&self.inner);
        let app_load = app.clone();
        let shared_load = Arc::clone(&self.inner);

        let builder = tauri::webview::WebviewBuilder::new(
            BROWSER_WEBVIEW_LABEL,
            WebviewUrl::External(url.clone()),
        )
        // Policy is enforced for every top-level navigation (link click,
        // redirect, script navigation, form submit, our own navigate()).
        .on_navigation(move |target| handle_navigation(&shared_nav, &app_nav, target))
        .on_new_window(move |target, _features| {
            debug_log(&format!(
                "on_new_window blocked {}",
                short_url(target.as_str(), 140)
            ));
            let mut inner = lock_inner(&shared_popup);
            inner.set_error(format!(
                "Pop-up blocked: {}",
                short_url(target.as_str(), 160)
            ));
            let state = inner.state.clone();
            drop(inner);
            publish(&app_popup, &state);
            NewWindowResponse::Deny
        })
        .on_download(move |_webview, event| {
            debug_log("on_download");
            if let DownloadEvent::Requested { url, .. } = event {
                let mut inner = lock_inner(&shared_download);
                inner.set_error(format!(
                    "Downloads are blocked: {}",
                    short_url(url.as_str(), 160)
                ));
                let state = inner.state.clone();
                drop(inner);
                publish(&app_download, &state);
            }
            // Never allow a download in the in-app browser (M1a).
            false
        })
        .on_permission_request(|_webview, _kind| {
            // Camera, microphone, geolocation, notifications, clipboard,
            // display capture, MIDI, … — never granted to embedded pages.
            PermissionResponse::Deny
        })
        .on_page_load(move |webview, payload| {
            handle_page_load(
                &shared_load,
                &app_load,
                &webview,
                payload.event(),
                payload.url(),
            );
        })
        // No persistent cookies/localStorage across launches: the embedded
        // browser is a disposable, unauthenticated-by-default view.
        .incognito(true)
        .initialization_script(
            "(() => { try { window.__truongcodeEmbeddedBrowser = true; } catch (_) {} })();",
        );

        debug_log(&format!(
            "creating child webview at ({}, {}) {}x{} for {}",
            bounds.x,
            bounds.y,
            bounds.w,
            bounds.h,
            short_url(url_string.as_str(), 140)
        ));
        let created = window.add_child(
            builder,
            LogicalPosition::new(bounds.x as f64, bounds.y as f64),
            LogicalSize::new(bounds.w as f64, bounds.h as f64),
        );
        let webview = match created {
            Ok(webview) => webview,
            Err(error) => {
                let mut inner = lock_inner(&self.inner);
                inner.history.clear();
                inner.state = BrowserState {
                    page_open: false,
                    error: Some(format!("Could not open the in-app browser view: {error}")),
                    ..BrowserState::default()
                };
                let state = inner.state.clone();
                drop(inner);
                self.publish(&state);
                return Err(format!("Could not open the in-app browser view: {error}"));
            }
        };

        let visible = {
            let mut inner = lock_inner(&self.inner);
            inner.webview = Some(webview.clone());
            inner.state.page_open = true;
            inner.visible
        };
        if !visible {
            // The panel is closed or obscured: never flash the page on screen.
            let _ = webview.hide();
        }
        let state = self.state();
        self.publish(&state);
        Ok(state)
    }

    /// Navigate one entry back. Updates the history model and state before
    /// asking the page to move, and rolls back if the platform call fails.
    pub fn back(&self) -> Result<BrowserState, String> {
        self.move_history(true)
    }

    /// Navigate one entry forward.
    pub fn forward(&self) -> Result<BrowserState, String> {
        self.move_history(false)
    }

    fn move_history(&self, going_back: bool) -> Result<BrowserState, String> {
        let (webview, target) = {
            let mut inner = lock_inner(&self.inner);
            let Some(webview) = inner.webview.clone() else {
                return Err(NO_PAGE_ERROR.to_owned());
            };
            let target = if going_back {
                inner.history.back()
            } else {
                inner.history.forward()
            };
            let Some(target) = target else {
                return Err(if going_back {
                    "No previous page in the browser history.".to_owned()
                } else {
                    "No next page in the browser history.".to_owned()
                });
            };
            inner.state.url = target.clone();
            inner.state.error = None;
            inner.state.loading = true;
            inner.sync_history_flags();
            (webview, target)
        };
        // Back/forward re-navigate the recorded history URL instead of calling
        // `history.back()`: the child WKWebView is driven by Tauri's
        // `Webview::navigate` for URL-bar entries, which does not add entries to
        // WebKit's own back-forward list, so JS history.back() silently did
        // nothing after a URL-bar navigation (found in live QA). Our
        // [`History`] model is the single source of truth for the toolbar/tools.
        let target_url = match Url::parse(&target) {
            Ok(parsed) => parsed,
            Err(error) => {
                let mut inner = lock_inner(&self.inner);
                inner.set_error(format!("Could not restore the history entry: {error}"));
                let state = inner.state.clone();
                drop(inner);
                self.publish(&state);
                return Err(format!("Could not restore the history entry: {error}"));
            }
        };
        debug_log(&format!(
            "move history {} -> {}",
            if going_back { "back" } else { "forward" },
            short_url(&target, 140)
        ));
        if let Err(error) = webview.navigate(target_url) {
            // Roll the model back so it keeps matching the page on screen.
            let mut inner = lock_inner(&self.inner);
            if going_back {
                let _ = inner.history.forward();
            } else {
                let _ = inner.history.back();
            }
            if let Some(current) = inner.history.current() {
                inner.state.url = current.to_owned();
            }
            inner.sync_history_flags();
            inner.set_error(format!(
                "Could not {} in the browser history: {error}",
                if going_back { "go back" } else { "go forward" }
            ));
            let state = inner.state.clone();
            drop(inner);
            self.publish(&state);
            return Err(format!(
                "Could not {} the page: {error}",
                if going_back {
                    "go back to"
                } else {
                    "go forward to"
                }
            ));
        }
        let state = self.state();
        let _ = target;
        self.publish(&state);
        Ok(state)
    }

    /// Reload the current page (same history entry).
    pub fn reload(&self) -> Result<BrowserState, String> {
        let webview = {
            let mut inner = lock_inner(&self.inner);
            let Some(webview) = inner.webview.clone() else {
                return Err(NO_PAGE_ERROR.to_owned());
            };
            inner.state.loading = true;
            inner.state.error = None;
            inner.state.title.clear();
            webview
        };
        if let Err(error) = webview.reload() {
            let mut inner = lock_inner(&self.inner);
            inner.set_error(format!("Could not reload the page: {error}"));
            let state = inner.state.clone();
            drop(inner);
            self.publish(&state);
            return Err(format!("Could not reload the page: {error}"));
        }
        let state = self.state();
        self.publish(&state);
        Ok(state)
    }

    /// Stop the in-flight load (`window.stop()`), leaving the page as rendered.
    pub fn stop(&self) -> Result<BrowserState, String> {
        let webview = {
            let inner = lock_inner(&self.inner);
            let Some(webview) = inner.webview.clone() else {
                return Err(NO_PAGE_ERROR.to_owned());
            };
            webview
        };
        if let Err(error) = webview.eval("window.stop()") {
            return Err(format!("Could not stop loading the page: {error}"));
        }
        let mut inner = lock_inner(&self.inner);
        inner.state.loading = false;
        let state = inner.state.clone();
        drop(inner);
        self.publish(&state);
        Ok(state)
    }

    /// Give keyboard focus to the native page (used after the user submits the
    /// URL bar or presses a toolbar navigation button). Tools never call this,
    /// so agent-driven navigation cannot steal the composer's focus.
    pub fn focus(&self) -> Result<(), String> {
        let webview = lock_inner(&self.inner).webview.clone();
        match webview {
            Some(webview) => webview
                .set_focus()
                .map_err(|error| format!("Could not focus the browser page: {error}")),
            None => Ok(()),
        }
    }

    /// Close the child webview and reset state (app exit / tests). Idempotent.
    pub fn shutdown(&self) {
        let webview = {
            let mut inner = lock_inner(&self.inner);
            let webview = inner.webview.take();
            inner.history.clear();
            inner.state = BrowserState::default();
            inner.visible = false;
            webview
        };
        if let Some(webview) = webview {
            let _ = webview.close();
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

/// Open a validated http(s) URL in the user's default system browser. The URL
/// is passed as a single argv element to `open` / `xdg-open` / `explorer` —
/// never through a shell — and stdio is nulled with a detached reaper.
pub fn open_external_url(raw: &str) -> Result<(), String> {
    let url = validate_external_browser_url(raw).map_err(|error| error.to_string())?;
    let (program, args) =
        external_open_plan(&url, cfg!(target_os = "linux"), cfg!(target_os = "windows"));
    let mut command = Command::new(&program);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not open the system browser: {error}"))?;
    let _ = std::thread::Builder::new()
        .name("tc-browser-open-reaper".to_owned())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

// ---------------------------------------------------------------------------
// Tauri commands (IPC surface used by the Browser panel)
// ---------------------------------------------------------------------------

/// Current browser state (called on panel mount / after reconnects).
#[tauri::command]
pub async fn browser_state(
    manager: State<'_, Arc<BrowserManager>>,
) -> Result<BrowserState, String> {
    Ok(manager.state())
}

/// Set the native webview's logical-pixel frame and show/hide it. The frontend
/// owns visibility: `visible: false` whenever an HTML overlay could cover the
/// panel, the panel is closed, or the app left the workbench.
#[tauri::command]
pub async fn browser_set_bounds(
    manager: State<'_, Arc<BrowserManager>>,
    visible: bool,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> Result<BrowserState, String> {
    manager.apply_frame(visible, BrowserBounds { x, y, w, h })
}

/// Validate + navigate the in-app browser (creates the native webview on the
/// first call). Invalid URLs are rejected before any side effect.
#[tauri::command]
pub async fn browser_navigate(
    manager: State<'_, Arc<BrowserManager>>,
    url: String,
) -> Result<BrowserState, String> {
    manager.navigate(&url)
}

#[tauri::command]
pub async fn browser_back(manager: State<'_, Arc<BrowserManager>>) -> Result<BrowserState, String> {
    manager.back()
}

#[tauri::command]
pub async fn browser_forward(
    manager: State<'_, Arc<BrowserManager>>,
) -> Result<BrowserState, String> {
    manager.forward()
}

#[tauri::command]
pub async fn browser_reload(
    manager: State<'_, Arc<BrowserManager>>,
) -> Result<BrowserState, String> {
    manager.reload()
}

#[tauri::command]
pub async fn browser_stop(manager: State<'_, Arc<BrowserManager>>) -> Result<BrowserState, String> {
    manager.stop()
}

/// Focus the native page (after user-driven URL-bar/toolbar navigation).
#[tauri::command]
pub async fn browser_focus(manager: State<'_, Arc<BrowserManager>>) -> Result<(), String> {
    manager.focus()
}

/// Open the current page in the system default browser through a validated,
/// shell-free OS launcher (the scoped `openExternalUrl` helper only allows the
/// fixed GitHub/docs allowlist, which arbitrary pages must not widen).
#[tauri::command]
pub async fn browser_open_external(url: String) -> Result<(), String> {
    open_external_url(&url)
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
    /// A tool argument was missing or malformed.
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
    /// Evaluate `script` in the current page and return its JSON result.
    ///
    /// Used by `browser_snapshot`, `browser_find`, `browser_evaluate`,
    /// `browser_click`, `browser_fill`, `browser_press` and `browser_scroll`.
    /// The script is authored by this crate or passed through a node-only
    /// expression; page content is never concatenated into code.
    pub async fn eval_json(&self, script: &str) -> Result<Value, BrowserToolError> {
        let webview = lock_inner(&self.inner).webview.clone();
        let Some(webview) = webview else {
            return Err(BrowserToolError::NoPage);
        };
        let (sender, receiver) = tokio::sync::oneshot::channel::<String>();
        let sender = std::sync::Mutex::new(Some(sender));
        webview
            .eval_with_callback(script.to_owned(), move |raw| {
                if let Ok(mut guard) = sender.lock() {
                    if let Some(sender) = guard.take() {
                        let _ = sender.send(raw);
                    }
                }
            })
            .map_err(|error| {
                BrowserToolError::Unavailable(format!("Could not run page script: {error}"))
            })?;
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

    /// Internal (non-command) navigation used by agent tools; returns the
    /// state or a typed tool error. On success it asks the frontend to show
    /// the Browser panel (tool-driven pages must be visible to the user).
    pub fn tool_navigate(&self, raw: &str) -> Result<BrowserState, BrowserToolError> {
        match validate_browser_url(raw) {
            Ok(_) => match self.navigate(raw) {
                Ok(state) => {
                    if let Some(app) = &self.app {
                        let _ = app.emit_to(
                            tauri::EventTarget::webview("main"),
                            BROWSER_SHOW_PANEL_EVENT,
                            (),
                        );
                    }
                    Ok(state)
                }
                Err(error) => {
                    if error == NO_WINDOW_ERROR {
                        Err(BrowserToolError::Unavailable(error))
                    } else {
                        Err(BrowserToolError::InvalidInput(error))
                    }
                }
            },
            Err(error) => Err(BrowserToolError::InvalidInput(error.to_string())),
        }
    }

    /// Wait until the page finishes loading or `timeout` elapses. Returns the
    /// latest state; `Ok(state)` even on timeout (the tool reports `loading`).
    pub async fn wait_for_idle(&self, timeout: Duration) -> BrowserState {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let state = self.state();
            if !state.loading || tokio::time::Instant::now() >= deadline {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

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
    fn detached_manager_reports_clean_errors_and_never_panics() {
        let manager = BrowserManager::detached();
        assert_eq!(manager.state(), BrowserState::default());

        // Validation happens before any window access.
        let invalid = manager
            .navigate("javascript:alert(1)")
            .expect_err("invalid");
        assert!(invalid.contains("Only https://"), "{invalid}");
        assert_eq!(manager.state(), BrowserState::default());

        // A valid URL needs a real window: clean, stable error; state untouched.
        let unavailable = manager
            .navigate("https://example.com/")
            .expect_err("no window");
        assert_eq!(unavailable, NO_WINDOW_ERROR);
        assert_eq!(manager.state(), BrowserState::default());

        assert_eq!(manager.back().expect_err("back"), NO_PAGE_ERROR);
        assert_eq!(manager.forward().expect_err("forward"), NO_PAGE_ERROR);
        assert_eq!(manager.reload().expect_err("reload"), NO_PAGE_ERROR);
        assert_eq!(manager.stop().expect_err("stop"), NO_PAGE_ERROR);
        assert!(manager.focus().is_ok());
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
}
