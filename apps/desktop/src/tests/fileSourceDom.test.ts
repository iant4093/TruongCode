// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FileSource, type FileContextActions, type FileSelectionCommand } from '../components/FileSource';
import type { WorkspaceFileContent } from '../contract';
import { searchFile } from '../lib/fileSearch';
import { pendingSourceReturn, sourceLayout } from '../lib/sourceViewport';
import type { SourceEscape } from '../lib/fileViewerKeys';
import type { SourcePoint } from '../lib/sourceJumpHistory';
import { effectiveKeymap, resolveKeymapAction } from '../lib/keymap';
import { sourceFingerprint } from '../lib/sourceComments';
import { FLAT_SOURCE_LINES, SOURCE_GROUP_SIZE, visibleSourceLine } from '../lib/sourceRanges';
import {
  addMessageQuote, composePromptWithQuotes, removeMessageQuote, type QuoteDraft,
} from '../lib/messageQuotes';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const file: WorkspaceFileContent = {
  path: 'src/a.rs', name: 'a.rs', dir: 'src', extension: 'rs', language: 'Rust',
  size: 100, mtime_ms: 1, binary: false, truncated: false,
  content: 'outside\r\n  let x = 2;\r\n\r\n\treturn x;\r\nend',
};

let container: HTMLDivElement;
let root: Root;
const add = vi.fn<(draft: QuoteDraft) => void>();
const context: FileContextActions = {
  onAdd: add,
  shortcut: 'Ctrl+Shift+L',
  ariaShortcut: 'Control+Shift+L',
  matches: (event) => resolveKeymapAction(event, effectiveKeymap({}, false), false) === 'addFileSelection',
};

function render(source = file, actions: FileContextActions | undefined = context) {
  act(() => root.render(createElement(FileSource, { file: source, context: actions })));
}

const line = (n: number) => container.querySelector<HTMLButtonElement>('[data-line="' + n + '"] button')!;
const attach = () => container.querySelector<HTMLButtonElement>('.file-context-bar button')!;
function shortcut() {
  const event = new KeyboardEvent('keydown', { key: 'L', code: 'KeyL', ctrlKey: true, shiftKey: true, cancelable: true });
  act(() => { window.dispatchEvent(event); });
  return event;
}

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  add.mockReset();
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

it('locates the visible source page through compact offscreen runs without walking every row', () => {
  const frame = container.appendChild(document.createElement('div'));
  frame.className = 'file-viewer-code-wrap';
  const code = frame.appendChild(document.createElement('div'));
  const total = SOURCE_GROUP_SIZE * 81;
  const center = 9_343;
  let measurements = 0;
  const bounds = (first: number, length: number) => {
    measurements++;
    return new DOMRect(0, (first - center) * 18 + 41, 600, length * 18);
  };
  frame.getBoundingClientRect = () => new DOMRect(0, 0, 600, 100);
  let active!: HTMLElement;
  for (let first = 1; first <= total; first += SOURCE_GROUP_SIZE) {
    const group = code.appendChild(document.createElement('div'));
    group.dataset.sourceFirst = String(first);
    group.getBoundingClientRect = () => bounds(first, SOURCE_GROUP_SIZE);
    group.appendChild(document.createElement('div')).className = 'file-viewer-run';
    if (first <= center && center < first + SOURCE_GROUP_SIZE) active = group;
  }
  code.dataset.sourceCursor = '1';
  expect(visibleSourceLine(code, total)).toBe(center);
  expect(measurements).toBeLessThanOrEqual(8);
  active.replaceChildren();
  const start = Number(active.dataset.sourceFirst);
  for (let line = start; line < start + SOURCE_GROUP_SIZE; line++) {
    const row = active.appendChild(document.createElement('div'));
    row.dataset.line = String(line);
    row.className = 'file-viewer-line';
    row.getBoundingClientRect = () => bounds(line, 1);
  }
  measurements = 0;
  expect(visibleSourceLine(code, total)).toBe(center);
  expect(measurements).toBeLessThanOrEqual(14);
  code.dataset.sourceCursor = String(center - 1);
  measurements = 0;
  expect(visibleSourceLine(code, total)).toBe(center - 1);
  expect(measurements).toBe(1);
  code.dataset.sourceCursor = String(center - 16);
  expect(visibleSourceLine(code, total)).toBe(center);
  active.dataset.sourceFirst = '0';
  expect(visibleSourceLine(code, total)).toBeNull();
});

it.each(['visible', 'gutter', 'away', 'passive', 'retired', 'hidden', 'replaced'])(
  'captures only the visible start of the live Find occurrence for a snapshot (%s)', mode => {
    const source = { ...file, content: '🕊 search search' };
    const hits = searchFile([source.content], 'search');
    const capture = { current: null as (() => SourcePoint | undefined) | null };
    let current = true;
    act(() => root.render(createElement(FileSource, {
      file: source, context, currentSource: () => current, captureLocation: capture,
      find: { hits, current: 1, passive: mode === 'passive' },
    })));
    const frame = container.querySelector<HTMLElement>('.file-viewer-code-wrap')!;
    frame.getBoundingClientRect = () => new DOMRect(20, 40, 300, 100);
    line(1).getBoundingClientRect = () => new DOMRect(20, 40, 50, 20);
    if (mode === 'retired') current = false;
    if (mode === 'hidden') frame.hidden = true;
    if (mode === 'replaced') line(1).parentElement!.dataset.line = '2';
    const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');
    Object.defineProperty(Range.prototype, 'getBoundingClientRect', {
      configurable: true, value: () => new DOMRect(mode === 'gutter' ? 35 : 120, mode === 'away' ? 150 : 70, 12, 18),
    });
    try {
      expect(capture.current?.()).toEqual(mode === 'visible' ? { line: 1, column: 11 } : undefined);
      expect(add).not.toHaveBeenCalled();
    } finally {
      if (original) Object.defineProperty(Range.prototype, 'getBoundingClientRect', original);
      else Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
    }
  },
);

