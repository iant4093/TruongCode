import { replyTarget } from './fileNavigation';
import { sanitizeNotificationText } from './notifications';
import { oversizedPrompt, promptPreview } from './promptLayout';
import { sessionMentions, tokenizeSessionMentions, type SessionTextSegment } from './sessionMentions';

export interface PromptLink {
  kind: 'web';
  raw: string;
  url: string;
  start: number;
}

export const PROMPT_LINK_LIMIT = 20;
const MAX_URL = 4096;
const MAX_CANDIDATES = 128;
const DIRECTION = /\p{Bidi_Control}/u;
const PRIVATE = /(?:[/?&#;](?:[\w.-]*[-_.])?(?:key|(?:access|refresh|auth|id)?token|password|passwd|(?:client)?secret|credentials?|signature|sig|session(?:id)?|authorization|auth|api[-_]?key|code|jwt)[=:/]|(?:^|[^a-z0-9])(?:ghp_|github_pat_|xox[baprs]-|bearer[ +]))/i;

// Keep the literal label. Never expose a second, hidden spelling of the
// authority via userinfo, encoded hosts, short numeric IPs or URL repair.
function destination(raw: string): string | null {
  if (raw.length > MAX_URL || /[\\\p{Default_Ignorable_Code_Point}]|%25/iu.test(raw)) return null;
  const authority = /^https?:\/\/([^/?#]+)/i.exec(raw)?.[1];
  if (!authority || authority.length > 260 || !/^[a-z0-9.:[\]_-]+$/i.test(authority)) return null;
  const link = replyTarget(raw, '');
  if (link?.kind !== 'external') return null;
  const url = new URL(link.url);
  if (!url.hostname.startsWith('[') && url.hostname.split('.').some(part =>
    !/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(part))) return null;
  const host = authority.toLowerCase();
  const port = url.protocol === 'https:' ? ':443' : ':80';
  if (host !== url.host && (url.port || host !== url.host + port)) return null;
  // replyTarget already verified the escapes and rejected control characters.
  const decoded = decodeURIComponent(raw);
  if (/\p{Default_Ignorable_Code_Point}/u.test(decoded) || PRIVATE.test(decoded) ||
      /\/\.{1,2}(?:\/|$)/.test(decoded.split(/[?#]/, 1)[0]) ||
      sanitizeNotificationText(decoded, '', decoded.length) !== decoded.replace(/\s+/g, ' ').trim()) return null;
  return link.url;
}

function proseEnd(raw: string) {
  let round = 0;
  let square = 0;
  let brace = 0;
  for (const ch of raw) {
    if (ch === '(') round++;
    if (ch === ')') round--;
    if (ch === '[') square++;
    if (ch === ']') square--;
    if (ch === '{') brace++;
    if (ch === '}') brace--;
  }
  let end = raw.length;
  while (end) {
    const ch = raw[end - 1];
    if (ch === ')' && round < 0) round++;
    else if (ch === ']' && square < 0) square++;
    else if (ch === '}' && brace < 0) brace++;
    else if (!'.,;:!?'.includes(ch)) break;
    end--;
  }
  return end;
}

function boundary(text: string, at: number) {
  // Do not hyperlink a suffix in another scheme, assignment or path.
  while (at && /[<([{'"«‘“「『]/u.test(text[at - 1])) at--;
  return at === 0 || /\s/u.test(text[at - 1]);
}

type Segment = SessionTextSegment | PromptLink;

/** No Markdown interpretation. The ranges stay in UTF-16 offsets in the
 * exact prompt. Session tokens keep precedence even inside a candidate. */
export function promptSegments(text: string, links: boolean): Segment[] {
  if (!links || oversizedPrompt(text)) return tokenizeSessionMentions(text);
  return withLinks(text, text, text);
}

/** The first layout chunk, expanded prompt and collapsed prefix share
 * offsets. Never scan the rest of an oversized message for URLs. */
export function displayedPromptSegments(text: string, original?: string): Segment[] {
  if (!original || !oversizedPrompt(original)) return promptSegments(text, text === original);
  const prefix = promptPreview(original);
  if (!text.startsWith(prefix) || text.length > original.length) return tokenizeSessionMentions(text);
  return withLinks(text, prefix, original);
}

/** Check the exact URL against the raw request again at activation. */
export function ownsPromptLink(original: string, link: PromptLink) {
  const prefix = promptPreview(original);
  return withLinks(prefix, prefix, original).some(item => item.kind === 'web' &&
    item.start === link.start && item.raw === link.raw && item.url === link.url);
}

function withLinks(text: string, scan: string, original: string): Segment[] {
  if (!/https?:\/\//i.test(scan) || DIRECTION.test(scan)) return tokenizeSessionMentions(text);
  const sessions = sessionMentions(text);
  const ranges: { start: number; end: number; item: Segment }[] = sessions.map(({ start, end, raw, id }) =>
    ({ start, end, item: { kind: 'session', raw, id } }));
  const urls = /https?:\/\/[^\s<>"'\x60«»‹›—‘-‟…、。〈-】〔-〟﹐-﹫！-／：-＠［-｀｛-･]+/giu;
  let attempts = 0;
  let count = 0;
  for (const match of scan.matchAll(urls)) {
    if (++attempts > MAX_CANDIDATES || count === PROMPT_LINK_LIMIT) break;
    const start = match.index;
    if (match[0].length > MAX_URL || !boundary(text, start)) continue;
    const stop = start + match[0].length;
    // A layout cut is not punctuation. Inspect the next two original
    // characters even when they fall just outside the rendered prefix.
    if (stop === scan.length && stop < original.length && !/\s/u.test(original[stop])) continue;
    // A Unicode dot or quote inside a hostname can look like a normal
    // separator or hide a userinfo delimiter. Never activate a prefix.
    if (stop + 1 < original.length && !/\s/u.test(original[stop]) && /^https?:\/\/[^/?#]+$/i.test(match[0]) &&
        /[a-z0-9@/%_-]/i.test(original[stop + 1])) continue;
    if (stop + 1 < original.length && /[<>"'\x60]/.test(original[stop]) &&
        !/[\s.,;:!?)\]}]/.test(original[stop + 1])) continue;
    const raw = match[0].slice(0, proseEnd(match[0]));
    const end = start + raw.length;
    if (sessions.some(session => start < session.end && end > session.start)) continue;
    const url = destination(raw);
    if (!url) continue;
    ranges.push({ start, end, item: { kind: 'web', raw, url, start } });
    count++;
  }
  const segments: Segment[] = [];
  let cursor = 0;
  for (const { start, end, item } of ranges.sort((a, b) => a.start - b.start)) {
    if (cursor < start) segments.push({ kind: 'text', text: text.slice(cursor, start) });
    segments.push(item);
    cursor = end;
  }
  if (cursor < text.length) segments.push({ kind: 'text', text: text.slice(cursor) });
  return segments;
}
