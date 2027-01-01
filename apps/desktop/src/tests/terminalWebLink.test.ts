import type { ILinkProvider, IViewportRange, Terminal } from '@xterm/xterm';
import { expect, it } from 'vitest';
import { publicTerminalAddress, terminalBrowserDestination } from '../lib/browserTerminalLink';
import { terminalEncodedWebCells, terminalLinkRows, terminalWebCells } from '../lib/terminalLinks';

it('offers an unmodified public HTTPS documentation URL and displays only the host', () => {
  expect(terminalBrowserDestination('HTTPS://Docs.Example.Com')).toEqual({
    host: 'docs.example.com', url: 'https://docs.example.com/',
  });
  const url = 'https://docs.example.com/reference/v1.2/_guide~-3';
  expect(terminalBrowserDestination(url)).toEqual({ host: 'docs.example.com', url });
  // The scoped opener owns any exceptions. A denied query or fragment
  // never gets rewritten or passed to the in-app browser.
  for (const end of ['?q=canary', '#private', '?', '#', '/%2F', '/secret=canary', '/../other', '//other']) {
    const raw = url + end;
    expect(publicTerminalAddress(raw)).not.toBeNull();
    expect(terminalBrowserDestination(raw)).toBeNull();
  }
});

it('rejects credentials, ambiguous hosts, IPs and private names before invoking any opener', () => {
  for (const raw of [
    'http://docs.example.com/', 'http://127.0.0.1/', 'https://localhost/',
    'https://dev/', 'https://service.localhost./', 'https://example.corp/',
    'https://foo.local/', 'https://foo.internal/', 'https://foo.home.arpa/',
    'https://localhost.example.com/', 'https://gateway.localtest.me/',
    'https://127-0-0-1.nip.io/', 'https://10.0.1.2.sslip.io/', 'https://x.lvh.me/',
    'https://127.1/', 'https://0x7f000001/', 'https://[::ffff:127.0.0.1]/',
    'https://93.184.216.34/', 'https://127.0.0.1/', 'https://[::1]/',
    'https://example..com/', 'https://xn--bcher-kva.com/', 'https://bücher.com/',
    'https://docs.example.com:8080/', 'https://docs.example.com:443/',
    'https://user:private@docs.example.com/', 'https://@docs.example.com/',
    'https://docs.example.com/\n', 'https://docs.example.com/\u202ecanary',
    'file:///etc/', 'about:blank', 'https://docs.example.com/' + 'a'.repeat(2048),
  ]) {
    expect(publicTerminalAddress(raw), raw).toBeNull();
    expect(terminalBrowserDestination(raw), raw).toBeNull();
  }
});

const uri = 'https://docs.example.com/guide';
function cells(text = uri, columns = 16) {
  const styles = { concealed: -1, foreground: -1, background: -1 };
  const chars = Array.from('去_ ' + text + ' end');
  const end = uri.length + 3;
  const range = { start: { x: 4, y: 1 }, end: { x: end % columns, y: Math.floor(end / columns) + 1 } };
  const buffer = {
    viewportY: 0,
    getLine(index: number) {
      if (index < 0 || index * columns >= chars.length) return;
      return {
        isWrapped: index !== 0, length: columns,
        getCell(x: number) {
          const pos = index * columns + x;
          return {
            getChars: () => chars[pos] ?? '', getWidth: () => pos === 0 ? 2 : pos === 1 ? 0 : 1,
            isInvisible: () => Number(pos === styles.concealed),
            isFgDefault: () => pos !== styles.foreground,
            isBgDefault: () => pos !== styles.background,
          };
        },
      };
    },
  };
  let selected = false;
  const term = { cols: columns, rows: 6, buffer: { active: buffer }, hasSelection: () => selected };
  const review = (value = uri, bounds: IViewportRange = range) =>
    terminalWebCells(term as unknown as Terminal, value, bounds);
  return { term, buffer, review, range, styles, select: () => { selected = true; }, chars };
}

