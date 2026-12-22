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
export async function copyToClipboard(value: string, stillCurrent?: () => boolean): Promise<boolean> {
  if (stillCurrent && !stillCurrent()) return false;
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(value);
      return true;
    }
  } catch {
    // Clipboard permission denied — fall through to the selection fallback.
  }
  // A rejected async write may outlive the document that requested it.
  if (typeof document === 'undefined' || (stillCurrent && !stillCurrent())) return false;
  let area: HTMLTextAreaElement | undefined;
  try {
    area = document.createElement('textarea');
    area.value = value;
    area.setAttribute('readonly', '');
    area.style.position = 'fixed';
    area.style.top = '-1000px';
    area.style.opacity = '0';
    document.body.appendChild(area);
    area.select();
    return (!stillCurrent || stillCurrent()) && document.execCommand('copy');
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
export async function readClipboardText(): Promise<string | null> {
  if (isTauri()) {
    try {
      const text = await invoke<string>('read_clipboard_text');
      if (typeof text === 'string') return text;
    } catch {
      // Older host / restricted mock: fall through to the WebView API.
    }
  }
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.readText) {
      const text = await navigator.clipboard.readText();
      return typeof text === 'string' ? text : null;
    }
  } catch {
    // Permission denied or unavailable.
  }
  return null;
}
