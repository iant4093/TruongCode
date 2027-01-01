// @vitest-environment jsdom
import { describe, expect, it, onTestFinished, vi } from 'vitest';
import type { ILink, ILinkProvider, Terminal } from '@xterm/xterm';
import type { DirectoryReview, TerminalDirectories } from '../lib/terminalDirectories';
import { terminalFileProvider, terminalLinkClick, terminalLinkGestures, terminalLinkRows, terminalLocations } from '../lib/terminalLinks';

const parsed = (text: string) => terminalLocations(text).map((item) => item.location);

describe('terminal diagnostic tokens', () => {
  it('recognizes Rust, JavaScript, Python and Windows locations in a single line', () => {
    expect(parsed(' --> src/lib.rs:34:8: [./a.ts:6] at f (C:\\work\\z.ts:8:2) src\\t.fs(2, 8): warning')).toEqual([
      { path: 'src/lib.rs', line: 34, column: 8 },
      { path: './a.ts', line: 6 },
      { path: 'C:/work/z.ts', line: 8, column: 2 },
      { path: 'src/t.fs', line: 2, column: 8 },
    ]);
    expect(parsed(' File "lib/a name.py", line 19, in go')).toEqual([{ path: 'lib/a name.py', line: 19 }]);
    expect(parsed('"C:\\work dir\\test.cs"(15,5)')).toEqual([{ path: 'C:/work dir/test.cs', line: 15, column: 5 }]);
  });

  it('retains visible character extents and decodes only local file URIs', () => {
    const text = '▶ "文 件/a.ts":8:4, file:///home/x%20y.rs:40; file:///C:/src/r.ts:5:3. src/config';
    const links = terminalLocations(text);
    expect(links.map(({ start, end }) => text.slice(start, end))).toEqual([
      '"文 件/a.ts":8:4', 'file:///home/x%20y.rs:40', 'file:///C:/src/r.ts:5:3', 'src/config',
    ]);
    expect(links.map((item) => item.location)).toEqual([
      { path: '文 件/a.ts', line: 8, column: 4 },
      { path: '/home/x y.rs', line: 40 },
      { path: 'C:/src/r.ts', line: 5, column: 3 },
      { path: 'src/config' },
    ]);
  });

  it('keeps escaped spaces and quoted segments in one target and preserves the printed span', () => {
    const words = [
      'src/my\\ report.rs:19:7', 'lib/with\\ space/a.rs:21:9', '/work/first\\ test.rs(34, 8)',
      'src/"文 件.rs":94:6', "'top level'/a.ts:5", 'a/"one two"/file\\ name.py:6:2',
      'C:\\src\\"a b"\\c.ts:9', '"src/a b"/"c d.rs"', 'C:/work/project\\ files/x.rs:10',
    ];
    const text = '▶ [' + words.join(', ') + '].';
    const links = terminalLocations(text);
    expect(links.map(({ start, end }) => text.slice(start, end))).toEqual(words);
    expect(parsed(text)).toEqual([
      { path: 'src/my report.rs', line: 19, column: 7 },
      { path: 'lib/with space/a.rs', line: 21, column: 9 },
      { path: '/work/first test.rs', line: 34, column: 8 },
      { path: 'src/文 件.rs', line: 94, column: 6 },
      { path: 'top level/a.ts', line: 5 },
      { path: 'a/one two/file name.py', line: 6, column: 2 },
      { path: 'C:/src/a b/c.ts', line: 9 },
      { path: 'src/a b/c d.rs' },
      { path: 'C:/work/project files/x.rs', line: 10 },
    ]);
  });

  it('never turns a blocked or ambiguous compound path into a shorter file link', () => {
    for (const raw of [
      '../src/my\\ report.rs:3', 'src/..\\ other/../a.rs', 'https://host/a\\ test.rs',
      'file://remote/a\\ test.rs', 'file:///%2e%2e/test\\ report.rs', 'src/"../bad file.rs":4',
      '\\\\host\\share\\ test.rs', '//host/share\\ report.rs:4', 'C:\\work\\ test.rs',
      '"src/my\\ report.rs":6:2', 'C:\\ test.rs:5', 'src\\folder\\ test.rs:8', 'src/my\\ file.rs:0', 'src/"missing test.rs',
      '/a' + 'a'.repeat(4100) + '\\ report.rs', 'src/quoted\\ b\u202eevil.rs',
    ]) expect(parsed(raw), raw).toEqual([]);
    expect(parsed('x\\ '.repeat(5_000) + 'file.rs')).toEqual([]);
  });

  it('refuses both halves of an ambiguous bare stem and numbered filename', () => {
    expect(parsed('src/my report.rs:20:8')).toEqual([]);
    expect(parsed('C:\\work\\first test.rs(3,2)')).toEqual([]);
    expect(parsed('../src/my report.rs:4')).toEqual([]);
    expect(parsed('dir/main.rs file.ts:6, src/config; a.rs:4, dir/one ./b.ts:7')).toEqual([
      { path: 'dir/main.rs' }, { path: 'file.ts', line: 6 }, { path: 'src/config' },
      { path: 'a.rs', line: 4 }, { path: 'dir/one' }, { path: './b.ts', line: 7 },
    ]);
  });

  it('keeps separate references and apostrophes in ordinary diagnostic prose', () => {
    expect(parsed("can't open src/O'Reilly.rs:3 and --path=\"lib/a name.ts\":9:4")).toEqual([
      { path: "src/O'Reilly.rs", line: 3 }, { path: 'lib/a name.ts', line: 9, column: 4 },
    ]);
    expect(parsed('C:\\work\\ message.rs src/a.rs file.ts:6')).toEqual([
      { path: 'src/a.rs' }, { path: 'file.ts', line: 6 },
    ]);
  });

  it('keeps parenthesized positions inside outer punctuation and preserves literal filename characters', () => {
    const text = '[src/lib.rs(3, 4)] {src/to\\ day.ts(7)} <"C:\\work dir\\item[2].cs"(8,9)> ' +
      '["src/thing(1,2).rs"(12, 1)] {src/"card[2] (draft).ts"(13,2)}';
    const links = terminalLocations(text);
    expect(links.map(({ start, end }) => text.slice(start, end))).toEqual([
      'src/lib.rs(3, 4)', 'src/to\\ day.ts(7)', '"C:\\work dir\\item[2].cs"(8,9)',
      '"src/thing(1,2).rs"(12, 1)', 'src/"card[2] (draft).ts"(13,2)',
    ]);
    expect(links.map(({ location }) => location)).toEqual([
      { path: 'src/lib.rs', line: 3, column: 4 },
      { path: 'src/to day.ts', line: 7 },
      { path: 'C:/work dir/item[2].cs', line: 8, column: 9 },
      { path: 'src/thing(1,2).rs', line: 12, column: 1 },
      { path: 'src/card[2] (draft).ts', line: 13, column: 2 },
    ]);
    expect(parsed('["src/file(3,4).rs"]')).toEqual([{ path: 'src/file(3,4).rs' }]);
  });

  it('rejects invalid numbers inside delimiters before offering a file', () => {
    for (const text of ['[src/a.rs(0)]', '{src/a.rs(1,0)}', '<"src/a b.rs"(4294967296)>',
      '[src/a\\ b.rs(1, 4294967296)]', '[../a.rs(3,4)]']) {
      expect(parsed(text), text).toEqual([]);
    }
  });

  it('distinguishes balanced filename groups from a trailing diagnostic position', () => {
    const words = [
      'src/thing(foo).rs:16:8', 'src/thing(1,2).rs(17, 5)', 'app/(settings)/page.tsx:18',
      '(group)/src/lib.rs', 'C:\\work\\src\\foo(2)bar.cs(19,4)', 'src/level(a(b)c).ts:20', 'src/part(1)(2).rs',
      'src/my\\ file(test).ts', 'lib/folder(one\\ two)/entry.ts', 'src\\(group)\\go.ts(21,3)',
    ];
    const text = '▶ [' + words.join(', ') + ']';
    const links = terminalLocations(text);
    expect(links.map(({ start, end }) => text.slice(start, end))).toEqual(words);
    expect(links.map(({ location }) => location)).toEqual([
      { path: 'src/thing(foo).rs', line: 16, column: 8 },
      { path: 'src/thing(1,2).rs', line: 17, column: 5 },
      { path: 'app/(settings)/page.tsx', line: 18 },
      { path: '(group)/src/lib.rs' },
      { path: 'C:/work/src/foo(2)bar.cs', line: 19, column: 4 },
      { path: 'src/level(a(b)c).ts', line: 20 }, { path: 'src/part(1)(2).rs' },
      { path: 'src/my file(test).ts' },
      { path: 'lib/folder(one two)/entry.ts' },
      { path: 'src/(group)/go.ts', line: 21, column: 3 },
    ]);
  });

  it('keeps trace arguments separate and refuses ambiguous or protected fragments', () => {
    expect(parsed('at render(src/a.rs:5:7), call(b.ts:8); (c.ts:9) [src/d.ts(10,2)]')).toEqual([
      { path: 'src/a.rs', line: 5, column: 7 }, { path: 'b.ts', line: 8 },
      { path: 'c.ts', line: 9 }, { path: 'src/d.ts', line: 10, column: 2 },
    ]);
    expect(parsed('src/lib.rs(2,3).')).toEqual([{ path: 'src/lib.rs', line: 2, column: 3 }]);
    for (const text of [
      'src/item(unresolved)', 'src/bad(part.rs', 'https://host/x(foo/bar).rs', 'src/bad(one two).rs', 'src/thing(foo).rs(0,4)',
      '../src/thing(foo).rs', 'https://host/src/thing(foo).rs', '\\\\host\\share\\file(1).ts',
      'src/name(a\\ b)\\part.ts', '('.repeat(8_000) + ')'.repeat(8_000) + '.ts',
    ]) expect(parsed(text), text.slice(0, 60)).toEqual([]);
  });

  it('rejects traversal, remote authorities, controls, malformed coordinates and excessive output', () => {
    for (const raw of [
      'file://remote/place/x.rs', 'file:////remote/x.rs', 'https://host/src/file.ts:12:3',
      'ssh://host/path.rs', 'javascript:alert.ts', 'file:///%2e%2e/file.rs', 'file:///a%2fb.rs',
      'file:///a%5cb.rs', 'file:///%zz.rs', 'file:///a%00b.rs', '//remote/x.js', '\\\\remote\\x.rs',
      '../file.txt', 'a/../file.rs', 'src/a.rs:0', 'src/a.rs:4:0', 'a.rs:4294967296',
      'a.rs:1:4294967296', 'a\u202eb.txt', 'a'.repeat(4097) + '.rs', ' '.repeat(17_000) + ' x.rs',
    ]) expect(parsed(raw)).toEqual([]);
    expect(parsed('.'.repeat(16_000) + 'x')).toEqual([]);
    expect(parsed('src/test.ts '.repeat(300))).toHaveLength(64);
  });
});

