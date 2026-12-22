// T76 — Browser dock console & network diagnostics sheet.
//
// A compact, self-contained panel docked below the native page inside the
// Browser tab: the page's content rect shrinks when this opens, so the native
// child webview is re-measured by BrowserPanel's existing rAF loop and never
// overlaps this HTML. BrowserPanel owns polling/clearing (1 s while open and
// only for the active tab); this component is presentational + local filters.
//
// All captured values are UNTRUSTED page data. They are rendered as React text
// nodes only (never dangerouslySetInnerHTML, never markdown/HTML parsing) and
// arrive already host-sanitized (control characters escaped, URLs redacted,
// text/stacks bounded). Nothing here logs entries to the console.
import { useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import {
  AlertTriangle,
  Bug,
  CircleX,
  Copy,
  Download,
  Info,
  Loader2,
  OctagonAlert,
  RefreshCw,
  Terminal,
  Trash2,
  X,
} from 'lucide-react';
import type {
  BrowserConsoleDiagnostics,
  BrowserConsoleEntry,
  BrowserConsoleLevel,
  BrowserNetworkDiagnostics,
  BrowserNetworkEntry,
} from '../contract';
import {
  BROWSER_CONSOLE_FILTER_OPTIONS,
  consoleEmptyCopy,
  consoleLevelLabel,
  consoleLevelTitle,
  consoleSourceLabel,
  consoleSummary,
  filterConsoleEntries,
  filterNetworkEntries,
  formatDiagClock,
  formatDiagDuration,
  formatNetworkSize,
  networkEmptyCopy,
  networkBodyDetailNote,
  networkBodySkippedNote,
  networkContentTypeLabel,
  networkEntryHasBody,
  networkKindLabel,
  networkStatusLabel,
  networkStatusTone,
  networkSummary,
  networkWebSocketCloseLabel,
  networkWebSocketCountsLabel,
  networkWebSocketInfo,
  networkWebSocketProtocolLabel,
  networkWebSocketStateLabel,
  WEB_SOCKET_NO_PAYLOAD_NOTE,
  type BrowserConsoleFilter,
  type BrowserNetworkFilter,
} from '../lib/browserDiagnostics';
import {
  BROWSER_DIAG_BODY_FOOTNOTE,
  BROWSER_DIAG_WS_FOOTNOTE,
  HAR_EMPTY_TITLE,
} from '../lib/browserHar';

export type BrowserDiagnosticsTab = 'console' | 'network';

export interface BrowserDiagnosticsProps {
  consoleData: BrowserConsoleDiagnostics | null;
  networkData: BrowserNetworkDiagnostics | null;
  /** A refresh/clear request is in flight (rows stay visible; icons spin). */
  loading: boolean;
  /** Clean error from the last read/clear (already human-readable). */
  error: string;
  onRefresh: () => void;
  onClear: (kind: BrowserDiagnosticsTab) => void;
  onClose: () => void;
  /** T88: export the current tab's captured requests as HAR 1.2 (save dialog). */
  onExportHar: () => void;
  /** T88: copy the current tab's HAR 1.2 JSON to the clipboard. */
  onCopyHar: () => void;
  /** T88: an export/copy request is in flight (both buttons disabled). */
  harBusy?: boolean;
}

function ConsoleLevelIcon({ level }: { level: BrowserConsoleLevel }) {
  switch (level) {
    case 'log':
      return <Terminal size={12} aria-hidden="true" />;
    case 'info':
      return <Info size={12} aria-hidden="true" />;
    case 'warn':
      return <AlertTriangle size={12} aria-hidden="true" />;
    case 'error':
      return <CircleX size={12} aria-hidden="true" />;
    case 'debug':
      return <Bug size={12} aria-hidden="true" />;
    case 'exception':
      return <OctagonAlert size={12} aria-hidden="true" />;
  }
}

function ConsoleRow({ entry }: { entry: BrowserConsoleEntry }) {
  const source = consoleSourceLabel(entry);
  return (
    <li
      className={`browser-diag-row browser-diag-row--console is-${entry.level}`}
      data-browser-diag-row="console"
      data-browser-diag-level={entry.level}
      data-browser-diag-id={entry.id}
    >
      <span
        className={`browser-diag-level is-${entry.level}`}
        title={consoleLevelTitle(entry.level)}
      >
        <ConsoleLevelIcon level={entry.level} />
      </span>
      <div className="browser-diag-main">
        <div className="browser-diag-message">
          {entry.text.length > 0 ? (
            entry.text
          ) : (
            <span className="browser-diag-muted">(empty message)</span>
          )}
        </div>
        <div className="browser-diag-meta">
          <span className="browser-diag-tag">{consoleLevelLabel(entry.level)}</span>
          <span className="browser-diag-time" title="Captured at">
            {formatDiagClock(entry.timestamp)}
          </span>
          {source.length > 0 && (
            <span className="browser-diag-source" title={source}>
              {source}
            </span>
          )}
        </div>
        {entry.stack !== undefined && entry.stack.length > 0 && (
          <details className="browser-diag-stack">
            <summary>Stack</summary>
            <pre>{entry.stack}</pre>
          </details>
        )}
      </div>
    </li>
  );
}

function NetworkRow({ entry }: { entry: BrowserNetworkEntry }) {
  const tone = networkStatusTone(entry);
  const ws = networkWebSocketInfo(entry);
  const wsCounts = networkWebSocketCountsLabel(entry);
  const wsClose = networkWebSocketCloseLabel(entry);
  const wsProtocol = networkWebSocketProtocolLabel(entry);
  const wsState = networkWebSocketStateLabel(entry);
  const size = formatNetworkSize(entry);
  const contentType = networkContentTypeLabel(entry);
  const bodySkipped = networkBodySkippedNote(entry);
  const hasBody = networkEntryHasBody(entry);
  return (
    <li
      className={`browser-diag-row browser-diag-row--network is-${tone}`}
      data-browser-diag-row="network"
      data-browser-diag-tone={tone}
      data-browser-diag-kind={entry.kind}
      data-browser-diag-ws-state={ws?.state}
      data-browser-diag-id={entry.id}
    >
      <span
        className={`browser-diag-status is-${tone}`}
        data-browser-diag-status
        data-browser-diag-ws-state={ws?.state}
        title={
          ws
            ? `${wsState}${entry.error ? ` — ${entry.error}` : ''}`
            : entry.pending
              ? 'Request in flight'
              : entry.ok
                ? 'Successful response (2xx)'
                : entry.status === 0
                  ? 'Request failed before a response'
                  : `HTTP ${entry.status}${entry.error ? ` — ${entry.error}` : ''}`
        }
      >
        {networkStatusLabel(entry)}
      </span>
      <div className="browser-diag-main">
        <div className="browser-diag-request">
          <span className="browser-diag-method">{entry.method}</span>
          <span className="browser-diag-url" title={entry.url}>
            {entry.url}
          </span>
        </div>
        <div className="browser-diag-meta">
          <span className="browser-diag-tag">{networkKindLabel(entry)}</span>
          <span className="browser-diag-time" title="Started at">
            {formatDiagClock(entry.startedAt)}
          </span>
          {!entry.pending && !ws && (
            <span title="Duration">{formatDiagDuration(entry.durationMs)}</span>
          )}
          {size.length > 0 && (
            <span title={entry.sizeCapped ? 'Size is a capped measurement' : 'Response size'}>
              {size}
            </span>
          )}
          {contentType.length > 0 && (
            <span
              className="browser-diag-tag browser-diag-ct"
              title={`Response content type: ${contentType}`}
              data-browser-diag-content-type={contentType}
            >
              {contentType}
            </span>
          )}
          {bodySkipped.length > 0 && (
            <span
              className="browser-diag-muted browser-diag-body-skip"
              title={bodySkipped}
              data-browser-diag-body-skip
            >
              {bodySkipped}
            </span>
          )}
          {ws && (
            <>
              <span
                className="browser-diag-ws-counts"
                title="WebSocket message counts and payload byte sizes (no payloads are captured)"
                data-browser-diag-ws-counts
              >
                {wsCounts}
              </span>
              {wsClose.length > 0 && (
                <span
                  className="browser-diag-ws-close"
                  title="WebSocket close code and reason"
                  data-browser-diag-ws-close
                >
                  {wsClose}
                </span>
              )}
              {wsProtocol.length > 0 && (
                <span
                  className="browser-diag-tag browser-diag-ws-protocol"
                  title="Negotiated WebSocket subprotocol"
                  data-browser-diag-ws-protocol
                >
                  {wsProtocol}
                </span>
              )}
              <span
                className="browser-diag-muted browser-diag-ws-note"
                data-browser-diag-ws-note
              >
                {WEB_SOCKET_NO_PAYLOAD_NOTE}
              </span>
            </>
          )}
          {ws && (
            <span title="WebSocket duration">{formatDiagDuration(entry.durationMs)}</span>
          )}
          {entry.error !== undefined && entry.error.length > 0 && (
            <span className="browser-diag-error-text" title={entry.error}>
              {entry.error}
            </span>
          )}
        </div>
        {hasBody && (
          <details
            className="browser-diag-body"
            data-browser-diag-body={entry.id}
          >
            <summary data-browser-diag-body-toggle>Show body</summary>
            <div className="browser-diag-body-note" data-browser-diag-body-note>
              <span>{networkBodyDetailNote(entry)}</span>
              {entry.bodyTruncated && (
                <span
                  className="browser-diag-body-truncated"
                  data-browser-diag-body-truncated
                >
                  Truncated
                </span>
              )}
            </div>
            <pre className="browser-diag-body-text" data-browser-diag-body-text>
              {entry.bodySnippet}
            </pre>
          </details>
        )}
      </div>
    </li>
  );
}

export function BrowserDiagnostics({
  consoleData,
  networkData,
  loading,
  error,
  onRefresh,
  onClear,
  onClose,
  onExportHar,
  onCopyHar,
  harBusy = false,
}: BrowserDiagnosticsProps) {
  const [tab, setTab] = useState<BrowserDiagnosticsTab>('console');
  const [consoleFilter, setConsoleFilter] = useState<BrowserConsoleFilter>('all');
  const [networkFilter, setNetworkFilter] = useState<BrowserNetworkFilter>('all');
  const consoleTabRef = useRef<HTMLButtonElement | null>(null);
  const networkTabRef = useRef<HTMLButtonElement | null>(null);
  const tabRefs = { console: consoleTabRef, network: networkTabRef };

  const switchTab = (next: BrowserDiagnosticsTab, focus = false) => {
    setTab(next);
    if (focus) tabRefs[next].current?.focus();
  };

  const onTabListKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    let next: BrowserDiagnosticsTab | null = null;
    if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
      next = tab === 'console' ? 'network' : 'console';
    } else if (event.key === 'Home') {
      next = 'console';
    } else if (event.key === 'End') {
      next = 'network';
    }
    if (next === null) return;
    event.preventDefault();
    event.stopPropagation();
    switchTab(next, true);
  };

  const consoleEntries = consoleData?.entries ?? [];
  const networkEntries = networkData?.entries ?? [];
  const shownConsole = filterConsoleEntries(consoleEntries, consoleFilter);
  const shownNetwork = filterNetworkEntries(networkEntries, networkFilter);
  // Newest first: recent errors/requests stay visible without auto-scrolling
  // the list on every poll (which would fight reading).
  const consoleRows = [...shownConsole].reverse();
  const networkRows = [...shownNetwork].reverse();

  const consoleTotal = consoleData?.total ?? 0;
  const consoleErrors = consoleData?.errors ?? 0;
  const networkTotal = networkData?.total ?? 0;
  const networkErrors = networkData?.errors ?? 0;
  const consoleInstrumented = consoleData === null || consoleData.instrumented;
  const networkInstrumented = networkData === null || networkData.instrumented;
  const consoleCleared = consoleData?.cleared;
  const networkCleared = networkData?.cleared;
  const activeCleared = tab === 'console' ? consoleCleared : networkCleared;
  const clearLabel = tab === 'console' ? 'Clear console messages' : 'Clear network requests';
  // HAR export covers every captured request in the ring (not just the active
  // UI filter); disable both actions when there is nothing to export.
  const hasNetworkToExport = networkTotal > 0;
  const harDisabled = !hasNetworkToExport || harBusy;
  const harDisabledTitle = !hasNetworkToExport ? HAR_EMPTY_TITLE : 'Building HAR…';

  return (
    <section
      className="browser-diagnostics"
      id="browser-diagnostics"
      role="region"
      aria-label="Page diagnostics"
      data-browser-diagnostics
    >
      <div className="browser-diag-head">
        <div
          className="browser-diag-tabs"
          role="tablist"
          aria-label="Page diagnostics"
          onKeyDown={onTabListKeyDown}
        >
          <button
            ref={consoleTabRef}
            type="button"
            role="tab"
            id="browser-diag-tab-console"
            className={`browser-diag-tab${tab === 'console' ? ' is-active' : ''}`}
            aria-selected={tab === 'console'}
            aria-controls="browser-diag-panel"
            tabIndex={tab === 'console' ? 0 : -1}
            onClick={() => switchTab('console')}
            data-browser-diag-tab="console"
          >
            <span>Console</span>
            <span
              className="browser-diag-badge"
              title={`${consoleTotal} console message${consoleTotal === 1 ? '' : 's'}`}
              data-browser-diag-count="console"
            >
              {consoleTotal}
            </span>
            {consoleErrors > 0 && (
              <span
                className="browser-diag-badge is-error"
                title={`${consoleErrors} console error${consoleErrors === 1 ? '' : 's'}`}
                data-browser-diag-error-count="console"
              >
                {consoleErrors}
              </span>
            )}
          </button>
          <button
            ref={networkTabRef}
            type="button"
            role="tab"
            id="browser-diag-tab-network"
            className={`browser-diag-tab${tab === 'network' ? ' is-active' : ''}`}
            aria-selected={tab === 'network'}
            aria-controls="browser-diag-panel"
            tabIndex={tab === 'network' ? 0 : -1}
            onClick={() => switchTab('network')}
            data-browser-diag-tab="network"
          >
            <span>Network</span>
            <span
              className="browser-diag-badge"
              title={`${networkTotal} network request${networkTotal === 1 ? '' : 's'}`}
              data-browser-diag-count="network"
            >
              {networkTotal}
            </span>
            {networkErrors > 0 && (
              <span
                className="browser-diag-badge is-error"
                title={`${networkErrors} failed request${networkErrors === 1 ? '' : 's'}`}
                data-browser-diag-error-count="network"
              >
                {networkErrors}
              </span>
            )}
          </button>
        </div>
        <div className="browser-diag-actions">
          <button
            type="button"
            className="browser-diag-icon"
            aria-label="Refresh diagnostics"
            title="Refresh diagnostics"
            onClick={onRefresh}
            data-browser-diag-refresh
          >
            <RefreshCw size={13} aria-hidden="true" className={loading ? 'spin' : undefined} />
          </button>
          <button
            type="button"
            className="browser-diag-button"
            aria-label={clearLabel}
            title={clearLabel}
            disabled={harBusy}
            aria-disabled={loading || undefined}
            onClick={() => { if (!loading) onClear(tab); }}
            data-browser-diag-clear
          >
            <Trash2 size={12} aria-hidden="true" />
            <span>Clear</span>
          </button>
          <button
            type="button"
            className="browser-diag-icon"
            aria-label="Close diagnostics"
            title="Close diagnostics (Esc)"
            onClick={onClose}
            data-browser-diag-close
          >
            <X size={13} aria-hidden="true" />
          </button>
        </div>
      </div>

      <div
        className="browser-diag-panel"
        id="browser-diag-panel"
        role="tabpanel"
        aria-labelledby={`browser-diag-tab-${tab}`}
        data-browser-diag-panel={tab}
      >
        {error.length > 0 && (
          <div className="browser-diag-error" role="alert" data-browser-diag-error>
            <AlertTriangle size={12} aria-hidden="true" />
            <span>{error}</span>
          </div>
        )}

        {tab === 'console' ? (
          <>
            <div className="browser-diag-filters">
              <div
                className="browser-diag-seg"
                role="group"
                aria-label="Filter console messages"
              >
                <button
                  type="button"
                  className={`browser-diag-seg-button${consoleFilter === 'all' ? ' is-active' : ''}`}
                  aria-pressed={consoleFilter === 'all'}
                  onClick={() => setConsoleFilter('all')}
                  data-browser-diag-filter="all"
                >
                  All
                </button>
                <button
                  type="button"
                  className={`browser-diag-seg-button${consoleFilter === 'errors' ? ' is-active' : ''}`}
                  aria-pressed={consoleFilter === 'errors'}
                  onClick={() => setConsoleFilter('errors')}
                  data-browser-diag-filter="errors"
                >
                  Errors
                </button>
              </div>
              <select
                className="browser-diag-select"
                aria-label="Console level"
                value={consoleFilter}
                onChange={(event) =>
                  setConsoleFilter(event.target.value as BrowserConsoleFilter)
                }
                data-browser-diag-level-select
              >
                {BROWSER_CONSOLE_FILTER_OPTIONS.map((option) => (
                  <option key={option.value} value={option.value}>
                    {option.label}
                  </option>
                ))}
              </select>
              <span className="browser-diag-spacer" />
              <span
                className="browser-diag-summary"
                title="Entries in the per-tab ring buffer"
                data-browser-diag-summary="console"
              >
                {consoleSummary(consoleData)}
              </span>
            </div>
            {activeCleared !== undefined && (
              <div className="browser-diag-cleared" role="status" data-browser-diag-cleared>
                Cleared {activeCleared} console message{activeCleared === 1 ? '' : 's'}.
              </div>
            )}
            {!consoleInstrumented && (
              <p className="browser-diag-note" data-browser-diag-unavailable>
                Console capture is not installed in this page yet. Reload the page to
                start capturing.
              </p>
            )}
            {consoleRows.length === 0 ? (
              <div className="browser-diag-empty" data-browser-diag-empty="console">
                <Terminal size={18} aria-hidden="true" />
                <p>{consoleEmptyCopy(consoleTotal, consoleFilter)}</p>
              </div>
            ) : (
              <ul
                className="browser-diag-list"
                aria-label="Console entries, newest first"
                data-browser-diag-list="console"
              >
                {consoleRows.map((entry) => (
                  <ConsoleRow key={`${entry.id}:${entry.seq}`} entry={entry} />
                ))}
              </ul>
            )}
          </>
        ) : (
          <>
            <div className="browser-diag-filters">
              <div
                className="browser-diag-seg"
                role="group"
                aria-label="Filter network requests"
              >
                <button
                  type="button"
                  className={`browser-diag-seg-button${networkFilter === 'all' ? ' is-active' : ''}`}
                  aria-pressed={networkFilter === 'all'}
                  onClick={() => setNetworkFilter('all')}
                  data-browser-diag-filter="all"
                >
                  All
                </button>
                <button
                  type="button"
                  className={`browser-diag-seg-button${networkFilter === 'failed' ? ' is-active' : ''}`}
                  aria-pressed={networkFilter === 'failed'}
                  onClick={() => setNetworkFilter('failed')}
                  data-browser-diag-filter="failed"
                >
                  Failed
                </button>
              </div>
              <span className="browser-diag-spacer" />
              <span
                className="browser-diag-summary"
                title="Entries in the per-tab ring buffer"
                data-browser-diag-summary="network"
              >
                {networkSummary(networkData)}
              </span>
              <div
                className="browser-diag-har"
                role="group"
                aria-label="Export network requests"
                aria-busy={harBusy}
                data-browser-diag-har
              >
                <button
                  type="button"
                  className="browser-diag-button browser-diag-har-button"
                  onClick={onExportHar}
                  disabled={harDisabled}
                  aria-busy={harBusy}
                  aria-label="Export HAR"
                  title={
                    harDisabled
                      ? harDisabledTitle
                      : 'Export this tab’s captured requests as a HAR 1.2 file'
                  }
                  data-browser-har-export
                >
                  {harBusy ? (
                    <Loader2 size={12} aria-hidden="true" className="spin" />
                  ) : (
                    <Download size={12} aria-hidden="true" />
                  )}
                  <span>Export HAR</span>
                </button>
                <button
                  type="button"
                  className="browser-diag-button browser-diag-har-button"
                  onClick={onCopyHar}
                  disabled={harDisabled}
                  aria-busy={harBusy}
                  aria-label="Copy HAR"
                  title={
                    harDisabled
                      ? harDisabledTitle
                      : 'Copy this tab’s captured requests as HAR 1.2 JSON'
                  }
                  data-browser-har-copy
                >
                  <Copy size={12} aria-hidden="true" />
                  <span>Copy HAR</span>
                </button>
              </div>
            </div>
            {activeCleared !== undefined && (
              <div className="browser-diag-cleared" role="status" data-browser-diag-cleared>
                Cleared {activeCleared} network request{activeCleared === 1 ? '' : 's'}.
              </div>
            )}
            {!networkInstrumented && (
              <p className="browser-diag-note" data-browser-diag-unavailable>
                Network capture is not installed in this page yet. Reload the page to
                start capturing.
              </p>
            )}
            {networkRows.length === 0 ? (
              <div className="browser-diag-empty" data-browser-diag-empty="network">
                <Info size={18} aria-hidden="true" />
                <p>{networkEmptyCopy(networkTotal, networkFilter)}</p>
              </div>
            ) : (
              <ul
                className="browser-diag-list"
                aria-label="Network requests, newest first"
                data-browser-diag-list="network"
              >
                {networkRows.map((entry) => (
                  <NetworkRow key={`${entry.id}:${entry.seq}`} entry={entry} />
                ))}
              </ul>
            )}
          </>
        )}
      </div>

      <p className="browser-diag-foot" data-browser-diag-foot>
        Untrusted page data · no request headers, cookies or request bodies captured ·
        token-like URL values redacted · {BROWSER_DIAG_BODY_FOOTNOTE} ·{' '}
        {BROWSER_DIAG_WS_FOOTNOTE} · buffers reset on navigation
      </p>
    </section>
  );
}
