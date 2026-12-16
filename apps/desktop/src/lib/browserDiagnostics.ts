// T76 — pure helpers for the Browser dock's Console/Network diagnostics panel.
//
// Captured page diagnostics are UNTRUSTED data: everything here only formats
// strings for React text nodes; nothing is ever interpreted as HTML or code.
// The host parser (`browser_diag.rs`) already redacts URLs, escapes control
// characters and bounds every field — these helpers add UI filtering, stable
// clocks/durations/sizes and status tones.
import type {
  BrowserConsoleDiagnostics,
  BrowserConsoleEntry,
  BrowserConsoleLevel,
  BrowserNetworkDiagnostics,
  BrowserNetworkEntry,
  BrowserWebSocketInfo,
} from '../contract';

/** Console filter: everything, errors+exceptions, or one exact level. */
export type BrowserConsoleFilter = 'all' | 'errors' | BrowserConsoleLevel;

/** Network filter: everything (pending included) or settled failures only. */
export type BrowserNetworkFilter = 'all' | 'failed';

/** Selectable console levels, in display order (matches `CONSOLE_LEVELS`). */
export const BROWSER_CONSOLE_LEVELS: readonly BrowserConsoleLevel[] = [
  'log',
  'info',
  'warn',
  'error',
  'debug',
  'exception',
];

/** Console `<select>` options (the All/Errors buttons cover the first two). */
export const BROWSER_CONSOLE_FILTER_OPTIONS: readonly {
  value: BrowserConsoleFilter;
  label: string;
}[] = [
  { value: 'all', label: 'All levels' },
  { value: 'errors', label: 'Errors & exceptions' },
  { value: 'log', label: 'Logs (log)' },
  { value: 'info', label: 'Info' },
  { value: 'warn', label: 'Warnings (warn)' },
  { value: 'error', label: 'Errors (error)' },
  { value: 'debug', label: 'Debug' },
  { value: 'exception', label: 'Exceptions' },
];

/** True for error + exception console entries (the "Errors" filter/badge). */
export function consoleEntryIsError(entry: BrowserConsoleEntry): boolean {
  return entry.level === 'error' || entry.level === 'exception';
}

/** Filter console entries client-side (the host already bounds the buffer). */
export function filterConsoleEntries(
  entries: readonly BrowserConsoleEntry[],
  filter: BrowserConsoleFilter,
): BrowserConsoleEntry[] {
  if (filter === 'all') return [...entries];
  if (filter === 'errors') return entries.filter(consoleEntryIsError);
  return entries.filter((entry) => entry.level === filter);
}

/** True for a settled failed network request (network error, timeout, non-2xx).
 * Pending requests are never "failed" yet; opaque/0-status settled entries are. */
export function networkEntryFailed(entry: BrowserNetworkEntry): boolean {
  if (entry.kind === 'websocket' && entry.ws) {
    // failed = error event / abnormal close / failed construction.
    // connecting/closing are pending; open/cleanly-closed are not failures.
    return entry.ws.state === 'error' || entry.ws.state === 'failed';
  }
  return !entry.pending && !entry.ok;
}

/** Filter network entries client-side. Failed = settled & !ok (not pending). */
export function filterNetworkEntries(
  entries: readonly BrowserNetworkEntry[],
  filter: BrowserNetworkFilter,
): BrowserNetworkEntry[] {
  if (filter === 'all') return [...entries];
  return entries.filter(networkEntryFailed);
}

/** Counts for the Dock toggle badge: any error in either stream shows a dot/count. */
export function diagnosticsErrorCount(
  consoleData: BrowserConsoleDiagnostics | null,
  networkData: BrowserNetworkDiagnostics | null,
): number {
  return (consoleData?.errors ?? 0) + (networkData?.errors ?? 0);
}

/** Human label for a console level (font-independent uppercase tag). */
export function consoleLevelLabel(level: BrowserConsoleLevel): string {
  return level.toUpperCase();
}

/** Compact tooltip/title for a console entry. */
export function consoleLevelTitle(level: BrowserConsoleLevel): string {
  switch (level) {
    case 'log':
      return 'Log';
    case 'info':
      return 'Info';
    case 'warn':
      return 'Warning';
    case 'error':
      return 'Error';
    case 'debug':
      return 'Debug';
    case 'exception':
      return 'Uncaught exception / rejection';
  }
}

