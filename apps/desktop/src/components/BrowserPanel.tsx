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
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
} from 'react';
import { BrowserAddress } from './BrowserAddress';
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
  Info,
  Loader2,
  Minus,
  Plus,
  Quote,
  RotateCw,
  Search,
  Square,
  X,
} from 'lucide-react';
import {
  EMPTY_BROWSER_STATE,
  EMPTY_BROWSER_DOWNLOADS,
  browserBack,
  buildBrowserHar,
  clearBrowserDownloads,
  exportBrowserHar,
  browserFind,
  browserForward,
  browserReload,
  browserStop,
  browserZoom,
  clearBrowserFind,
  clearBrowserSelection,
  closeBrowserTab,
  focusBrowser,
  focusBrowserTab,
  getBrowserState,
  listenBrowserDownload,
  listenBrowserState,
  navigateBrowser,
  openBrowserDownload,
  openBrowserExternal,
  openBrowserTab,
  pickBrowserHarPath,
  readBrowserDownloads,
  readBrowserSelection,
  readBrowserConsole,
  readBrowserNetwork,
  revealBrowserDownload,
  setBrowserBounds,
  type BrowserDownload,
  type BrowserDownloadsSnapshot,
  type BrowserConsoleDiagnostics,
  type BrowserNetworkDiagnostics,
  type BrowserState,
} from '../contract';
import {
  BROWSER_DOWNLOADS_CLEARED_NOTICE,
  applyDownloadEvent,
  downloadCounts,
  downloadToggleLabel,
} from '../lib/browserDownloads';
import { selectionNotice } from '../lib/openIn';
import {
  BROWSER_EMPTY_SELECTION_NOTICE,
  browserFindCountLabel,
  browserPageTitle,
  browserSelectionQuote,
  browserStatusLabel,
  browserTabLabel,
  canZoomBrowser,
  computeBrowserFrame,
  describeBrowserError,
  domOverlayOpen,
  externalBrowserUrl,
  formatBrowserZoom,
  framesEqual,
  hiddenBrowserFrame,
  normalizeBrowserUrl,
  type BrowserFrame,
} from '../lib/browser';
import type { QuoteDraft } from '../lib/messageQuotes';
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

export interface BrowserPanelProps {
  /** Tab visibility (the Browser tab is open in the Workspace dock). */
  open: boolean;
  /** Whether the native page may be on screen: workbench, no App overlay. */
  active: boolean;
  /** T53: add a selected-page-text quote card to the composer (App's
   * `handleAddQuote`: normalize/cap/dedupe/limit + focus the composer). */
  onQuote?: (draft: QuoteDraft) => void | boolean;
  /** A workspace/chat/draft change retires a pending page selection. */
  quoteScope?: string;
  onClose: () => void;
}

