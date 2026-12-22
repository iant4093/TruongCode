import type { BrowserState } from '../contract';
import { externalBrowserUrl } from './browser';

export const BROWSER_SUGGESTION_CHANGED = 'That tab changed. Choose it again.';

export interface BrowserSuggestion {
  tabId: string;
  position: number;
  origin: string;
  sequence: number;
}

// Suggest open sites only. Paths, titles, credentials and arbitrary search
// terms must never participate in ranking, completion or accessible labels.
function query(value: string): ((url: URL) => number) | null {
  if (value.length < 2 || value.length > 320 || /[\s\\@?#]/.test(value)) return null;
  if (/^:[1-9]\d{0,4}$/.test(value) && Number(value.slice(1)) <= 65535) {
    const port = value.slice(1);
    return (url) => {
      if (!/^(?:localhost|127(?:\.\d+){3}|\[::1\])$/.test(url.hostname)) return -1;
      return url.port === port ? 0 : url.port.startsWith(port) ? 1 : -1;
    };
  }
  const match = /^(?:(https?):\/\/)?([a-z\d][a-z\d.-]*|\[[a-f\d:.]+\])(?::(\d{0,5}))?$/i.exec(value);
  if (!match || match[2].length < 2) return null;
  const scheme = match[1]?.toLowerCase();
  const host = match[2].toLowerCase();
  const port = match[3];
  return (url) => {
    if (scheme && url.protocol !== scheme + ':') return -1;
    if (port !== undefined && (!url.port || !url.port.startsWith(port))) return -1;
    if (url.hostname === host) return port === undefined || port === url.port ? 0 : 1;
    if (url.hostname.startsWith(host)) return 1;
    return url.hostname.includes('.' + host) ? 2 : -1;
  };
}

export function browserSuggestions(page: BrowserState, value: string): BrowserSuggestion[] {
  const { sequence } = page;
  if (!page.active_tab_id || page.navigation == null || !sequence || !Number.isSafeInteger(sequence) || sequence < 1) return [];
  const score = query(value);
  if (!score) return [];
  const entries: Array<{ rank: number; item: BrowserSuggestion }> = [];
  for (const [index, tab] of page.tabs.entries()) {
    if (!tab.id || tab.active || tab.id === page.active_tab_id || tab.loading || !tab.page_open || /[\u0000-\u001f\u007f-\u009f]/.test(tab.url) ||
        !/^https?:\/\/[^/?#@\s\\]+(?:[/?#]|$)/i.test(tab.url)) continue;
    const address = externalBrowserUrl(tab.url);
    if (!address) continue;
    const url = new URL(address);
    const rank = score(url);
    if (rank >= 0 && url.origin.length <= 320) {
      entries.push({ rank, item: { tabId: tab.id, position: index + 1, origin: url.origin, sequence } });
    }
  }
  return entries.sort((a, b) => a.rank - b.rank).slice(0, 5).map(({ item }) => item);
}

export function sameSuggestion(a: BrowserSuggestion, b: BrowserSuggestion): boolean {
  return a.tabId === b.tabId && a.origin === b.origin && a.position === b.position;
}
