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
  BrowserState,
} from '../contract';

/** Empty-state title (exact copy asserted by DOM tests). */
export const BROWSER_DOWNLOADS_EMPTY_TITLE = 'No downloads yet.';

/** Empty-state hint: where managed downloads go. */
export const BROWSER_DOWNLOADS_EMPTY_COPY =
  'Files a page downloads are saved to Downloads/TruongCode with a safe name. They will show up here.';

/** Sheet footnote: untrusted-data warning + where Open/Reveal go. */
export const BROWSER_DOWNLOADS_FOOTNOTE =
  'Default folder ~/Downloads/TruongCode. Downloaded files are untrusted. Nothing is opened automatically.';

/** Notice after Clear history succeeds (files are never deleted). */
export const BROWSER_DOWNLOADS_CLEARED_NOTICE =
  'Download history cleared. Files stay in Downloads/TruongCode.';

export function downloadCopy(windows: boolean, mac: boolean) {
  return {
    manager: windows ? 'File Explorer' : mac ? 'Finder' : 'the file manager',
    empty: windows
      ? 'Files a page downloads are saved with a safe name in your TruongCode downloads folder.'
      : BROWSER_DOWNLOADS_EMPTY_COPY,
    footnote: windows
      ? 'Downloaded files are untrusted. Nothing is opened automatically. Use Reveal to inspect files in File Explorer.'
      : BROWSER_DOWNLOADS_FOOTNOTE,
    stays: windows ? 'Files stay in your TruongCode downloads folder.' : 'Files stay in Downloads/TruongCode.',
    cleared: windows ? 'Download history cleared. Files stay in your TruongCode downloads folder.' : BROWSER_DOWNLOADS_CLEARED_NOTICE,
  };
}

/** Mirror the native Windows preview formats defensively. A name is never
 * sufficient authorization, even if a stale or malformed event claims it is. */
const WINDOWS_PREVIEW = /\.(?:txt|md|json|pdf|png|jpe?g|gif|webp|bmp|wav|mp3|m4a|mp4|mov|webm|ogg|flac)$/i;

export function downloadActionReasons(entry: BrowserDownload, windows: boolean) {
  const blocked = (reason: string) => ({ open: reason, reveal: reason });
  if (entry.status === 'downloading') return blocked('Wait for the download to finish first.');
  if (entry.status === 'failed') return blocked('This download failed, so there is no file to open.');
  if (entry.status !== 'completed' || typeof entry.id !== 'string' || !/^dl_[\w-]+$/.test(entry.id) ||
      typeof entry.filename !== 'string' || !entry.filename.trim() ||
      /[<>:"/\\|?*\p{Cc}\p{Cf}]/u.test(entry.filename) || /[. ]$/.test(entry.filename) ||
      !Number.isSafeInteger(entry.finished_at) || !Number.isSafeInteger(entry.size_bytes) ||
      (entry.size_bytes ?? -1) < 0 || entry.error !== null ||
      (hasRevision(entry) && !validRevision(entry))) {
    return blocked('This download could not be verified. Refresh the list before trying again.');
  }
  if (windows && !WINDOWS_PREVIEW.test(entry.filename)) {
    return { open: 'This file type can only be revealed in File Explorer.', reveal: '' };
  }
  if (entry.open_allowed !== true) {
    return { open: 'Open is unavailable for this file. Use Reveal to inspect it.', reveal: '' };
  }
  return { open: '', reveal: '' };
}

/** Clear button label / accessible name. */
export const BROWSER_DOWNLOADS_CLEAR_LABEL = 'Clear history';

/** Download button label. */
export const BROWSER_DOWNLOADS_TOGGLE_LABEL = 'Downloads';

/** Tab captions can move, repeat, or survive a closed tab. A scoped view
 * needs exactly one live owner and never treats a missing ID as 'All'. */
export function activeDownloadTab(browser: Pick<BrowserState, 'active_tab_id' | 'tabs'>): string | null {
  const id = browser.active_tab_id;
  if (typeof id !== 'string' || !id.trim()) return null;
  const candidates = browser.tabs.filter((tab) => tab.active || tab.id === id);
  return candidates.length === 1 && candidates[0].active && candidates[0].id === id ? id : null;
}

export function downloadsForTab(entries: BrowserDownload[], id: string | null): BrowserDownload[] {
  return id ? entries.filter((entry) => entry.tab_id === id) : [];
}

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

function hasRevision(entry: BrowserDownload): boolean {
  return entry.sequence !== undefined || entry.requested_sequence !== undefined;
}

function validRevision(entry: BrowserDownload): entry is BrowserDownload & { sequence: number; requested_sequence: number } {
  const { sequence, requested_sequence: requested } = entry;
  return typeof sequence === 'number' && Number.isSafeInteger(sequence) &&
    typeof requested === 'number' && Number.isSafeInteger(requested) && requested > 0 &&
    (entry.status === 'downloading' ? sequence === requested : sequence > requested);
}

/** A complete read/clear subsumes events through its revision, including
 * entries no longer retained. Preserve newer events received during IPC.
 * Earlier hosts lack revisions and use the caller's existing request guard. */
export function applyDownloadSnapshot(
  current: BrowserDownloadsSnapshot,
  next: BrowserDownloadsSnapshot,
): BrowserDownloadsSnapshot {
  const revision = next.sequence;
  if (revision === undefined) {
    return current.sequence === undefined && !current.entries.some(hasRevision) &&
      !next.entries.some(hasRevision) ? next : current;
  }
  if (!Number.isSafeInteger(revision) || revision < 0 || revision <= (current.sequence ?? -1) ||
      next.entries.some((row) => !validRevision(row) || row.sequence > revision)) return current;
  return current.entries
    .filter((row) => (row.sequence ?? 0) > revision)
    .sort((a, b) => (a.sequence ?? 0) - (b.sequence ?? 0))
    .reduce(applyDownloadEvent, next);
}

/** Events for separate downloads can arrive out of order. Only a full
 * snapshot can advance the global barrier. A terminal row never reopens. */
export function applyDownloadEvent(
  snapshot: BrowserDownloadsSnapshot,
  entry: BrowserDownload,
): BrowserDownloadsSnapshot {
  const existing = snapshot.entries.find((row) => row.id === entry.id);
  if (existing && existing.status !== 'downloading') return snapshot;
  if (hasRevision(entry)) {
    if (!validRevision(entry) || entry.sequence <= (snapshot.sequence ?? 0) ||
        (existing && (entry.sequence <= (existing.sequence ?? 0) ||
          entry.requested_sequence !== existing.requested_sequence))) return snapshot;
  } else if (snapshot.sequence !== undefined || snapshot.entries.some(hasRevision)) {
    return snapshot;
  }
  let entries = existing
    ? snapshot.entries.map((row) => row === existing ? entry : row)
    : [entry, ...snapshot.entries];
  if (!existing && entry.requested_sequence !== undefined) {
    entries.sort((a, b) => (b.requested_sequence ?? 0) - (a.requested_sequence ?? 0));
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
  return entries.includes(entry) ? { ...snapshot, entries } : snapshot;
}

/** True when the entry has a finished (terminal) status — the Clear history
 * button acts on these only. */
export function isFinishedDownload(entry: BrowserDownload): boolean {
  return entry.status !== 'downloading';
}
