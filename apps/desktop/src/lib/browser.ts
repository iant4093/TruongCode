// T38 — pure helpers for the in-app Browser panel.
//
// No React/DOM-mutating/Tauri here so URL validation, overlay detection,
// native-webview geometry and shortcut handling are unit-testable and shared
// with `components/BrowserPanel.tsx` and `App.tsx`.
//
// The URL rules intentionally mirror `validate_browser_url` in
// `apps/desktop/src-tauri/src/browser.rs` (which is the authority: the
// backend re-validates every URL on the command path and in the child
// webview's `on_navigation` hook). The frontend copy exists only to show an
// immediate inline error without a round trip; a disagreement can never widen
// what the browser actually loads.

import type { BrowserControl, BrowserPageReference, BrowserState } from '../contract';
import type { QuoteDraft } from './messageQuotes';

export const BROWSER_MAX_URL_LENGTH = 8192;

/** Minimum measured content rectangle before the native view is shown. */
export const MIN_BROWSER_CONTENT = 8;

/** Browsers with no scheme that look like local dev servers get `http://`,
 * everything else defaults to `https://` (official browsers try https first). */
const SCHEME_LIKE_NON_HIERARCHICAL = new Set([
  'about',
  'javascript',
  'data',
  'file',
  'blob',
  'mailto',
  'ftp',
  'ws',
  'wss',
  'chrome',
  'view-source',
]);

export type BrowserUrlResult =
  | { ok: true; url: string }
  | { ok: false; error: string };

/** True when `host` is loopback, a private/LAN/link-local IP, an mDNS `.local`
 * name or a single-label development hostname. Mirrors `is_local_http_host`
 * in `browser.rs` (Tailscale/CGNAT 100.64.0.0/10 counts as private). */
export function isLocalHttpHost(hostname: string): boolean {
  const host = hostname
    .trim()
    .replace(/^\[/, '')
    .replace(/\]$/, '')
    .replace(/\.$/, '')
    .toLowerCase();
  if (!host) return false;
  if (host === 'localhost' || host.endsWith('.localhost') || host.endsWith('.local')) {
    return true;
  }
  if (/^\d{1,3}(\.\d{1,3}){3}$/.test(host)) {
    const parts = host.split('.').map(Number);
    if (parts.some((part) => part > 255)) return false;
    const [a, b] = parts;
    return (
      a === 127 ||
      a === 10 ||
      (a === 172 && b >= 16 && b <= 31) ||
      (a === 192 && b === 168) ||
      (a === 169 && b === 254) ||
      a === 0 ||
      (a === 100 && b >= 64 && b <= 127)
    );
  }
  if (host === '::1' || host === '::') return true;
  if (/^f[cd][0-9a-f]{2}:/.test(host)) return true; // fc00::/7 unique local
  if (/^fe[89ab][0-9a-f]:/.test(host)) return true; // fe80::/10 link local
  if (host.includes(':')) return false; // other IPv6 literals
  return !host.includes('.'); // single-label dev hostname (`devbox:3000`)
}

/** Decide whether a bare (scheme-less) input names a local host so it should
 * get `http://` instead of `https://`. */
