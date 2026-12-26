import { replyTarget } from './fileNavigation';
import { sanitizeNotificationText } from './notifications';
import { oversizedPrompt } from './promptLayout';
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
  if (!links || oversizedPrompt(text) || !/https?:\/\//i.test(text) || DIRECTION.test(text)) {
    return tokenizeSessionMentions(text);
  }
  const sessions = sessionMentions(text);
  const ranges: { start: number; end: number; item: Segment }[] = sessions.map(({ start, end, raw, id }) =>
    ({ start, end, item: { kind: 'session', raw, id } }));
  const urls = /https?:\/\/[^\s<>"'\x60«»‹›—‘-‟…、。〈-】〔-〟﹐-﹫！-／：-＠［-｀｛-･]+/giu;
  let attempts = 0;
  let count = 0;
  for (const match of text.matchAll(urls)) {
    if (++attempts > MAX_CANDIDATES || count === PROMPT_LINK_LIMIT) break;
    const start = match.index;
    if (match[0].length > MAX_URL || !boundary(text, start)) continue;
    const stop = start + match[0].length;
    // A Unicode dot or quote inside a hostname can look like a normal
    // separator or hide a userinfo delimiter. Never activate a prefix.
    if (stop + 1 < text.length && !/\s/u.test(text[stop]) && /^https?:\/\/[^/?#]+$/i.test(match[0]) &&
        /[a-z0-9@/%_-]/i.test(text[stop + 1])) continue;
    if (stop + 1 < text.length && /[<>"'\x60]/.test(text[stop]) &&
        !/[\s.,;:!?)\]}]/.test(text[stop + 1])) continue;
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
