import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import {
  EMPTY_BROWSER_DOWNLOADS, EMPTY_BROWSER_STATE, getBrowserState, listenBrowserDownload,
  listenBrowserState, setBrowserBounds, type BrowserControl, type BrowserDownload, type BrowserDownloadsSnapshot, type BrowserState,
} from '../contract';
import { backgroundTabChanges, describeBrowserError, domOverlayOpen } from '../lib/browser';
import { applyDownloadEvent, applyDownloadSnapshot } from '../lib/browserDownloads';
import { BrowserFrameQueue } from '../lib/browserFrame';
import { panel } from '../lib/deferredPanel';
import { useLocalFeature } from '../lib/localFeature';
import { isTauri } from '../lib/tauri';
import type { BrowserPanelProps } from './BrowserPanel';
import { PanelStatus } from './PanelStatus';

const frames = new BrowserFrameQueue((frame) => setBrowserBounds(frame));
const controls = panel(() => import('./BrowserPanel'), '__packaged_panel__/BrowserPanel', 'BrowserPanel');

// Keep one subscription and frame owner across the first load, a failed
// import and a retry. No polling or tab creation while controls are absent.
function useBrowserSession(open: boolean, quoteScope?: string) {
  const [browser, setBrowser] = useState<BrowserState>(EMPTY_BROWSER_STATE);
  const [tabsLoaded, setTabsLoaded] = useState(false);
  const [draft, setDraft] = useState('');
  const [addressReview, setAddressReview] = useState<'changed' | 'retry' | null>(null);
  const [error, setError] = useState('');
  const browserRef = useRef<BrowserState>(EMPTY_BROWSER_STATE);
  // Update these at event time. A background navigation, activation, and
  // switch back may all arrive before the next React render.
  const activityOpen = useRef(open);
  const activity = useRef<readonly string[]>([]);
  const [changedTabs, setChangedTabs] = useState(activity.current);
  useLayoutEffect(() => {
    activityOpen.current = open;
    if (activity.current.length) {
      activity.current = [];
      setChangedTabs(activity.current);
    }
  }, [open, quoteScope]);
  const selectionTicket = useRef(0);
  const addressRevision = useRef(0);
  const [documentSequence, setDocumentSequence] = useState(0);
  const editingRef = useRef(false);
  // A focused field follows navigation until actual input. Null owns a
  // draft started before a tab existed, undefined means no draft at all.
  const addressOwner = useRef<BrowserControl | null | undefined>(undefined);
  const [downloadList, setDownloadList] = useState<BrowserDownloadsSnapshot>(EMPTY_BROWSER_DOWNLOADS);
  const [downloadsNotice, setDownloadsNotice] = useState('');
  const [downloadsNoticeError, setDownloadsNoticeError] = useState(false);
  const downloadsOpenRef = useRef(false);
  const downloadsSeqRef = useRef(0);
  const downloadListRef = useRef(EMPTY_BROWSER_DOWNLOADS);
  // Update synchronously before another IPC result or click in the same batch.
  const commitDownloads = useCallback((update: BrowserDownloadsSnapshot | BrowserDownload) => {
    const current = downloadListRef.current;
    const next = 'entries' in update
      ? applyDownloadSnapshot(current, update)
      : applyDownloadEvent(current, update);
    if (next === current) return false;
    downloadListRef.current = next;
    setDownloadList(next);
    return true;
  }, []);

  const commit = useCallback((next: BrowserState) => {
    const current = browserRef.current;
    if (next.sequence !== undefined && (!Number.isSafeInteger(next.sequence) || next.sequence < 1)) return false;
    if (current.sequence !== undefined &&
        (next.sequence === undefined || next.sequence <= current.sequence)) return false;
    if (activityOpen.current) {
      const ids = backgroundTabChanges(current, next, activity.current);
      if (ids !== activity.current) {
        activity.current = ids;
        setChangedTabs(ids);
      }
    }
    const changed = next.active_tab_id !== current.active_tab_id || next.navigation !== current.navigation ||
      next.page_open !== current.page_open || next.url !== current.url;
    const documentChanged = changed || next.loading !== current.loading || next.error !== current.error;
    if (documentChanged) selectionTicket.current += 1;
    // Clipboard requests survive opening and closing their menu. Invalidate
    // them synchronously on a real switch, including a batched A → B → A.
    if (changed) addressRevision.current += 1;
    // Opening site details changes the measured viewport. Keep it open on
    // layout-only snapshots, but close on a switch away and back, even when
    // React batches both native events into a single render.
    if (documentChanged || current.sequence === undefined) setDocumentSequence(next.sequence ?? 0);
    // Mark the draft at event time. React may batch A → B → A into one
    // render, even when both tabs show the same URL.
    if (changed && addressOwner.current !== undefined) setAddressReview('changed');
    browserRef.current = next;
    setBrowser(next);
    if (addressOwner.current === undefined) setDraft(next.url);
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

  // Keep events live while hidden. Only the periodic list reads pause.
  useEffect(() => {
    if (!isTauri()) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    void listenBrowserDownload((entry: BrowserDownload) => {
      if (disposed) return;
      if (!commitDownloads(entry)) return;
      // Legacy hosts lack a revision, so a live event invalidates an old read.
      if (entry.sequence === undefined) downloadsSeqRef.current += 1;
      if (downloadsOpenRef.current) return; // the open sheet updates live
      const revision = entry.sequence;
      if (revision !== undefined && downloadListRef.current.entries.some((row) =>
        row.status !== 'downloading' && (row.sequence ?? 0) > revision)) return;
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
  }, [commitDownloads]);

  useEffect(() => {
    if (downloadsNotice === '') return;
    const timer = window.setTimeout(() => setDownloadsNotice(''), 4200);
    return () => window.clearTimeout(timer);
  }, [downloadsNotice]);

  return {
    frames, browser, browserRef, commit, documentSequence, changedTabs, tabsLoaded, draft, setDraft, error, setError, selectionTicket, editingRef,
    addressOwner, addressRevision, addressReview, setAddressReview,
    downloadList, downloadListRef, commitDownloads, downloadsOpenRef, downloadsSeqRef, downloadsNotice, setDownloadsNotice,
    downloadsNoticeError, setDownloadsNoticeError,
  };
}

export type BrowserSession = ReturnType<typeof useBrowserSession>;

export const BrowserPanel = memo(function BrowserPanel(props: BrowserPanelProps) {
  const session = useBrowserSession(props.open, props.quoteScope);
  const { Component, ...loading } = useLocalFeature(controls, props.open);
  const interrupted = useRef(false);
  const { open, active, quoteScope } = props;
  const { setError } = session;

  useLayoutEffect(() => {
    if (Component || !isTauri()) return;
    const owner = frames.bind((reason) => setError(describeBrowserError(reason)));
    owner.place(null);
    return owner.release;
  }, [Component, setError]);

  useLayoutEffect(() => {
    if (!open) {
      interrupted.current = false;
      return;
    }
    if (Component) return;
    if (!active || document.activeElement?.id === 'dock-tab-browser') interrupted.current = true;
    const interrupt = () => { interrupted.current = true; };
    const events = ['pointerdown', 'keydown', 'focusin'] as const;
    for (const event of events) document.addEventListener(event, interrupt, true);
    window.addEventListener('blur', interrupt);
    return () => {
      for (const event of events) document.removeEventListener(event, interrupt, true);
      window.removeEventListener('blur', interrupt);
    };
  }, [Component, open, active]);

  const owner = useRef(quoteScope);
  useLayoutEffect(() => {
    if (!Component && open && owner.current !== quoteScope) interrupted.current = true;
    owner.current = quoteScope;
  }, [Component, open, quoteScope]);

  if (Component) return <Component {...props} session={session} interrupted={interrupted} />;
  return <PendingBrowser {...props} {...loading} />;
});

function PendingBrowser({ open, active, onClose, failed, retry }: BrowserPanelProps & {
  failed: boolean;
  retry: () => void;
}) {
  const region = useRef<HTMLElement>(null);
  // A keyboard user may have tabbed to Cancel or Retry. Transfer only that
  // button's focus when it disappears, never focus from another surface.
  const restoreTab = useCallback(() => {
    const node = region.current;
    if (!node?.contains(document.activeElement) || node.closest('[hidden], [inert]') || domOverlayOpen(document)) return;
    document.querySelector<HTMLElement>('#dock-tab-browser[aria-selected="true"]')?.focus({ preventScroll: true });
  }, []);
  useLayoutEffect(() => restoreTab, [restoreTab]);
  return <section ref={region} className="dock-panel browser-panel" id="dock-panel-browser" role="tabpanel"
    aria-labelledby="dock-tab-browser" hidden={!open} inert={!open || !active}
    data-browser-panel data-browser-pending data-dock-panel="browser">
    {open && <PanelStatus name="the browser" failed={failed} back={onClose}
      retry={() => { restoreTab(); retry(); }} />}
  </section>;
}
