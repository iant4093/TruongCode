import { expect, it } from 'vitest';
import { displayedPromptSegments, ownsPromptLink, PROMPT_LINK_LIMIT, promptSegments, type PromptLink } from '../lib/promptLinks';
import { promptChunks, promptPreview } from '../lib/promptLayout';
import { tokenizeSessionMentions } from '../lib/sessionMentions';

const session = '@session:00000000-0000-4000-8000-000000000001';

function web(text: string) {
  const segments = promptSegments(text, true);
  expect(segments.map(segment => segment.kind === 'text' ? segment.text : segment.raw).join('')).toBe(text);
  return segments.filter((segment): segment is PromptLink => segment.kind === 'web');
}

it('keeps the whole user string and order with Unicode prose, balanced brackets and session chips', () => {
  const a = 'https://example.org/help_(work)?q=day%201#lines';
  const b = 'https://docs.example.org/手帳';
  const c = 'HTTP://localhost:8080';
  const text = '🌲 (' + a + '). ' + session + ' then 「' + b + '」。 Read <' + c + '>!';
  const links = web(text);
  expect(links.map(link => link.raw)).toEqual([a, b, c]);
  for (const link of links) {
    expect(link.start).toBe(text.indexOf(link.raw));
    expect(link.url).toBe(new URL(link.raw).href);
  }
  expect(promptSegments(text, true).filter(segment => segment.kind === 'session'))
    .toEqual([{ kind: 'session', raw: session, id: session.slice(9) }]);
  expect(promptSegments(text, false)).toEqual(tokenizeSessionMentions(text));
});

it('keeps a URL that overlaps a session token literal and only activates a separate complete address', () => {
  expect(web('https://example.org/?' + session + ' then https://example.org/docs,')
    .map(link => link.raw)).toEqual(['https://example.org/docs']);
  expect(web('https://example.org/wiki/中文。下一句').map(link => link.raw))
    .toEqual(['https://example.org/wiki/中文']);
  expect(web('See <https://example.org>.').map(link => link.raw)).toEqual(['https://example.org']);
});

it.each([
  'foohttps://example.org', 'javascript:https://example.org', 'file:///https://example.org',
  'user@https://example.org', 'custom://host/path/https://example.org', 'https:///missing',
  'data:text/plain,https://example.org', 'http:example.org', 'mailto:test@example.org',
  'https://user:password@example.org', 'https://@example.org', 'https://name\'@example.org',
  'https://user%40id@example.org', 'https://%65xample.org/docs', 'http://0x7f000001/',
  'https://example.org/?access_token=hidden', 'https://example.org/#%61pi-key=secret',
  'https://example.org/?accessToken=hidden', 'https://example.org/#clientSecret=a',
  'https://example.org。evil.example.org', 'https://name”@evil.test',
  'https://example..org/', 'https://-invalid.example.org/',
  'https://example.org/sk-privatevalue', 'https://example.org/?q=ghp_do-not-send',
  'https://example.org/%00', 'https://example.org/%', 'https://example.org/../different',
  'https://example.org/hidden%2520', 'https://example.org/%E2%80%8D',
  'https://example.org\u200b.example.com', '\u202e https://example.org',
  'https://example.org\\@fake.invalid', 'token="https://example.org"',
])('leaves suspicious or misleading text untouched (%#)', text => {
  expect(web(text)).toEqual([]);
});

it('caps candidate count, address length and work on oversized prompts without making shortened links', () => {
  expect(web('https://a.test '.repeat(50))).toHaveLength(PROMPT_LINK_LIMIT);
  expect(web('https://a.test/' + 'a'.repeat(4096))).toEqual([]);
  expect(web('https://a.test/ ' + 'a'.repeat(16384))).toEqual([]);
  expect(web('https://a.test/' + ')'.repeat(2000)).map(link => link.raw)).toEqual(['https://a.test/']);
});

function linksIn(display: string, body?: string) {
  const parts = displayedPromptSegments(display, body);
  expect(parts.map(part => part.kind === 'text' ? part.text : part.raw).join('')).toBe(display);
  return parts.filter((part): part is PromptLink => part.kind === 'web');
}

it('keeps only complete URL spans in the exact bounded prefix for preview, chunks and Find', () => {
  const first = 'https://example.org/code_(a)';
  const body = '雪 ' + first + '.\r\n' + 'sample\n'.repeat(12) + 'https://later.example/\n' + 'line\n'.repeat(6000);
  const expected: PromptLink = { kind: 'web', start: 2, raw: first, url: first };
  expect(web(body)).toEqual([]);
  for (const display of [promptPreview(body), promptChunks(body)![0].text, body]) {
    expect(linksIn(display, body)).toEqual([expected]);
    expect(linksIn(display)).toEqual([]);
    expect(linksIn(display, 'X' + body)).toEqual([]);
  }
  expect(ownsPromptLink(body, expected)).toBe(true);
  for (const change of [{ start: 1 }, { raw: first + '.' }, { url: first + '/other' }]) {
    expect(ownsPromptLink(body, { ...expected, ...change })).toBe(false);
  }
  expect(ownsPromptLink(body.slice(1), expected)).toBe(false);
  const later = 'https://later.example/';
  expect(ownsPromptLink(body, { kind: 'web', raw: later, url: later, start: body.indexOf(later) })).toBe(false);
});

it('never turns a cut authority, path or protected parameter into a shorter address', () => {
  const url = 'https://example.org';
  const fill = 'x'.repeat(17_000);
  for (const [head, suffix] of [
    [url, '.wrong'], [url, '/rest'], [url + '/old', '?api_key=value'],
    [url + '。', 'com'], [url + '/a"', '@evil.test'], [url + '/a?', 'token=value'],
    [url + '/a', '%40example.test'], [url, '…'], [url, '\u200bwrong'],
  ]) {
    const raw = head.padStart(4096) + suffix + fill;
    expect(linksIn(promptPreview(raw), raw)).toEqual([]);
    expect(linksIn(raw, raw)).toEqual([]);
  }
  const complete = url.padStart(4096) + '\r\n' + fill;
  expect(linksIn(promptPreview(complete), complete).map(item => item.raw)).toEqual([url]);
});

it('preserves session chip precedence, caps and ordinary URL safeguards in previews', () => {
  const source = ('https://a.test/?' + session + ' ').repeat(3) + 'https://b.test/ '.repeat(40) +
    '\n' + 'x'.repeat(20_000) + '\n' + session;
  const links = linksIn(source, source);
  expect(links).toHaveLength(PROMPT_LINK_LIMIT);
  expect(links.every(item => item.raw === 'https://b.test/' && ownsPromptLink(source, item))).toBe(true);
  const chips = displayedPromptSegments(source, source).filter(item => item.kind === 'session');
  expect(chips).toEqual(tokenizeSessionMentions(source).filter(item => item.kind === 'session'));
  for (const suspect of ['https://a.test/?token=private', 'https://example.test@evil.test', '\u202e https://a.test']) {
    const text = suspect + '\n' + 'x'.repeat(18_000);
    expect(linksIn(promptPreview(text), text)).toEqual([]);
  }
});
