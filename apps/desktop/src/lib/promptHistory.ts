import { cleanPromptHistory, MAX_DRAFT_LENGTH, MAX_HISTORY_PROMPT_LENGTH } from './drafts';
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
