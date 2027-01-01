import { isLocalHttpHost } from './browser';

/** The terminal owns the rendered cells, active PTY and revision. A single
 * direct focus transfer to the approval button may consume that revision. */
export interface TerminalWebLink {
  id: string;
  workspace: string;
  anchor: HTMLTextAreaElement;
  /** OSC 8 links always require a second, explicit in-app confirmation. */
  encoded?: true;
  current: (buttonFocused: boolean) => boolean;
}

const reserved = new Set([
  'localhost', 'local', 'lan', 'internal', 'private', 'home', 'corp',
  'intranet', 'test', 'invalid', 'example', 'onion', 'arpa',
]);
const aliases = [
  'nip.io', 'sslip.io', 'xip.io', 'lvh.me', 'localhost.direct', 'localtest.me', 'local.gd', 'vcap.me',
];

// Conservative URL-shape checks, not DNS or network isolation. Match the
// native terminal_link policy. The existing shell allowlist is still first.
export function publicTerminalAddress(raw: string): URL | null {
  if (raw.length > 2048 || !/^https:\/\/[a-z0-9.-]+(?:[/?#]|$)/i.test(raw) ||
      /[^\x21-\x7e]|\\/.test(raw)) return null;
  let url: URL;
  try { url = new URL(raw); } catch { return null; }
  const host = url.hostname;
  const parts = host.split('.');
  const tld = parts.at(-1)!;
  if (url.username || url.password || url.port || host.length > 128 ||
      isLocalHttpHost(host) || parts.length < 2 || !/^[a-z]{2,24}$/.test(tld) || reserved.has(tld) ||
      parts.some(part => !/^[a-z0-9-]{1,63}$/.test(part) || part.startsWith('-') || part.endsWith('-') ||
        part.startsWith('xn--') || part === 'localhost') ||
      aliases.some(alias => host === alias || host.endsWith('.' + alias))) return null;
  return url;
}

/** Only an unambiguous documentation path can become an in-app origin.
 * Do not strip parameters or fragments and open a different destination. */
export function terminalBrowserDestination(raw: string): { host: string; url: string } | null {
  const target = publicTerminalAddress(raw);
  if (!target) return null;
  const path = raw.slice(8 + target.hostname.length) || '/';
  if (target.pathname !== path || !/^\/[a-z0-9._~/-]*$/i.test(path) || path.includes('//') ||
      target.href.length > 2048) return null;
  return { host: target.hostname, url: target.href };
}

/** A preview link can change without a file switch, e.g. a rerender,
 * selection, scroll or replaced anchor. Keep the original DOM identity. */
export function previewLinkCurrent(root: HTMLElement, anchor: HTMLAnchorElement): () => boolean {
  const href = anchor.getAttribute('href');
  const label = anchor.textContent;
  const region = root.closest<HTMLElement>('.file-preview-scroll') ?? root;
  return () => {
    if (!href || !root.isConnected || !root.contains(anchor) || !region.contains(root) ||
        anchor.getAttribute('href') !== href || anchor.textContent !== label ||
        anchor.closest('[hidden],[inert],[aria-hidden=true],[data-md-mermaid]') ||
        document.hidden || !document.hasFocus() || document.getSelection()?.isCollapsed === false) return false;
    const style = getComputedStyle(anchor);
    if (style.visibility !== 'visible' || style.display === 'none') return false;
    const viewport = region.getBoundingClientRect();
    return Array.from(anchor.getClientRects()).some(rect => rect.width > 0 && rect.height > 0 &&
      rect.left < viewport.right && rect.right > viewport.left && rect.top < viewport.bottom && rect.bottom > viewport.top);
  };
}
