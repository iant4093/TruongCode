import { normalizeBrowserUrl } from './browser';
import { replyTarget } from './fileNavigation';
import type { TurnView } from './ledger';

export interface TurnSource {
  host: string;
  /** Only clean HTTPS addresses are actionable. No query, fragment or credentials. */
  destination: string | null;
  found: boolean;
  opened: boolean;
}

export const SOURCE_LIMIT = 24;
const TOOL_LIMIT = 256;
const SEARCH_LIMIT = 8;

// The Rust tool emits one bounded, line-sanitized block per search result.
// Never scan arbitrary output, fetched bodies, prose or snippets for links.
function searchUrls(output: string, query: unknown): string[] {
  if (typeof query !== 'string' || query.length > 1_000 || !query.trim() ||
      /[\u0000-\u001f\u007f-\u009f]/u.test(query.trim()) ||
      typeof output !== 'string' || output.length > 24_000) return [];
  const [title, header, ...blocks] = output.split('\n\n', SEARCH_LIMIT + 2);
  if (title !== 'Web search results for "' + query.trim() + '"' ||
      !/^Provider: (?:Exa|Tavily)(?: \(fallback; [^\n]+\))?\nUntrusted web content: [^\n]+$/u.test(header ?? '')) {
    return [];
  }
  const urls: string[] = [];
  for (const [i, block] of blocks.entries()) {
    const [heading, source, ...rest] = block.split('\n');
    if (!heading.startsWith((i + 1) + '. ') || !source?.startsWith('URL: ')) continue;
    if (rest[0]?.startsWith('Published: ')) rest.shift();
    if (rest[0]?.startsWith('Snippet: ')) rest.shift();
    if (!rest.length) urls.push(source.slice(5));
  }
  return urls;
}

function page(raw: unknown) {
  if (typeof raw !== 'string' || raw.length > 4096 || /\s|\\/u.test(raw)) return null;
  const authority = /^https?:\/\/([^/?#]+)/i.exec(raw)?.[1];
  // URL() normalizes away even an empty userinfo delimiter.
  if (!authority || /[@%]/.test(authority)) return null;
  const parsed = replyTarget(raw, '');
  if (parsed?.kind !== 'external') return null;
  const url = new URL(parsed.url);
  if (!url.hostname || url.host.length > 260) return null;
  url.hash = '';
  const path = url.pathname.replace(/\/+$/, '');
  // Only the ephemeral deduplication key includes the query. Never pass it
  // back to React, the browser, a tooltip, persistent settings or a logger.
  const key = url.host.replace(/^www\./, '') + path + url.search;
  const candidate = url.protocol === 'https:' && !url.href.includes('?') &&
    !/[;=@]|%(?:23|25|26|3[bdf]|40)/i.test(path) ? normalizeBrowserUrl(url.href) : null;
  return { key, host: url.host, destination: candidate?.ok ? candidate.url : null };
}

/** One visible turn only. Live and reloaded rows share the ledger projection. */
export function turnSources(turn: Pick<TurnView, 'status' | 'request' | 'tools'>) {
  const pages = new Map<string, TurnSource>();
  if (turn.status !== 'completed' || !turn.request) return { pages: [], limited: false };
  let limited = turn.tools.length > TOOL_LIMIT;
  for (const tool of turn.tools.slice(0, TOOL_LIMIT)) {
    if (tool.status !== 'completed' || tool.isError || !tool.messageId || !tool.callId ||
        (tool.name !== 'webfetch' && tool.name !== 'websearch')) continue;
    const args = tool.arguments;
    if (!args || typeof args !== 'object' || Array.isArray(args)) continue;
    const opened = tool.name === 'webfetch';
    const fields = args as Record<string, unknown>;
    const urls = opened ? [fields.url] : searchUrls(tool.output, fields.query);
    for (const raw of urls) {
      const target = page(raw);
      if (!target) continue;
      const current = pages.get(target.key);
      if (current) {
        if (opened && !current.opened) {
          // Prefer the address actually fetched when site aliases coincide.
          current.host = target.host;
          current.destination = target.destination;
        }
        current.opened ||= opened;
        current.found ||= !opened;
      } else if (pages.size < SOURCE_LIMIT) {
        pages.set(target.key, {
          host: target.host, destination: target.destination, found: !opened, opened,
        });
      } else {
        limited = true;
      }
    }
  }
  return { pages: Array.from(pages.values()), limited };
}
