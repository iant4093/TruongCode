import { cleanPromptHistory } from './drafts';
import { QUOTE_CONTEXT_HEADER } from './messageQuotes';

export interface PromptHistorySource {
  entries: readonly string[];
  current: () => boolean;
}

/** Only the existing bounded text history can supply a preview. Do not
 * promote stored command strings or context copied from a quote into a
 * different chat's editor. Ordinary ArrowUp recall stays independent. */
export function searchablePrompts(entries: readonly string[]): string[] {
  return cleanPromptHistory(entries).filter((text) =>
    !text.startsWith('!') && !/^\/[\w-]*(?:\s|$)/u.test(text) &&
    !text.startsWith(QUOTE_CONTEXT_HEADER + '\n'));
}

export interface PromptHit {
  index: number;
  before: string;
  match: string;
  after: string;
}

/** Literal Unicode case-insensitive search. Use source offsets (lowercasing
 * may change the length) and keep a late match visible in a short row. */
export function promptHits(entries: readonly string[], query: string): PromptHit[] {
  const needle = query.trim();
  const search = needle ? new RegExp(needle.replace(/[.*+?^{}$()|[\]\\]/g, '\\$&'), 'iu') : null;
  const hits: PromptHit[] = [];
  entries.forEach((text, index) => {
    const hit = search?.exec(text);
    if (search && !hit) return;
    const start = hit?.index ?? 0;
    const match = hit?.[0] ?? '';
    const end = start + match.length;
    // Keep the beginning, too. Similar endings in different prompts should
    // not all look like the same row after narrowing the results.
    let head = start > 22 ? 10 : 0;
    let from = head ? start - 10 : 0;
    let to = Math.min(text.length, end + 140);
    if (head && /[\uDC00-\uDFFF]/u.test(text[head]!)) head++;
    if (from && /[\uDC00-\uDFFF]/u.test(text[from]!)) from--;
    if (to < text.length && /[\uDC00-\uDFFF]/u.test(text[to]!)) to++;
    hits.push({
      index,
      before: (head ? text.slice(0, head) + '…' : '') + text.slice(from, start),
      match,
      after: text.slice(end, to) + (to < text.length ? '…' : ''),
    });
  });
  return hits;
}