export const BrowserPanel = memo(function BrowserPanel({ open, active, onQuote, quoteScope, onClose }: BrowserPanelProps) {
  const [browser, setBrowser] = useState<BrowserState>(EMPTY_BROWSER_STATE);
  const [draft, setDraft] = useState('');
  const [editing, setEditing] = useState(false);
  const [error, setError] = useState('');
  const [dismissedError, setDismissedError] = useState<string | null>(null);
  const [domBlocked, setDomBlocked] = useState(false);
  const [tabsLoaded, setTabsLoaded] = useState(false);
  // T53: in-page find bar, transient notice (empty selection / zoom error).
  const [findOpen, setFindOpen] = useState(false);
  const [findQuery, setFindQuery] = useState('');
  const [findCount, setFindCount] = useState(0);
  const [findIndex, setFindIndex] = useState(0);
  const [notice, setNotice] = useState('');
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
  const [downloadList, setDownloadList] = useState<BrowserDownloadsSnapshot>(
    EMPTY_BROWSER_DOWNLOADS,
  );
  const [downloadsLoading, setDownloadsLoading] = useState(false);
  const [downloadsClearing, setDownloadsClearing] = useState(false);
  const [downloadsError, setDownloadsError] = useState('');
  const [downloadsNotice, setDownloadsNotice] = useState('');
  const [downloadsNoticeError, setDownloadsNoticeError] = useState(false);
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
  const browserRef = useRef<BrowserState>(EMPTY_BROWSER_STATE);
  const autoOpenRef = useRef(false);
  const findInputRef = useRef<HTMLInputElement | null>(null);
  const findSeqRef = useRef(0);
  const findTimerRef = useRef<number | null>(null);
  const findOpenRef = useRef(false);
  findOpenRef.current = findOpen;
  const diagnosticsOpenRef = useRef(false);
  diagnosticsOpenRef.current = diagnosticsOpen;
  const downloadsOpenRef = useRef(false);
  downloadsOpenRef.current = downloadsOpen;
  const downloadListRef = useRef<BrowserDownloadsSnapshot>(EMPTY_BROWSER_DOWNLOADS);
  downloadListRef.current = downloadList;
  const downloadsToggleRef = useRef<HTMLButtonElement | null>(null);
  // Monotonic tokens (like diagnostics): a stale list read is dropped after a
  // live event/clear/newer read; the busy token prevents overlapping reads.
  const downloadsSeqRef = useRef(0);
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
  const harBusyRef = useRef(false);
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

  const selectionTicket = useRef(0);
  const controlTicket = useRef(0);
  useLayoutEffect(() => {
    // Invalidate even if the old chat or overlay is back before IPC settles.
    return () => { selectionTicket.current += 1; controlTicket.current += 1; };
  }, [open, active, visible, domBlocked, quoteScope]);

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

  const commit = useCallback((next: BrowserState) => {
    const current = browserRef.current;
    if (current.sequence !== undefined &&
        (next.sequence === undefined || next.sequence <= current.sequence)) return false;
    if (next.active_tab_id !== current.active_tab_id || next.navigation !== current.navigation ||
        next.page_open !== current.page_open || next.loading !== current.loading || next.url !== current.url) {
      selectionTicket.current += 1;
    }
    browserRef.current = next;
    setBrowser(next);
    if (!editingRef.current) setDraft(next.url);
    return true;
  }, []);

  // Initial state + live `browser-state` events (page loads, titles, blocked
  // navigations/pop-ups/downloads, tool-driven navigation).
  useEffect(() => {
    if (!isTauri()) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    let receivedEvent = false;
    // Register before taking the snapshot. A navigation could otherwise
    // finish after the read but before the native listener was installed.
    void (async () => {
      try {
        const off = await listenBrowserState((next) => {
          if (disposed || !commit(next)) return;
          receivedEvent = true;
          setTabsLoaded(true);
        });
        if (disposed) { off(); return; }
        unlisten = off;
      } catch {
        // Keep initial navigation usable if the event bridge is unavailable.
      }
      if (disposed) return;
      try {
        const next = await getBrowserState();
        if (!disposed && (!receivedEvent || next.sequence !== undefined) && commit(next)) {
          setTabsLoaded(true);
        }
      } catch (reason: unknown) {
        if (!disposed && !receivedEvent) setError(describeBrowserError(reason));
      }
    })();
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [commit]);

  // T45: every open panel has at least one tab. Opening the panel with no tabs
  // (first open, or after leaving the workbench destroyed them) creates a
  // blank tab and focuses the URL bar. Closing the last tab already leaves a
  // fresh blank tab backend-side, so this only runs when zero tabs exist.
  useEffect(() => {
    if (!isTauri() || !open || !tabsLoaded) return;
    if (browserRef.current.tabs.length > 0 || autoOpenRef.current) return;
    autoOpenRef.current = true;
    const ticket = controlTicket.current;
    openBrowserTab()
      .then((next) => {
        autoOpenRef.current = false;
        if (next.tabs.length > 0 && commit(next)) {
          if (ticket === controlTicket.current && !next.page_open && canPollRef.current &&
              !editingRef.current && !domOverlayOpen(document)) inputRef.current?.focus();
        }
      })
      .catch((reason: unknown) => {
        autoOpenRef.current = false;
        setError(describeBrowserError(reason));
      });
  }, [open, tabsLoaded, browser.tabs.length, commit]);

  // T53: the find bar belongs to one page. Switching tabs, navigating (URL
  // change / a document load starting) or closing the drawer resets it. The
  // backend clears the previous tab's highlight on focus/navigation; here we
  // also clear the active page's highlight when a find was open and the page
  // or panel changes underneath it.
  const resetFindState = useCallback(() => {
    if (findTimerRef.current !== null) {
      window.clearTimeout(findTimerRef.current);
      findTimerRef.current = null;
    }
    findSeqRef.current += 1;
    setFindOpen(false);
    setFindQuery('');
    setFindCount(0);
    setFindIndex(0);
  }, []);

  useEffect(() => {
    const hadFind = findOpenRef.current;
    resetFindState();
    if (hadFind && isTauri() && browserRef.current.page_open) {
      void clearBrowserFind().catch(() => undefined);
    }
  }, [browser.active_tab_id, browser.url, open, resetFindState]);

  // Any loading transition (a new document starts, or a load — including one
  // that began before the find bar opened — finishes/commits) ends the find
  // pass: its matches belonged to the document that was on screen when it ran.
  useEffect(() => {
    const hadFind = findOpenRef.current;
    resetFindState();
    if (hadFind && isTauri() && browserRef.current.page_open) {
      void clearBrowserFind().catch(() => undefined);
    }
  }, [browser.loading, resetFindState]);

  useEffect(() => {
    if (findOpen) {
      findInputRef.current?.focus();
      findInputRef.current?.select();
    }
  }, [findOpen]);

  useEffect(() => {
    if (notice === '') return;
    const timer = window.setTimeout(() => setNotice(''), 3200);
    return () => window.clearTimeout(timer);
  }, [notice]);

  useEffect(
    () => () => {
      if (findTimerRef.current !== null) window.clearTimeout(findTimerRef.current);
    },
    [],
  );

  // T76: diagnostics polling. Reads both streams (console + network counts are
  // needed for the tab badges) only while the Browser tab is visible, the
  // sheet is open and the active page is settled; 1 s cadence, no overlapping
  // polls, stale answers dropped on tab/page change. Stops when closed/hidden.
  const ownsDiagnostics = useCallback((seq: number, requested: BrowserState) => {
    const page = browserRef.current;
    return diagSeqRef.current === seq && canPollRef.current && windowVisible() &&
      diagnosticsOpenRef.current && page.active_tab_id === requested.active_tab_id &&
      page.url === requested.url && page.page_open && !page.loading;
  }, []);

  const refreshDiagnostics = useCallback(async (resume = false): Promise<void> => {
    if (!canPollRef.current || !windowVisible() || !diagnosticsOpenRef.current) return;
    const current = browserRef.current;
    const tabId = current.active_tab_id;
    if (!tabId || !current.page_open || current.loading) return;
    if (diagBusySeqRef.current !== 0) {
      if (resume) diagResume.current = true;
      return;
    }
    diagResume.current = false;
    const seq = diagSeqRef.current + 1;
    diagSeqRef.current = seq;
    diagBusySeqRef.current = seq;
    setDiagLoading(true);
    try {
      // A fast failure must not release the slot while the other stream is still reading.
      const [nextConsole, nextNetwork] = await Promise.allSettled([
        readBrowserConsole({ tabId, limit: 400 }),
        // T88: the sheet opts into bounded, redacted body snippets so rows can
        // expand them and content types show; tools keep the default (none).
        readBrowserNetwork({ tabId, limit: 250, includeBodies: true }),
      ]);
      if (!ownsDiagnostics(seq, current)) return;
      if (nextConsole.status === 'rejected') throw nextConsole.reason;
      if (nextNetwork.status === 'rejected') throw nextNetwork.reason;
      if (nextConsole.value.tabId !== tabId || nextNetwork.value.tabId !== tabId) return;
      setConsoleData(nextConsole.value);
      setNetworkData(nextNetwork.value);
      setDiagError('');
    } catch (reason: unknown) {
      if (ownsDiagnostics(seq, current)) setDiagError(describeBrowserError(reason));
    } finally {
      if (diagBusySeqRef.current === seq) {
        diagBusySeqRef.current = 0;
        setDiagLoading(false);
        if (diagResume.current) void refreshDiagnostics();
      }
    }
  }, [ownsDiagnostics]);

  const clearDiagnostics = useCallback(async (kind: BrowserDiagnosticsTab) => {
    const current = browserRef.current;
    const tabId = current.active_tab_id;
    if (!tabId || !canPollRef.current || !windowVisible() || !diagnosticsOpenRef.current ||
        !current.page_open || current.loading || diagBusySeqRef.current !== 0) return;
    const seq = diagSeqRef.current + 1;
    diagSeqRef.current = seq;
    diagBusySeqRef.current = seq;
    setDiagLoading(true);
    try {
      if (kind === 'console') {
        const next = await readBrowserConsole({ tabId, clear: true, limit: 400 });
        if (!ownsDiagnostics(seq, current) || next.tabId !== tabId) return;
        setConsoleData(next);
      } else {
        const next = await readBrowserNetwork({ tabId, clear: true, limit: 250 });
        if (!ownsDiagnostics(seq, current) || next.tabId !== tabId) return;
        setNetworkData(next);
      }
      setDiagError('');
    } catch (reason: unknown) {
      if (ownsDiagnostics(seq, current)) setDiagError(describeBrowserError(reason));
    } finally {
      if (diagBusySeqRef.current === seq) {
        diagBusySeqRef.current = 0;
        setDiagLoading(false);
        if (diagResume.current) void refreshDiagnostics();
      }
    }
  }, [ownsDiagnostics, refreshDiagnostics]);

  // T88: Export HAR — native save dialog, then the host builds HAR 1.2 from
  // the live ring (redacted/bounded) and atomically writes the chosen `.har`
  // path. The button is disabled when no requests exist; a stale/programmatic
  // call still shows the clean empty notice. Inline status notice (the sheet
  // sits below the native page, so a toast overlay would hide the page).
  async function handleExportHar() {
    if (!isTauri() || harBusyRef.current) return;
    const current = browserRef.current;
    if (!current.page_open || (networkData?.total ?? 0) === 0) {
      setNotice(HAR_EMPTY_NOTICE);
      return;
    }
    harBusyRef.current = true;
    setHarBusy(true);
    try {
      const selected = await pickBrowserHarPath(
        harExportFilename(current.title || current.url),
      );
      if (selected === null) return;
      const saved = await exportBrowserHar(selected, current.active_tab_id);
      setNotice(harExportSavedNotice(saved));
    } catch (reason: unknown) {
      setNotice(harExportErrorNotice(describeBrowserError(reason)));
    } finally {
      harBusyRef.current = false;
      setHarBusy(false);
    }
  }

  // T88: Copy HAR — host builds the same deterministic HAR 1.2 JSON, then the
  // shared clipboard helper copies it (navigator clipboard + textarea fallback).
  async function handleCopyHar() {
    if (!isTauri() || harBusyRef.current) return;
    const current = browserRef.current;
    if (!current.page_open || (networkData?.total ?? 0) === 0) {
      setNotice(HAR_EMPTY_NOTICE);
      return;
    }
    harBusyRef.current = true;
    setHarBusy(true);
    try {
      const har = await buildBrowserHar(current.active_tab_id);
      const copied = await copyToClipboard(har);
      setNotice(copied ? HAR_COPIED_NOTICE : HAR_COPY_FAILED_NOTICE);
    } catch (reason: unknown) {
      setNotice(harCopyErrorNotice(describeBrowserError(reason)));
    } finally {
      harBusyRef.current = false;
      setHarBusy(false);
    }
  }

  // Per-tab/per-document state: switching tabs or navigating drops the old
  // sheet contents immediately (the page buffer itself is per-document and
  // starts empty on a full navigation); the poll effect below re-reads.
  useEffect(() => {
    diagSeqRef.current += 1;
    setConsoleData(null);
    setNetworkData(null);
    setDiagError('');
    setDiagLoading(false);
  }, [browser.active_tab_id, browser.url]);

  useEffect(() => {
    if (!canPoll || !diagnosticsOpen || !browser.page_open || !browser.active_tab_id || browser.loading) return;
    void refreshDiagnostics(true);
    const timer = window.setInterval(() => void refreshDiagnostics(), 1000);
    return () => {
      window.clearInterval(timer);
      diagSeqRef.current += 1;
      diagResume.current = false;
    };
  }, [canPoll, diagnosticsOpen, browser.page_open, browser.active_tab_id, browser.url,
    browser.loading, refreshDiagnostics]);

  const closeDiagnostics = useCallback(() => {
    setDiagnosticsOpen(false);
    setDiagError('');
    diagToggleRef.current?.focus();
  }, []);

  // T95: managed browser downloads. A list read is invalidated by a live
  // `browser-download` event / newer read (the event always wins); events
  // upsert newest-first and trim to the host's history cap.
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
      setDownloadList(snapshot);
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
  }, []);

  // Keep events live while hidden. Only the periodic list reads pause.
  useEffect(() => {
    if (!isTauri()) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    void listenBrowserDownload((entry: BrowserDownload) => {
      if (disposed) return;
      downloadsSeqRef.current += 1;
      setDownloadList((previous) => applyDownloadEvent(previous, entry));
      if (downloadsOpenRef.current) return; // the open sheet updates live
      if (entry.status === 'completed') {
        setDownloadsNotice(`Downloaded ${entry.filename}`);
        setDownloadsNoticeError(false);
      } else if (entry.status === 'failed') {
        setDownloadsNotice(`Download failed: ${entry.filename}`);
        setDownloadsNoticeError(true);
      }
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
  }, []);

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

  useEffect(() => {
    if (downloadsNotice === '') return;
    const timer = window.setTimeout(() => setDownloadsNotice(''), 4200);
    return () => window.clearTimeout(timer);
  }, [downloadsNotice]);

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
    setDownloadsOpen(true);
  }, []);

  const toggleDownloads = useCallback(() => {
    if (downloadsOpenRef.current) closeDownloads();
    else openDownloads();
  }, [closeDownloads, openDownloads]);

  async function handleClearDownloads() {
    if (!canPollRef.current || !windowVisible() || downloadsClearingRef.current) return;
    downloadsClearingRef.current = true;
    setDownloadsClearing(true);
    setDownloadsError('');
    setDownloadsNotice('');
    const seq = downloadsSeqRef.current + 1;
    downloadsSeqRef.current = seq;
    try {
      const snapshot = await clearBrowserDownloads();
      if (downloadsSeqRef.current === seq) {
        setDownloadList(snapshot);
        setDownloadsNotice(BROWSER_DOWNLOADS_CLEARED_NOTICE);
        setDownloadsNoticeError(false);
      } else {
        // A live event landed during the clear: re-read the authoritative list.
        downloadsResume.current = true;
      }
    } catch (reason: unknown) {
      if (downloadsSeqRef.current === seq) {
        setDownloadsError(`Could not clear download history: ${describeBrowserError(reason)}`);
      }
    } finally {
      downloadsClearingRef.current = false;
      setDownloadsClearing(false);
      if (downloadsResume.current) void refreshDownloads(!downloadsOpenRef.current, true);
    }
  }

  async function handleDownloadAction(id: string, action: 'open' | 'reveal') {
    if (!isTauri() || downloadActionBusyRef.current) return;
    downloadActionBusyRef.current = true;
    setDownloadActionBusy({ id, action });
    setDownloadsNotice('');
    try {
      if (action === 'open') await openBrowserDownload(id);
      else {
        const notice = selectionNotice(await revealBrowserDownload(id));
        if (notice) {
          setDownloadsNotice(notice);
          setDownloadsNoticeError(false);
        }
      }
    } catch (reason: unknown) {
      setDownloadsNotice(`Could not ${action} the download: ${describeBrowserError(reason)}`);
      setDownloadsNoticeError(true);
    } finally {
      downloadActionBusyRef.current = false;
      setDownloadActionBusy(null);
    }
  }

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
    if (!open || !visible) {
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
  }, [open, visible]);

  // A late reply may carry newer native state, but it must never reclaim
  // focus, replace a fresh address edit or report an old page's error.
  const beginControl = useCallback(() => {
    const ticket = ++controlTicket.current;
    const before = browserRef.current;
    selectionTicket.current += 1;
    return {
      before,
      active: () => ticket === controlTicket.current && canPollRef.current && !domBlockedRef.current &&
        windowVisible() && !domOverlayOpen(document),
      samePage: () => ticket === controlTicket.current &&
        before.active_tab_id === browserRef.current.active_tab_id &&
        before.navigation === browserRef.current.navigation,
    };
  }, []);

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
      const control = beginControl();
      try {
        const next = await navigateBrowser(result.url);
        if (!commit(next) || !control.active() || next.active_tab_id !== control.before.active_tab_id) return;
        setDraft(next.url.length > 0 ? next.url : result.url);
        focusPage(next);
      } catch (reason: unknown) {
        if (!control.samePage()) return;
        setError(describeBrowserError(reason));
        setDraft(draft);
        editingRef.current = true;
        setEditing(true);
        inputRef.current?.focus();
      }
    },
    [beginControl, commit, draft, focusPage],
  );

  const runControl = useCallback(
    async (action: 'back' | 'forward' | 'reload' | 'stop') => {
      setError('');
      setDismissedError(null);
      const control = beginControl();
      try {
        const next =
          action === 'back'
            ? await browserBack()
            : action === 'forward'
              ? await browserForward()
              : action === 'reload'
                ? await browserReload()
                : await browserStop();
        if (!commit(next) || !control.active() || next.active_tab_id !== control.before.active_tab_id) return;
        if (action !== 'stop') focusPage(next);
      } catch (reason: unknown) {
        if (!control.samePage()) return;
        setError(describeBrowserError(reason));
      }
    },
    [beginControl, commit, focusPage],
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

  // T45 tab strip actions. Switching preserves every tab's page (backend hides
  // the old webview and shows the active one); closing the active tab makes
  // its neighbour active; closing the last tab leaves a fresh blank tab.
  const selectTab = useCallback(
    async (tabId: string) => {
      if (tabId === browserRef.current.active_tab_id) return;
      setError('');
      setDismissedError(null);
      const control = beginControl();
      try {
        const next = await focusBrowserTab(tabId);
        if (!commit(next) || !control.active() || next.active_tab_id !== tabId) return;
        if (next.page_open) focusPage(next);
        else inputRef.current?.focus();
      } catch (reason: unknown) {
        if (!control.samePage()) return;
        setError(describeBrowserError(reason));
      }
    },
    [beginControl, commit, focusPage],
  );

  const closeTab = useCallback(
    async (tabId: string) => {
      setError('');
      setDismissedError(null);
      const control = beginControl();
      try {
        const next = await closeBrowserTab(tabId);
        if (!commit(next) || !control.active() || control.before.active_tab_id !== tabId) return;
        // Only hand off to the expected neighbour of the closing active tab.
        const tabs = control.before.tabs;
        const index = tabs.findIndex((item) => item.id === tabId);
        const neighbor = tabs[index + 1] ?? tabs[index - 1];
        if (index < 0 || (neighbor ? next.active_tab_id !== neighbor.id : next.page_open)) return;
        if (next.page_open) focusPage(next);
        else inputRef.current?.focus();
      } catch (reason: unknown) {
        if (!control.samePage()) return;
        setError(describeBrowserError(reason));
      }
    },
    [beginControl, commit, focusPage],
  );

  const addTab = useCallback(async () => {
    setError('');
    setDismissedError(null);
    const control = beginControl();
    try {
      const next = await openBrowserTab();
      if (!commit(next) || !control.active() || next.page_open ||
          control.before.tabs.some((tab) => tab.id === next.active_tab_id)) return;
      setDraft(next.url);
      inputRef.current?.focus();
    } catch (reason: unknown) {
      if (!control.samePage()) return;
      setError(describeBrowserError(reason));
    }
  }, [beginControl, commit]);

  // T53: native page zoom on the active tab (backend steps 50%..=200% via
  // Tauri's `Webview::set_zoom`; the tab keeps its own zoom across switches).
  const runZoom = useCallback(
    async (action: 'in' | 'out' | 'reset') => {
      setNotice('');
      try {
        const next = await browserZoom(action);
        commit(next);
      } catch (reason: unknown) {
        setNotice(describeBrowserError(reason));
      }
    },
    [commit],
  );

  // T53: quote the page's current selection. Empty → short inline notice
  // (`Select text in the page first.`); otherwise App's `handleAddQuote` adds a
  // `Browser · <host>` card, caps at 1200 chars, and focuses the composer.
  const quoteSelection = useCallback(async () => {
    const state = browserRef.current;
    if (!onQuote || !canPollRef.current || domBlockedRef.current || !state.page_open ||
        state.loading || !state.active_tab_id || state.navigation == null) return;
    const page = { tab_id: state.active_tab_id, navigation: state.navigation, url: state.url };
    const ticket = ++selectionTicket.current;
    const current = () => ticket === selectionTicket.current && canPollRef.current &&
      !domBlockedRef.current;
    setNotice('');
    try {
      const selection = await readBrowserSelection(page);
      if (!current() || selection.url !== page.url) return;
      const draft = browserSelectionQuote(selection);
      if (draft === null) {
        setNotice(BROWSER_EMPTY_SELECTION_NOTICE);
        return;
      }
      // A duplicate, rejected or stale quote must not clear a selection.
      if (onQuote(draft) !== false && current()) {
        void clearBrowserSelection(page).catch(() => undefined);
      }
    } catch (reason: unknown) {
      if (current()) setNotice(describeBrowserError(reason));
    }
  }, [onQuote]);

  // T53: in-page find actions. A query change is debounced into a `new` pass;
  // Enter / Shift+Enter (and the ▲/▼ buttons) step with wrap-around; closing
  // the bar (X / Escape / toggle) clears the highlight and returns focus to the
  // page. A stale response (newer query/step or another tab) is ignored.
  const cancelFindTimer = useCallback(() => {
    if (findTimerRef.current !== null) {
      window.clearTimeout(findTimerRef.current);
      findTimerRef.current = null;
    }
  }, []);

  const openFind = useCallback(() => {
    if (!isTauri() || !browserRef.current.page_open) return;
    setNotice('');
    setFindOpen(true);
  }, []);

  const closeFind = useCallback(
    (refocus = true) => {
      resetFindState();
      if (isTauri() && browserRef.current.page_open) {
        void clearBrowserFind().catch(() => undefined);
        if (refocus) focusPage(browserRef.current);
      }
    },
    [focusPage, resetFindState],
  );

  const runFind = useCallback(async (query: string, step: 'new' | 'next' | 'prev') => {
    if (query.trim().length === 0) {
      setFindCount(0);
      setFindIndex(0);
      return;
    }
    const seq = findSeqRef.current + 1;
    findSeqRef.current = seq;
    try {
      const result = await browserFind(query, step);
      if (findSeqRef.current !== seq) return;
      setFindCount(result.count);
      setFindIndex(result.index);
    } catch (reason: unknown) {
      if (findSeqRef.current !== seq) return;
      setFindCount(0);
      setFindIndex(0);
      setNotice(describeBrowserError(reason));
    }
  }, []);

  const stepFind = useCallback(
    (step: 'next' | 'prev') => {
      cancelFindTimer();
      void runFind(findQuery, step);
    },
    [cancelFindTimer, findQuery, runFind],
  );

  const onFindQueryChange = useCallback(
    (value: string) => {
      setFindQuery(value);
      setNotice('');
      cancelFindTimer();
      if (value.trim().length === 0) {
        findSeqRef.current += 1;
        setFindCount(0);
        setFindIndex(0);
        if (isTauri() && browserRef.current.page_open) {
          void clearBrowserFind().catch(() => undefined);
        }
        return;
      }
      findTimerRef.current = window.setTimeout(() => {
        findTimerRef.current = null;
        void runFind(value, 'new');
      }, 120);
    },
    [cancelFindTimer, runFind],
  );

  const editAddress = useCallback((value?: string) => {
    controlTicket.current += 1;
    editingRef.current = true;
    setEditing(true);
    if (value !== undefined) {
      setDraft(value);
      setError('');
    }
  }, []);

  const revertAddress = useCallback(() => {
    if (!editingRef.current) return;
    editingRef.current = false;
    setEditing(false);
    setDraft(browserRef.current.url);
    setError('');
  }, []);

  const onPanelKeyDown = useCallback(
    (event: ReactKeyboardEvent<HTMLElement>) => {
      const target = event.target;
      const inField =
        target instanceof HTMLElement &&
        (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable);
      // T53: browser-local ⌘F / Ctrl+F while focus is in the Browser HTML chrome
      // opens the in-page find bar. Stopping propagation keeps App's transcript
      // find (⌘F on the window) from opening at the same time.
      if (
        (event.metaKey || event.ctrlKey) &&
        !event.shiftKey &&
        !event.altKey &&
        event.key.toLowerCase() === 'f'
      ) {
        event.preventDefault();
        event.stopPropagation();
        if (findOpenRef.current) {
          const input = findInputRef.current;
          if (input) {
            input.focus();
            input.select();
          }
        } else {
          openFind();
        }
        return;
      }
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      if (findOpenRef.current) {
        event.preventDefault();
        event.stopPropagation();
        closeFind();
        return;
      }
      if (diagnosticsOpenRef.current) {
        event.preventDefault();
        event.stopPropagation();
        setDiagnosticsOpen(false);
        setDiagError('');
        diagToggleRef.current?.focus();
        return;
      }
      if (downloadsOpenRef.current) {
        event.preventDefault();
        event.stopPropagation();
        closeDownloads();
        return;
      }
      if (inField) return; // the URL input handles its own Escape (revert + blur)
      event.preventDefault();
      event.stopPropagation();
      onClose();
    },
    [closeFind, onClose, openFind],
  );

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
      onKeyDown={onPanelKeyDown}
      data-browser-panel
      data-dock-panel="browser"
    >

        <div className="browser-tabs" role="group" aria-label="Browser tabs" data-browser-tabs>
          {browser.tabs.map((tab) => {
            const isActive = tab.id === browser.active_tab_id;
            const label = browserTabLabel(tab);
            return (
              <div
                key={tab.id}
                className={`browser-tab${isActive ? ' is-active' : ''}`}
                data-browser-tab-item={tab.id}
              >
                <button
                  type="button"
                  className="browser-tab-select"
                  aria-pressed={isActive}
                  aria-label={`Switch to tab: ${label}`}
                  title={tab.url.length > 0 ? `${label} — ${tab.url}` : label}
                  onClick={() => void selectTab(tab.id)}
                  data-browser-tab={tab.id}
                >
                  {tab.loading ? (
                    <Loader2 size={11} className="spin" aria-hidden="true" />
                  ) : (
                    <Globe2 size={11} aria-hidden="true" />
                  )}
                  <span className="browser-tab-label">{label}</span>
                </button>
                <button
                  type="button"
                  className="browser-tab-close"
                  aria-label={`Close tab: ${label}`}
                  title={`Close tab: ${label}`}
                  onMouseDown={(event) => {
                    if (!isActive && event.button === 0) event.preventDefault();
                  }}
                  onClick={() => void closeTab(tab.id)}
                  data-browser-tab-close={tab.id}
                >
                  <X size={11} aria-hidden="true" />
                </button>
              </div>
            );
          })}
          <button
            type="button"
            className="icon-button browser-action browser-tab-add"
            aria-label="New tab"
            title="New tab"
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
          <BrowserAddress
            input={inputRef}
            current={browserRef}
            page={browser}
            enabled={canPoll}
            scope={quoteScope}
            value={draft}
            invalid={error.length > 0}
            editing={editing}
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
              type="button"
              className="icon-button browser-action browser-external-action"
              aria-label="Open in system browser"
              title={
                externalUrl === null
                  ? 'Nothing to open in the system browser yet'
                  : 'Open this page in the system browser'
              }
              disabled={externalUrl === null}
              onClick={() => void openExternal()}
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
            className={`browser-tool-button${findOpen ? ' is-active' : ''}`}
            aria-label="Find in page"
            aria-pressed={findOpen}
            title="Find in page (⌘F while the browser bar is focused)"
            disabled={!browser.page_open}
            onClick={() => (findOpen ? closeFind() : openFind())}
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
            title="Downloads: files from pages are saved to Downloads/TruongCode — Open, Reveal or clear history"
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
            type="button"
            className="browser-tool-button"
            aria-label="Quote selection"
            title="Quote the selected page text into the composer"
            disabled={!browser.page_open || browser.loading || browser.navigation == null || !onQuote}
            onClick={() => void quoteSelection()}
            data-browser-quote
          >
            <Quote size={13} aria-hidden="true" />
            <span>Quote selection</span>
          </button>
        </div>

        {findOpen && (
          <div className="browser-find" role="search" aria-label="Find in page" data-browser-find>
            <Search size={13} className="browser-find-icon" aria-hidden="true" />
            <input
              ref={findInputRef}
              type="text"
              className="browser-find-input"
              value={findQuery}
              placeholder="Find in page"
              aria-label="Find in page"
              spellCheck={false}
              autoComplete="off"
              autoCapitalize="off"
              autoCorrect="off"
              onChange={(event) => onFindQueryChange(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === 'Escape') {
                  event.preventDefault();
                  event.stopPropagation();
                  closeFind();
                  return;
                }
                if (event.key === 'Enter') {
                  event.preventDefault();
                  stepFind(event.shiftKey ? 'prev' : 'next');
                }
              }}
              data-browser-find-input
            />
            <span
              className={`browser-find-count${findCount === 0 && findQuery.trim().length > 0 ? ' is-empty' : ''}`}
              role="status"
              aria-live="polite"
              data-browser-find-count
            >
              {browserFindCountLabel(findQuery, findCount, findIndex)}
            </span>
            <button
              type="button"
              className="icon-button browser-find-action"
              aria-label="Previous match"
              title="Previous match (Shift+Enter)"
              disabled={findQuery.trim().length === 0}
              onClick={() => stepFind('prev')}
              data-browser-find-prev
            >
              <ArrowUp size={14} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="icon-button browser-find-action"
              aria-label="Next match"
              title="Next match (Enter)"
              disabled={findQuery.trim().length === 0}
              onClick={() => stepFind('next')}
              data-browser-find-next
            >
              <ArrowDown size={14} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="icon-button browser-find-action"
              aria-label="Close find"
              title="Close find (Esc)"
              onClick={() => closeFind()}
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

        <div className="browser-content" ref={contentRef} data-browser-content>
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
            onExportHar={() => void handleExportHar()}
            onCopyHar={() => void handleCopyHar()}
            onClose={closeDiagnostics}
          />
        )}

        {downloadsOpen && (
          <BrowserDownloads
            entries={downloadList.entries}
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