function fakeTerminal(content = '.ts:3:2 ') {
  const concealed = new Set<number>();
  let selected = false;
  const buffer = {
    getLine(index: number) {
      if (index < 0 || index > 1) return;
      const chars = index ? [...content] : ['你', '', ' ', 's', 'r', 'c', '/', 'a'];
      return {
        length: chars.length, isWrapped: index === 1,
        getCell(x: number) {
          return {
            getChars: () => chars[x], getWidth: () => index === 0 && x < 2 ? x === 0 ? 2 : 0 : 1,
            isInvisible: () => Number(concealed.has(index * 8 + x)),
          };
        },
      };
    },
  };
  const term = { buffer: { active: buffer }, cols: 8, hasSelection: () => selected } as unknown as Terminal;
  return { term, concealed, rewrite() { content = '.ts:4:2 '; }, select() { selected = true; } };
}

function click(init: MouseEventInit = {}) {
  return new MouseEvent('mouseup', { button: 0, cancelable: true, ...init });
}

it('requires just the platform-specific modifier and the primary button', () => {
  expect(terminalLinkClick(click({ metaKey: true }), true)).toBe(true);
  expect(terminalLinkClick(click({ ctrlKey: true }), false)).toBe(true);
  for (const mac of [true, false]) {
    for (const event of [click(), click({ ctrlKey: mac, metaKey: !mac }),
      click({ ctrlKey: !mac, metaKey: mac, button: 1 }), click({ metaKey: true, ctrlKey: true }),
      click({ ctrlKey: !mac, metaKey: mac, altKey: true }), click({ ctrlKey: !mac, metaKey: mac, shiftKey: true }),
    ]) expect(terminalLinkClick(event, mac)).toBe(false);
  }
});