/** Local wall-clock label `HH:MM:SS` from an epoch-ms timestamp. */
export function formatDiagClock(timestamp: number): string {
  if (!Number.isFinite(timestamp) || timestamp <= 0) return '—';
  const date = new Date(timestamp);
  if (Number.isNaN(date.getTime())) return '—';
  const pad = (value: number) => String(value).padStart(2, '0');
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

/** Short duration: `12 ms`, `1.20 s`, `12.3 s`. */
export function formatDiagDuration(durationMs: number): string {
  if (!Number.isFinite(durationMs) || durationMs < 0) return '—';
  if (durationMs < 1000) return `${Math.round(durationMs)} ms`;
  const seconds = durationMs / 1000;
  return seconds < 10 ? `${seconds.toFixed(2)} s` : `${seconds.toFixed(1)} s`;
}

/** Short byte size: `512 B`, `1.2 kB`, `3.4 MB`; `+` marks a capped read. */
export function formatDiagBytes(sizeBytes: number, capped = false): string {
  if (!Number.isFinite(sizeBytes) || sizeBytes < 0) return '—';
  let text: string;
  if (sizeBytes < 1024) text = `${Math.round(sizeBytes)} B`;
  else if (sizeBytes < 1024 * 1024) {
    const kb = sizeBytes / 1024;
    text = `${kb < 10 ? kb.toFixed(1) : Math.round(kb)} kB`;
  } else {
    text = `${(sizeBytes / (1024 * 1024)).toFixed(1)} MB`;
  }
  return capped ? `${text}+` : text;
}

/** Size cell text: empty when no size was measured (avoid a noisy "0 B"). */
export function formatNetworkSize(entry: BrowserNetworkEntry): string {
  if (entry.sizeBytes <= 0 && !entry.sizeCapped) return '';
  return formatDiagBytes(entry.sizeBytes, Boolean(entry.sizeCapped));
}

/** Semantic status tone for colouring the network status/row. `muted` is the
 * T94 cleanly-closed WebSocket state (neither success nor failure). */
export type NetworkStatusTone = 'ok' | 'warn' | 'error' | 'pending' | 'muted';

/** 2xx = ok (green); 3xx/4xx = warn (amber); 0/5xx/failed = error (red).
 * T94 WebSockets: open = ok (101 green); connecting/closing = pending;
 * cleanly closed = muted; failed = error (red); error with a close code
 * (abnormal closure) = warn (amber); error without one = error (red). */
export function networkStatusTone(entry: BrowserNetworkEntry): NetworkStatusTone {
  if (entry.kind === 'websocket' && entry.ws) {
    const { state, closeCode } = entry.ws;
    if (state === 'connecting' || state === 'closing') return 'pending';
    if (state === 'open') return 'ok';
    if (state === 'closed') return 'muted';
    if (state === 'failed') return 'error';
    return closeCode > 0 ? 'warn' : 'error';
  }
  if (entry.pending) return 'pending';
  if (entry.ok) return 'ok';
  if (entry.status === 0 || entry.status >= 500) return 'error';
  return 'warn';
}

/** Status cell text: the HTTP code, `failed` for status 0, `pending` in flight.
 * T94 WebSockets show 101 when open, the close code once closed/abnormal,
 * `failed` for a failed construction and the state while transitional. */
export function networkStatusLabel(entry: BrowserNetworkEntry): string {
  if (entry.kind === 'websocket' && entry.ws) {
    const { state, closeCode } = entry.ws;
    if (state === 'connecting') return 'pending';
    if (state === 'open') return '101';
    if (state === 'closing') return 'closing';
    if (state === 'failed') return 'failed';
    if (state === 'closed') return closeCode > 0 ? String(closeCode) : 'closed';
    return closeCode > 0 ? String(closeCode) : 'error';
  }
  if (entry.pending) return 'pending';
  if (entry.status === 0) return 'failed';
  return String(entry.status);
}

/** Source location shown after a console message (`url:line`, bounded by CSS). */
export function consoleSourceLabel(entry: BrowserConsoleEntry): string {
  if (!entry.source) return '';
  return entry.line ? `${entry.source}:${entry.line}` : entry.source;
}

/** Kind badge text for a network row (`fetch`, `xhr`, `resource/image`, `WS`). */
export function networkKindLabel(entry: BrowserNetworkEntry): string {
  if (entry.kind === 'websocket') return 'WS';
  return entry.kind === 'resource' && entry.resourceType
    ? `resource/${entry.resourceType}`
    : entry.kind;
}

/** T94: the WebSocket metadata for a WS row, or `undefined` for other kinds. */
export function networkWebSocketInfo(
  entry: BrowserNetworkEntry,
): BrowserWebSocketInfo | undefined {
  return entry.kind === 'websocket' ? entry.ws : undefined;
}

/** T94: `sent 2 msgs / 17 B · recv 3 msgs / 42 B` (counts + payload byte sizes
 * only; no payload content exists to show). Empty for non-WS rows. */
export function networkWebSocketCountsLabel(entry: BrowserNetworkEntry): string {
  const ws = networkWebSocketInfo(entry);
  if (!ws) return '';
  const sent = `${ws.sentMessages} ${ws.sentMessages === 1 ? 'msg' : 'msgs'} / ${formatDiagBytes(ws.sentBytes)}`;
  const received = `${ws.receivedMessages} ${ws.receivedMessages === 1 ? 'msg' : 'msgs'} / ${formatDiagBytes(ws.receivedBytes)}`;
  return `sent ${sent} · recv ${received}`;
}

/** T94: `close 1000 (bye)` when a close code/reason is known, else ''. */
export function networkWebSocketCloseLabel(entry: BrowserNetworkEntry): string {
  const ws = networkWebSocketInfo(entry);
  if (!ws) return '';
  const code = ws.closeCode > 0 ? `close ${ws.closeCode}` : '';
  const reason = ws.closeReason.length > 0 ? `(${ws.closeReason})` : '';
  const parts = [code, reason].filter((part) => part.length > 0);
  return parts.join(' ');
}

/** T94: `protocol json` when a subprotocol was negotiated, else ''. */
export function networkWebSocketProtocolLabel(entry: BrowserNetworkEntry): string {
  const ws = networkWebSocketInfo(entry);
  if (!ws || ws.protocol.length === 0) return '';
  return `protocol ${ws.protocol}`;
}

/** T94: human state label for a WS row title/tooltip. */
export function networkWebSocketStateLabel(entry: BrowserNetworkEntry): string {
  const ws = networkWebSocketInfo(entry);
  if (!ws) return '';
  switch (ws.state) {
    case 'connecting':
      return 'Connecting (handshake in flight)';
    case 'open':
      return 'Open (handshake succeeded, 101)';
    case 'closing':
      return 'Closing (close handshake in flight)';
    case 'closed':
      return 'Closed cleanly';
    case 'error':
      return ws.closeCode > 0
        ? `Abnormal close (${ws.closeCode})`
        : 'WebSocket error';
    case 'failed':
      return 'WebSocket construction failed';
  }
}

/** T94: explicit note shown on WS rows — payloads are never captured. */
export const WEB_SOCKET_NO_PAYLOAD_NOTE = 'WebSocket payloads are not captured.';

/** T88: response content-type essence shown as a badge (empty when absent). */
export function networkContentTypeLabel(entry: BrowserNetworkEntry): string {
  return entry.contentType ?? '';
}

/**
 * T88: quiet note for informative body-skip reasons. Binary (`not-text`) and
 * empty responses stay quiet on purpose (the content-type/size is enough);
 * oversized/timeout/unreadable/streaming bodies explain why no snippet exists.
 */
export function networkBodySkippedNote(entry: BrowserNetworkEntry): string {
  switch (entry.bodySkipped) {
    case 'too-large':
      return 'body skipped: over 512 KiB';
    case 'streaming':
      return 'body skipped: event stream';
    case 'timeout':
      return 'body skipped: timed out';
    case 'unreadable':
      return 'body skipped: unreadable';
    case 'error':
      return 'body skipped: read failed';
    default:
      return '';
  }
}

/**
 * T88: one-line note inside the expanded body detail. Untrusted text is
 * rendered in a `<pre>`; this line only explains size/truncation/redaction.
 */
export function networkBodyDetailNote(entry: BrowserNetworkEntry): string {
  const bytes = formatDiagBytes(entry.bodyBytes ?? 0);
  if (entry.bodyTruncated) {
    return `Cut at the snippet cap — ${bytes} raw bytes read (2,000-char / 2 KiB limit). Redaction is best-effort; treat as untrusted.`;
  }
  return `Captured ${bytes} raw bytes. Redaction is best-effort; treat as untrusted.`;
}

/** True when the entry carries an expandable body snippet (T88). */
export function networkEntryHasBody(entry: BrowserNetworkEntry): boolean {
  if (entry.kind === 'websocket') return false;
  return typeof entry.bodySnippet === 'string' && entry.bodySnippet.length > 0;
}

/** Empty-state copy for the active console filter. `total === 0` means the
 * buffer itself is empty (fresh page / after Clear). */
export function consoleEmptyCopy(
  total: number,
  filter: BrowserConsoleFilter,
): string {
  if (total === 0) return 'No console messages yet.';
  if (filter === 'all') return 'No console messages yet.';
  return 'No console messages match this filter.';
}

/** Empty-state copy for the active network filter. */
export function networkEmptyCopy(
  total: number,
  filter: BrowserNetworkFilter,
): string {
  if (total === 0 || filter === 'all') return 'No network activity yet.';
  return 'No failed network activity.';
}

/** One-line summary for the diagnostics footer ("3 messages · 1 error"). */
export function consoleSummary(data: BrowserConsoleDiagnostics | null): string {
  if (data === null) return '';
  const messages = `${data.total} message${data.total === 1 ? '' : 's'}`;
  const errors = data.errors > 0 ? ` · ${data.errors} error${data.errors === 1 ? '' : 's'}` : '';
  const dropped = data.dropped > 0 ? ` · ${data.dropped} dropped` : '';
  return `${messages}${errors}${dropped}`;
}

/** One-line summary for the diagnostics footer ("6 requests · 2 failed"). */
export function networkSummary(data: BrowserNetworkDiagnostics | null): string {
  if (data === null) return '';
  const requests = `${data.total} request${data.total === 1 ? '' : 's'}`;
  const failed = data.errors > 0 ? ` · ${data.errors} failed` : '';
  const dropped = data.dropped > 0 ? ` · ${data.dropped} dropped` : '';
  return `${requests}${failed}${dropped}`;
}
