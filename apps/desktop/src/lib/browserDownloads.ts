// T95 — pure helpers for the Browser dock Downloads sheet.
//
// No React/DOM/Tauri here: status labels, counts, source labels, sizes,
// relative times, newest-first event merging and the history-cap trim are
// unit-testable and shared with `components/BrowserDownloads.tsx` and
// `components/BrowserPanel.tsx`.
//
// Trust: every value rendered by the sheet (filename, URL, tab label, error)
// is untrusted page/server-derived data that the host already sanitized. These
// helpers only format it as plain text — never HTML/markdown.
import type {
  BrowserDownload,
  BrowserDownloadStatus,
  BrowserDownloadsSnapshot,
} from '../contract';

/** Empty-state title (exact copy asserted by DOM tests). */
export const BROWSER_DOWNLOADS_EMPTY_TITLE = 'No downloads yet.';

/** Empty-state hint: where managed downloads go. */
export const BROWSER_DOWNLOADS_EMPTY_COPY =
  'Files a page downloads are saved to Downloads/TruongCode with a safe name. They will show up here.';

/** Sheet footnote: untrusted-data warning + where Open/Reveal go. */
export const BROWSER_DOWNLOADS_FOOTNOTE =
  'Saved to ~/Downloads/TruongCode (managed, owner-only folder). Downloaded files are untrusted — Open uses your default app, Reveal shows the file in Finder. Nothing is opened automatically.';

/** Notice after Clear history succeeds (files are never deleted). */
export const BROWSER_DOWNLOADS_CLEARED_NOTICE =
  'Download history cleared. Files stay in Downloads/TruongCode.';

/** Clear button label / accessible name. */
export const BROWSER_DOWNLOADS_CLEAR_LABEL = 'Clear history';

/** Download button label. */
export const BROWSER_DOWNLOADS_TOGGLE_LABEL = 'Downloads';

/** Counts derived from the current entries (manager-level, all tabs). */
export interface BrowserDownloadCounts {
  total: number;
  downloading: number;
  completed: number;
  failed: number;
}

/** Human status pill text. */
export function downloadStatusLabel(status: BrowserDownloadStatus): string {
  switch (status) {
    case 'downloading':
      return 'Downloading';
    case 'completed':
      return 'Completed';
    case 'failed':
      return 'Failed';
  }
}

/** Count entries by status (for the toolbar badge + sheet summary). */
export function downloadCounts(entries: readonly BrowserDownload[]): BrowserDownloadCounts {
  const counts: BrowserDownloadCounts = { total: 0, downloading: 0, completed: 0, failed: 0 };
  for (const entry of entries) {
    counts.total += 1;
    counts[entry.status] += 1;
  }
  return counts;
}

/** Sheet summary line: e.g. `1 downloading · 2 completed · 1 failed`; zero
 * entries renders `No downloads yet`-free empty text (`0 downloads`). */
export function downloadSummaryLabel(entries: readonly BrowserDownload[]): string {
  const counts = downloadCounts(entries);
  if (counts.total === 0) return '0 downloads';
  const parts: string[] = [];
  if (counts.downloading > 0) parts.push(`${counts.downloading} downloading`);
  if (counts.completed > 0) parts.push(`${counts.completed} completed`);
  if (counts.failed > 0) parts.push(`${counts.failed} failed`);
  return parts.join(' · ');
}

/** Counts summary for the toolbar button's accessible name, e.g.
 * `Downloads, 1 in progress, 2 completed, 1 failed` (no counts → `Downloads`). */
export function downloadToggleLabel(entries: readonly BrowserDownload[]): string {
  const counts = downloadCounts(entries);
  const parts: string[] = [BROWSER_DOWNLOADS_TOGGLE_LABEL];
  if (counts.downloading > 0) parts.push(`${counts.downloading} in progress`);
  if (counts.completed > 0) parts.push(`${counts.completed} completed`);
  if (counts.failed > 0) parts.push(`${counts.failed} failed`);
  return parts.join(', ');
}

/** Display host for a redacted URL (`blob:` unwraps to its origin). Never
 * throws; unknown/invalid values degrade to `unknown`. */