it('retains only the visible linked or selected range when switching source surfaces', () => {
  const capture = { current: null as (() => SourcePoint | undefined) | null };
  act(() => root.render(createElement(FileSource, {
    file, context, initialLine: 2, initialEndLine: 4, captureLocation: capture,
  })));
  const frame = container.querySelector<HTMLElement>('.file-viewer-code-wrap')!;
  frame.getBoundingClientRect = () => new DOMRect(0, 0, 480, 160);
  for (let n = 1; n <= 5; n++) {
    line(n).parentElement!.getBoundingClientRect = () => new DOMRect(0, n * 20 - frame.scrollTop, 480, 20);
  }
  expect(capture.current?.()).toEqual({ line: 2, endLine: 4 });
  act(() => line(5).click());
  act(() => { line(4).dispatchEvent(new MouseEvent('click', { bubbles: true, shiftKey: true })); });
  expect(capture.current?.()).toEqual({ line: 4, endLine: 5 });
  frame.scrollTop = 130;
  expect(capture.current?.()).toBeUndefined();
  expect(add).not.toHaveBeenCalled();
});

it('retains only a confirmed plain line on the current read, retiring it on selection or symbol navigation', async () => {
  const memory = () => ({ remember: vi.fn(), forget: vi.fn(), restore: async () => null });
  const first = memory(), other = memory();
  let current = true;
  const show = async (reference: ReturnType<typeof memory>, number: number,
    kind: 'line' | 'symbol' | 'expired' | 'different') => {
    await act(async () => root.render(createElement(FileSource, {
      file, context, currentSource: () => current, tabReference: reference,
      symbolJump: {
        file: kind === 'different' ? { ...file } : file, line: number, column: 1, current: () => kind !== 'expired',
        clearSelection: true, rememberLine: kind !== 'symbol',
      },
    })));
  };
  await show(first, 2, 'line');
  expect(first.remember).toHaveBeenCalledExactlyOnceWith(2);
  expect(first.forget).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(line(2));
  act(() => { line(1).click(); });
  expect(first.forget).toHaveBeenCalledOnce();
  await show(first, 3, 'line');
  expect(first.remember).toHaveBeenLastCalledWith(3);
  expect(first.forget).toHaveBeenCalledOnce();
  await show(first, 1, 'symbol');
  expect(first.forget).toHaveBeenCalledTimes(2);
  expect(first.remember).toHaveBeenCalledTimes(2);
  expect(document.activeElement).toBe(line(1));
  await show(other, 2, 'expired');
  await show(other, 2, 'different');
  current = false;
  await show(other, 2, 'line');
  expect(document.activeElement).toBe(line(1));
  expect(other.remember).not.toHaveBeenCalled();
  expect(other.forget).not.toHaveBeenCalled();
  expect(first.remember).toHaveBeenCalledTimes(2);
  expect(add).not.toHaveBeenCalled();
});

it.each(['active', 'layout', 'wheel', 'keydown', 'pointerdown', 'blur', 'focus', 'scroll', 'find', 'cancel'])(
  'only corrects an unattended return to a formerly visible line after a layout change (%s)', action => {
    container.classList.add('file-viewer-panel');
    const tab = container.appendChild(document.createElement('button'));
    tab.className = 'file-tab-label';
    tab.setAttribute('aria-selected', 'true');
    const frame = container.appendChild(document.createElement('div'));
    const code = frame.appendChild(document.createElement('div'));
    const row = code.appendChild(document.createElement('div'));
    row.className = 'file-viewer-line';
    row.dataset.line = '1';
    row.dataset.jump = 'true';
    let height = 240;
    let lineTop = 115;
    frame.scrollLeft = 45;
    frame.scrollTop = 100;
    Object.defineProperties(frame, { scrollHeight: { value: 1200 }, scrollWidth: { value: 800 } });
    frame.getBoundingClientRect = () => new DOMRect(0, 0, 400, height);
    row.getBoundingClientRect = () => new DOMRect(0, lineTop - frame.scrollTop, 400, 20);
    tab.focus();
    const before = sourceLayout(code, 1)!;
    expect(before).toEqual({ width: 400, height: 240, scale: 1, wrap: false });
    if (action !== 'layout') height = 100;
    lineTop = 520;
    expect(sourceLayout(code, 1)).toBeUndefined();
    const pending = pendingSourceReturn(code);
    if (action === 'focus') container.appendChild(document.createElement('button')).focus();
    if (action === 'blur') window.dispatchEvent(new Event('blur'));
    if (action === 'scroll') frame.scrollTop = 155;
    if (action === 'find') container.appendChild(document.createElement('div')).className = 'file-find-bar';
    if (action === 'cancel') pending.cancel();
    if (['wheel', 'keydown', 'pointerdown'].includes(action)) code.dispatchEvent(new Event(action, { bubbles: true }));
    const focused = document.activeElement;
    pending.restore(1, before, { top: 100, left: 45 });
    expect(document.activeElement).toBe(focused);
    expect(frame.scrollTop).toBe(action === 'active' ? 480 : action === 'scroll' ? 155 : 100);
    expect(frame.scrollLeft).toBe(45);
    frame.scrollTop = 100;
    tab.focus();
    pending.restore(1, before, { top: 100, left: 45 });
    expect(frame.scrollTop).toBe(100);
  },
);