it('joins soft wraps with wide cells and revokes links on selection, output or shell replacement', () => {
  const fake = fakeTerminal();
  const open = vi.fn();
  let id: string | null = 'first';
  const provider = terminalFileProvider(fake.term, false, () => id, open);
  const results = new Map<number, ILink[]>();
  for (const y of [1, 2]) provider.provideLinks(y, (links) => results.set(y, links ?? []));
  for (const links of results.values()) {
    expect(links).toHaveLength(1);
    expect(links[0]!.text).toBe('src/a.ts:3:2');
    expect(links[0]!.range).toEqual({ start: { x: 4, y: 1 }, end: { x: 7, y: 2 } });
  }
  const link = results.get(2)![0]!;
  const activate = () => link.activate(click({ ctrlKey: true }), link.text);
  link.activate(click(), link.text);
  expect(open).not.toHaveBeenCalled();
  activate();
  expect(open).toHaveBeenCalledWith({ path: 'src/a.ts', line: 3, column: 2 }, 'first');
  id = 'second';
  activate();
  id = 'first';
  fake.rewrite();
  activate();
  provider.provideLinks(1, (links) => {
    fake.select();
    links![0]!.activate(click({ ctrlKey: true }), links![0]!.text);
  });
  expect(open).toHaveBeenCalledTimes(1);
  id = null;
  provider.provideLinks(1, (links) => expect(links).toBeUndefined());
});