it('binds the initial soft-wrapped cells and invalidates replacements, selection, reflow and buffer changes', () => {
  for (const change of ['selected', 'reflow', 'scrolled', 'hidden', 'alternate', 'rewrite', 'append']) {
    const { term, buffer, review, select, chars, range } = cells();
    const current = review();
    expect(current?.()).toBe(true);
    // The addon range object is reused by the renderer.
    range.end.x = 14;
    expect(current?.()).toBe(true);
    if (change === 'selected') select();
    if (change === 'reflow') term.cols++;
    if (change === 'scrolled') buffer.viewportY = 1;
    if (change === 'hidden') term.rows = 2;
    if (change === 'alternate') term.buffer.active = { ...buffer };
    if (change === 'rewrite') chars[10] = 'x';
    if (change === 'append') chars[3 + uri.length] = '?';
    expect(current?.(), change).toBe(false);
  }
});

it('refuses concealed web addresses and rechecks wrapped cells at approval', () => {
  const { review, styles } = cells();
  const current = review();
  expect(current?.()).toBe(true);
  for (let i = 0; i < uri.length; i++) {
    styles.concealed = i + 3;
    expect(review(), 'concealed at ' + i).toBeNull();
    expect(current?.()).toBe(false);
  }
  styles.concealed = uri.length + 4;
  expect(review()?.()).toBe(true);
});

it('does not accept a truncated or embedded token, but supports a link ending at the margin', () => {
  const right = uri.slice(0, -1);
  const { review } = cells(right);
  expect(review(right, { start: { x: 4, y: 1 }, end: { x: 0, y: 3 } })?.()).toBe(true);
  expect(review(right, { start: { x: 4, y: 1 }, end: { x: 16, y: 2 } })?.()).toBe(true);
  for (const tail of ['.invalid', '?secret', '/extra', '#anchor', '\u200d', '@other.host']) {
    expect(cells(uri + tail).review()).toBeNull();
  }
  const embedded = cells();
  embedded.chars[2] = '@';
  expect(embedded.review()).toBeNull();
});

it('rejects a cached ordinary URL after the same label acquires an OSC 8 owner', () => {
  const { term, range } = cells();
  let lookup!: ILinkProvider;
  let osc!: (data: string) => boolean;
  const terminal = Object.assign(term, {
    registerLinkProvider(provider: ILinkProvider) { lookup = provider; return { dispose() {} }; },
    parser: { registerOscHandler(_code: number, fn: typeof osc) { osc = fn; return { dispose() {} }; } },
  }) as unknown as Terminal;
  const rows = terminalLinkRows(terminal);
  const active = () => terminalWebCells(terminal, uri, range, rows);
  lookup.provideLinks(2, () => {});
  const held = active();
  expect(held?.()).toBe(true);
  rows.hold();
  Object.assign(term.buffer.active, { cursorY: 0, baseY: 0 });
  expect(osc(';https://docs.example.com/other')).toBe(false);
  expect(held?.()).toBe(false);
  expect(active()).toBeNull();
  rows.dispose();
});

it('requires a complete identical OSC 8 label with visible cells on the same physical line', () => {
  const review = (text: string, cols = 64) => {
    const row = cells(text, cols);
    return terminalEncodedWebCells(row.term as unknown as Terminal, uri, row.range);
  };
  expect(review(uri)?.()).toBe(true);
  for (const text of ['Open docs', uri.toUpperCase(), uri + '?more', uri.slice(0, -1), uri.replace('/guide', '/other')]) {
    expect(review(text), text).toBeNull();
  }
  expect(review(uri, 16)).toBeNull();
});

it.each(['concealed', 'foreground', 'background'] as const)('rechecks %s styling before terminal approval', style => {
  const { term, styles, range, chars } = cells(uri, 64);
  const check = () => terminalEncodedWebCells(term as unknown as Terminal, uri, range);
  const current = check();
  expect(current?.()).toBe(true);
  styles[style] = 7;
  expect(current?.()).toBe(false);
  expect(check()).toBeNull();
  styles[style] = -1;
  chars[7] = 'X';
  expect(current?.()).toBe(false);
});
