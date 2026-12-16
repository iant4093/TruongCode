// T88 — pure helpers for the Browser Diagnostics **HAR 1.2 export** actions.
//
// No DOM/Tauri here: filename derivation, inline status copy and error wording
// are unit-tested; the native save dialog, host-side HAR builder and atomic
// write live in `contract.ts` / `browser_har.rs`. Captured page data is
// UNTRUSTED, so the default filename is derived from the page title with the
// same filesystem-hostile character stripping as the session export (T20).

/** Longest title stem kept in a default HAR export filename (code points). */
export const HAR_EXPORT_NAME_MAX_CHARS = 60;

/** Windows device names cannot be used as a file name (even with an extension). */
const WINDOWS_RESERVED_STEM = /^(con|prn|aux|nul|com[1-9]|lpt[1-9])$/i;

/** Fallback stem when the page has no usable title. */
export const HAR_EXPORT_FALLBACK_STEM = 'browser-network';

/**
 * Deterministic, filesystem-safe default filename for a tab's HAR export:
 * `<sanitized-title>.har`. Path separators, control characters and characters
 * Windows/macOS reject (`\ / : * ? " < > |`) become spaces, `..` runs are
 * neutralized, whitespace collapses, leading/trailing dots/spaces are trimmed,
 * the stem is capped at 60 code points and reserved device names are prefixed.
 * Empty/unsafe titles fall back to `browser-network.har`.
 */
export function harExportFilename(title: string): string {
  const cleaned = title
    .normalize('NFC')
    .replace(/[\u0000-\u001f\u007f]/g, ' ')
    .replace(/[\\/:*?"<>|]/g, ' ')
    .replace(/\.{2,}/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
    .replace(/^[.\s]+|[.\s]+$/g, '');
  const capped = Array.from(cleaned)
    .slice(0, HAR_EXPORT_NAME_MAX_CHARS)
    .join('')
    .replace(/[.\s]+$/g, '');
  const stem = capped.length > 0 ? capped : HAR_EXPORT_FALLBACK_STEM;
  const safeStem = WINDOWS_RESERVED_STEM.test(stem) ? `browser-${stem}` : stem;
  return `${safeStem}.har`;
}

/** Final path segment for `/`- or `\`-separated paths (display in the notice). */
export function harExportBasename(path: string): string {
  const parts = path.split(/[\\/]/).filter((part) => part.length > 0);
  return parts.length > 0 ? (parts[parts.length - 1] as string) : path;
}

/** Inline success notice after the host confirms the written `.har` path. */
export function harExportSavedNotice(savedPath: string): string {
  return `HAR exported: ${harExportBasename(savedPath)}`;
}

/** Inline notice after the HAR JSON was copied to the clipboard. */
export const HAR_COPIED_NOTICE = 'HAR copied to clipboard.';

/** Inline notice when Copy HAR could not reach the clipboard. */
export const HAR_COPY_FAILED_NOTICE =
  'Could not copy HAR to the clipboard. Try again, or use Export HAR instead.';

/** Inline notice when there is nothing to export yet (no captured requests or
 * WebSocket connections). */
export const HAR_EMPTY_NOTICE = 'No network activity to export yet.';

/** Inline error prefix for a failed Export HAR (save dialog / host write). */
export function harExportErrorNotice(detail: string): string {
  const clean = detail.trim();
  return clean.length > 0 ? `Could not export HAR: ${clean}` : 'Could not export HAR.';
}

/** Inline error prefix for a failed Copy HAR (host build / clipboard). */
export function harCopyErrorNotice(detail: string): string {
  const clean = detail.trim();
  return clean.length > 0 ? `Could not copy HAR: ${clean}` : 'Could not copy HAR.';
}

/** Tooltip for the disabled Export/Copy buttons when no requests are captured. */
export const HAR_EMPTY_TITLE = 'No network activity to export yet.';

/** Security copy shown in the Diagnostics footnote (bodies are best-effort). */
export const BROWSER_DIAG_BODY_FOOTNOTE =
  'Response bodies are optional text-like snippets only (max 2,000 chars / 2 KiB); redaction is best-effort and may miss secrets — treat them as untrusted and do not share blindly.';

/** T94 security copy for the Diagnostics footnote: WebSocket metadata only. */
export const BROWSER_DIAG_WS_FOOTNOTE =
  'WebSocket connections show counts/bytes only; no message payloads are stored.';