describe('Visual source references', () => {
  it('rechecks the live read before running a retained range command, shortcut or button', () => {
    container.classList.add('file-viewer-panel');
    const requests = vi.fn<(request: FileSelectionCommand | null) => void>();
    let owner = 1;
    let pending = false;
    const display = (id: number, readRevision: number) => act(() => root.render(createElement(FileSource, {
      file, readRevision, currentSource: () => owner === id, commentsReady: () => !pending,
      onSelectionCommands: requests, context: {
        ...context, commands: { shortcut: 'F2', matches: e => e.key === 'F2', current: () => true },
      },
    })));
    const choose = () => {
      act(() => { line(1).focus(); line(1).click(); });
      const event = new KeyboardEvent('keydown', { key: 'F2', bubbles: true, cancelable: true });
      act(() => { line(1).dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(true);
      const command = requests.mock.calls.at(-1)![0]!;
      expect(command.current()).toBe(true);
      return command;
    };
    display(1, 1);
    const old = choose();
    const button = attach();
    // The request begins synchronously before the pending render commits.
    pending = true;
    expect(old.current()).toBe(false);
    old.add();
    act(() => button.click());
    expect(shortcut().defaultPrevented).toBe(false);
    expect(add).not.toHaveBeenCalled();
    display(1, 1);
    expect(button.disabled).toBe(true);
    pending = false;
    display(1, 2);
    expect(document.activeElement).toBe(line(1));
    expect(attach().disabled).toBe(true);
    expect(button.isConnected).toBe(false);
    const replacement = choose();
    old.add();
    act(() => button.click());
    expect(add).not.toHaveBeenCalled();
    owner = 2;
    display(2, 2);
    expect(attach().disabled).toBe(true);
    expect(line(1).getAttribute('aria-pressed')).toBe('false');
    expect(replacement.current()).toBe(false);
    replacement.add();
    expect(add).not.toHaveBeenCalled();
    const fresh = choose();
    old.add();
    replacement.add();
    expect(add).not.toHaveBeenCalled();
    fresh.add();
    expect(add).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ detail: 'src/a.rs:1', text: 'outside' }));
  });

  it('releases only the current source selection, even if the next owner displays identical bytes', () => {
    const sourceEscape: { current: SourceEscape | null } = { current: null };
    let owner = 1;
    const display = (id: number) => act(() => root.render(createElement(FileSource, {
      file, context, sourceEscape, currentSource: () => owner === id,
    })));
    display(1);
    const first = line(1);
    first.focus();
    act(() => first.click());
    function escape(target: HTMLElement, handle = sourceEscape.current!) {
      const event = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
      target.addEventListener('keydown', e => { handle(e); }, { once: true });
      act(() => { target.dispatchEvent(event); });
      return event.defaultPrevented;
    }
    const stale = sourceEscape.current!;
    owner = 2;
    expect(escape(first)).toBe(false);
    expect(first.getAttribute('aria-pressed')).toBe('true');
    display(2);
    expect(escape(first)).toBe(false);
    act(() => first.click());
    expect(escape(first, stale)).toBe(false);
    expect(first.getAttribute('aria-pressed')).toBe('true');
    expect(escape(line(2))).toBe(false);
    expect(first.getAttribute('aria-pressed')).toBe('true');
    expect(escape(first)).toBe(true);
    expect(first.getAttribute('aria-pressed')).toBe('false');
    expect(add).not.toHaveBeenCalled();
    act(() => root.render(null));
    expect(sourceEscape.current).toBeNull();
  });

  it('clears only native text inside a focused read-only source', () => {
    const sourceEscape: { current: SourceEscape | null } = { current: null };
    act(() => root.render(createElement(FileSource, { file, sourceEscape, currentSource: () => true })));
    const code = container.querySelector<HTMLElement>('.file-viewer-code')!;
    const cells = code.querySelectorAll('code');
    const other = container.appendChild(document.createTextNode('other'));
    const selection = document.getSelection()!;
    code.focus();
    code.addEventListener('keydown', e => { sourceEscape.current!(e); });
    const escape = () => {
      const event = new KeyboardEvent('keydown', { key: 'Escape', cancelable: true, bubbles: true });
      act(() => { code.dispatchEvent(event); });
      return event.defaultPrevented;
    };
    selection.setBaseAndExtent(cells[0], 0, other, 2);
    expect(escape()).toBe(false);
    expect(selection.focusNode).toBe(other);
    selection.setBaseAndExtent(cells[1], cells[1].childNodes.length, cells[0], 0);
    expect(escape()).toBe(true);
    expect(selection.isCollapsed).toBe(true);
    expect(document.activeElement).toBe(code);
    expect(escape()).toBe(false);
    other.remove();
  });

  it.each([600, FLAT_SOURCE_LINES + 1])('pins only nearby rows or groups without rebuilding %i source lines', count => {
    const source = { ...file, path: 'rows.txt', content: Array(count).fill('source').join('\n') };
    const watched: Element[] = [];
    const disconnect = vi.fn();
    let nearby!: (target: Element, visible: boolean) => void;
    vi.stubGlobal('IntersectionObserver', class {
      constructor(notify: (entries: Partial<IntersectionObserverEntry>[]) => void, options: IntersectionObserverInit) {
        expect(options.root).toBe(container.querySelector('.file-viewer-code-wrap'));
        nearby = (target, isIntersecting) => notify([{ target, isIntersecting }]);
      }
      disconnect = disconnect;
      observe(row: Element) { watched.push(row); }
    });
    try {
      render(source);
      const code = container.querySelector<HTMLElement>('.file-viewer-code')!;
      const first = code.firstElementChild!;
      expect(code.hasAttribute('data-gutter-window')).toBe(true);
      expect(watched).toHaveLength(count <= FLAT_SOURCE_LINES ? count : Math.ceil(count / SOURCE_GROUP_SIZE));
      expect(watched[0]).toBe(first);
      const button = line(1);
      act(() => button.click());
      nearby(first, true);
      expect(first.hasAttribute('data-gutter-pin')).toBe(true);
      nearby(first, false);
      expect(first.hasAttribute('data-gutter-pin')).toBe(false);
      expect(line(1)).toBe(button);
      expect(button.getAttribute('aria-pressed')).toBe('true');
      render(file);
      expect(code.hasAttribute('data-gutter-window')).toBe(false);
      expect(disconnect).toHaveBeenCalledOnce();
      nearby(first, true);
      expect(first.hasAttribute('data-gutter-pin')).toBe(false);
      expect(attach().disabled).toBe(true);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('tracks a focused initial line before the user moves the gutter cursor', () => {
    let height = 240;
    const bounds = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
      if (this.classList.contains('file-viewer-code-wrap')) return new DOMRect(0, 0, 420, height);
      if (this.matches('[data-line="2"] button.file-viewer-ln')) {
        return new DOMRect(0, 190 - this.closest('.file-viewer-code-wrap')!.scrollTop, 46, 20);
      }
      return new DOMRect();
    });
    const resize: (() => void)[] = [];
    vi.stubGlobal('ResizeObserver', class {
      constructor(private notify: () => void) {}
      observe(node: Element) { if (node.matches('.file-viewer-code-wrap')) resize.push(this.notify); }
      disconnect() {}
    });
    try {
      act(() => root.render(createElement(FileSource, { file, context, initialLine: 2 })));
      const frame = container.querySelector<HTMLElement>('.file-viewer-code-wrap')!;
      expect(document.activeElement).toBe(line(2));
      height = 112;
      act(() => { for (const notify of resize) notify(); });
      expect(frame.scrollTop).toBe(144);
      expect(document.activeElement).toBe(line(2));
      expect(container.querySelector('[data-selected]')).toBeNull();
      expect(attach().disabled).toBe(true);
      expect(add).not.toHaveBeenCalled();
    } finally {
      bounds.mockRestore();
      vi.unstubAllGlobals();
    }
  });

  it.each(['focused', 'manual', 'covered', 'stale', 'replaced'])(
    'tracks only the focused gutter button on resize without moving the code horizontally (%s)', mode => {
      let current = true;
      const show = (readRevision: number) => act(() => root.render(createElement(FileSource, {
        file, context, readRevision, currentSource: () => current,
      })));
      show(1);
      const frame = container.querySelector<HTMLElement>('.file-viewer-code-wrap')!;
      const button = line(2);
      let height = 240;
      frame.getBoundingClientRect = () => new DOMRect(0, 0, 420, height);
      const bounds = vi.fn(() => new DOMRect(0, 190 - frame.scrollTop, 46, 20));
      button.getBoundingClientRect = bounds;
      const disconnect = vi.fn();
      let resize: (() => void) | undefined;
      vi.stubGlobal('ResizeObserver', class {
        constructor(private notify: () => void) {}
        observe(node: Element) { if (node === frame) resize = this.notify; }
        disconnect() { disconnect(); }
      });
      const modal = document.createElement('dialog');
      try {
        act(() => {
          button.focus();
          button.click();
        });
        const retained = resize!;
        expect(retained).toBeTypeOf('function');
        expect(button.getAttribute('aria-pressed')).toBe('true');
        frame.scrollLeft = 183;
        if (mode === 'manual') {
          frame.scrollTop = 300;
          frame.dispatchEvent(new Event('scroll'));
        } else if (mode === 'covered') {
          modal.open = true;
          document.body.appendChild(modal);
        } else if (mode === 'stale') current = false;
        else if (mode === 'replaced') show(2);
        height = 112;
        bounds.mockClear();
        act(() => retained());
        expect(bounds.mock.calls.length).toBeLessThanOrEqual(2);
        expect(frame.scrollTop).toBe(mode === 'focused' ? 144 : mode === 'manual' ? 300 : 0);
        expect(frame.scrollLeft).toBe(183);
        if (mode === 'replaced') expect(disconnect).toHaveBeenCalled();
        else {
          expect(button.getAttribute('aria-pressed')).toBe('true');
          expect(document.activeElement).toBe(button);
        }
        const top = frame.scrollTop;
        line(3).focus();
        expect(disconnect).toHaveBeenCalled();
        height = 80;
        act(() => retained());
        expect(frame.scrollTop).toBe(top);
        expect(document.activeElement).toBe(line(3));
        expect(add).not.toHaveBeenCalled();
      } finally {
        modal.remove();
        vi.unstubAllGlobals();
      }
    },
  );

  it.each(['visible', 'manual', 'focus', 'drag', 'replacement'])(
    'keeps both native endpoints and only follows a visible selection in this read (%s)', mode => {
      const plain = { ...file, path: 'a.txt', name: 'a.txt', extension: 'txt', language: null };
      const show = (readRevision: number) => act(() => root.render(createElement(FileSource, {
        file: plain, context, readRevision,
      })));
      show(1);
      const code = container.querySelector<HTMLElement>('.file-viewer-code')!;
      const frame = code.parentElement!;
      let width = 500;
      let height = 300;
      frame.getBoundingClientRect = () => new DOMRect(0, 0, width, height);
      line(1).getBoundingClientRect = () => new DOMRect(0, 0, 44, 20);
      let resize: (() => void) | undefined;
      const disconnect = vi.fn();
      vi.stubGlobal('ResizeObserver', class {
        constructor(private notify: () => void) {}
        observe(node: Element) { if (node === frame) resize = this.notify; }
        disconnect() { disconnect(); }
      });
      const selection = document.getSelection()!;
      try {
        code.focus();
        const cells = code.querySelectorAll('code');
        const anchor = cells[1]!.firstChild!;
        const focus = cells[0]!.firstChild!;
        if (mode === 'drag') act(() => {
          cells[0]!.dispatchEvent(new MouseEvent('pointerdown', { button: 0, bubbles: true }));
        });
        selection.setBaseAndExtent(anchor, 4, focus, 2);
        const range = selection.getRangeAt(0);
        const clone = range.cloneRange.bind(range);
        const bounds = vi.fn(() => new DOMRect(420 - frame.scrollLeft, 220 - frame.scrollTop, 0, 16));
        range.cloneRange = () => {
          const point = clone();
          point.getBoundingClientRect = bounds;
          return point;
        };
        act(() => { document.dispatchEvent(new Event('selectionchange')); });
        if (mode === 'drag') {
          expect(resize).toBeUndefined();
          act(() => { window.dispatchEvent(new Event('pointerup')); });
        }
        const stale = resize!;
        expect(stale).toBeTypeOf('function');
        if (mode === 'manual') {
          frame.scrollTop = 300;
          frame.dispatchEvent(new Event('scroll'));
        }
        if (mode === 'focus') line(1).focus();
        if (mode === 'replacement') show(2);
        const owner = document.activeElement;
        bounds.mockClear();
        width = 180;
        height = 120;
        act(() => stale());
        if (mode === 'visible' || mode === 'drag') {
          expect([frame.scrollTop, frame.scrollLeft]).toEqual([168, 308]);
          expect(bounds.mock.calls.length).toBeLessThanOrEqual(2);
          expect(selection.anchorNode).toBe(anchor);
          expect(selection.focusNode).toBe(focus);
          expect([selection.anchorOffset, selection.focusOffset]).toEqual([4, 2]);
          expect(owner).toBe(code);
        } else {
          expect([frame.scrollTop, frame.scrollLeft]).toEqual([mode === 'manual' ? 300 : 0, 0]);
          if (mode !== 'manual') expect(disconnect).toHaveBeenCalled();
        }
        expect(document.activeElement).toBe(owner);
        expect(add).not.toHaveBeenCalled();
      } finally {
        selection.removeAllRanges();
        vi.unstubAllGlobals();
      }
    },
  );

  it.each(['wrapped', 'column', 'manual', 'native', 'gutter', 'stale', 'replaced', 'passive'])(
    'keeps the right Find location across a viewport change (%s)', async mode => {
      const source = { ...file, content: 'prefix needle suffix' };
      const find = { hits: searchFile([source.content], 'needle'), current: 0, passive: mode === 'passive' };
      const wrapLines = mode !== 'column';
      let owner = true;
      let width = 450;
      let top = 85;
      let left = 210;
      const view = () => new DOMRect(30, 28, width, 152);
      const show = (withFind: boolean, readRevision = 1) => act(() => root.render(createElement(FileSource, {
        file: source, context, wrapLines, currentSource: () => owner, readRevision, find: withFind ? find : undefined,
      })));
      show(false);
      const frame = container.querySelector<HTMLElement>('.file-viewer-code-wrap')!;
      frame.getBoundingClientRect = view;
      line(1).getBoundingClientRect = () => new DOMRect(30, 90, 46, 20);
      const hit = () => new DOMRect(left - frame.scrollLeft, top - frame.scrollTop, 36, 15);
      const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');
      Object.defineProperty(Range.prototype, 'getBoundingClientRect', { configurable: true, value: hit });
      const listeners = new Set<() => void>();
      vi.stubGlobal('ResizeObserver', class {
        constructor(private callback: () => void) {}
        observe(node: Element) { if (node === frame) listeners.add(this.callback); }
        disconnect() { listeners.delete(this.callback); }
      });
      const resize = () => act(async () => {
        for (const notify of listeners) notify();
        await new Promise<void>(done => requestAnimationFrame(() => done()));
      });
      try {
        show(true);
        expect(listeners.size).toBe(1);
        const stale = [...listeners][0]!;
        const button = attach();
        act(() => line(1).focus());
        if (mode === 'manual') {
          frame.scrollTop = 340;
          await act(async () => {
            frame.dispatchEvent(new Event('scroll'));
            await new Promise<void>(done => requestAnimationFrame(() => done()));
          });
        } else if (mode === 'native') {
          const text = document.createTreeWalker(container.querySelector('code')!, NodeFilter.SHOW_TEXT).nextNode()!;
          const range = document.createRange();
          range.setStart(text, 1);
          range.setEnd(text, 4);
          document.getSelection()!.removeAllRanges();
          document.getSelection()!.addRange(range);
        } else if (mode === 'gutter') {
          act(() => line(1).click());
        } else if (mode === 'stale') owner = false;
        const focus = document.activeElement;
        width = 186;
        if (mode === 'column') left = 280;
        else top = 620;
        if (mode === 'replaced') {
          show(true, 2);
          expect(listeners.has(stale)).toBe(false);
          stale();
        }
        await resize();
        expect(document.activeElement).toBe(focus);
        if (mode === 'replaced') {
          expect(button.isConnected).toBe(false);
          expect(attach().disabled).toBe(true);
        } else expect(attach()).toBe(button);
        if (mode === 'wrapped') {
          expect(hit().top).toBeGreaterThan(view().top);
          expect(hit().bottom).toBeLessThan(view().bottom);
          expect(frame.scrollLeft).toBe(0);
        } else if (mode === 'column') {
          expect(hit().left).toBeGreaterThan(view().left + 46);
          expect(hit().right).toBeLessThan(view().right);
          expect(frame.scrollTop).toBe(0);
        } else {
          expect(frame.scrollTop).toBe(mode === 'manual' ? 340 : 0);
          expect(frame.scrollLeft).toBe(0);
          if (mode === 'native') expect(document.getSelection()?.toString()).toBe('ref');
          if (mode === 'gutter') expect(line(1).getAttribute('aria-pressed')).toBe('true');
        }
        const offset = [frame.scrollTop, frame.scrollLeft];
        top += 500;
        await resize();
        expect([frame.scrollTop, frame.scrollLeft]).toEqual(offset);
        expect(add).not.toHaveBeenCalled();
      } finally {
        document.getSelection()?.removeAllRanges();
        if (original) Object.defineProperty(Range.prototype, 'getBoundingClientRect', original);
        else Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
        vi.unstubAllGlobals();
      }
    },
  );

  it.each([38, 46])('reveals short source lines hidden by the %ipx sticky gutter only on deliberate movement', width => {
    const source = { ...file, content: 'before\n' + 'x'.repeat(3600) + 'needle\nshort\nlast' };
    render(source);
    const view = new DOMRect(92, 36, 616, 190);
    const frame = container.querySelector<HTMLElement>('.file-viewer-code-wrap')!;
    frame.getBoundingClientRect = () => view;
    const gutter = width * 1.2;
    for (const n of [1, 2, 3, 4]) {
      const button = line(n);
      button.getBoundingClientRect = () => new DOMRect(view.left, view.top + 20 * n, gutter, 20);
      button.nextElementSibling!.getBoundingClientRect = () =>
        new DOMRect(view.left + gutter + 12 - frame.scrollLeft * 1.2, view.top + 20 * n, n === 2 ? 27000 : 54, 20);
    }
    const key = (n: number, key: string, init?: KeyboardEventInit) => act(() => {
      line(n).dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }));
    });
    frame.scrollTop = 42;
    frame.scrollLeft = 22000;
    act(() => line(2).focus());
    expect(frame.scrollLeft).toBe(22000);
    act(() => line(2).click());
    expect(frame.scrollLeft).toBe(22000);
    key(2, 'ArrowDown', { altKey: true });
    expect(frame.scrollLeft).toBe(22000);
    key(2, 'ArrowDown', { shiftKey: true });
    expect(document.activeElement).toBe(line(3));
    expect(line(2).getAttribute('aria-pressed')).toBe('true');
    expect(line(3).getAttribute('aria-pressed')).toBe('true');
    expect(frame.scrollLeft).toBe(0);
    frame.scrollLeft = 20;
    key(3, 'End');
    expect(document.activeElement).toBe(line(4));
    expect(frame.scrollLeft).toBe(20);
    frame.scrollLeft = 22000;
    key(4, 'Home');
    expect(document.activeElement).toBe(line(1));
    expect(frame.scrollLeft).toBe(0);
    frame.scrollLeft = 22000;
    act(() => line(4).click());
    expect(frame.scrollLeft).toBe(0);
    expect(frame.scrollTop).toBe(42);
    // Empty or unmeasured text has no hidden column to reveal.
    frame.scrollLeft = 90;
    line(1).nextElementSibling!.getBoundingClientRect = () => new DOMRect();
    act(() => line(1).click());
    expect(frame.scrollLeft).toBe(90);
    expect(add).not.toHaveBeenCalled();
  });

  it.each([38, 46])('reveals a Find hit behind the %ipx gutter without moving a passive or visible match', width => {
    const source = { ...file, content: 'x'.repeat(100) + 'needle' + 'y'.repeat(100) };
    render(source);
    const frame = container.querySelector<HTMLElement>('.file-viewer-code-wrap')!;
    const zoom = 1.25;
    const view = new DOMRect(100, 110, 480, 200);
    const gutter = new DOMRect(view.left, 130, width * zoom, 20);
    Object.defineProperty(frame, 'offsetWidth', { value: view.width / zoom });
    frame.getBoundingClientRect = () => view;
    line(1).getBoundingClientRect = () => gutter;
    frame.scrollLeft = 300;
    const hit = () => new DOMRect(125 + (300 - frame.scrollLeft) * zoom, 130, 60, 20);
    const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');
    Object.defineProperty(Range.prototype, 'getBoundingClientRect', { configurable: true, value: hit });
    try {
      const hits = searchFile([source.content], 'needle');
      const show = (passive: boolean) => act(() => root.render(createElement(FileSource, {
        file: source, context, find: { hits, current: 0, passive },
      })));
      show(true);
      expect(frame.scrollLeft).toBe(300);
      expect(hit().left).toBeLessThan(gutter.right);
      show(false);
      expect(hit().left).toBeGreaterThan(gutter.right);
      expect(hit().right).toBeLessThan(view.right);
      frame.scrollLeft += 12;
      const moved = frame.scrollLeft;
      show(false);
      expect(frame.scrollLeft).toBe(moved);
      expect(frame.scrollTop).toBe(0);
      expect(attach().disabled).toBe(true);
    } finally {
      if (original) Object.defineProperty(Range.prototype, 'getBoundingClientRect', original);
      else Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
    }
  });

  function show(initialLine: number, initialEndLine: number, source = file, suspended = false) {
    act(() => root.render(createElement(FileSource, { initialLine, initialEndLine, file: source, context, suspended })));
  }

  it('focuses the first referenced line without selecting it, then yields to a real selection', () => {
    show(2, 4);
    expect(document.activeElement).toBe(line(2));
    expect(line(2).getAttribute('aria-description')).toContain('Lines 2–4 highlighted');
    expect(container.querySelectorAll('[data-jump-range]')).toHaveLength(3);
    expect(container.querySelectorAll('[data-jump]')).toHaveLength(1);
    expect(container.querySelectorAll('[data-selected]')).toHaveLength(0);
    expect(attach().disabled).toBe(true);
    expect(shortcut().defaultPrevented).toBe(false);
    expect(add).not.toHaveBeenCalled();
    act(() => line(4).click());
    expect(container.querySelectorAll('[data-jump-range]')).toHaveLength(0);
    expect(container.querySelectorAll('[data-selected]')).toHaveLength(1);
    expect(attach().disabled).toBe(false);
    act(() => attach().click());
    expect(add).toHaveBeenCalledExactlyOnceWith({
      role: 'file', detail: 'src/a.rs:4', turnId: '', messageId: null, text: '\treturn x;',
    });
  });

  it('clips away an incomplete line and discards stale numbering on refresh', () => {
    const clipped = { ...file, truncated: true };
    show(3, 10, clipped);
    expect(container.querySelectorAll('[data-jump-range]')).toHaveLength(2);
    expect(line(5).parentElement?.hasAttribute('data-jump-range')).toBe(false);
    expect(container.textContent).toContain('Lines 3–4 highlighted (requested through 10)');
    act(() => line(1).focus());
    show(3, 10, { ...clipped, content: 'a\nb\nc\nd\n' });
    expect(document.activeElement).toBe(line(1));
    expect(container.querySelector('[data-jump-range]')).toBeNull();
    expect(attach().disabled).toBe(true);
  });

  it('caps very large references without adding rows or selecting new content', () => {
    show(3, 0xffff_ffff, { ...file, content: 'entry\n'.repeat(2004) });
    expect(container.querySelectorAll('[data-line]')).toHaveLength(2004);
    expect(container.querySelectorAll('[data-jump-range]')).toHaveLength(2000);
    expect(container.textContent).toContain('Lines 3–2002 highlighted (requested through 4294967295)');
    expect(attach().disabled).toBe(true);
  });

  it('does not jump into a suspended viewer or replay when the priority dialog closes', () => {
    show(2, 3, file, true);
    show(2, 3);
    expect(document.activeElement).not.toBe(line(2));
    expect(container.querySelector('[data-jump-range]')).toBeNull();
  });
});

