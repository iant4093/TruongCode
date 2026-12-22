// T95 — Browser dock Downloads sheet.
//
// A compact, self-contained panel docked below the native page inside the
// Browser tab (sibling after `.browser-content`, like the T76 diagnostics
// sheet). Opening it shrinks the page content rect, so BrowserPanel's rAF loop
// re-measures the native child webview and the sheet never overlaps the page.
//
// BrowserPanel owns the host state (initial read, live `browser-download`
// events, 1.5 s polling while open, Clear/Open/Reveal commands + busy/error
// handling); this component is presentational. Every value (filename, redacted
// URL, tab label, error) is UNTRUSTED page/server-derived data rendered as a
// React text node only — never HTML/markdown, never logged. Nothing here opens
// a file automatically: Open/Reveal are explicit user clicks forwarded to the
// host's containment-guarded commands.
import {
  AlertTriangle,
  Download,
  ExternalLink,
  FileDown,
  FolderOpen,
  Info,
  Loader2,
  RefreshCw,
  Trash2,
  X,
} from 'lucide-react';
import { useId } from 'react';
import { isWindowsPlatform } from '../lib/tray';
import { isMacPlatform } from '../lib/contextMenu';
import type { BrowserDownload } from '../contract';
import {
  BROWSER_DOWNLOADS_CLEAR_LABEL,
  BROWSER_DOWNLOADS_EMPTY_TITLE,
  downloadActionReasons,
  downloadCopy,
  downloadCounts,
  downloadsForTab,
  downloadSourceLabel,
  downloadStatusLabel,
  downloadSummaryLabel,
  downloadTimestampTitle,
  downloadUrlLabel,
  formatDownloadRelativeTime,
  formatDownloadSize,
  isFinishedDownload,
} from '../lib/browserDownloads';

export interface BrowserDownloadActionBusy {
  id: string;
  action: 'open' | 'reveal';
}

export interface BrowserDownloadsProps {
  /** Newest-first entries from the host snapshot / live events. */
  entries: BrowserDownload[];
  filter?: {
    tabId: string | null;
    thisTab: boolean;
    select: (thisTab: boolean) => void;
  };
  /** A list read (initial read or refresh) is in flight. */
  loading: boolean;
  /** Clear history is in flight. */
  clearing: boolean;
  /** Clean error from the last list read / clear (shown with Retry). */
  error: string;
  /** Inline notice (history cleared, or an Open/Reveal failure). */
  notice: string;
  /** Notice is an error (amber/red role=alert styling) rather than info. */
  noticeError?: boolean;
  /** Per-row Open/Reveal request in flight (both row actions disabled). */
  actionBusy: BrowserDownloadActionBusy | null;
  onRefresh: () => void;
  onClear: () => void;
  onOpen: (id: string) => void;
  onReveal: (id: string) => void;
  onClose: () => void;
}

