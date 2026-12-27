// T38 — in-app Browser panel (T72: the **Browser** tab of the unified
// Workspace dock; it used to be an independent right-hand drawer).
//
// A workbench tool whose content area is a real Tauri child webview (WKWebView
// / WebView2 / WebKitGTK). This component owns the HTML chrome (browser tabs,
// back / forward / reload-stop, editable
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
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type RefObject,
  type KeyboardEvent as ReactKeyboardEvent,
} from 'react';
import { BrowserAddress } from './BrowserAddress';
import { BrowserViewportControls } from './BrowserViewport';
import { BROWSER_VIEWPORT_PRESETS } from '../lib/browserViewport';
import { BROWSER_SUGGESTION_CHANGED } from '../lib/browserSuggestions';
import { useBrowserFind } from '../lib/browserFind';
import { browserControl, browserEditingKey, browserShortcuts, revealBrowserTab } from '../lib/browserShortcuts';
import { effectiveKeymap, type EffectiveKeymap } from '../lib/keymap';
import { isMacPlatform } from '../lib/contextMenu';
import { useWindowVisible, windowVisible } from '../lib/visibility';
import {
  Activity,
  AlertTriangle,
  ArrowDown,
  ArrowLeft,
  ArrowRight,
  ArrowUp,
  Download,
  ExternalLink,
  Globe2,
  Link2,
  Info,
  Loader2,
  Minus,
  MonitorSmartphone,
  Plus,
  Quote,
  RotateCw,
  Search,
  Square,
  X,
} from 'lucide-react';
import {
  MAX_BROWSER_TABS,
  browserBack,
  buildBrowserHar,
  clearBrowserDownloads,
  exportBrowserHar,
  browserForward,
  browserReload,
  browserStop,
  browserZoom,
  clearBrowserSelection,
  closeBrowserTab,
  focusBrowser,
  focusBrowserTab,
  navigateBrowser,
  openBrowserDownload,
  openBrowserExternal,
  openBrowserTab,
  pickBrowserHarPath,
  readBrowserDownloads,
  readBrowserPageReference,
  readBrowserSelection,
  readBrowserConsole,
  readBrowserNetwork,
  revealBrowserDownload,
  setBrowserViewport,
  type BrowserViewportSize,
  type BrowserControl,
  type BrowserConsoleDiagnostics,
  type BrowserNetworkDiagnostics,
  type BrowserState,
} from '../contract';
import {
  activeDownloadTab,
  downloadActionReasons,
  downloadCopy,
  downloadCounts,
  downloadToggleLabel,
} from '../lib/browserDownloads';
import { selectionNotice } from '../lib/openIn';
import {
  BROWSER_EMPTY_SELECTION_NOTICE,
  browserPageTitle,
  browserPageQuote,
  browserReferenceOrigin,
  browserSelectionQuote,
  browserStatusLabel,
  browserTabLabel,
  canZoomBrowser,
  describeBrowserError,
  domOverlayOpen,
  externalBrowserUrl,
  formatBrowserZoom,
  normalizeBrowserAddress,
} from '../lib/browser';
import { watchBrowserFrame } from '../lib/browserFrame';
import type { QuoteDraft } from '../lib/messageQuotes';
import { isWindowsPlatform } from '../lib/tray';
import { isTauri } from '../lib/tauri';
import { copyToClipboard } from '../lib/clipboard';
import { diagnosticsErrorCount } from '../lib/browserDiagnostics';
import {
  HAR_COPIED_NOTICE,
  HAR_COPY_FAILED_NOTICE,
  HAR_EMPTY_NOTICE,
  harCopyErrorNotice,
  harExportErrorNotice,
  harExportFilename,
  harExportSavedNotice,
} from '../lib/browserHar';
import {
  BrowserDownloads,
  type BrowserDownloadActionBusy,
} from './BrowserDownloads';
import {
  BrowserDiagnostics,
  type BrowserDiagnosticsTab,
} from './BrowserDiagnostics';

import type { BrowserSession } from './BrowserHost';

const EXTERNAL_OPEN_ERROR = 'Could not open this page in your system browser. Check the page and try again.';

export interface BrowserPanelProps {
  /** Tab visibility (the Browser tab is open in the Workspace dock). */
  open: boolean;
  /** Whether the native page may be on screen: workbench, no App overlay. */
  active: boolean;
  /** Add a page reference or selected-page-text quote card to the composer (App's
   * `handleAddQuote`: normalize/cap/dedupe/limit + focus the composer). */
  onQuote?: (draft: QuoteDraft) => void | boolean;
  /** A workspace/chat/draft change retires a pending page selection. */
  quoteScope?: string;
  keymap?: EffectiveKeymap;
  onClose: () => void;
}