describe('File context for a chat', () => {
  it('captures a reversed range with layout and line provenance, and supports dedupe and removal', () => {
    render();
    expect(attach().disabled).toBe(true);
    act(() => line(4).click());
    act(() => { line(2).dispatchEvent(new MouseEvent('click', { bubbles: true, shiftKey: true })); });
    expect(container.querySelectorAll('[data-selected]')).toHaveLength(3);
    expect(attach().getAttribute('aria-keyshortcuts')).toBe('Control+Shift+L');
    expect(shortcut().defaultPrevented).toBe(true);
    expect(add).toHaveBeenCalledOnce();
    const draft = add.mock.calls[0]![0];
    expect(draft.detail).toBe('src/a.rs:2-4');
    const { quotes } = addMessageQuote([], draft, { id: 's1' });
    expect(composePromptWithQuotes('Explain', quotes)).toBe(
      'Quoted context:\n> [File · src/a.rs:2-4]   let x = 2;\n>\n> \treturn x;\n\nExplain',
    );
    expect(addMessageQuote(quotes, draft, { id: 's2' }).added).toBe(false);
    expect(removeMessageQuote(quotes, 's1')).toEqual([]);
  });

  it('captures complete lines from native text selection and excludes a zero-offset endpoint', () => {
    render();
    const range = document.createRange();
    // Shiki may have already split the source into token spans by the
    // time the user starts selecting. Keep both endpoints at the exact
    // same character offsets in either DOM.
    function point(line: number, offset: number): [Node, number] {
      const code = container.querySelector('[data-line="' + line + '"] code')!;
      const text = document.createTreeWalker(code, NodeFilter.SHOW_TEXT);
      for (let node = text.nextNode(); node; node = text.nextNode()) {
        const length = node.nodeValue!.length;
        if (offset <= length) return [node, offset];
        offset -= length;
      }
      throw new Error('Selection endpoint is outside the source line');
    }
    range.setStart(...point(2, 4));
    range.setEnd(...point(5, 0));
    expect(range.toString().startsWith('t x = 2;')).toBe(true);
    act(() => {
      const selection = document.getSelection()!;
      selection.removeAllRanges();
      selection.addRange(range);
      document.dispatchEvent(new Event('selectionchange'));
    });
    act(() => attach().click());
    expect(add).toHaveBeenCalledWith({
      role: 'file', turnId: '', messageId: null, detail: 'src/a.rs:2-4', text: '  let x = 2;\n\n\treturn x;',
    });
  });

  it('supports keyboard extension, respects unbinding and drops selection when the file changes', () => {
    render(file, { ...context, matches: () => false, shortcut: '' });
    act(() => line(1).click());
    act(() => { line(1).dispatchEvent(new KeyboardEvent('keydown', {
      key: 'ArrowDown', shiftKey: true, bubbles: true,
    })); });
    expect(line(2).getAttribute('aria-pressed')).toBe('true');
    expect(document.activeElement).toBe(line(2));
    expect(shortcut().defaultPrevented).toBe(false);
    render({ ...file, content: 'new\ncontent' });
    expect(attach().disabled).toBe(true);
    expect(shortcut().defaultPrevented).toBe(false);
    expect(add).not.toHaveBeenCalled();
  });

  it('never silently truncates the selected source, even above ordinary quote limits', () => {
    render({ ...file, truncated: true, content: 'z'.repeat(2000) + '\n' + 'x'.repeat(12001) + '\npartial' });
    act(() => line(3).click());
    expect(attach().disabled).toBe(true);
    expect(container.textContent).toContain('incomplete');
    act(() => line(2).click());
    expect(attach().disabled).toBe(true);
    act(() => line(1).click());
    act(() => attach().click());
    const { quotes } = addMessageQuote([], add.mock.calls[0]![0], { id: 's1' });
    expect(composePromptWithQuotes('?', quotes)).toContain('z'.repeat(2000));
  });

  it('allows notes on complete blank lines, blocks partial anchors and refuses to clip long comments', async () => {
    const source = { ...file, content: '\n' + 'x'.repeat(12_001) + '\npartial', truncated: true };
    const fingerprint = await sourceFingerprint(source);
    const digest = vi.spyOn(crypto.subtle, 'digest');
    const item = { first: 2, last: 2, id: '1'.repeat(32), body: 'Long line', fingerprint };
    const save = vi.fn(() => null);
    render(source, { ...context, comments: { draft: false, items: [item], save } });
    await act(async () => { await Promise.all(digest.mock.results.map((result) => result.value)); });
    const action = (id: string) => container.querySelector<HTMLButtonElement>('[data-source-focus="' + id + '"]')!;
    act(() => line(1).click());
    expect(attach().disabled).toBe(true);
    expect(action('new').disabled).toBe(false);
    act(() => line(3).click());
    expect(attach().disabled).toBe(true);
    expect(action('new').disabled).toBe(true);
    act(() => action('list').click());
    const quote = Array.from(container.querySelectorAll<HTMLButtonElement>('.source-comment button'))
      .find((button) => button.textContent === 'Add to chat')!;
    act(() => quote.click());
    expect(container.querySelector('[role=alert]')?.textContent).toContain('exceed 12,000');
    expect(add).not.toHaveBeenCalled();
    expect(save).not.toHaveBeenCalled();
  });

  it('only opens a keyboard note for an available fingerprint and waits for explicit save', async () => {
    const save = vi.fn(() => null);
    const digest = vi.spyOn(crypto.subtle, 'digest');
    let ready = true;
    try {
      act(() => root.render(createElement(FileSource, {
        file, initialLine: 2, commentsReady: () => ready,
        context: { ...context, comments: { draft: false, items: [], save } },
      })));
      const button = line(2);
      const frame = button.closest<HTMLElement>('.file-viewer-code-wrap')!;
      frame.getBoundingClientRect = () => new DOMRect(0, 0, 400, 160);
      button.getBoundingClientRect = () => new DOMRect(8, 26, 32, 18);
      const begin = () => {
        const event = new KeyboardEvent('keydown', { key: 'c', cancelable: true, bubbles: true });
        act(() => { button.dispatchEvent(event); });
        return event.defaultPrevented;
      };
      expect(begin()).toBe(false);
      await act(async () => { await Promise.all(digest.mock.results.map(result => result.value)); });
      ready = false;
      expect(begin()).toBe(false);
      ready = true;
      expect(begin()).toBe(true);
      const input = container.querySelector<HTMLTextAreaElement>('[data-source-editor] textarea')!;
      expect(document.activeElement).toBe(input);
      act(() => {
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(input, 'Check this');
        input.dispatchEvent(new Event('input', { bubbles: true }));
      });
      expect(save).not.toHaveBeenCalled();
      await act(async () => container.querySelector<HTMLButtonElement>('[data-source-editor] .button-primary')!.click());
      expect(save).toHaveBeenCalledExactlyOnceWith([expect.objectContaining({ first: 2, last: 2, body: 'Check this' })],
        expect.any(String), expect.any(Function));
      expect(add).not.toHaveBeenCalled();
    } finally {
      digest.mockRestore();
    }
  });

  it('keeps the original passive viewer when no chat is writable', () => {
    act(() => root.render(createElement(FileSource, { file })));
    expect(attach()).toBeNull();
    expect(line(1)).toBeNull();
    expect(container.querySelectorAll('code')).toHaveLength(5);
    expect(shortcut().defaultPrevented).toBe(false);
  });
});