it('binds the entire wrapped escape to its decoded path until the printed cells change', () => {
  const fake = fakeTerminal('\\ b.rs:4');
  const open = vi.fn();
  const provider = terminalFileProvider(fake.term, false, () => 'first', open);
  let link!: ILink;
  provider.provideLinks(2, (links) => { link = links![0]!; });
  expect(link.text).toBe('src/a\\ b.rs:4');
  expect(link.range).toEqual({ start: { x: 4, y: 1 }, end: { x: 8, y: 2 } });
  link.activate(click({ ctrlKey: true }), link.text);
  expect(open).toHaveBeenCalledWith({ path: 'src/a b.rs', line: 4 }, 'first');
  fake.rewrite();
  link.activate(click({ ctrlKey: true }), link.text);
  expect(open).toHaveBeenCalledTimes(1);
});

it('rejects concealed path prefixes, escapes, quotes and coordinates without exposing a suffix', () => {
  for (const content of ['.ts:3:2', '\\ b.rs:4', '" b.rs"', '.rs(3,5)']) {
    const { term, concealed } = fakeTerminal(content);
    const provider = terminalFileProvider(term, false, () => 'first', vi.fn());
    const links = (row: number) => {
      let found: ILink[] | undefined;
      provider.provideLinks(row, (items) => { found = items; });
      return found?.map((item: ILink) => item.text);
    };
    expect(links(2)).toEqual(['src/a' + content]);
    for (let cell = 3; cell < 8 + content.length; cell++) {
      concealed.add(cell);
      expect(links(1), content + ' at ' + cell).toBeUndefined();
      expect(links(2), content + ' at ' + cell).toBeUndefined();
      concealed.clear();
    }
  }
});

