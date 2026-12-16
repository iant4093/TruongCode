// T38 — in-app Browser panel.
//
// A right-side workbench drawer (same slot geometry as Review) whose content
// area is a real Tauri child webview (WKWebView / WebView2 / WebKitGTK).
// This component owns the HTML chrome (back / forward / reload-stop, editable
// URL bar, title + status, open-in-external, close) and *measures* the content
// rectangle so the native view can be positioned above it.
//
// The native child webview floats above ALL HTML, so this component hides it
// whenever App state says an overlay is up (`active === false`) or when one of
// the untracked DOM popovers is present (context menu, composer popup, image
// lightbox, toast). While a page exists but the native view is hidden, the
// content area shows a quiet "hidden while another panel or menu is open"
// state instead of pretending the page is blank.
//
// Focus: the URL bar is ordinary HTML; pressing Enter validates (the same
// policy as Rust) and navigates, then hands keyboard focus to the native page.
// Toolbar navigation buttons do the same. Clicking the page focuses the
// page; clicking the URL bar focuses the input. Closing the panel restores the
// App's remembered trigger focus (App owns that).
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
} from 'react';
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  ExternalLink,
  Globe2,
  Loader2,
  Lock,
  RotateCw,
  Square,
  X,
} from 'lucide-react';
import {
  EMPTY_BROWSER_STATE,
  browserBack,
  browserForward,
  browserReload,
  browserStop,
  focusBrowser,
  getBrowserState,
  listenBrowserState,
  navigateBrowser,
  openBrowserExternal,
  setBrowserBounds,
  type BrowserState,
} from '../contract';
import {
  browserPageTitle,
  browserSecurity,
  browserStatusLabel,
  computeBrowserFrame,
  describeBrowserError,
  domOverlayOpen,
  externalBrowserUrl,
  framesEqual,
  hiddenBrowserFrame,
  normalizeBrowserUrl,
  type BrowserFrame,
} from '../lib/browser';
import { isTauri } from '../lib/tauri';

export interface BrowserPanelProps {
  /** Drawer visibility (workbench view only — the App mounts it there). */
  open: boolean;
  /** Whether the native page may be on screen: workbench, no App overlay. */
  active: boolean;
  /** Platform shortcut label shown in the close tooltip. */
  shortcut: string;
  onClose: () => void;
}