function DownloadRow({
  entry,
  clearing,
  windows,
  manager,
  now,
  actionBusy,
  onOpen,
  onReveal,
}: {
  entry: BrowserDownload;
  clearing: boolean;
  windows: boolean;
  manager: string;
  now: number;
  actionBusy: BrowserDownloadActionBusy | null;
  onOpen: (id: string) => void;
  onReveal: (id: string) => void;
}) {
  const reasonId = useId();
  const reasons = downloadActionReasons(entry, windows);
  const showReason = entry.status === 'completed' && reasons.open !== '';
  const busy = actionBusy !== null && actionBusy.id === entry.id;
  const anyBusy = clearing || actionBusy !== null;
  const openBusy = busy && actionBusy?.action === 'open';
  const revealBusy = busy && actionBusy?.action === 'reveal';
  const host = downloadSourceLabel(entry.url);
  const requestedTitle = downloadTimestampTitle(entry.requested_at);

  return (
    <li
      className={`browser-dl-row is-${entry.status}`}
      data-browser-dl-row={entry.id}
      data-browser-dl-status={entry.status}
      aria-busy={busy || undefined}
    >
      <span className={`browser-dl-icon is-${entry.status}`} aria-hidden="true">
        {entry.status === 'downloading' ? (
          <Loader2 size={14} className="spin" />
        ) : entry.status === 'failed' ? (
          <AlertTriangle size={14} />
        ) : (
          <FileDown size={14} />
        )}
      </span>
      <div className="browser-dl-main">
        <div className="browser-dl-line">
          <span className="browser-dl-name" title={entry.filename} data-browser-dl-filename>
            {entry.filename}
          </span>
          <span
            className={`browser-dl-pill is-${entry.status}`}
            data-browser-dl-status-pill={entry.status}
          >
            {entry.status === 'downloading' && (
              <Loader2 size={9} className="spin" aria-hidden="true" />
            )}
            {downloadStatusLabel(entry.status)}
          </span>
        </div>
        <div className="browser-dl-meta" data-browser-dl-meta>
          <span className="browser-dl-host" title={entry.url} data-browser-dl-host>
            {host}
          </span>
          {entry.tab_label !== null && entry.tab_label !== '' && (
            <>
              <span className="browser-dl-dot" aria-hidden="true">
                ·
              </span>
              <span data-browser-dl-tab>{entry.tab_label}</span>
            </>
          )}
          <span className="browser-dl-dot" aria-hidden="true">
            ·
          </span>
          <span title={requestedTitle} data-browser-dl-time>
            {formatDownloadRelativeTime(entry.requested_at, now)}
          </span>
          {entry.status === 'completed' && entry.size_bytes !== null && (
            <>
              <span className="browser-dl-dot" aria-hidden="true">
                ·
              </span>
              <span data-browser-dl-size>{formatDownloadSize(entry.size_bytes)}</span>
            </>
          )}
          {entry.status === 'failed' && entry.error !== null && entry.error !== '' && (
            <>
              <span className="browser-dl-dot" aria-hidden="true">
                ·
              </span>
              <span className="browser-dl-reason" data-browser-dl-reason>
                {entry.error}
              </span>
            </>
          )}
        </div>
        <div className="browser-dl-url" title={entry.url} data-browser-dl-url>
          {downloadUrlLabel(entry.url)}
        </div>
        {showReason && (
          <span id={reasonId} className="browser-dl-policy" data-browser-dl-policy>
            {reasons.open}
          </span>
        )}
      </div>
      <div
        className="browser-dl-row-actions"
        role="group"
        aria-label={`Actions for ${entry.filename}`}
        onKeyDown={(event) => {
          if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
        }}
      >
        <button
          type="button"
          className="browser-dl-action"
          aria-label={`Open ${entry.filename}`}
          title={reasons.open || 'Open with the default app (untrusted file)'}
          aria-describedby={showReason ? reasonId : undefined}
          disabled={Boolean(reasons.open) || anyBusy}
          onClick={(event) => { if (event.detail <= 1) onOpen(entry.id); }}
          data-browser-dl-open={entry.id}
        >
          {openBusy ? (
            <Loader2 size={11} className="spin" aria-hidden="true" />
          ) : (
            <ExternalLink size={11} aria-hidden="true" />
          )}
          <span>{openBusy ? 'Opening…' : 'Open'}</span>
        </button>
        <button
          type="button"
          className="browser-dl-action"
          aria-label={`Reveal ${entry.filename} in ${manager}`}
          title={reasons.reveal || `Show the file in ${manager}`}
          disabled={Boolean(reasons.reveal) || anyBusy}
          onClick={(event) => { if (event.detail <= 1) onReveal(entry.id); }}
          data-browser-dl-reveal={entry.id}
        >
          {revealBusy ? (
            <Loader2 size={11} className="spin" aria-hidden="true" />
          ) : (
            <FolderOpen size={11} aria-hidden="true" />
          )}
          <span>{revealBusy ? 'Revealing…' : 'Reveal'}</span>
        </button>
      </div>
    </li>
  );
}

