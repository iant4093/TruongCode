// Clipboard helper shared by the Markdown code-block copy buttons and the
// response-level Copy action. Kept DOM-only (no React) so both components use
// the same permissions fallback.

/**
 * Copy `value` to the system clipboard. Prefers the async Clipboard API and
 * falls back to a hidden textarea + `document.execCommand('copy')` when the
 * API is unavailable or rejected (for example a restricted WebView or a
 * non-secure preview context). Resolves `true` when the text was copied.
 */
export async function copyToClipboard(value: string): Promise<boolean> {
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(value);
      return true;
    }
  } catch {
    // Clipboard permission denied — fall through to the selection fallback.
  }
  if (typeof document === 'undefined') return false;
  try {
    const area = document.createElement('textarea');
    area.value = value;
    area.setAttribute('readonly', '');
    area.style.position = 'fixed';
    area.style.top = '-1000px';
    area.style.opacity = '0';
    document.body.appendChild(area);
    area.select();
    const ok = document.execCommand('copy');
    area.remove();
    return ok;
  } catch {
    return false;
  }
}