it('keeps the adjacent visible link and revokes the exact hidden cells on click and delayed open', () => {
  const { term, concealed } = fakeTerminal('.ts b.rs');
  const open = vi.fn();
  const review = vi.fn(() => ({ current: () => true }));
  const directories: TerminalDirectories = {
    start: vi.fn(), stop: vi.fn(), dispose: vi.fn(), clear: vi.fn(), review,
  };
  const provider = terminalFileProvider(term, true, () => 'first', open, directories);
  for (let i = 3; i <= 6; i++) concealed.add(i);
  let link!: ILink;
  provider.provideLinks(2, (links) => {
    expect(links?.map((item) => item.text)).toEqual(['b.rs']);
    link = links![0]!;
  });
  expect(review).toHaveBeenCalledTimes(1);
  expect(review).toHaveBeenCalledWith({ x: 5, y: 2 }, { x: 8, y: 2 });
  const activate = () => link.activate(click({ metaKey: true }), link.text);
  activate();
  const guard = open.mock.calls[0]![2] as DirectoryReview;
  expect(guard.current()).toBe(true);
  concealed.add(0);
  expect(guard.current()).toBe(true);
  concealed.add(14);
  expect(guard.current()).toBe(false);
  activate();
  expect(open).toHaveBeenCalledTimes(1);
});

it('excludes the wrapper from activation and refuses a newly concealed delimited path', () => {
  const { term, concealed } = fakeTerminal('.ts(3)] ');
  const open = vi.fn();
  const provider = terminalFileProvider(term, true, () => 'first', open);
  let link!: ILink;
  provider.provideLinks(2, (links) => { link = links![0]!; });
  expect(link.text).toBe('src/a.ts(3)');
  expect(link.range.end).toEqual({ x: 6, y: 2 });
  link.activate(click({ metaKey: true }), link.text);
  expect(open).toHaveBeenCalledWith({ path: 'src/a.ts', line: 3 }, 'first');
  for (const cell of [3, 12]) {
    concealed.add(cell);
    provider.provideLinks(2, (links) => expect(links).toBeUndefined());
    link.activate(click({ metaKey: true }), link.text);
    concealed.clear();
  }
  expect(open).toHaveBeenCalledTimes(1);
});

it('passes the exact directory and rechecks its lifetime before and after navigation', () => {
  const fake = fakeTerminal();
  let valid = true;
  const review = vi.fn((): DirectoryReview | null => valid
    ? { directoryHint: 'file:///work/child', current: () => valid }
    : null);
  const directories: TerminalDirectories = {
    start: vi.fn(), stop: vi.fn(), dispose: vi.fn(), clear: vi.fn(), review,
  };
  const open = vi.fn();
  const provider = terminalFileProvider(fake.term, true, () => 'pty', open, directories);
  let link!: ILink;
  provider.provideLinks(1, (links) => { link = links![0]!; });
  expect(review).toHaveBeenCalledWith({ x: 4, y: 1 }, { x: 7, y: 2 });
  link.activate(click({ metaKey: true }), link.text);
  const guard = open.mock.calls[0]![2] as DirectoryReview;
  expect(guard.directoryHint).toBe('file:///work/child');
  expect(guard.current()).toBe(true);
  valid = false;
  expect(guard.current()).toBe(false);
  link.activate(click({ metaKey: true }), link.text);
  expect(open).toHaveBeenCalledTimes(1);
  provider.provideLinks(1, (links) => expect(links).toBeUndefined());
  valid = true;
  fake.rewrite();
  expect(guard.current()).toBe(false);
});