export const BrowserPanel = memo(function BrowserPanel({
  open, active, onQuote, quoteScope, keymap, onClose, session, interrupted,
}: BrowserPanelProps & { session: BrowserSession; interrupted: RefObject<boolean> }) {
  const {
    frames, browser, browserRef, commit, changedTabs, tabsLoaded, draft, setDraft, error, setError, selectionTicket, editingRef,
    addressOwner, addressReview, setAddressReview,
    downloadList, downloadListRef, commitDownloads, downloadsOpenRef, downloadsSeqRef, downloadsNotice, setDownloadsNotice,
    downloadsNoticeError, setDownloadsNoticeError,
  } = session;
  const keys = useMemo(() => keymap ?? effectiveKeymap({}, isMacPlatform()), [keymap]);
  const shortcuts = useMemo(() => browserShortcuts(keys), [keys]);
  const [editing, setEditing] = useState(false);
  const [dismissedError, setDismissedError] = useState<string | null>(null);
  const [domBlocked, setDomBlocked] = useState(false);
  const [notice, setNotice] = useState('');
  const addingPage = useRef<BrowserControl | null>(null);
  const [pagePending, setPagePending] = useState(false);
  // T76: Console/Network diagnostics sheet (docked below the native page;
  // BrowserPanel owns polling + clearing, BrowserDiagnostics is presentational).
  const [diagnosticsOpen, setDiagnosticsOpen] = useState(false);
  const [consoleData, setConsoleData] = useState<BrowserConsoleDiagnostics | null>(null);
  const [networkData, setNetworkData] = useState<BrowserNetworkDiagnostics | null>(null);
  const [diagLoading, setDiagLoading] = useState(false);
  const [diagError, setDiagError] = useState('');
  // T88: HAR export/copy (build + save dialog / clipboard) is in flight.
  const [harBusy, setHarBusy] = useState(false);
  // T95: manager-level Downloads sheet (list, live events, clear/open/reveal).
  const [downloadsOpen, setDownloadsOpen] = useState(false);
  const [downloadsThisTab, setDownloadsThisTab] = useState(false);
  const downloadsThisTabRef = useRef(false);
  const downloadTab = activeDownloadTab(browser);
  const scopedTab = downloadsOpen && downloadsThisTab ? downloadTab : undefined;
  const [downloadsLoading, setDownloadsLoading] = useState(false);
  const [downloadsClearing, setDownloadsClearing] = useState(false);
  const [downloadsError, setDownloadsError] = useState('');
  const [downloadActionBusy, setDownloadActionBusy] = useState<BrowserDownloadActionBusy | null>(
    null,
  );

  const visible = useWindowVisible();
  const canPoll = open && active && visible && isTauri();
  const canPollRef = useRef(false);
  useLayoutEffect(() => {
    canPollRef.current = canPoll;
    return () => { canPollRef.current = false; };
  }, [canPoll]);
  const autoOpenRef = useRef<symbol | null>(null);
  const deferredForDownloads = useRef(false);
  const diagnosticsOpenRef = useRef(false);
  diagnosticsOpenRef.current = diagnosticsOpen;
  downloadsOpenRef.current = downloadsOpen;
  const downloadView = useRef(0);
  const priorScope = useRef(scopedTab);
  useLayoutEffect(() => {
    if (priorScope.current === scopedTab) return;
    priorScope.current = scopedTab;
    downloadView.current += 1;
    setDownloadsNotice('');
  }, [scopedTab, setDownloadsNotice]);
  useLayoutEffect(() => {
    if (!canPoll || !downloadsOpen) downloadView.current += 1;
  }, [canPoll, downloadsOpen]);
  const downloadsToggleRef = useRef<HTMLButtonElement | null>(null);
  // Monotonic tokens (like diagnostics): a stale list read is dropped after a
  // live event/clear/newer read; the busy token prevents overlapping reads.
  const downloadsBusySeqRef = useRef(0);
  // A return to the foreground during an IPC read needs exactly one
  // follow-up, even if the old request outlives several visibility changes.
  const downloadsResume = useRef(false);
  const downloadsClearingRef = useRef(false);
  const downloadActionBusyRef = useRef(false);
  const diagToggleRef = useRef<HTMLButtonElement | null>(null);
  // Monotonic token: a stale read/clear response is dropped after a tab switch
  // or a newer request (the in-flight token also prevents overlapping polls).
  const diagSeqRef = useRef(0);
  const diagBusySeqRef = useRef(0);
  const diagResume = useRef(false);
  const harBusyRef = useRef<BrowserControl | null>(null);
  const harNotice = useRef('');
  const domBlockedRef = useRef(false);
  const contentRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);

  const strip = useRef<HTMLDivElement>(null);
  const composing = useRef<EventTarget | null>(null);
  useLayoutEffect(() => {
    const node = strip.current;
    if (!node || !canPoll || domBlocked) return;
    revealBrowserTab(node, browser.active_tab_id);
    if (typeof ResizeObserver === 'undefined') return;
    const resize = new ResizeObserver(() => {
      const focus = node.contains(document.activeElement) && document.activeElement instanceof HTMLElement
        ? document.activeElement.closest<HTMLElement>('[data-browser-tab-item]')?.dataset.browserTabItem
        : null;
      revealBrowserTab(node, focus ?? browser.active_tab_id);
    });
    resize.observe(node);
    return () => resize.disconnect();
  }, [browser.active_tab_id, canPoll, domBlocked]);

  const controlTicket = useRef(0);
  useLayoutEffect(() => {
    // Invalidate even if the old chat or overlay is back before IPC settles.
    return () => {
      selectionTicket.current += 1;
      controlTicket.current += 1;
      autoOpenRef.current = null;
    };
  }, [open, active, visible, domBlocked, quoteScope, !!onQuote]);

  // An IPC response may update the panel but must not move focus after
  // another user action (including a click back into the composer).
  useEffect(() => {
    if (!canPoll) return;
    const interrupt = () => { controlTicket.current++; };
    const events = ['pointerdown', 'keydown', 'focusin'] as const;
    for (const event of events) document.addEventListener(event, interrupt, true);
    window.addEventListener('blur', interrupt);
    return () => {
      for (const event of events) document.removeEventListener(event, interrupt, true);
      window.removeEventListener('blur', interrupt);
    };
  }, [canPoll]);

  const focusPage = useCallback((state: BrowserState) => {
    if (!canPollRef.current || domBlockedRef.current || !windowVisible() || domOverlayOpen(document) ||
        state !== browserRef.current || !state.page_open || !state.active_tab_id || state.navigation == null) return;
    void focusBrowser({ tab_id: state.active_tab_id, navigation: state.navigation, url: state.url })
      .catch(() => undefined);
  }, []);

  // T45: every open panel has at least one tab. Opening the panel with no tabs
  // (first open, or after leaving the workbench destroyed them) creates a
  // blank tab and focuses the URL bar. Closing the last tab already leaves a
  // fresh blank tab backend-side, so this only runs when zero tabs exist.
  useEffect(() => {
    if (!canPoll || !tabsLoaded || domBlocked || domOverlayOpen(document)) return;
    if (browserRef.current.tabs.length > 0) {
      deferredForDownloads.current = false;
      return;
    }
    // A close-all event while inspecting retained downloads must not open
    // another tab underneath the sheet or steal focus when it is dismissed.
    if (downloadsOpen) {
      deferredForDownloads.current = true;
      return;
    }
    if (autoOpenRef.current) return;
    const focusAddress = !deferredForDownloads.current;
    deferredForDownloads.current = false;
    // The browser-state event for a successful link can still be in transit.
    // Only the host can atomically check whether a blank tab is needed.
    const request = Symbol();
    autoOpenRef.current = request;
    const ticket = controlTicket.current;
    openBrowserTab(null, undefined, { onlyIfEmpty: true })
      .then(({ initial_tab, ...next }) => {
        if (autoOpenRef.current !== request) return;
        autoOpenRef.current = null;
        if (next.tabs.length > 0 && commit(next)) {
          if (initial_tab === true && focusAddress && !downloadsOpenRef.current && ticket === controlTicket.current &&
              !interrupted.current && !next.page_open && !next.loading && canPollRef.current && !editingRef.current &&
              windowVisible() && !domBlockedRef.current && !domOverlayOpen(document)) inputRef.current?.focus();
        }
      })
      .catch((reason: unknown) => {
        if (autoOpenRef.current !== request) return;
        autoOpenRef.current = null;
        if (!browserRef.current.tabs.length && ticket === controlTicket.current && !domOverlayOpen(document)) {
          setError(describeBrowserError(reason));
        }
      });
  }, [canPoll, domBlocked, tabsLoaded, browser.tabs.length, commit, downloadsOpen, quoteScope, !!onQuote]);

  const find = useBrowserFind({
    browser, current: browserRef, dockOpen: open, enabled: canPoll && !domBlocked, focusPage, notice: setNotice,
  });

  useEffect(() => {
    if (notice === '') return;
    const timer = window.setTimeout(() => setNotice(''), 3200);
    return () => window.clearTimeout(timer);
  }, [notice]);

  // T76: diagnostics polling. Reads both streams (console + network counts are
  // needed for the tab badges) only while the Browser tab is visible, the
  // sheet is open and the active page is settled; 1 s cadence, no overlapping
  // polls, stale answers dropped on tab/page change. Stops when closed/hidden.
  const ownsDiagnostics = useCallback((requested: BrowserState, ticket: number) => {
    const page = browserRef.current;
    return ticket === selectionTicket.current && canPollRef.current && windowVisible() &&
      !domBlockedRef.current && !domOverlayOpen(document) && diagnosticsOpenRef.current &&
      page.active_tab_id === requested.active_tab_id && page.navigation === requested.navigation &&
      page.url === requested.url && page.page_open && !page.loading && !page.error;
  }, []);

  const refreshDiagnostics = useCallback(async (resume = false): Promise<void> => {
    const current = browserRef.current;
    const owner = browserControl(current);
    const ticket = selectionTicket.current;
    if (!owner || !ownsDiagnostics(current, ticket)) return;
    const tabId = owner.tab_id;
    if (diagBusySeqRef.current !== 0) {
      if (resume) diagResume.current = true;
      return;
    }
    diagResume.current = false;
    const seq = diagSeqRef.current + 1;
    diagSeqRef.current = seq;
    diagBusySeqRef.current = seq;
    const active = () => diagSeqRef.current === seq && ownsDiagnostics(current, ticket);
    setDiagLoading(true);
    try {
      // A fast failure must not release the slot while the other stream is still reading.
      const [nextConsole, nextNetwork] = await Promise.allSettled([
        readBrowserConsole({ owner, tabId, limit: 400 }),
        // T88: the sheet opts into bounded, redacted body snippets so rows can
        // expand them and content types show; tools keep the default (none).
        readBrowserNetwork({ owner, tabId, limit: 250, includeBodies: true }),
      ]);
      if (!active()) return;
      if (nextConsole.status === 'rejected') throw nextConsole.reason;
      if (nextNetwork.status === 'rejected') throw nextNetwork.reason;
      if (nextConsole.value.tabId !== tabId || nextNetwork.value.tabId !== tabId) return;
      setConsoleData(nextConsole.value);
      setNetworkData(nextNetwork.value);
      setDiagError('');
    } catch (reason: unknown) {
      if (active()) setDiagError(describeBrowserError(reason));
    } finally {
      if (diagBusySeqRef.current === seq) {
        diagBusySeqRef.current = 0;
        setDiagLoading(false);
        if (diagResume.current) void refreshDiagnostics();
      }
    }
  }, [ownsDiagnostics]);

  const clearDiagnostics = async (kind: BrowserDiagnosticsTab) => {
    const current = browser;
    const owner = browserControl(current);
    const ticket = selectionTicket.current;
    if (!owner || !ownsDiagnostics(current, ticket) || harBusyRef.current || diagBusySeqRef.current !== 0) return;
    const tabId = owner.tab_id;
    const seq = diagSeqRef.current + 1;
    diagSeqRef.current = seq;
    diagBusySeqRef.current = seq;
    const active = () => diagSeqRef.current === seq && ownsDiagnostics(current, ticket);
    setDiagLoading(true);
    try {
      if (kind === 'console') {
        const next = await readBrowserConsole({ owner, tabId, clear: true, limit: 400 });
        if (!active() || next.tabId !== tabId) return;
        setConsoleData(next);
      } else {
        const next = await readBrowserNetwork({ owner, tabId, clear: true, limit: 250 });
        if (!active() || next.tabId !== tabId) return;
        setNetworkData(next);
      }
      setDiagError('');
    } catch (reason: unknown) {
      if (active()) setDiagError(describeBrowserError(reason));
    } finally {
      if (diagBusySeqRef.current === seq) {
        diagBusySeqRef.current = 0;
        setDiagLoading(false);
        if (diagResume.current) void refreshDiagnostics();
      }
    }
  };

  useLayoutEffect(() => {
    const stale = harNotice.current;
    if (stale) setNotice((value) => value === stale ? '' : value);
    harNotice.current = '';
    setHarBusy(false);
    return () => { harBusyRef.current = null; };
  }, [canPoll, domBlocked, diagnosticsOpen, browser.page_open, browser.active_tab_id,
    browser.navigation, browser.url, browser.loading, browser.error]);

  // Capture the rendered page before opening a native dialog or starting
  // an async clipboard operation. A round trip through another tab also
  // changes the ticket, even if React batches both events into one render.
  async function handleHar(action: 'copy' | 'export') {
    const owner = browserControl(browser);
    const ticket = selectionTicket.current;
    if (!owner || harBusyRef.current || !ownsDiagnostics(browser, ticket)) return;
    if (!networkData || networkData.tabId !== owner.tab_id || networkData.total === 0) {
      setNotice(HAR_EMPTY_NOTICE);
      return;
    }
    const current = () => harBusyRef.current === owner && ownsDiagnostics(browser, ticket);
    const report = (message: string) => {
      if (!current()) return;
      harNotice.current = message;
      setNotice(message);
    };
    harBusyRef.current = owner;
    setHarBusy(true);
    setNotice('');
    try {
      if (action === 'export') {
        // A page title or URL may include private query or account details.
        const selected = await pickBrowserHarPath(harExportFilename(''));
        if (!selected || !current()) return;
        const saved = await exportBrowserHar(selected, owner);
        report(harExportSavedNotice(saved));
      } else {
        const har = await buildBrowserHar(owner);
        if (!current()) return;
        const copied = await copyToClipboard(har, current);
        report(copied ? HAR_COPIED_NOTICE : HAR_COPY_FAILED_NOTICE);
      }
    } catch (reason: unknown) {
      const text = describeBrowserError(reason);
      const detail = /[\\/?#@]/.test(text) ? '' : text;
      report(action === 'copy' ? harCopyErrorNotice(detail) : harExportErrorNotice(detail));
    } finally {
      if (harBusyRef.current === owner) {
        harBusyRef.current = null;
        setHarBusy(false);
      }
    }
  }

  // Per-tab/per-document state: switching tabs or navigating drops the old
  // sheet contents immediately (the page buffer itself is per-document and
  // starts empty on a full navigation); the poll effect below re-reads.
  useLayoutEffect(() => {
    diagSeqRef.current += 1;
    setConsoleData(null);
    setNetworkData(null);
    setDiagError('');
    setDiagLoading(false);
  }, [browser.active_tab_id, browser.navigation, browser.url, browser.loading, browser.error, browser.page_open]);

  useEffect(() => {
    if (!canPoll || domBlocked || !diagnosticsOpen || !browser.page_open ||
        !browser.active_tab_id || browser.loading || browser.error) return;
    void refreshDiagnostics(true);
    const timer = window.setInterval(() => void refreshDiagnostics(), 1000);
    return () => {
      window.clearInterval(timer);
      diagSeqRef.current += 1;
      diagResume.current = false;
    };
  }, [canPoll, domBlocked, diagnosticsOpen, browser.page_open, browser.active_tab_id, browser.url,
    browser.navigation, browser.loading, browser.error, refreshDiagnostics]);

  const closeDiagnostics = useCallback(() => {
    setDiagnosticsOpen(false);
    setDiagError('');
    diagToggleRef.current?.focus();
  }, []);

  // Protect the view lifetime here. The session reconciles host revisions
  // so IPC can complete either before or after a newer download event.
  const refreshDownloads = useCallback(async (silent = false, resume = false): Promise<void> => {
    if (!canPollRef.current || !windowVisible()) return;
    if (downloadsBusySeqRef.current !== 0 || downloadsClearingRef.current) {
      if (resume) downloadsResume.current = true;
      return;
    }
    downloadsResume.current = false;
    const seq = downloadsSeqRef.current + 1;
    downloadsSeqRef.current = seq;
    downloadsBusySeqRef.current = seq;
    const current = () => downloadsSeqRef.current === seq && canPollRef.current && windowVisible();
    if (!silent) setDownloadsLoading(true);
    try {
      const snapshot = await readBrowserDownloads();
      if (!current()) return;
      commitDownloads(snapshot);
      setDownloadsError('');
    } catch (reason: unknown) {
      if (current()) setDownloadsError(describeBrowserError(reason));
    } finally {
      if (downloadsBusySeqRef.current === seq) {
        downloadsBusySeqRef.current = 0;
        setDownloadsLoading(false);
        if (downloadsResume.current) void refreshDownloads(!downloadsOpenRef.current, true);
      }
    }
  }, [commitDownloads]);

  // Reconcile the badge once on return. An open sheet owns that read and
  // keeps polling quietly for missed events, even when no page is loaded.
  useEffect(() => {
    if (!canPoll) return;
    if (!downloadsOpenRef.current) void refreshDownloads(true, true);
    return () => {
      downloadsSeqRef.current += 1;
      downloadsResume.current = false;
    };
  }, [canPoll, refreshDownloads]);

  useEffect(() => {
    if (!canPoll || !downloadsOpen) return;
    void refreshDownloads(false, true);
    const timer = window.setInterval(() => void refreshDownloads(true), 1500);
    return () => {
      window.clearInterval(timer);
      downloadsResume.current = false;
    };
  }, [canPoll, downloadsOpen, refreshDownloads]);

  const closeDownloads = useCallback((refocus = true) => {
    setDownloadsOpen(false);
    setDownloadsError('');
    setDownloadsNotice('');
    if (refocus) downloadsToggleRef.current?.focus();
  }, []);

  const openDownloads = useCallback(() => {
    // Sheet is docked below the page like Diagnostics; only one sheet at a time
    // so the native page rect always shrinks once and the layout stays calm.
    setDiagnosticsOpen(false);
    setDiagError('');
    setDownloadsError('');
    setDownloadsNotice('');
    downloadsThisTabRef.current = false;
    setDownloadsThisTab(false);
    setDownloadsOpen(true);
  }, []);

  const toggleDownloads = useCallback(() => {
    if (downloadsOpenRef.current) closeDownloads();
    else openDownloads();
  }, [closeDownloads, openDownloads]);

  function selectDownloadScope(thisTab: boolean) {
    if (!canPollRef.current || !windowVisible() || !downloadsOpenRef.current ||
        domOverlayOpen(document) || downloadsClearingRef.current || downloadActionBusyRef.current ||
        (thisTab && (!downloadTab || downloadTab !== activeDownloadTab(browserRef.current)))) return;
    downloadsThisTabRef.current = thisTab;
    setDownloadsThisTab(thisTab);
  }

  async function handleClearDownloads() {
    // The native clear command always removes finished rows across all tabs.
    if (downloadsThisTab || downloadsThisTabRef.current) return;
    if (!canPollRef.current || !windowVisible() || !downloadsOpenRef.current ||
        domOverlayOpen(document) || downloadsClearingRef.current || downloadActionBusyRef.current) return;
    const view = downloadView.current;
    downloadsClearingRef.current = true;
    setDownloadsClearing(true);
    setDownloadsError('');
    setDownloadsNotice('');
    const seq = downloadsSeqRef.current + 1;
    downloadsSeqRef.current = seq;
    try {
      const snapshot = await clearBrowserDownloads();
      // Even if the sheet closed, keep the authoritative clear barrier.
      if (snapshot.sequence !== undefined || downloadsSeqRef.current === seq) {
        commitDownloads(snapshot);
        if (view === downloadView.current && downloadsOpenRef.current) {
          setDownloadsNotice(downloadCopy(isWindowsPlatform(), isMacPlatform()).cleared);
          setDownloadsNoticeError(false);
        }
      } else {
        downloadsResume.current = true;
      }
    } catch (reason: unknown) {
      if (view === downloadView.current && downloadsOpenRef.current) {
        setDownloadsError(`Could not clear download history: ${describeBrowserError(reason)}`);
      }
    } finally {
      downloadsClearingRef.current = false;
      setDownloadsClearing(false);
      if (downloadsResume.current) void refreshDownloads(!downloadsOpenRef.current, true);
    }
  }

  async function handleDownloadAction(id: string, action: 'open' | 'reveal') {
    const view = downloadView.current;
    const tabTicket = selectionTicket.current;
    const active = () => canPollRef.current && windowVisible() && downloadsOpenRef.current &&
      view === downloadView.current && !domOverlayOpen(document) && !downloadsClearingRef.current &&
      downloadsThisTab === downloadsThisTabRef.current &&
      (!downloadsThisTab || (downloadTab !== null && tabTicket === selectionTicket.current &&
        downloadTab === activeDownloadTab(browserRef.current)));
    if (!active() || downloadActionBusyRef.current) return;
    const entry = downloadListRef.current.entries.find((row) => row.id === id);
    const shown = downloadList.entries.find((row) => row.id === id);
    const reason = !entry || !shown || shown.sequence !== entry.sequence || shown.filename !== entry.filename ||
      shown.tab_id !== entry.tab_id || (downloadsThisTab && entry.tab_id !== downloadTab)
      ? 'The download changed. Refresh the list before trying again.'
      : downloadActionReasons(entry, isWindowsPlatform())[action];
    if (reason) {
      setDownloadsNotice(reason);
      setDownloadsNoticeError(true);
      return;
    }
    downloadActionBusyRef.current = true;
    setDownloadActionBusy({ id, action });
    setDownloadsNotice('');
    try {
      if (action === 'open') await openBrowserDownload(id);
      else {
        const notice = selectionNotice(await revealBrowserDownload(id));
        if (notice && active()) {
          setDownloadsNotice(notice);
          setDownloadsNoticeError(false);
        }
      }
    } catch (reason: unknown) {
      if (!active()) return;
      setDownloadsNotice(`Could not ${action} the download: ${describeBrowserError(reason)}`);
      setDownloadsNoticeError(true);
    } finally {
      downloadActionBusyRef.current = false;
      setDownloadActionBusy(null);
    }
  }

  useLayoutEffect(() => {
    if (!isTauri()) return;
    const owner = frames.bind((reason) => setError(describeBrowserError(reason)));
    const slot = contentRef.current;
    if (!canPoll || !slot) {
      owner.place(null);
      return owner.release;
    }
    const stop = watchBrowserFrame(slot, owner, (blocked) => {
      if (blocked === domBlockedRef.current) return;
      domBlockedRef.current = blocked;
      setDomBlocked(blocked);
    });
    return () => {
      stop();
      owner.release();
    };
  }, [canPoll]);

  // A late reply may carry newer native state, but it must never reclaim
  // focus, replace a fresh address edit or report an old page's error.
  const beginControl = useCallback(() => {
    // Bind to the control as rendered. An event may already have changed
    // the current page while React is still committing the new toolbar.
    const before = browser;
    const owner = browserControl(before);
    if (!owner || browserRef.current !== before || !canPollRef.current || domBlockedRef.current ||
        !windowVisible() || domOverlayOpen(document)) return null;
    const ticket = ++controlTicket.current;
    selectionTicket.current += 1;
    return {
      before, owner,
      active: () => ticket === controlTicket.current && canPollRef.current && !domBlockedRef.current &&
        windowVisible() && !domOverlayOpen(document),
      samePage: () => ticket === controlTicket.current &&
        before.active_tab_id === browserRef.current.active_tab_id &&
        before.navigation === browserRef.current.navigation,
    };
  }, [browser]);

  const finishAddressEdit = useCallback(() => {
    editingRef.current = false;
    addressOwner.current = undefined;
    setAddressReview(null);
    setEditing(false);
  }, []);

  const pendingSuggestion = useRef<BrowserControl | null>(null);
  useLayoutEffect(() => () => {
    pendingSuggestion.current = null;
  }, [canPoll, browser.active_tab_id, browser.navigation, quoteScope]);

  const submitUrl = useCallback(
    async (event: FormEvent) => {
      event.preventDefault();
      if (composing.current || addressReview || pendingSuggestion.current) return;
      const control = beginControl();
      if (!control) return;
      const owner = addressOwner.current === undefined ? control.owner : addressOwner.current;
      if (!owner || owner.tab_id !== control.owner.tab_id || owner.navigation !== control.owner.navigation ||
          owner.url !== control.owner.url || owner.page_open !== control.owner.page_open) {
        setAddressReview('changed');
        return;
      }
      const result = normalizeBrowserAddress(draft);
      if (!result.ok) {
        setError(result.error);
        inputRef.current?.focus();
        return;
      }
      setError('');
      setDismissedError(null);
      finishAddressEdit();
      try {
        // A title or loading indicator may have changed since editing began.
        // Keep the original sequence so native can detect a missed round trip.
        const next = await navigateBrowser(result.url, { ...control.owner, sequence: owner.sequence });
        if (!commit(next) || !control.active() || next.active_tab_id !== control.before.active_tab_id) return;
        setDraft(next.url.length > 0 ? next.url : result.url);
        focusPage(next);
      } catch (reason: unknown) {
        if (!control.active()) return;
        const changed = !control.samePage() || browserRef.current.url !== owner.url;
        if (!changed) setError(describeBrowserError(reason));
        setDraft(draft);
        addressOwner.current = owner;
        editingRef.current = true;
        setEditing(true);
        setAddressReview(changed ? 'changed' : 'retry');
        inputRef.current?.focus();
      }
    },
    [addressReview, beginControl, commit, draft, finishAddressEdit, focusPage],
  );

  const runControl = useCallback(
    async (action: 'back' | 'forward' | 'reload' | 'stop') => {
      const control = beginControl();
      if (!control) return;
      setError('');
      setDismissedError(null);
      try {
        const next =
          action === 'back'
            ? await browserBack(control.owner)
            : action === 'forward'
              ? await browserForward(control.owner)
              : action === 'reload'
                ? await browserReload(control.owner)
                : await browserStop(control.owner);
        if (!commit(next) || !control.active() || next.active_tab_id !== control.before.active_tab_id) return;
        if (action !== 'stop') focusPage(next);
      } catch (reason: unknown) {
        if (!control.samePage()) return;
        setError(describeBrowserError(reason));
      }
    },
    [beginControl, commit, focusPage],
  );

  // Retire the pressed DOM button on page or chat changes. A click or
  // Space release must still belong to the control the user pressed.
  // The address revision also catches a batched switch away and back.
  // Title, geometry and ordinary sequence updates preserve focus.
  const pageRevision = session.addressRevision.current;
  const pageOwner = JSON.stringify([pageRevision, session.documentSequence, canPoll, domBlocked, quoteScope]);
  const quoteOwner = pageOwner + (onQuote ? ':enabled' : ':disabled');
  const guardPageKey = (event: ReactKeyboardEvent<HTMLButtonElement>) => {
    if ((event.key === 'Enter' || event.key === ' ') &&
        (event.repeat || event.nativeEvent.isComposing || event.keyCode === 229)) event.preventDefault();
  };
  const openingExternal = useRef<BrowserControl | null>(null);
  const [externalPending, setExternalPending] = useState(false);
  useLayoutEffect(() => {
    setExternalPending(false);
    setNotice((previous) => previous === EXTERNAL_OPEN_ERROR ? '' : previous);
    return () => { openingExternal.current = null; };
  }, [pageOwner]);
  const canOpenExternal = canPoll && !domBlocked && !addressReview && addressOwner.current === undefined &&
    browser.page_open && !browser.loading && !browser.error && !!browserControl(browser) &&
    externalBrowserUrl(browser.url) !== null;
  const openExternal = async () => {
    if (!canOpenExternal || openingExternal.current || addressOwner.current !== undefined) return;
    const control = beginControl();
    if (!control) return;
    openingExternal.current = control.owner;
    setExternalPending(true);
    setNotice('');
    try {
      await openBrowserExternal(control.owner);
    } catch {
      const current = browserRef.current;
      if (openingExternal.current === control.owner && control.active() && control.samePage() &&
          current.url === control.owner.url && !current.loading && !current.error) {
        setNotice(EXTERNAL_OPEN_ERROR);
      }
    } finally {
      if (openingExternal.current === control.owner) {
        openingExternal.current = null;
        setExternalPending(false);
      }
    }
  };

  // T45 tab strip actions. Switching preserves every tab's page (backend hides
  // the old webview and shows the active one); closing the active tab makes
  // its neighbour active; closing the last tab leaves a fresh blank tab.
  const focusTab = useCallback((next: BrowserState, stayInStrip: boolean) => {
    finishAddressEdit();
    setDraft(next.url);
    if (stayInStrip && next.page_open) revealBrowserTab(strip.current, next.active_tab_id, true);
    else if (next.page_open) focusPage(next);
    else inputRef.current?.focus();
  }, [finishAddressEdit, focusPage]);

  const selectTab = useCallback(
    async (tabId: string, stayInStrip = false, suggestedAt?: number) => {
      const control = beginControl();
      if (!control) return;
      if (suggestedAt !== undefined) {
        const edited = addressOwner.current;
        if (pendingSuggestion.current || composing.current || addressReview || !edited ||
            edited.tab_id !== control.owner.tab_id || edited.navigation !== control.owner.navigation ||
            edited.url !== control.owner.url || tabId === control.owner.tab_id) return;
        pendingSuggestion.current = control.owner;
        setNotice('');
      }
      setError('');
      setDismissedError(null);
      try {
        if (control.before.active_tab_id === tabId) {
          if (!stayInStrip) focusTab(control.before, false);
          return;
        }
        const next = suggestedAt === undefined
          ? await focusBrowserTab(tabId, control.owner)
          : await focusBrowserTab(tabId, control.owner, suggestedAt);
        if (!commit(next) || !control.active() || next.active_tab_id !== tabId) return;
        focusTab(next, stayInStrip);
      } catch (reason: unknown) {
        if (!control.samePage()) return;
        if (suggestedAt !== undefined) setNotice(BROWSER_SUGGESTION_CHANGED);
        else setError(describeBrowserError(reason));
      } finally {
        if (pendingSuggestion.current === control.owner) pendingSuggestion.current = null;
      }
    },
    [beginControl, commit, focusTab, addressReview],
  );

  const closeTab = useCallback(
    async (tabId: string, stayInStrip = false) => {
      const control = beginControl();
      if (!control) return;
      setError('');
      setDismissedError(null);
      try {
        const next = await closeBrowserTab(tabId, control.owner);
        if (!commit(next) || !control.active()) return;
        // Only hand off to the expected neighbour of the closing active tab.
        const tabs = control.before.tabs;
        const index = tabs.findIndex((item) => item.id === tabId);
        const neighbor = tabs[index + 1] ?? tabs[index - 1];
        if (index < 0) return;
        if (control.before.active_tab_id !== tabId) {
          if (stayInStrip && neighbor && next.active_tab_id === control.before.active_tab_id) {
            revealBrowserTab(strip.current, neighbor.id, true);
          }
          return;
        }
        if (neighbor ? next.active_tab_id !== neighbor.id : next.page_open) return;
        focusTab(next, stayInStrip);
      } catch (reason: unknown) {
        if (!control.samePage()) return;
        setError(describeBrowserError(reason));
      }
    },
    [beginControl, commit, focusTab],
  );

  const addTab = useCallback(async () => {
    const control = beginControl();
    if (!control) return;
    if (control.before.tabs.length >= MAX_BROWSER_TABS) {
      setNotice('Close a tab before opening another one.');
      return;
    }
    setError('');
    setDismissedError(null);
    try {
      const next = await openBrowserTab(null, control.owner);
      if (!commit(next) || !control.active() || next.page_open ||
          control.before.tabs.some((tab) => tab.id === next.active_tab_id)) return;
      focusTab(next, false);
    } catch (reason: unknown) {
      if (!control.samePage()) return;
      setError(describeBrowserError(reason));
    }
  }, [beginControl, commit, focusTab]);

  // T53: native page zoom on the active tab (backend steps 50%..=200% via
  // Tauri's `Webview::set_zoom`; the tab keeps its own zoom across switches).
  const runZoom = useCallback(
    async (action: 'in' | 'out' | 'reset') => {
      const control = beginControl();
      if (!control) return;
      setNotice('');
      try {
        const next = await browserZoom(action, control.owner);
        commit(next);
      } catch (reason: unknown) {
        if (control.samePage()) setNotice(describeBrowserError(reason));
      }
    },
    [beginControl, commit],
  );

  const viewportToggle = useRef<HTMLButtonElement>(null);
  const pendingViewport = useRef<BrowserControl | null>(null);
  const [viewportBusy, setViewportBusy] = useState(false);
  useLayoutEffect(() => {
    // Removing the focused size field need not fire blur or compositionend.
    // Never interrupt composition in an input the user is still editing.
    if (composing.current instanceof Node && !composing.current.isConnected) composing.current = null;
  }, [pageRevision, !!browser.viewport]);
  useLayoutEffect(() => {
    setViewportBusy(false);
    return () => { pendingViewport.current = null; };
  }, [canPoll, domBlocked, pageRevision]);
  async function resizeViewport(size: BrowserViewportSize | null) {
    if (pendingViewport.current || session.addressRevision.current !== pageRevision) return;
    const control = beginControl();
    if (!control) return;
    pendingViewport.current = control.owner;
    setViewportBusy(true);
    setNotice('');
    if (!size && document.activeElement?.closest('[data-browser-viewport]')) {
      viewportToggle.current?.focus({ preventScroll: true });
    }
    try {
      const next = await setBrowserViewport(control.owner, size);
      if (session.addressRevision.current === pageRevision) commit(next);
    } catch {
      if (pendingViewport.current === control.owner && session.addressRevision.current === pageRevision && control.samePage()) {
        setNotice('Could not resize the current tab. Wait for the page to settle and try again.');
      }
    } finally {
      if (pendingViewport.current === control.owner) {
        pendingViewport.current = null;
        setViewportBusy(false);
      }
    }
  }

  function toggleViewport() {
    const { width, height } = BROWSER_VIEWPORT_PRESETS[0];
    void resizeViewport(browser.viewport ? null : { width, height });
  }

  useLayoutEffect(() => {
    setPagePending(false);
    return () => { addingPage.current = null; };
  }, [quoteOwner]);
  const pageOrigin = onQuote && canPoll && !domBlocked && !browser.error &&
    !addressReview && addressOwner.current === undefined
    ? browserReferenceOrigin(browserControl(browser)) : null;
  async function addPageReference() {
    if (!pageOrigin || !onQuote || addingPage.current || addressOwner.current !== undefined) return;
    const control = beginControl();
    if (!control) return;
    const ticket = selectionTicket.current;
    const focus = document.activeElement;
    const current = () => addingPage.current === control.owner && ticket === selectionTicket.current &&
      control.active() && control.samePage() && focus === document.activeElement && !browserRef.current.error;
    addingPage.current = control.owner;
    setPagePending(true);
    setNotice('');
    try {
      const reference = await readBrowserPageReference(control.owner);
      if (!current()) return;
      const card = browserPageQuote(control.owner, reference);
      if (!card) setNotice('The browser page changed. Try adding the current page again.');
      else if (onQuote(card) !== false) setNotice('Page reference added to the draft.');
    } catch {
      if (current()) setNotice('Could not add the current page. Wait for it to load and try again.');
    } finally {
      if (addingPage.current === control.owner) {
        addingPage.current = null;
        setPagePending(false);
      }
    }
  }

  // T53: quote the page's current selection. Empty → short inline notice
  // (`Select text in the page first.`); otherwise App's `handleAddQuote` adds a
  // `Browser · <host>` card, caps at 1200 chars, and focuses the composer.
  const quoteSelection = useCallback(async () => {
    const state = browserRef.current;
    if (!onQuote || session.addressRevision.current !== pageRevision ||
        !canPollRef.current || domBlockedRef.current || !windowVisible() ||
        domOverlayOpen(document) || !state.page_open || state.loading || !state.active_tab_id ||
        state.navigation == null || state.active_tab_id !== browser.active_tab_id ||
        state.navigation !== browser.navigation || state.url !== browser.url) return;
    const page = { tab_id: state.active_tab_id, navigation: state.navigation, url: state.url };
    const origin = document.activeElement;
    const ticket = ++selectionTicket.current;
    const current = () => ticket === selectionTicket.current && canPollRef.current &&
      windowVisible() && !domBlockedRef.current && !domOverlayOpen(document);
    setNotice('');
    try {
      const selection = await readBrowserSelection(page);
      if (!current() || document.activeElement !== origin || selection.url !== page.url) return;
      const draft = browserSelectionQuote(selection);
      if (draft === null) {
        setNotice(BROWSER_EMPTY_SELECTION_NOTICE);
        return;
      }
      // A duplicate, rejected or stale quote must not clear a selection.
      if (onQuote(draft) !== false && current()) {
        const owner = selection.capture ? { ...page, capture: selection.capture } : page;
        void clearBrowserSelection(owner).catch(() => undefined);
      }
    } catch (reason: unknown) {
      if (current()) setNotice(describeBrowserError(reason));
    }
  }, [browser, onQuote, pageRevision, session.addressRevision]);

  const claimAddress = useCallback(() => {
    if (addressOwner.current !== undefined) return;
    addressOwner.current = browserControl(browser);
    if (browserRef.current !== browser) setAddressReview('changed');
  }, [browser]);

  const editAddress = useCallback((value?: string) => {
    controlTicket.current += 1;
    if (!editingRef.current) {
      editingRef.current = true;
      setEditing(true);
    }
    if (value !== undefined) {
      claimAddress();
      setDraft(value);
      setNotice((previous) => previous === BROWSER_SUGGESTION_CHANGED ? '' : previous);
      setError('');
    }
  }, [claimAddress]);

  const keepAddress = useCallback(() => {
    if (!addressReview || composing.current) return;
    const control = beginControl();
    if (!control) return;
    // Explicitly adopt the new page for this draft. Only a later Enter or
    // Go can navigate. Keep typing or a composition from silently adopting it.
    addressOwner.current = control.owner;
    setAddressReview(null);
    setError('');
    inputRef.current?.focus();
    inputRef.current?.select();
  }, [addressReview, beginControl]);

  const revertAddress = useCallback(() => {
    if (!editingRef.current) return;
    finishAddressEdit();
    setDraft(browserRef.current.url);
    setError('');
  }, [finishAddressEdit]);

  function onPanelKeyDown(event: ReactKeyboardEvent<HTMLElement>) {
    const target = event.target;
    if (!(target instanceof HTMLElement) || !target.isConnected || !event.currentTarget.contains(target) ||
        event.defaultPrevented || !canPollRef.current || domBlockedRef.current || !windowVisible() ||
        domOverlayOpen(document)) return;
    const eat = () => { event.preventDefault(); event.stopPropagation(); };
    const inField = target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable;
    if (event.nativeEvent.isComposing || event.keyCode === 229 || composing.current === target ||
        find.composing.current || event.getModifierState('AltGraph') ||
        /^(Dead|Process|Unidentified|Compose)$/.test(event.key) ||
        (inField && browserEditingKey(event.nativeEvent, keys.isMac))) {
      event.stopPropagation();
      return;
    }
    if (event.key === 'Escape') {
      if (find.open) {
        eat();
        find.close();
      } else if (diagnosticsOpenRef.current) {
        eat();
        setDiagnosticsOpen(false);
        setDiagError('');
        diagToggleRef.current?.focus();
      } else if (downloadsOpenRef.current) {
        eat();
        closeDownloads();
      } else if (!inField) {
        eat();
        onClose();
      }
      return;
    }

    if (target !== document.activeElement) return;
    // Arrows explore the strip. Enter or Space on a button opens it.
    const tab = target.dataset.browserTab;
    const tabs = browser.tabs;
    if (tab && !event.altKey && !event.metaKey && !event.ctrlKey && !event.shiftKey) {
      const index = tabs.findIndex((item) => item.id === tab);
      if (index < 0) return;
      if (event.key === 'Delete') {
        eat();
        if (!event.repeat) void closeTab(tab, true);
        return;
      }
      const to = event.key === 'Home' ? 0 : event.key === 'End' ? tabs.length - 1 :
        event.key === 'ArrowLeft' ? (index + tabs.length - 1) % tabs.length :
        event.key === 'ArrowRight' ? (index + 1) % tabs.length : null;
      if (to !== null) {
        eat();
        revealBrowserTab(strip.current, tabs[to].id, true);
        return;
      }
    }
    const action = shortcuts.resolve(event.nativeEvent, find.open);
    if (action === null) return;
    eat();
    if (event.repeat || browser !== browserRef.current) return;
    const activeId = browser.active_tab_id;
    if (typeof action === 'number' || action === 'nextTab' || action === 'prevTab') {
      const index = tabs.findIndex((item) => item.id === activeId);
      if (index < 0) return;
      const to = action === 'prevTab' ? (index + tabs.length - 1) % tabs.length :
        action === 'nextTab' ? (index + 1) % tabs.length :
        action === 8 ? tabs.length - 1 : action;
      if (tabs[to]) void selectTab(tabs[to].id, true);
    } else if (action === 'newTab') {
      void addTab();
    } else if (action === 'closeTab') {
      if (activeId) void closeTab(activeId, true);
    } else if (action === 'address') {
      inputRef.current?.focus();
      inputRef.current?.select();
    } else if (action === 'viewport') {
      toggleViewport();
    } else if (action === 'reload' || action === 'back' || action === 'forward') {
      if (action === 'back' ? browser.can_go_back : action === 'forward' ? browser.can_go_forward :
          browser.page_open && !browser.loading) void runControl(action);
    } else if (action === 'find') {
      find.show();
    } else if (action === 'findNext' || action === 'findPrevious') {
      find.step(action === 'findPrevious' ? 'prev' : 'next');
    } else if (browser.page_open && (action === 'reset' || canZoomBrowser(browser.zoom, action))) {
      void runZoom(action);
    }
  }

  // Keep the host listeners and initial hidden bounds live, but skip creating
  // the offscreen controls until first use. Preserve their DOM thereafter.
  const mounted = useRef(open);
  useLayoutEffect(() => { if (open) mounted.current = true; }, [open]);
  if (!open && !mounted.current) {
    return <section className="dock-panel browser-panel" id="dock-panel-browser" role="tabpanel"
      aria-labelledby="dock-tab-browser" hidden inert data-browser-panel data-dock-panel="browser" />;
  }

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
  const backendError =
    browser.error !== null && browser.error !== dismissedError ? browser.error : null;
  const shownError = error.length > 0 ? error : backendError;
  const paused = browser.page_open && (!active || domBlocked);

  return (
    <section
      className="dock-panel browser-panel"
      id="dock-panel-browser"
      role="tabpanel"
      aria-labelledby="dock-tab-browser"
      hidden={!open}
      inert={!open}
      onCompositionStartCapture={(event) => {
        composing.current = event.target;
        if (event.target === inputRef.current) claimAddress();
      }}
      onCompositionEndCapture={() => { composing.current = null; }}
      onBlurCapture={() => { composing.current = null; }}
      onKeyDownCapture={(event) => {
        if (composing.current === event.target || !canPollRef.current || domBlockedRef.current ||
            !windowVisible() || domOverlayOpen(document)) event.stopPropagation();
      }}
      onKeyDown={onPanelKeyDown}
      data-browser-panel
      data-dock-panel="browser"
    >

        <div className="browser-tab-row" role="group" aria-label="Browser tabs">
          <div ref={strip} className="browser-tabs" data-browser-tabs>
            {browser.tabs.map((tab) => {
              const isActive = tab.id === browser.active_tab_id;
              const label = browserTabLabel(tab);
              const updated = !isActive && changedTabs.includes(tab.id);
              const activity = updated ? ' · Page changed in the background' : '';
              return (
                <div
                  key={tab.id}
                  className={`browser-tab${isActive ? ' is-active' : ''}`}
                  data-browser-tab-item={tab.id}
                  onMouseDown={(event) => { if (event.button === 1) event.preventDefault(); }}
                  onAuxClick={(event) => {
                    if (event.button !== 1) return;
                    event.preventDefault();
                    void closeTab(tab.id);
                  }}
                >
                  <button
                    type="button"
                    className="browser-tab-select"
                    aria-pressed={isActive}
                    aria-keyshortcuts="ArrowLeft ArrowRight Home End Delete"
                    onFocus={() => revealBrowserTab(strip.current, tab.id)}
                    aria-label={`Switch to tab: ${label}${activity}`}
                    title={(tab.url.length > 0 ? `${label} — ${tab.url}` : label) + activity}
                    onClick={() => void selectTab(tab.id)}
                    data-browser-tab={tab.id}
                  >
                    {tab.loading ? (
                      <Loader2 size={11} className="spin" aria-hidden="true" />
                    ) : (
                      <Globe2 size={11} aria-hidden="true" />
                    )}
                    {updated && <span className="browser-tab-activity" data-browser-tab-activity aria-hidden="true" />}
                    <span className="browser-tab-label">{label}</span>
                  </button>
                  <button
                    type="button"
                    className="browser-tab-close"
                    aria-label={`Close tab: ${label}`}
                    title={isActive ? shortcuts.title('closeTab', `Close tab: ${label}`) : `Close tab: ${label}`}
                    aria-keyshortcuts={isActive ? shortcuts.aria('closeTab') : undefined}
                    onMouseDown={(event) => {
                      if (!isActive && event.button === 0) event.preventDefault();
                    }}
                    onClick={(event) => void closeTab(tab.id, event.detail === 0 && event.currentTarget === document.activeElement)}
                    data-browser-tab-close={tab.id}
                  >
                    <X size={11} aria-hidden="true" />
                  </button>
                </div>
              );
            })}
          </div>
          <button
            type="button"
            className="icon-button browser-action browser-tab-add"
            aria-label="New tab"
            disabled={browser.tabs.length >= MAX_BROWSER_TABS}
            title={browser.tabs.length >= MAX_BROWSER_TABS
              ? 'Close a tab before opening another one.' : shortcuts.title('newTab', 'New tab')}
            aria-keyshortcuts={shortcuts.aria('newTab')}
            onClick={() => void addTab()}
            data-browser-new-tab
          >
            <Plus size={14} aria-hidden="true" />
          </button>
        </div>

        <form className="browser-nav" onSubmit={(event) => void submitUrl(event)}>
          <button
            type="button"
            className="icon-button browser-action"
            aria-label="Back"
            title={shortcuts.title('back', 'Back')}
            aria-keyshortcuts={shortcuts.aria('back')}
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
            title={shortcuts.title('forward', 'Forward')}
            aria-keyshortcuts={shortcuts.aria('forward')}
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
              title={shortcuts.title('reload', 'Reload page')}
              aria-keyshortcuts={shortcuts.aria('reload')}
              disabled={!browser.page_open}
              onClick={() => void runControl('reload')}
              data-browser-reload
            >
              <RotateCw size={14} aria-hidden="true" />
            </button>
          )}
          <BrowserAddress
            input={inputRef}
            shortcut={shortcuts.aria('address')}
            current={browserRef}
            page={browser}
            documentSequence={session.documentSequence}
            addressRevision={session.addressRevision}
            hasDraft={addressOwner.current !== undefined}
            enabled={canPoll}
            scope={quoteScope}
            value={draft}
            invalid={error.length > 0}
            editing={editing}
            review={addressReview}
            keep={keepAddress}
            blocked={domBlocked}
            choose={(id, sequence) => void selectTab(id, false, sequence)}
            edit={editAddress}
            revert={revertAddress}
            notice={setNotice}
          />
        </form>

        <div className="browser-meta">
          <span className="browser-meta-title" title={title} data-browser-title>
            {title}
          </span>
          <span className="browser-meta-tools">
            <button
              key={pageOwner}
              type="button"
              className="icon-button browser-action browser-external-action"
              aria-label="Open in system browser"
              title={canOpenExternal ? 'Open this page in the system browser' :
                addressReview || addressOwner.current !== undefined ? 'Finish editing the address first.' :
                browser.loading ? 'Wait for the page to finish loading.' :
                'Open a supported web page first.'}
              disabled={!canOpenExternal}
              aria-busy={externalPending || undefined}
              aria-disabled={externalPending || undefined}
              onKeyDown={guardPageKey}
              onClick={(event) => { if (event.detail <= 1) void openExternal(); }}
              data-browser-external
            >
              <ExternalLink size={13} aria-hidden="true" />
            </button>
            <span
              className={`browser-meta-status${browser.loading ? ' is-loading' : ''}`}
              data-browser-status
              role="status"
            >
              {browser.loading && <Loader2 size={11} className="spin" aria-hidden="true" />}
              {status}
            </span>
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

        <div
          className="browser-tools"
          role="toolbar"
          aria-label="Page tools"
          data-browser-tools
        >
          <button
            type="button"
            className={`browser-tool-button${find.open ? ' is-active' : ''}`}
            aria-label="Find in page"
            aria-pressed={find.open}
            title={shortcuts.title('find', 'Find in page')}
            aria-keyshortcuts={shortcuts.aria('find')}
            disabled={!find.available}
            onClick={() => (find.open ? find.close() : find.show())}
            data-browser-find-toggle
          >
            <Search size={13} aria-hidden="true" />
            <span>Find</span>
          </button>
          <button
            ref={diagToggleRef}
            type="button"
            className={`browser-tool-button${diagnosticsOpen ? ' is-active' : ''}`}
            aria-label="Diagnostics"
            aria-expanded={diagnosticsOpen}
            aria-controls="browser-diagnostics"
            aria-pressed={diagnosticsOpen}
            title="Console & network diagnostics for this page (errors, fetch/XHR, failed resources)"
            disabled={!browser.page_open}
            onClick={() => {
              setDiagError('');
              // T95: Diagnostics and Downloads are mutually exclusive sheets
              // docked below the page; opening one closes the other.
              setDownloadsOpen(false);
              setDownloadsNotice('');
              setDiagnosticsOpen((value) => !value);
            }}
            data-browser-diagnostics-toggle
          >
            <Activity size={13} aria-hidden="true" />
            <span>Diagnostics</span>
            {(() => {
              const count = diagnosticsErrorCount(consoleData, networkData);
              return count > 0 ? (
                <span
                  className="browser-tool-badge is-error"
                  title={`${count} page error${count === 1 ? '' : 's'} captured`}
                  data-browser-diagnostics-badge
                >
                  {count}
                </span>
              ) : null;
            })()}
          </button>
          <button
            ref={downloadsToggleRef}
            type="button"
            className={`browser-tool-button${downloadsOpen ? ' is-active' : ''}`}
            aria-label={downloadToggleLabel(downloadList.entries)}
            aria-expanded={downloadsOpen}
            aria-controls="browser-downloads"
            aria-pressed={downloadsOpen}
            title="Downloads from all tabs. Open, reveal or filter by the active tab."
            onClick={toggleDownloads}
            data-browser-downloads-toggle
          >
            <Download size={13} aria-hidden="true" />
            <span>Downloads</span>
            {(() => {
              const counts = downloadCounts(downloadList.entries);
              return (
                <>
                  {counts.downloading > 0 && (
                    <span
                      className="browser-tool-badge is-active"
                      title={`${counts.downloading} download${counts.downloading === 1 ? '' : 's'} in progress`}
                      data-browser-downloads-badge
                    >
                      {counts.downloading}
                    </span>
                  )}
                  {counts.failed > 0 && (
                    <span
                      className="browser-tool-badge is-error"
                      title={`${counts.failed} failed download${counts.failed === 1 ? '' : 's'}`}
                      data-browser-downloads-failed-badge
                    >
                      {counts.failed}
                    </span>
                  )}
                </>
              );
            })()}
          </button>
          <button
            key={pageRevision}
            ref={viewportToggle}
            type="button"
            className={'browser-tool-button' + (browser.viewport ? ' is-active' : '')}
            aria-label="Responsive viewport"
            aria-keyshortcuts={shortcuts.aria('viewport')}
            aria-pressed={!!browser.viewport}
            aria-expanded={!!browser.viewport}
            aria-controls={browser.viewport ? 'browser-viewport' : undefined}
            aria-busy={viewportBusy}
            disabled={!canPoll || domBlocked || !browserControl(browser)}
            title={shortcuts.title('viewport', browser.viewport
              ? 'Return to full dock size' : 'Preview phone, tablet, laptop or custom page sizes')}
            onKeyDown={(event) => {
              if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
            }}
            onClick={(event) => {
              if (event.detail > 1) return;
              toggleViewport();
            }}
            data-browser-viewport-toggle
          >
            <MonitorSmartphone size={14} aria-hidden="true" />
            <span>Viewport</span>
          </button>
          <span className="browser-tools-spacer" />
          <div className="browser-zoom" role="group" aria-label="Page zoom" data-browser-zoom>
            <button
              type="button"
              className="browser-tool-icon"
              aria-label="Zoom out"
              title="Zoom out"
              disabled={!browser.page_open || !canZoomBrowser(browser.zoom, 'out')}
              onClick={() => void runZoom('out')}
              data-browser-zoom-out
            >
              <Minus size={13} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="browser-zoom-value"
              aria-label={`Page zoom ${formatBrowserZoom(browser.zoom)}${
                Math.abs(browser.zoom - 1) < 1e-6 ? '' : ' — reset to 100%'
              }`}
              title={Math.abs(browser.zoom - 1) < 1e-6 ? 'Zoom is 100%' : 'Reset zoom to 100%'}
              disabled={!browser.page_open || Math.abs(browser.zoom - 1) < 1e-6}
              onClick={() => void runZoom('reset')}
              data-browser-zoom-value
            >
              {formatBrowserZoom(browser.zoom)}
            </button>
            <button
              type="button"
              className="browser-tool-icon"
              aria-label="Zoom in"
              title="Zoom in"
              disabled={!browser.page_open || !canZoomBrowser(browser.zoom, 'in')}
              onClick={() => void runZoom('in')}
              data-browser-zoom-in
            >
              <Plus size={13} aria-hidden="true" />
            </button>
          </div>
          <button
            key={'page-' + quoteOwner}
            type="button"
            className="browser-tool-button"
            aria-label="Add page to chat"
            title={pageOrigin
              ? `Add ${pageOrigin} and a tab reference to the draft. The page title and full address stay private.`
              : addressOwner.current !== undefined
                ? 'Finish editing the address before adding the page.'
                : 'Load a web page and open an editable chat to add a reference.'}
            disabled={!pageOrigin}
            aria-busy={pagePending || undefined}
            aria-disabled={pagePending || undefined}
            onKeyDown={guardPageKey}
            onClick={(event) => { if (event.detail <= 1) void addPageReference(); }}
            data-browser-add-page
          >
            {pagePending ? <Loader2 size={13} className="spin" aria-hidden="true" /> : <Link2 size={13} aria-hidden="true" />}
            <span>Add page</span>
          </button>
          <button
            key={'quote-' + quoteOwner}
            type="button"
            className="browser-tool-button"
            aria-label="Quote selection"
            title="Quote the selected page text into the composer"
            disabled={!browser.page_open || browser.loading || browser.navigation == null || !onQuote}
            onKeyDown={guardPageKey}
            onClick={(event) => { if (event.detail <= 1) void quoteSelection(); }}
            data-browser-quote
          >
            <Quote size={13} aria-hidden="true" />
            <span>Quote selection</span>
          </button>
        </div>

        {browser.viewport && (
          <BrowserViewportControls
            key={pageRevision}
            viewport={browser.viewport}
            busy={viewportBusy}
            onChange={(size) => void resizeViewport(size)}
          />
        )}

        {find.open && (
          <div className="browser-find" role="search" aria-label="Find in page" data-browser-find>
            <Search size={13} className="browser-find-icon" aria-hidden="true" />
            <input
              key={browser.active_tab_id}
              ref={find.input}
              type="text"
              className="browser-find-input"
              value={find.query}
              maxLength={402}
              placeholder="Find in page"
              aria-label="Find in page"
              spellCheck={false}
              autoComplete="off"
              autoCapitalize="off"
              autoCorrect="off"
              onCompositionStart={find.beginComposition}
              onCompositionEnd={(event) => find.endComposition(event.currentTarget.value)}
              onChange={(event) => find.edit(event.target.value)}
              onKeyDown={(event) => {
                if (event.nativeEvent.isComposing || event.keyCode === 229 || find.composing.current) {
                  event.stopPropagation();
                  return;
                }
                if (event.key === 'Escape') {
                  event.preventDefault();
                  event.stopPropagation();
                  find.close();
                  return;
                }
                if (event.key === 'Enter' && !event.metaKey && !event.ctrlKey && !event.altKey) {
                  event.preventDefault();
                  event.stopPropagation();
                  find.step(event.shiftKey ? 'prev' : 'next');
                }
              }}
              data-browser-find-input
            />
            <span
              className={`browser-find-count${find.empty ? ' is-empty' : ''}`}
              role="status"
              aria-live="polite"
              data-browser-find-count
            >
              {find.label}
            </span>
            <button
              type="button"
              className="icon-button browser-find-action"
              aria-label="Previous match"
              title="Previous match (Shift+Enter)"
              disabled={!find.canStep}
              onClick={() => find.step('prev')}
              data-browser-find-prev
            >
              <ArrowUp size={14} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="icon-button browser-find-action"
              aria-label="Next match"
              title="Next match (Enter)"
              disabled={!find.canStep}
              onClick={() => find.step('next')}
              data-browser-find-next
            >
              <ArrowDown size={14} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="icon-button browser-find-action"
              aria-label="Close find"
              title="Close find (Esc)"
              onClick={find.close}
              data-browser-find-close
            >
              <X size={13} aria-hidden="true" />
            </button>
          </div>
        )}

        {notice.length > 0 && (
          <div className="browser-notice" role="status" data-browser-notice>
            <Info size={13} aria-hidden="true" />
            <span>{notice}</span>
          </div>
        )}

        {downloadsNotice.length > 0 && !downloadsOpen && (
          <div
            className={`browser-notice${downloadsNoticeError ? ' is-error' : ''}`}
            role={downloadsNoticeError ? 'alert' : 'status'}
            data-browser-downloads-notice
          >
            {downloadsNoticeError ? (
              <AlertTriangle size={13} aria-hidden="true" />
            ) : (
              <Download size={13} aria-hidden="true" />
            )}
            <span>{downloadsNotice}</span>
          </div>
        )}

        <div className="browser-content" ref={contentRef} data-browser-content data-sized={!!browser.viewport}>
          {!browser.page_open ? (
            <div className="browser-empty">
              <div className="browser-empty-icon" aria-hidden="true">
                <Globe2 size={26} />
              </div>
              <div className="browser-empty-title">New tab</div>
              <p className="browser-empty-copy">
                Enter a URL above to open a page in this tab. HTTPS works anywhere; plain
                HTTP is limited to localhost and private-LAN dev servers. Use{' '}
                <strong>+</strong> for another tab — up to 8 tabs stay open at once.
              </p>
              <ul className="browser-empty-list">
                <li>Camera, microphone, location, notifications and clipboard requests are denied.</li>
                <li>
                  Pop-ups are blocked. Downloads are saved to <strong>Downloads/TruongCode</strong>{' '}
                  with safe names — use <strong>Downloads</strong> to open, reveal or clear them.
                </li>
                <li>The view is private: no cookies or storage persist. Downloaded files are untrusted.</li>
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

        {diagnosticsOpen && browser.page_open && (
          <BrowserDiagnostics
            consoleData={consoleData}
            networkData={networkData}
            loading={diagLoading}
            error={diagError}
            harBusy={harBusy}
            onRefresh={() => void refreshDiagnostics()}
            onClear={(kind) => void clearDiagnostics(kind)}
            onExportHar={() => void handleHar('export')}
            onCopyHar={() => void handleHar('copy')}
            onClose={closeDiagnostics}
          />
        )}

        {downloadsOpen && (
          <BrowserDownloads
            entries={downloadList.entries}
            filter={{ tabId: downloadTab, thisTab: downloadsThisTab, select: selectDownloadScope }}
            loading={downloadsLoading}
            clearing={downloadsClearing}
            error={downloadsError}
            notice={downloadsNotice}
            noticeError={downloadsNoticeError}
            actionBusy={downloadActionBusy}
            onRefresh={() => void refreshDownloads()}
            onClear={() => void handleClearDownloads()}
            onOpen={(id) => void handleDownloadAction(id, 'open')}
            onReveal={(id) => void handleDownloadAction(id, 'reveal')}
            onClose={() => closeDownloads()}
          />
        )}
    </section>
  );
});
