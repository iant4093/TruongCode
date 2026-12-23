// @vitest-environment jsdom
import { describe, expect, it, onTestFinished, vi } from 'vitest';
import type { ILink, Terminal } from '@xterm/xterm';
import type { DirectoryReview, TerminalDirectories } from '../lib/terminalDirectories';
import { terminalFileProvider, terminalLinkClick, terminalLinkGestures, terminalLocations } from '../lib/terminalLinks';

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

function fakeTerminal() {
  let content = '.ts:3:2 ';
  let selected = false;
  const buffer = {
    getLine(index: number) {
      if (index < 0 || index > 1) return;
      const chars = index ? [...content] : ['你', '', ' ', 's', 'r', 'c', '/', 'a'];
      return {
        length: chars.length, isWrapped: index === 1,
        getCell(x: number) {
          return { getChars: () => chars[x], getWidth: () => index === 0 && x < 2 ? x === 0 ? 2 : 0 : 1 };
        },
      };
    },
  };
  const term = { buffer: { active: buffer }, cols: 8, hasSelection: () => selected } as unknown as Terminal;
  return { term, rewrite() { content = '.ts:4:2 '; }, select() { selected = true; } };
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