function watchedLinks() {
  const { term } = fakeTerminal();
  const removed = vi.fn();
  const listeners = new Map<string, () => void>();
  const listen = (name: string) => (fn: () => void) => {
    listeners.set(name, fn);
    return { dispose() { listeners.delete(name); removed(name); } };
  };
  let observer!: ILinkProvider;
  let osc!: (data: string) => boolean;
  Object.assign(term.buffer, { onBufferChange: listen('buffer') });
  Object.assign(term, {
    registerLinkProvider(provider: ILinkProvider) {
      observer = provider;
      return { dispose: () => removed('provider') };
    },
    parser: { registerOscHandler(code: number, fn: typeof osc) {
      expect(code).toBe(8);
      osc = fn;
      return { dispose: () => removed('parser') };
    } },
    onLineFeed: listen('line'), onWriteParsed: listen('parsed'), onResize: listen('resize'),
  });
  const rows = terminalLinkRows(term);
  const query = (y: number) => {
    const callback = vi.fn();
    observer.provideLinks(y, callback);
    expect(callback).toHaveBeenCalledWith(undefined);
  };
  const cursor = (y: number) => { Object.assign(term.buffer.active, { baseY: 0, cursorY: y - 1 }); };
  return { term, rows, query, cursor, report: (data: string) => osc(data), removed, listeners };
}

it('retires a cached file and held review on an OSC 8 redraw, keeping independent rows live', () => {
  const { term, rows, query, cursor, report, listeners } = watchedLinks();
  const open = vi.fn();
  const directories: TerminalDirectories = {
    start: vi.fn(), stop: vi.fn(), clear: vi.fn(), dispose: vi.fn(), review: () => ({ current: () => true }),
  };
  const provider = terminalFileProvider(term, true, () => 'live', open, directories, undefined, rows);
  const read = () => {
    let link: ILink | undefined;
    provider.provideLinks(2, (links) => { link = links?.[0]; });
    return link;
  };
  expect(read()).toBeUndefined();
  query(2);
  const link = read()!;
  rows.hold();
  const activate = () => link.activate(click({ metaKey: true }), link.text);
  activate();
  const pending = open.mock.calls[0]![2] as DirectoryReview;
  query(3);
  cursor(3);
  expect(report('id=1;https://docs.example.com/guide')).toBe(false);
  expect(pending.current()).toBe(true);
  expect(rows.review(3, 3)).toBeNull();
  // A later write reaches the first half of the original soft wrap.
  cursor(1);
  listeners.get('parsed')!();
  expect(pending.current()).toBe(false);
  expect(report(';')).toBe(false);
  activate();
  expect(open).toHaveBeenCalledTimes(1);
  query(2);
  const fresh = read()!;
  fresh.activate(click({ metaKey: true }), fresh.text);
  expect(open).toHaveBeenCalledTimes(2);
  expect(pending.current()).toBe(false);
});

it('does not subscribe to buffer changes on a terminal without link providers', () => {
  const { term } = fakeTerminal();
  const onBufferChange = vi.fn();
  Object.assign(term.buffer, { onBufferChange });
  const rows = terminalLinkRows(term);
  expect(rows.review(1, 2)).toBeNull();
  rows.dispose();
  expect(onBufferChange).not.toHaveBeenCalled();
});

it('ends old link reviews on buffer changes, restart and disposal without leaving subscriptions', () => {
  const { rows, query, removed, listeners } = watchedLinks();
  for (const reset of [listeners.get('buffer')!, listeners.get('resize')!, rows.clear, rows.reset, rows.dispose]) {
    query(2);
    rows.hold();
    const current = rows.review(1, 2);
    expect(current?.()).toBe(true);
    expect(rows.review(3, 3)).toBeNull();
    reset();
    expect(current?.()).toBe(false);
    expect(rows.review(1, 2)).toBeNull();
  }
  query(2);
  expect(rows.review(1, 2)).toBeNull();
  rows.dispose();
  expect(listeners.size).toBe(0);
  expect(removed.mock.calls.map(([name]) => name).sort()).toEqual(['buffer', 'line', 'parsed', 'parser', 'provider', 'resize']);
});