export function BrowserDownloads({
  entries: history,
  filter,
  loading,
  clearing,
  error,
  notice,
  noticeError = false,
  actionBusy,
  onRefresh,
  onClear,
  onOpen,
  onReveal,
  onClose,
}: BrowserDownloadsProps) {
  const windows = isWindowsPlatform();
  const copy = downloadCopy(windows, isMacPlatform());
  const tabEntries = downloadsForTab(history, filter?.tabId ?? null);
  const entries = filter?.thisTab ? tabEntries : history;
  const counts = downloadCounts(entries);
  const finishedCount = entries.filter(isFinishedDownload).length;
  const now = Date.now();
  const clearDisabled = counts.downloading === entries.length || finishedCount === 0 || clearing || actionBusy !== null;
  const clearTitle = clearing
    ? 'Clearing download history…'
    : finishedCount === 0
      ? counts.downloading > 0
        ? 'Only in-flight downloads are listed — history clears once they finish.'
        : 'Nothing to clear yet.'
      : `Clear finished downloads from all tabs. ${copy.stays}`;
  const clearLabel = filter ? 'Clear all history' : BROWSER_DOWNLOADS_CLEAR_LABEL;
  const filterBusy = clearing || actionBusy !== null;

  return (
    <section
      className="browser-downloads"
      id="browser-downloads"
      aria-label="Browser downloads"
      aria-busy={loading || clearing || undefined}
      data-browser-downloads
    >
      <div className="browser-dl-head">
        <div className="browser-dl-title-row">
          <Download size={13} aria-hidden="true" className="browser-dl-title-icon" />
          <span className="browser-dl-title" id="browser-downloads-title">
            Downloads
          </span>
          <span className="browser-dl-summary" data-browser-dl-summary>
            {downloadSummaryLabel(entries)}
          </span>
          <span className="browser-dl-total" title={downloadSummaryLabel(entries)}>
            {entries.length}
          </span>
        </div>
        {filter && (
          <div className="segmented-control browser-dl-filter" role="group" aria-label="Download scope">
            <button
              type="button"
              className="button"
              aria-pressed={!filter.thisTab}
              title="Show downloads from all tabs, including closed tabs"
              disabled={filterBusy}
              onClick={() => filter.select(false)}
              data-browser-dl-all
            >
              All tabs <span>{history.length}</span>
            </button>
            <button
              type="button"
              className="button"
              aria-pressed={filter.thisTab}
              title={filter.tabId ? 'Follow the active browser tab' : 'No active browser tab'}
              disabled={!filter.tabId || filterBusy}
              onClick={() => filter.select(true)}
              data-browser-dl-tab-only
            >
              This tab <span>{tabEntries.length}</span>
            </button>
          </div>
        )}
        <div className="browser-dl-actions">
          <button
            type="button"
            className="browser-dl-icon-button"
            aria-label="Refresh downloads"
            title="Refresh downloads"
            onClick={onRefresh}
            data-browser-dl-refresh
          >
            <RefreshCw size={13} aria-hidden="true" className={loading ? 'spin' : undefined} />
          </button>
          {!filter?.thisTab && (
            <button
              type="button"
              className="browser-dl-button"
              aria-label={clearLabel}
              title={clearTitle}
              disabled={clearDisabled}
              aria-busy={clearing || undefined}
              onClick={onClear}
              data-browser-dl-clear
            >
              {clearing ? (
                <Loader2 size={12} className="spin" aria-hidden="true" />
              ) : (
                <Trash2 size={12} aria-hidden="true" />
              )}
              <span>{clearing ? 'Clearing…' : clearLabel}</span>
            </button>
          )}
          <button
            type="button"
            className="browser-dl-icon-button"
            aria-label="Close downloads"
            title="Close downloads (Esc)"
            onClick={onClose}
            data-browser-dl-close
          >
            <X size={13} aria-hidden="true" />
          </button>
        </div>
      </div>

      {error.length > 0 && (
        <div className="browser-dl-error" role="alert" data-browser-dl-error>
          <AlertTriangle size={12} aria-hidden="true" />
          <span className="browser-dl-banner-text">{error}</span>
          <button
            type="button"
            className="browser-dl-retry"
            onClick={onRefresh}
            data-browser-dl-retry
          >
            Retry
          </button>
        </div>
      )}

      {notice.length > 0 && (
        <div
          className={`browser-dl-notice${noticeError ? ' is-error' : ''}`}
          role={noticeError ? 'alert' : 'status'}
          data-browser-dl-notice
        >
          {noticeError ? (
            <AlertTriangle size={12} aria-hidden="true" />
          ) : (
            <Info size={12} aria-hidden="true" />
          )}
          <span className="browser-dl-banner-text">{notice}</span>
        </div>
      )}

      <div
        key={filter?.thisTab ? `tab-${filter.tabId}` : 'all'}
        className="browser-dl-body"
        data-browser-dl-body
      >
        {entries.length === 0 ? (
          loading ? (
            <div className="browser-dl-empty" role="status" data-browser-dl-loading>
              <Loader2 size={16} className="spin" aria-hidden="true" />
              <div className="browser-dl-empty-copy">Loading downloads…</div>
            </div>
          ) : (
            <div className="browser-dl-empty" data-browser-dl-empty>
              <div className="browser-dl-empty-icon" aria-hidden="true">
                <Download size={20} />
              </div>
              <div className="browser-dl-empty-title">
                {filter?.thisTab
                  ? filter.tabId ? 'No downloads from this tab.' : 'No active browser tab.'
                  : BROWSER_DOWNLOADS_EMPTY_TITLE}
              </div>
              <p className="browser-dl-empty-copy">
                {filter?.thisTab ? 'Choose All tabs to see downloads from other or closed tabs.' : copy.empty}
              </p>
            </div>
          )
        ) : (
          <ul
            className="browser-dl-list"
            aria-label={filter?.thisTab ? 'Downloads from this tab, newest first' : 'Browser downloads, newest first'}
            data-browser-dl-list
          >
            {entries.map((entry) => (
              <DownloadRow
                key={entry.id}
                entry={entry}
                clearing={clearing}
                windows={windows}
                manager={copy.manager}
                now={now}
                actionBusy={actionBusy}
                onOpen={onOpen}
                onReveal={onReveal}
              />
            ))}
          </ul>
        )}
      </div>

      <p className="browser-dl-foot" data-browser-dl-foot>
        {copy.footnote}
      </p>
    </section>
  );
}
