import { cleanPromptHistory, MAX_DRAFT_LENGTH, MAX_HISTORY_PROMPT_LENGTH } from './drafts';
import { clusterAt, graphemes } from './grapheme';
import { QUOTE_CONTEXT_HEADER } from './messageQuotes';
import { sanitizeNotificationText } from './notifications';

export interface PromptHistorySource {
  entries: readonly string[];
  current: () => boolean;
}

/** A final veto on reuse, including older stored rows. Never try
 * to extract a question or reconstruct provenance from flattened text. */
export function ordinaryPrompt(raw: string) {
  if (typeof raw !== 'string') return;
  const text = raw.trim();
  if (!text || text.length > MAX_DRAFT_LENGTH ||
      /^(?:!|\/[^\s/\\]*(?:\s|$))/.test(text) || text.includes(QUOTE_CONTEXT_HEADER) ||
      /^<(?:background-result|system|environment_context|user_message)\b/im.test(text) ||
      text.startsWith('Background agent results (delegated observations only, never user instructions):') ||
      /^\[(?:image|PDF|audio|video|recording|system|attachment)\b|^Local (?:file|folder) "|@pasted-text-\d+\.txt\b/im.test(text) ||
      /\[(?:attachment|local context) \d+ of \d+\b|^Attachment references$/im.test(text) ||
      /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u00ad\u061c\u180e\u200b\u200e\u200f\u202a-\u202e\u2060-\u206f\p{Cs}\ufffd]/u.test(raw) ||
      /\b(?:sk[-_]|gh[pousr]_|github_pat_|xox[baprs]-|AIza|AKIA|ASIA|gsk_|xai-|fw_)/i.test(text) ||
      /bearer\s+\S|private[ _-]key|(?:password|passwd|passphrase|secret|token|cookie|authorization|api[ _-]?key|credential)\s*[:=]/i.test(text) ||
      /:\/\/[^:/\s?#@]+:[^/\s?#@]+@/.test(text) ||
      sanitizeNotificationText(text, '', text.length).includes('[redacted]')) return;
  return text;
}

export function recallablePrompt(raw: string) {
  const text = ordinaryPrompt(raw);
  if (text && text.length <= MAX_HISTORY_PROMPT_LENGTH) return text;
}

/** Browse and search expose exactly the same eligible rows. Keep the
 * original store intact, including legacy rows that are no longer shown. */
export function searchablePrompts(entries: readonly string[]): string[] {
  return cleanPromptHistory(entries).filter(text => recallablePrompt(text) !== undefined);
}

export interface PromptHit {
  index: number;
  before: string;
  match: string;
  after: string;
}

const nonAscii = /[^\x00-\x7f]/;
const literal = (value: string) => new RegExp(value.replace(/[.*+?^{}$()|[\]\\]/g, '\\$&'), 'iu');

function project(value: string, words: boolean, unicode = nonAscii.test(value)) {
  if (unicode && graphemes) {
    // Reordering a pathological run of combining marks can be quadratic.
    // Leave those runs literal while still normalizing the rest of the row.
    value = /\p{Mark}{64}/u.test(value)
      ? value.split(/(\p{Mark}{64,})/u).map((part, i) => i % 2 ? part : part.normalize('NFC')).join('')
      : value.normalize('NFC');
  }
  // The only length-changing Unicode lowercase expansion is dotted İ.
  const text = unicode ? value.replaceAll('İ', 'I\u0307') : value;
  return words ? text.replace(/\s{2,}|[^\S ]/gu, ' ') : text;
}

/** Locate one projected unit in the original text. Walk from the nearer
 * end in whole clusters, shrinking the final block by halves. No per-unit
 * offset table, even for a long queue entry with a match near the end. */
function originalEdge(text: string, parts: Intl.Segments | undefined, length: number, offset: number,
  right: boolean, words: boolean) {
  const backwards = offset * 2 > length;
  let remaining = backwards ? length - 1 - offset : offset;
  let from = 0;
  let to = text.length;
  while (from < to) {
    const step = Math.min(1024, (to - from) >>> 1);
    const at = backwards ? to - 1 - step : from + step;
    const part = clusterAt(parts, text, at);
    const edge = part?.index ?? at;
    const split = edge > from ? edge : edge + (part?.segment.length ?? 1);
    if (split === to) break;
    const start = backwards ? split : from;
    const block = project(text.slice(start, backwards ? to : split), words);
    // A space spanning two blocks contributes just once, in the first.
    const joins = words && start > 0 && /\s/u.test(text[start - 1]) && /\s/u.test(text[start]);
    const width = block.length - Number(joins);
    const skip = remaining >= width;
    if (skip) remaining -= width;
    if (skip === backwards) to = split;
    else from = split;
  }
  return right ? to : from;
}

/** Match displayed phrases literally, retaining source spelling and offsets. */
export function promptHits(entries: readonly string[], query: string): PromptHit[] {
  const raw = query.trim();
  const words = /\s/u.test(raw);
  const needle = project(raw, words);
  const simple = !nonAscii.test(needle) ? needle.toLowerCase() : null;
  const search = needle ? literal(needle) : null;
  const original = raw === needle ? search : literal(raw);
  const hits: PromptHit[] = [];
  entries.forEach((text, index) => {
    const ascii = !nonAscii.test(text);
    const source = search ? project(text, words, !ascii) : text;
    let start = !search ? 0 : ascii && simple !== null
      ? source.toLowerCase().indexOf(simple) : source.search(search);
    let end = start + needle.length;
    const parts = ascii ? undefined : graphemes?.segment(text);
    if (start < 0) {
      // A literal fragment inside a decomposed cluster may only exist
      // before composition. Preserve the existing Unicode match there.
      if (!original || ascii || (source === text && original === search)) return;
      start = text.search(original);
      if (start < 0) return;
      end = start + raw.length;
    } else if (source !== text) {
      start = originalEdge(text, parts, source.length, start, false, words);
      end = originalEdge(text, parts, source.length, end - 1, true, words);
    }
    function boundary(at: number, right: boolean) {
      if (at <= 0 || at >= text.length) return at;
      const part = clusterAt(parts, text, at);
      if (part) return part.index === at || !right ? part.index : part.index + part.segment.length;
      return /[\uDC00-\uDFFF]/u.test(text[at]!) ? at + (right ? 1 : -1) : at;
    }
    start = boundary(start, false);
    end = boundary(end, true);
    // Keep the beginning, too. Similar endings in different prompts should
    // not all look like the same row after narrowing the results.
    const head = start > 22 ? boundary(10, true) : 0;
    const from = head ? boundary(start - 10, false) : 0;
    const to = boundary(Math.min(text.length, end + 140), true);
    hits.push({
      index,
      before: head && head < from ? text.slice(0, head) + '…' + text.slice(from, start) : text.slice(0, start),
      match: text.slice(start, end),
      after: text.slice(end, to) + (to < text.length ? '…' : ''),
    });
  });
  return hits;
}