export function bareInputUsesHttp(input: string): boolean {
  let authority = input.split(/[/?#]/, 1)[0] ?? '';
  const at = authority.lastIndexOf('@');
  if (at >= 0) authority = authority.slice(at + 1);
  let host = authority;
  if (authority.startsWith('[')) {
    const end = authority.indexOf(']');
    host = end > 0 ? authority.slice(0, end + 1) : authority;
  } else {
    host = authority.replace(/:\d+$/, '');
  }
  return isLocalHttpHost(host);
}

/** Does `input` start with an explicit URL scheme (as opposed to a bare
 * `host:port` such as `localhost:3000` or `example.com:8080`)? */
export function hasExplicitScheme(input: string): boolean {
  const match = /^([a-zA-Z][a-zA-Z0-9+.-]*):/.exec(input);
  if (!match) return false;
  const scheme = match[1].toLowerCase();
  const rest = input.slice(match[0].length);
  if (rest.startsWith('//')) return true;
  if (SCHEME_LIKE_NON_HIERARCHICAL.has(scheme)) return true;
  // `example.com:8080` — a dot in the "scheme" is a hostname, never a scheme.
  if (scheme.includes('.')) return false;
  // `localhost:3000`, `devbox:5173/path` — host:port, not a scheme.
  if (/^\d+([/?#]|$)/.test(rest)) return false;
  return true;
}

function unsupportedScheme(scheme: string): string {
  return `Only https://, local http:// and about:blank can be opened in the in-app browser (not \`${scheme}:\`).`;
}

/**
 * Validate + normalize one URL-bar entry. Mirrors the Rust URL policy:
 * `https://` anywhere, `http://` only for localhost/private-LAN hosts,
 * `about:blank`; no embedded credentials, no `file:`/`javascript:`/`data:`/
 * `blob:`/unknown schemes, no control characters, bounded length.
 * Bare hosts get `https://` (or `http://` for local hosts).
 */
export function normalizeBrowserUrl(raw: string): BrowserUrlResult {
  const trimmed = raw.trim();
  if (!trimmed) return { ok: false, error: 'Enter a URL to open.' };
  if ([...trimmed].length > BROWSER_MAX_URL_LENGTH) {
    return {
      ok: false,
      error: `That URL is too long (limit ${BROWSER_MAX_URL_LENGTH} characters).`,
    };
  }
  if (/[\u0000-\u001f\u007f]/.test(trimmed)) {
    return { ok: false, error: 'That URL contains control characters.' };
  }
  // Relative paths / scheme-relative URLs have no base here: reject them as
  // invalid (matches Rust `Url::parse` on the command path).
  if (/^[\\/?#]/.test(trimmed) || /^\.\.?($|[/\\])/.test(trimmed)) {
    return { ok: false, error: 'That is not a valid URL.' };
  }
  let candidate = trimmed;
  if (!hasExplicitScheme(trimmed)) {
    candidate = `${bareInputUsesHttp(trimmed) ? 'http' : 'https'}://${trimmed}`;
  }
  let url: URL;
  try {
    url = new URL(candidate);
  } catch {
    return { ok: false, error: 'That is not a valid URL.' };
  }
  if (url.username !== '' || url.password !== '') {
    return { ok: false, error: 'URLs with an embedded username or password are not allowed.' };
  }
  const protocol = url.protocol.toLowerCase();
  if (protocol === 'about:') {
    return url.href === 'about:blank'
      ? { ok: true, url: 'about:blank' }
      : { ok: false, error: unsupportedScheme('about') };
  }
  if (protocol === 'http:' || protocol === 'https:') {
    if (!url.hostname) return { ok: false, error: 'That URL has no host name.' };
    if (protocol === 'http:' && !isLocalHttpHost(url.hostname)) {
      return {
        ok: false,
        error: `Plain http:// is only allowed for localhost and private network hosts (use https:// for \`${url.hostname}\`).`,
      };
    }
    return { ok: true, url: url.href };
  }
  return { ok: false, error: unsupportedScheme(protocol.replace(/:$/, '')) };
}

// The :port shortcut is address-bar input, never a rule for page links,
// citations, copied URLs or opening an external browser.
export function normalizeBrowserAddress(raw: string): BrowserUrlResult {
  const value = raw.trim();
  if (!value.startsWith(':')) return normalizeBrowserUrl(raw);
  const port = /^:([0-9]{1,5})(?=[/?#]|$)/.exec(value)?.[1];
  if (!port || Number(port) < 1 || Number(port) > 65535 || value.includes('\\')) {
    return { ok: false, error: 'Use :port with a local port from 1 to 65535.' };
  }
  if (/[\u0000-\u001f\u007f-\u009f]/.test(value)) {
    return { ok: false, error: 'That URL contains control characters.' };
  }
  const result = normalizeBrowserUrl('http://localhost' + value);
  // Percent encoding can exceed the native limit even if the input fit.
  if (result.ok && result.url.length > BROWSER_MAX_URL_LENGTH) {
    return {
      ok: false,
      error: `That URL is too long (limit ${BROWSER_MAX_URL_LENGTH} characters).`,
    };
  }
  return result;
}

/** The URL that should be opened externally for the current page (only real
 * http/https pages; about:blank and an empty browser are not external links). */
export function externalBrowserUrl(pageUrl: string): string | null {
  if (!/^https?:\/\//i.test(pageUrl.trim())) return null;
  const result = normalizeBrowserUrl(pageUrl);
  return result.ok ? result.url : null;
}

// ---------------------------------------------------------------------------
// Native-child-webview geometry + HTML overlay detection
// ---------------------------------------------------------------------------

/** Logical-pixel frame sent to `browser_set_bounds`. */
export interface BrowserFrame {
  visible: boolean;
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface BrowserRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

/**
 * Convert the measured content rectangle into the native webview frame.
 * Returns `null` when the native view must be hidden (panel inactive, an
 * overlay is up, the element is unmeasured or vanishingly small). The caller
 * then sends a hidden frame using the last known coordinates.
 */
export function computeBrowserFrame(rect: BrowserRect | null, show: boolean): BrowserFrame | null {
  if (!show || rect === null) return null;
  if (
    !Number.isFinite(rect.left) ||
    !Number.isFinite(rect.top) ||
    !Number.isFinite(rect.width) ||
    !Number.isFinite(rect.height)
  ) {
    return null;
  }
  if (rect.width < MIN_BROWSER_CONTENT || rect.height < MIN_BROWSER_CONTENT) return null;
  return {
    visible: true,
    x: Math.max(0, Math.round(rect.left)),
    y: Math.max(0, Math.round(rect.top)),
    w: Math.max(1, Math.round(rect.width)),
    h: Math.max(1, Math.round(rect.height)),
  };
}

/** A hidden frame at the last known position (avoids a 0×0 platform hiccup). */
export function hiddenBrowserFrame(last: BrowserFrame | null): BrowserFrame {
  if (last === null) return { visible: false, x: 0, y: 0, w: 1, h: 1 };
  return {
    visible: false,
    x: Math.max(0, last.x),
    y: Math.max(0, last.y),
    w: Math.max(1, last.w),
    h: Math.max(1, last.h),
  };
}

export function framesEqual(a: BrowserFrame | null, b: BrowserFrame | null): boolean {
  if (a === null || b === null) return a === b;
  return a.visible === b.visible && a.x === b.x && a.y === b.y && a.w === b.w && a.h === b.h;
}

/**
 * DOM overlays that are positioned above the workbench but are NOT tracked in
 * App state (right-click menus, composer popups, the image lightbox, toasts).
 * The native child webview floats above the entire HTML document, so these
 * must hide it just like the App-state overlays (`browserObscured` in App).
 * The list is deliberately explicit: a missing overlay only risks a briefly
 * covered popup, never page content being trusted.
 */
export const BROWSER_DOM_OVERLAY_SELECTOR = [
  '.context-menu',
  '.composer-popup',
  '.plus-menu',
  '.composer-access-menu',
  '.composer-agent-menu',
  '.dropdown-menu',
  '.followup-queue',
  '.image-lightbox-backdrop',
  '.toast-stack .toast',
].join(', ');

/** True when one of the known HTML overlays is currently in the document. */
export function domOverlayOpen(doc: Document | null | undefined = typeof document === 'undefined' ? null : document): boolean {
  if (!doc) return false;
  try {
    return doc.querySelector(BROWSER_DOM_OVERLAY_SELECTOR) !== null;
  } catch {
    return false;
  }
}

// ---------------------------------------------------------------------------
// Copy helpers
// ---------------------------------------------------------------------------

/** Title shown in the panel's meta row (falls back to the URL / new-tab label). */
export function browserPageTitle(input: {
  title: string;
  url: string;
  pageOpen: boolean;
}): string {
  const title = input.title.trim();
  if (title.length > 0) return title;
  if (input.pageOpen && input.url.trim().length > 0) return input.url.trim();
  return 'New browser tab';
}

/** Compact title for a browser tab in the tab strip: document title → host
 * name (or the URL) → "New tab" for a blank tab. */
export function browserTabLabel(tab: { title: string; url: string }): string {
  const title = tab.title.trim();
  if (title.length > 0) return title;
  const raw = tab.url.trim();
  if (raw.length > 0) {
    try {
      const parsed = new URL(raw);
      const host = parsed.hostname.replace(/^www\./, '');
      return host.length > 0 ? host : raw;
    } catch {
      return raw;
    }
  }
  return 'New tab';
}

/** The active tab in a tab list, or null when none is marked active. */
export function activeBrowserTab<T extends { active: boolean }>(
  tabs: readonly T[],
): T | null {
  return tabs.find((tab) => tab.active) ?? null;
}

/** Compare accepted native snapshots directly. Keep only the IDs of
 * inactive tabs that moved, never a separate history of page addresses. */
export function backgroundTabChanges(
  previous: BrowserState,
  next: BrowserState,
  marked: readonly string[],
): readonly string[] {
  if (previous.sequence === undefined || next.sequence === undefined || next.sequence <= previous.sequence) {
    return marked;
  }
  const active = next.active_tab_id;
  const ids: string[] = [];
  if (active && next.tabs.some((tab) => tab.id === active && tab.active)) {
    for (const tab of next.tabs) {
      if (tab.active || tab.id === active || !tab.page_open || !tab.url || tab.url === 'about:blank') continue;
      const prior = previous.tabs.find((candidate) => candidate.id === tab.id);
      // Fresh tabs have no baseline. Loading, zoom, same-address reloads
      // and title changes are not evidence of a new background destination.
      if (prior && (prior.url !== tab.url || marked.includes(tab.id))) ids.push(tab.id);
    }
  }
  return ids.length === marked.length && ids.every((id, index) => marked[index] === id) ? marked : ids;
}

/** Plain-language status shown next to the title. */
export function browserStatusLabel(input: {
  pageOpen: boolean;
  loading: boolean;
  url: string;
  error: string | null;
}): string {
  if (input.error !== null && input.error.trim().length > 0) return 'Blocked';
  if (!input.pageOpen) return 'Not started';
  if (input.loading) return 'Loading…';
  return 'Loaded';
}

/** Classify only an explicit, policy-accepted address. The URL scheme is
 * not evidence of a valid certificate or of the site's trustworthiness. */
export function browserSecurity(url: string): 'secure' | 'local' | 'none' {
  if (url.length > BROWSER_MAX_URL_LENGTH || /[\u0000-\u0020\u007f-\u009f\\]/.test(url) ||
      !/^https?:\/\/[^/?#@\s\\]+(?:[/?#]|$)/i.test(url)) return 'none';
  const address = externalBrowserUrl(url);
  if (!address) return 'none';
  return address.startsWith('https:') ? 'secure' : 'local';
}

/** Never derive site details from the input draft or a page-provided title.
 * Return the parser's ASCII origin alone, excluding path, search and fragment. */
export function browserSite(page: BrowserState) {
  const { active_tab_id: id, navigation, sequence } = page;
  if (!page.page_open || page.loading || page.error !== null || !id || !/^tab[_-][a-z0-9_-]{1,64}$/i.test(id) ||
      navigation == null || !Number.isSafeInteger(navigation) || navigation < 0 ||
      !sequence || !Number.isSafeInteger(sequence) || sequence < 1) return null;
  const [tab, extra] = page.tabs.filter((item) => item.active || item.id === id);
  if (extra || !tab?.active || tab.id !== id || !tab.page_open || tab.loading || tab.url !== page.url) return null;
  const scheme = browserSecurity(page.url);
  if (scheme === 'none') return null;
  const { origin, hostname } = new URL(page.url);
  if (origin.length > 320) return null;
  const host = hostname.replace(/\.$/, '');
  const loopback = host === 'localhost' || host.endsWith('.localhost') || host === '[::1]' || /^127(?:\.\d{1,3}){3}$/.test(host);
  const https = scheme === 'secure';
  return { origin, sequence, https, label: https ? 'HTTPS address' : loopback ? 'Loopback HTTP address' : 'HTTP address' };
}

/** Clean one-line error from a rejected Tauri command. */
export function describeBrowserError(reason: unknown): string {
  if (typeof reason === 'string' && reason.trim().length > 0) return reason.trim();
  if (reason instanceof Error && reason.message.trim().length > 0) return reason.message.trim();
  return 'The in-app browser request failed.';
}

// ---------------------------------------------------------------------------
// T53 — page zoom, in-page find label and browser-selection quotes
// ---------------------------------------------------------------------------

/** Native page-zoom stops (mirrors `BROWSER_ZOOM_STEPS` in browser.rs). */
export const BROWSER_ZOOM_STEPS = [
  0.5, 0.67, 0.75, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2,
] as const;
export const BROWSER_MIN_ZOOM = 0.5;
export const BROWSER_MAX_ZOOM = 2;

/** Clamp a zoom scale to 50–200%; non-finite input means 100%. */
export function clampBrowserZoom(zoom: number): number {
  if (!Number.isFinite(zoom)) return 1;
  return Math.min(BROWSER_MAX_ZOOM, Math.max(BROWSER_MIN_ZOOM, zoom));
}

/** `1` → `100%`, `0.67` → `67%`, `1.25` → `125%` (rounded, clamped 50–200%). */
export function formatBrowserZoom(zoom: number): string {
  return `${Math.round(clampBrowserZoom(zoom) * 100)}%`;
}

/** Whether zoom-in / zoom-out can still move from the current scale. */
export function canZoomBrowser(zoom: number, direction: 'in' | 'out'): boolean {
  const current = clampBrowserZoom(zoom);
  return direction === 'in'
    ? current < BROWSER_MAX_ZOOM - 1e-6
    : current > BROWSER_MIN_ZOOM + 1e-6;
}

/** Find-bar match label: `2 of 7`; `No matches` for a non-empty query with 0 hits. */
export function browserFindCountLabel(query: string, count: number, index: number): string {
  if (query.trim().length === 0) return '';
  if (count <= 0) return 'No matches';
  const current = Math.min(Math.max(1, Math.trunc(index)), Math.trunc(count));
  return `${current} of ${count}`;
}

/** Host shown as the quote detail (`Browser · example.com`); `page` fallback. */
export function browserQuoteHost(url: string): string {
  try {
    const parsed = new URL(url.trim());
    const host = parsed.hostname.replace(/^www\./, '');
    return host.length > 0 ? host : 'page';
  } catch {
    return 'page';
  }
}

/**
 * Build the composer quote draft for a selected page passage: role `browser`,
 * detail = page host, no turn/message anchor. Blank selections return null
 * (the caller shows `Select text in the page first.`); the T46 quote model
 * normalizes whitespace and caps the text at 1200 characters.
 */
export function browserSelectionQuote(selection: {
  text: string;
  url: string;
  title: string;
}): QuoteDraft | null {
  if (selection.text.trim().length === 0) return null;
  return {
    role: 'browser',
    text: selection.text,
    turnId: '',
    messageId: null,
    detail: browserQuoteHost(selection.url),
  };
}

export function browserReferenceOrigin(owner: BrowserControl | null): string | null {
  if (!owner || !owner.page_open || owner.loading || !/^tab[_-][a-z0-9_-]{1,64}$/i.test(owner.tab_id) ||
      !Number.isSafeInteger(owner.navigation) || owner.navigation < 0 ||
      !Number.isSafeInteger(owner.sequence) || owner.sequence < 1 ||
      !/^https?:\/\//i.test(owner.url)) return null;
  const checked = normalizeBrowserUrl(owner.url);
  if (!checked.ok) return null;
  const origin = new URL(checked.url).origin;
  return origin.length <= 320 ? origin : null;
}

/** Build the card from the verified origin and tab identifier only. Treat
 * extra payload fields, including titles or paths, as untrusted. */
export function browserPageQuote(owner: BrowserControl, reference: BrowserPageReference): QuoteDraft | null {
  const origin = browserReferenceOrigin(owner);
  if (!origin || reference?.origin !== origin || reference.tab_id !== owner.tab_id ||
      reference.navigation !== owner.navigation) return null;
  return {
    role: 'browser',
    text: `Page on ${origin}\nBrowser tab ${owner.tab_id}, navigation ${owner.navigation}`,
    detail: browserQuoteHost(origin),
    turnId: '',
    messageId: null,
  };
}

/** Short inline notice shown when Quote is pressed with no page selection. */
export const BROWSER_EMPTY_SELECTION_NOTICE = 'Select text in the page first.';