export function downloadSourceLabel(url: string): string {
  const trimmed = url.trim();
  if (trimmed === '') return 'unknown';
  if (trimmed === 'data:[omitted]' || trimmed.startsWith('data:')) return 'data';
  if (trimmed === 'about:blank') return 'about';
  try {
    const inner = trimmed.startsWith('blob:') ? trimmed.slice('blob:'.length) : trimmed;
    const parsed = new URL(inner);
    if (parsed.host) return parsed.host;
    return parsed.protocol.replace(/:$/, '') || 'unknown';
  } catch {
    return 'unknown';
  }
}

/** Single-line, length-bounded display URL (the full redacted URL stays in the
 * element title). Never includes raw/unredacted secrets — callers pass the
 * host-sanitized `entry.url`. */
export function downloadUrlLabel(url: string, maxChars = 96): string {
  const oneLine = url.replace(/[\u0000-\u001f\u007f]+/g, ' ').replace(/\s+/g, ' ').trim();
  if (oneLine.length <= maxChars) return oneLine;
  return `${oneLine.slice(0, Math.max(0, maxChars - 1))}…`;
}

/** Human byte size (`0 B`, `999 B`, `1.5 KB`, `2.3 MB`, `1.0 GB`); `—` when
 * unknown (in-flight/failed entries have no size). */
export function formatDownloadSize(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes) || bytes < 0) return '—';
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const digits = value >= 100 ? 0 : 1;
  return `${value.toFixed(digits)} ${units[unit]}`;
}

/** Compact relative time for an epoch-ms timestamp (`just now`, `12 sec ago`,
 * `3 min ago`, `2 h ago`, `4 d ago`, or a short date after ~30 days). */
export function formatDownloadRelativeTime(timestamp: number, now: number): string {
  if (!Number.isFinite(timestamp) || timestamp <= 0) return 'just now';
  const elapsed = Math.max(0, now - timestamp);
  const seconds = Math.floor(elapsed / 1000);
  if (seconds < 10) return 'just now';
  if (seconds < 60) return `${seconds} sec ago`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} h ago`;
  const days = Math.floor(hours / 24);
  if (days < 30) return `${days} d ago`;
  const date = new Date(timestamp);
  if (Number.isNaN(date.getTime())) return 'a while ago';
  return date.toISOString().slice(0, 10);
}

/** Absolute timestamp tooltip for an entry (`requested_at`). */
export function downloadTimestampTitle(timestamp: number): string {
  const date = new Date(timestamp);
  if (Number.isNaN(date.getTime())) return '';
  return date.toLocaleString();
}

/**
 * Merge one live `browser-download` event into the newest-first list:
 * upsert by id (a finish replaces the downloading entry in place; a new request
 * is prepended), then trim to the history cap by dropping the oldest *finished*
 * entries (in-flight entries are never dropped by the UI, mirroring the host).
 */
export function applyDownloadEvent(
  snapshot: BrowserDownloadsSnapshot,
  entry: BrowserDownload,
): BrowserDownloadsSnapshot {
  const existingIndex = snapshot.entries.findIndex((candidate) => candidate.id === entry.id);
  let entries: BrowserDownload[];
  if (existingIndex >= 0) {
    entries = snapshot.entries.map((candidate, index) =>
      index === existingIndex ? entry : candidate,
    );
  } else {
    entries = [entry, ...snapshot.entries];
  }
  const max = Math.max(1, snapshot.max_entries);
  while (entries.length > max) {
    let dropIndex = -1;
    for (let index = entries.length - 1; index >= 0; index -= 1) {
      if (entries[index].status !== 'downloading') {
        dropIndex = index;
        break;
      }
    }
    if (dropIndex < 0) break;
    entries = [...entries.slice(0, dropIndex), ...entries.slice(dropIndex + 1)];
  }
  return { entries, max_entries: snapshot.max_entries };
}

/** True when the entry has a finished (terminal) status — the Clear history
 * button acts on these only. */
export function isFinishedDownload(entry: BrowserDownload): boolean {
  return entry.status !== 'downloading';
}