function surface(mac: boolean) {
  const { term } = fakeTerminal();
  const modes = { mouseTrackingMode: 'none' };
  let enable!: (params: number[]) => boolean;
  const dispose = vi.fn();
  const parser = {
    registerCsiHandler(id: unknown, handler: typeof enable) {
      expect(id).toEqual({ prefix: '?', final: 'h' });
      enable = handler;
      return { dispose };
    },
  };
  Object.assign(term, { modes, parser });
  const host = document.body.appendChild(document.createElement('div'));
  const screen = host.appendChild(document.createElement('div'));
  let owner = 1;
  const gestures = terminalLinkGestures(term, host, mac, () => {
    const here = owner;
    return here ? () => owner === here : null;
  });
  onTestFinished(() => {
    if (!dispose.mock.calls.length) gestures.dispose();
    host.remove();
  });
  const send = (type: string, init: MouseEventInit = {}, target: HTMLElement = screen) => {
    const event = new MouseEvent(type, {
      button: 0, metaKey: mac, ctrlKey: !mac, bubbles: true, cancelable: true, ...init,
    });
    target.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(false);
    return event;
  };
  return { term, modes, gestures, send, dispose, enable, change: (id: number) => { owner = id; } };
}

describe.each([true, false])('terminal modifier links (Mac %s)', (mac) => {
  it.each(['x10', 'vt200', 'drag', 'any'])('lets the program claim %s at either end of the press', (mode) => {
    const { send, modes, gestures } = surface(mac);
    for (const [before, after] of [[mode, mode], ['none', mode], [mode, 'none']]) {
      modes.mouseTrackingMode = before!;
      send('mousedown');
      modes.mouseTrackingMode = after!;
      expect(gestures.claim(send('mouseup'))).toBeNull();
    }
    modes.mouseTrackingMode = 'none';
    send('mousedown');
    const release = send('mouseup');
    const current = gestures.claim(release);
    expect(current?.()).toBe(true);
    expect(gestures.claim(release)).toBeNull();
    modes.mouseTrackingMode = mode;
    expect(current?.()).toBe(false);
  });

  it('rejects stale owners, lost focus, wrong modifiers and releases over the other pane', () => {
    const { send, gestures, change, dispose } = surface(mac);
    change(0);
    send('mousedown');
    change(1);
    expect(gestures.claim(send('mouseup'))).toBeNull();
    send('mousedown');
    change(2);
    expect(gestures.claim(send('mouseup'))).toBeNull();
    send('mousedown');
    expect(gestures.claim(send('mouseup', {}, document.body))).toBeNull();
    expect(gestures.claim(send('mouseup'))).toBeNull();
    send('mousedown');
    window.dispatchEvent(new Event('blur'));
    expect(gestures.claim(send('mouseup'))).toBeNull();
    send('mousedown', { shiftKey: true });
    expect(gestures.claim(send('mouseup'))).toBeNull();
    send('mousedown');
    expect(gestures.claim(send('mouseup', { altKey: true }))).toBeNull();
    send('mousedown');
    gestures.revoke(); // Left this pane and returned.
    expect(gestures.claim(send('mouseup'))).toBeNull();
    send('mousedown');
    gestures.dispose();
    expect(dispose).toHaveBeenCalledOnce();
    expect(gestures.claim(send('mouseup'))).toBeNull();
  });

  it.each([9, 1000, 1002, 1003])('revokes links when DECSET %i is reset within one write', (mode) => {
    const { term, send, gestures, enable } = surface(mac);
    const open = vi.fn();
    const provider = terminalFileProvider(term, mac, () => 'pty', open, undefined, gestures);
    let link!: ILink;
    provider.provideLinks(1, (links) => { link = links![0]!; });
    send('mousedown');
    expect(enable([25, mode, 1006])).toBe(false);
    link.activate(send('mouseup'), link.text);
    expect(open).not.toHaveBeenCalled();
    send('mousedown');
    expect(enable([25, 1006, 2004])).toBe(false);
    const event = send('mouseup');
    link.activate(event, link.text);
    link.activate(event, link.text);
    expect(open).toHaveBeenCalledOnce();
    const guard = open.mock.calls[0]![2] as DirectoryReview;
    expect(guard.current()).toBe(true);
    expect(enable([mode])).toBe(false);
    expect(guard.current()).toBe(false);
  });
});