export function BrowserPanel({ open, active, shortcut, onClose }: BrowserPanelProps) {
  const [browser, setBrowser] = useState<BrowserState>(EMPTY_BROWSER_STATE);
  const [draft, setDraft] = useState('');
  const [editing, setEditing] = useState(false);
  const [error, setError] = useState('');
  const [dismissedError, setDismissedError] = useState<string | null>(null);
  const [domBlocked, setDomBlocked] = useState(false);

  const browserRef = useRef<BrowserState>(EMPTY_BROWSER_STATE);
  const editingRef = useRef(false);
  const activeRef = useRef(active);
  const domBlockedRef = useRef(false);
  const lastFrameRef = useRef<BrowserFrame | null>(null);
  const contentRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);

  // Refs read from event listeners / the rAF loop get the freshest props.
  useEffect(() => {
    activeRef.current = active;
  }, [active]);

  const commit = useCallback((next: BrowserState, syncDraft = true) => {
    browserRef.current = next;
    setBrowser(next);
    if (syncDraft && !editingRef.current) setDraft(next.url);
  }, []);

  // Initial state + live `browser-state` events (page loads, titles, blocked
  // navigations/pop-ups/downloads, tool-driven navigation).
  useEffect(() => {
    if (!isTauri()) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    getBrowserState()
      .then((next) => {
        if (!disposed) commit(next);
      })
      .catch((reason: unknown) => {
        if (!disposed) setError(describeBrowserError(reason));
      });
    void listenBrowserState((next) => {
      if (!disposed) commit(next);
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [commit]);

  // Native-webview frame sync. Runs one rAF loop while the panel is open:
  //   * hides the native view whenever App state (`active`) or a transient DOM
  //     overlay (context menu, composer popup, lightbox, toast) could cover it;
  //   * otherwise measures the content element and sends a logical-pixel frame
  //     only when it actually changed (window resize, sidebar/topbar changes,
  //     zoom, scrolling of an ancestor, …).
  // The cleanup (panel closed / unmounted / leaving the workbench) always hides
  // the native view so it can never outlive or cover the app chrome.
  useEffect(() => {
    if (!isTauri()) return;
    let cancelled = false;
    const hide = () => {
      const frame = hiddenBrowserFrame(lastFrameRef.current);
      if (framesEqual(lastFrameRef.current, frame)) return;
      lastFrameRef.current = frame;
      void setBrowserBounds(frame).catch(() => undefined);
    };
    if (!open) {
      hide();
      return;
    }
    let raf = 0;
    let lastErrorAt = 0;
    const tick = () => {
      if (cancelled) return;
      const blocked = domOverlayOpen(document);
      if (blocked !== domBlockedRef.current) {
        domBlockedRef.current = blocked;
        setDomBlocked(blocked);
      }
      const el = contentRef.current;
      const rect = el ? el.getBoundingClientRect() : null;
      const frame = computeBrowserFrame(
        rect ? { left: rect.left, top: rect.top, width: rect.width, height: rect.height } : null,
        activeRef.current && !blocked,
      );
      if (frame !== null) {
        if (!framesEqual(lastFrameRef.current, frame)) {
          lastFrameRef.current = frame;
          void setBrowserBounds(frame).catch((reason: unknown) => {
            if (cancelled) return;
            const now = Date.now();
            if (now - lastErrorAt > 1500) {
              lastErrorAt = now;
              setError(describeBrowserError(reason));
            }
            lastFrameRef.current = null; // retry on the next frame
          });
        }
      } else {
        hide();
      }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => {
      cancelled = true;
      cancelAnimationFrame(raf);
      const frame = hiddenBrowserFrame(lastFrameRef.current);
      if (!framesEqual(lastFrameRef.current, frame)) {
        lastFrameRef.current = frame;
        void setBrowserBounds(frame).catch(() => undefined);
      }
    };
  }, [open]);

  const submitUrl = useCallback(
    async (event?: FormEvent) => {
      event?.preventDefault();
      const result = normalizeBrowserUrl(draft);
      if (!result.ok) {
        setError(result.error);
        inputRef.current?.focus();
        return;
      }
      setError('');
      setDismissedError(null);
      editingRef.current = false;
      setEditing(false);
      try {
        const next = await navigateBrowser(result.url);
        commit(next, false);
        setDraft(next.url.length > 0 ? next.url : result.url);
        if (isTauri()) void focusBrowser().catch(() => undefined);
      } catch (reason: unknown) {
        setError(describeBrowserError(reason));
        editingRef.current = true;
        setEditing(true);
        inputRef.current?.focus();
      }
    },
    [commit, draft],
  );

  const runControl = useCallback(
    async (action: 'back' | 'forward' | 'reload' | 'stop') => {
      setError('');
      setDismissedError(null);
      try {
        const next =
          action === 'back'
            ? await browserBack()
            : action === 'forward'
              ? await browserForward()
              : action === 'reload'
                ? await browserReload()
                : await browserStop();
        commit(next);
        if (action !== 'stop' && isTauri()) void focusBrowser().catch(() => undefined);
      } catch (reason: unknown) {
        setError(describeBrowserError(reason));
      }
    },
    [commit],
  );

  const externalUrl = externalBrowserUrl(browser.url);
  const openExternal = useCallback(async () => {
    if (externalUrl === null) return;
    setError('');
    try {
      await openBrowserExternal(externalUrl);
    } catch (reason: unknown) {
      setError(describeBrowserError(reason));
    }
  }, [externalUrl]);

  const onInputFocus = useCallback(() => {
    editingRef.current = true;
    setEditing(true);
  }, []);

  const onInputBlur = useCallback(() => {
    if (!editingRef.current) return;
    editingRef.current = false;
    setEditing(false);
    setDraft(browserRef.current.url);
    setError('');
  }, []);

  const onPanelKeyDown = useCallback(
    (event: ReactKeyboardEvent<HTMLElement>) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      const target = event.target;
      if (
        target instanceof HTMLElement &&
        (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)
      ) {
        return; // the URL input handles its own Escape (revert + blur)
      }
      event.preventDefault();
      event.stopPropagation();
      onClose();
    },
    [onClose],
  );

  const title = browserPageTitle({
    title: browser.title,
    url: browser.url,
    pageOpen: browser.page_open,
  });
  const status = browserStatusLabel({
    pageOpen: browser.page_open,
    loading: browser.loading,
    url: browser.url,
    error: browser.error,
  });
  const security = browserSecurity(browser.url);
  const backendError =
    browser.error !== null && browser.error !== dismissedError ? browser.error : null;
  const shownError = error.length > 0 ? error : backendError;
  const paused = browser.page_open && (!active || domBlocked);

  return (
    <div
      className={`browser-slot${open ? ' is-open' : ''}`}
      inert={!open}
      aria-hidden={!open}
      data-browser-slot
    >
      <aside
        className="browser-drawer"
        role="dialog"
        aria-modal="false"
        aria-label="Browser"
        tabIndex={-1}
        onKeyDown={onPanelKeyDown}
        data-browser-panel
      >
        <header className="browser-heading">
          <div className="browser-heading-title">
            <Globe2 size={15} aria-hidden="true" />
            <span className="browser-title">Browser</span>
          </div>
          <div className="browser-heading-actions">
            <button
              type="button"
              className="icon-button browser-action"
              aria-label="Open in system browser"
              title={
                externalUrl === null
                  ? 'Nothing to open in the system browser yet'
                  : 'Open this page in the system browser'
              }
              disabled={externalUrl === null}
              onClick={() => void openExternal()}
            >
              <ExternalLink size={14} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="icon-button browser-action"
              aria-label="Close browser"
              title={`Close browser (${shortcut})`}
              onClick={onClose}
            >
              <X size={15} aria-hidden="true" />
            </button>
          </div>
        </header>

        <form className="browser-nav" onSubmit={(event) => void submitUrl(event)}>
          <button
            type="button"
            className="icon-button browser-action"
            aria-label="Back"
            title="Back"
            disabled={!browser.can_go_back}
            onClick={() => void runControl('back')}
            data-browser-back
          >
            <ArrowLeft size={15} aria-hidden="true" />
          </button>
          <button
            type="button"
            className="icon-button browser-action"
            aria-label="Forward"
            title="Forward"
            disabled={!browser.can_go_forward}
            onClick={() => void runControl('forward')}
            data-browser-forward
          >
            <ArrowRight size={15} aria-hidden="true" />
          </button>
          {browser.loading ? (
            <button
              type="button"
              className="icon-button browser-action"
              aria-label="Stop loading"
              title="Stop loading"
              onClick={() => void runControl('stop')}
              data-browser-stop
            >
              <Square size={11} aria-hidden="true" />
            </button>
          ) : (
            <button
              type="button"
              className="icon-button browser-action"
              aria-label="Reload page"
              title="Reload page"
              disabled={!browser.page_open}
              onClick={() => void runControl('reload')}
              data-browser-reload
            >
              <RotateCw size={14} aria-hidden="true" />
            </button>
          )}
          <div
            className={`browser-url-field${editing ? ' is-editing' : ''}${
              error.length > 0 ? ' has-error' : ''
            }`}
          >
            {security === 'secure' ? (
              <Lock size={12} aria-hidden="true" className="browser-url-icon is-secure" />
            ) : security === 'local' ? (
              <AlertTriangle
                size={12}
                aria-hidden="true"
                className="browser-url-icon is-local"
              />
            ) : (
              <Globe2 size={12} aria-hidden="true" className="browser-url-icon" />
            )}
            <input
              ref={inputRef}
              className="browser-url-input"
              value={draft}
              onChange={(event) => {
                setDraft(event.target.value);
                if (error.length > 0) setError('');
              }}
              onFocus={onInputFocus}
              onBlur={onInputBlur}
              onKeyDown={(event) => {
                if (event.key === 'Escape') {
                  event.preventDefault();
                  event.stopPropagation();
                  setDraft(browserRef.current.url);
                  setError('');
                  editingRef.current = false;
                  setEditing(false);
                  inputRef.current?.blur();
                }
              }}
              placeholder="https://example.com or localhost:3000"
              aria-label="Browser URL"
              aria-invalid={error.length > 0}
              spellCheck={false}
              autoComplete="off"
              autoCapitalize="off"
              autoCorrect="off"
              data-browser-url
            />
          </div>
          <button
            type="submit"
            className="icon-button browser-action"
            aria-label="Go to URL"
            title="Go to URL (Enter)"
            data-browser-go
          >
            <ArrowRight size={14} aria-hidden="true" />
          </button>
        </form>

        <div className="browser-meta">
          <span className="browser-meta-title" title={title} data-browser-title>
            {title}
          </span>
          <span
            className={`browser-meta-status${browser.loading ? ' is-loading' : ''}`}
            data-browser-status
            role="status"
          >
            {browser.loading && <Loader2 size={11} className="spin" aria-hidden="true" />}
            {status}
          </span>
        </div>

        {shownError !== null && shownError.length > 0 && (
          <div className="browser-error" role="alert" data-browser-error>
            <AlertTriangle size={13} aria-hidden="true" />
            <span className="browser-error-text">{shownError}</span>
            {error.length === 0 && backendError !== null && (
              <button
                type="button"
                className="icon-button browser-error-dismiss"
                aria-label="Dismiss browser error"
                title="Dismiss"
                onClick={() => setDismissedError(backendError)}
              >
                <X size={12} aria-hidden="true" />
              </button>
            )}
          </div>
        )}

        <div className="browser-content" ref={contentRef} data-browser-content>
          {!browser.page_open ? (
            <div className="browser-empty">
              <div className="browser-empty-icon" aria-hidden="true">
                <Globe2 size={26} />
              </div>
              <div className="browser-empty-title">A browser inside the workbench</div>
              <p className="browser-empty-copy">
                Enter a URL above to open it in a native webview panel. HTTPS works anywhere;
                plain HTTP is limited to localhost and private-LAN dev servers.
              </p>
              <ul className="browser-empty-list">
                <li>Camera, microphone, location, notifications and clipboard requests are denied.</li>
                <li>Pop-ups and downloads are blocked. The view is private: no cookies or storage persist.</li>
                <li>Agents can drive the page with the browser tools (Browser permission).</li>
              </ul>
            </div>
          ) : paused ? (
            <div className="browser-paused" role="status" data-browser-paused>
              <Globe2 size={20} aria-hidden="true" />
              <div className="browser-paused-title">Browser view hidden</div>
              <div className="browser-paused-copy">
                Another panel, menu or dialog is open. The page stays loaded and returns when
                it closes.
              </div>
            </div>
          ) : null}
        </div>
      </aside>
    </div>
  );
}
