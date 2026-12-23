// Clipboard helpers shared by the Markdown code-block copy buttons, the
// response-level Copy action and the T27 right-click Cut/Copy/Paste menus.
// Kept DOM-only (no React) so every caller uses the same fallbacks.
import { invoke } from '@tauri-apps/api/core';
import { isTauri } from './tauri';

/**
 * Copy `value` to the system clipboard. Prefers the async Clipboard API and
 * falls back to a hidden textarea + `document.execCommand('copy')` when the
 * API is unavailable or rejected (for example a restricted WebView or a
 * non-secure preview context). Resolves `true` when the text was copied.
 */
export async function copyToClipboard(
  value: string,
  stillCurrent?: (fallback?: HTMLTextAreaElement) => boolean,
  source?: HTMLElement,
  options?: { exact: boolean },
): Promise<boolean> {
  if (stillCurrent && !stillCurrent()) return false;
  // A failed write can complete after the user has already moved away
  // from the initiating control, even if it later regains focus.
  const host = source?.ownerDocument.defaultView;
  let left = false;
  const blur = () => { left = true; };
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
      source?.addEventListener('blur', blur);
      host?.addEventListener('blur', blur);
      await navigator.clipboard.writeText(value);
      return true;
    }
  } catch {
    if (left) return false;
  } finally {
    source?.removeEventListener('blur', blur);
    host?.removeEventListener('blur', blur);
  }
  // A rejected async write may outlive the document that requested it.
  if (typeof document === 'undefined' || (stillCurrent && !stillCurrent())) return false;
  let area: HTMLTextAreaElement | undefined;
  try {
    area = document.createElement('textarea');
    area.value = value;
    // A textarea normalizes CRLF and bare CR. A complete source copy
    // must fail before changing focus if it cannot preserve the text.
    if (options?.exact && area.value !== value) return false;
    area.setAttribute('readonly', '');
    area.style.position = 'fixed';
    area.style.top = '-1000px';
    area.style.opacity = '0';
    document.body.appendChild(area);
    if (source) area.focus({ preventScroll: true });
    area.select();
    // Selecting the fallback can move focus. Let the guard recognize this
    // exact temporary textarea, then restore only if no one else took focus.
    try {
      if (options?.exact && (area.value !== value || area.selectionStart !== 0 ||
          area.selectionEnd !== value.length || document.activeElement !== area)) return false;
      return (!stillCurrent || stillCurrent(area)) && document.execCommand('copy');
    } finally {
      if (source?.isConnected && document.activeElement === area && stillCurrent?.(area)) {
        source.focus({ preventScroll: true });
      }
    }
  } catch {
    return false;
  } finally {
    area?.remove();
  }
}

/**
 * Read the system clipboard as text for an explicit Paste action.
 *
 * Inside Tauri this goes through the host command `read_clipboard_text` first
 * (`pbpaste` / PowerShell / `xclip` / `wl-paste`): WKWebView rejects
 * `navigator.clipboard.readText()` for frontend JS. Plain browser preview —
 * and any host where the command is unavailable — falls back to the async
 * Clipboard API. Resolves `null` when neither can read (permission denied,
 * unsupported platform); the clipboard text is never logged. Call this only
 * from an explicit Paste click/shortcut, never speculatively on load or on
 * menu open.
 */
export async function readClipboardText(stillCurrent?: () => boolean): Promise<string | null> {
  if (stillCurrent && !stillCurrent()) return null;
  if (isTauri()) {
    try {
      const text = await invoke<string>('read_clipboard_text');
      if (typeof text === 'string') return !stillCurrent || stillCurrent() ? text : null;
    } catch {
      // Older host / restricted mock: fall through to the WebView API.
    }
  }
  // A failed native read may resolve after another editor has taken focus.
  if (stillCurrent && !stillCurrent()) return null;
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.readText) {
      const text = await navigator.clipboard.readText();
      return typeof text === 'string' && (!stillCurrent || stillCurrent()) ? text : null;
    }
  } catch {
    // Permission denied or unavailable.
  }
  return null;
}
