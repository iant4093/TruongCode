// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { selectedPoint } from '../lib/fileDefinition';
import { SourceJumpHistory, type SourceStep } from '../lib/sourceJumpHistory';
import { FileViewer } from '../components/FileViewer';
import {
  cancelWorkspaceFileSymbols, openWorkspaceDefinition, workspaceFileDefinitions, workspaceFileSymbols, workspaceFileStat, type FileSymbols, type WorkspaceFileContent,
  type workspaceFileLocations,
} from '../contract';

vi.mock('../contract', async original => ({
  ...await original<typeof import('../contract')>(),
  workspaceFileSymbols: vi.fn(), cancelWorkspaceFileSymbols: vi.fn(),
  workspaceFileDefinitions: vi.fn(), openWorkspaceDefinition: vi.fn(),
  workspaceFileStat: vi.fn(),
}));

const workspace = 'C:/Work';
const path = 'src/test.rs';
const content = 'first\r\nα🕊z\r\nlast\r\n';
const file: WorkspaceFileContent = {
  name: 'test.rs', dir: 'src', path, language: 'Rust', extension: 'rs', truncated: false, binary: false,
  content, size: new TextEncoder().encode(content).length, mtime_ms: 3,
  outline_ticket: 'a15b6456-e122-4359-b3cc-f70eabc442ec',
};
const reply: FileSymbols = { truncated: true, symbols: [
  { name: 'First', kind: 'class', line: 1, end_line: 3, depth: 0, column: 1 },
  { name: 'δ<fn>', kind: 'method', line: 2, end_line: 2, depth: 1, column: 4 },
] };
const unexpected = vi.fn();
const tabs = {
  tabs: { workspace, root: 'root', active: path, paths: [path], closed: [] },
  isMac: false, overrides: {}, onAction: unexpected, onNew: unexpected,
};
const lookup = vi.mocked(workspaceFileSymbols);
const cancel = vi.mocked(cancelWorkspaceFileSymbols);
const scroll = Element.prototype.scrollIntoView;
let root: Root, host: HTMLDivElement, current: boolean;
const get = (selector: string) => host.querySelector<HTMLElement>(selector);
const click = (selector: string) => act(async () => {
  const button = get(selector);
  expect(button, selector + ' in ' + host.textContent).not.toBeNull();
  button!.click();
});
const toggle = '.file-outline-toggle';
const panel = '.file-outline';
const filter = () => get(panel + ' input') as HTMLInputElement;
const load = panel + ' button.button';
const key = async (key: string, options: KeyboardEventInit = {}) => {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
  await act(async () => { document.activeElement!.dispatchEvent(event); });
  return event.defaultPrevented;
};
const draw = (overrides: Partial<ComponentProps<typeof FileViewer>> = {}) => act(async () => {
  // The stat and snapshot must describe the same on-disk bytes. A mismatch
  // triggers the viewer's normal automatic refresh before the menu opens.
  if (overrides.file) vi.mocked(workspaceFileStat).mockResolvedValue({
    path, exists: true, size: overrides.file.size, mtime_ms: overrides.file.mtime_ms,
  });
  root.render(createElement(FileViewer, {
    tabs, path, file, expectedWorkspace: workspace, outlineSession: 'owner', currentFile: () => current,
    editors: [], revealLabel: 'Reveal', loading: false, error: null,
    onOpenFile: unexpected, onOpenInEditor: unexpected, onRefresh: () => unexpected('refresh'), onRetry: () => unexpected('retry'),
    onClose: () => unexpected('close'), onReveal: unexpected, fileContext: { onAdd: unexpected, matches: () => false, shortcut: '' },
    ...overrides,
  }));
});

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  Element.prototype.scrollIntoView = vi.fn();
  vi.mocked(workspaceFileStat).mockReset().mockResolvedValue({ path, exists: true, size: file.size, mtime_ms: file.mtime_ms });
  lookup.mockReset().mockResolvedValue(reply);
  cancel.mockReset().mockResolvedValue(undefined);
  unexpected.mockReset();
  current = true;
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Element.prototype.scrollIntoView = scroll;
  vi.unstubAllGlobals();
  expect(unexpected).not.toHaveBeenCalled();
});

it('never loads on render, disclosure, Escape, or with missing proof or missing owner', async () => {
  await draw();
  await click(toggle);
  expect(await key('Escape')).toBe(true);
  expect(document.activeElement).toBe(get(toggle));
  for (const args of [
    { file: { ...file, outline_ticket: undefined } }, { file: { ...file, outline_ticket: 'not a ticket' } },
    { file: { ...file, size: 1 } }, { file: { ...file, truncated: true } },
    { file: { ...file, dir: 'mismatch' } }, { file: { ...file, binary: true } },
    { expectedWorkspace: 'D:/Work' }, { currentFile: undefined }, { outlineSession: undefined },
    { tabs: { ...tabs, tabs: { ...tabs.tabs, active: 'other.rs' } } },
  ]) {
    await draw(args);
    expect(get(toggle)).toBeNull();
  }
  expect(lookup).not.toHaveBeenCalled();
  expect(cancel).not.toHaveBeenCalled();
});

it('requires a deliberate plain activation before sending the outline to a server', async () => {
  await draw();
  await click(toggle);
  const button = get(load)!;
  expect(document.activeElement).toBe(button);
  const modifiers = [{ metaKey: true }, { ctrlKey: true }, { altKey: true }, { shiftKey: true }];
  for (const input of ['Enter', ' ']) {
    for (const flags of [...modifiers, { repeat: true }, { isComposing: true }, { keyCode: 229 }]) {
      expect(await key(input, flags)).toBe(true);
    }
    // The browser supplies the native click for unmodified Enter or Space.
    expect(await key(input)).toBe(false);
  }
  const press = (flags: MouseEventInit) => button.dispatchEvent(new MouseEvent('mousedown', {
    bubbles: true, cancelable: true, detail: 1, ...flags,
  }));
  expect(press({})).toBe(true);
  expect(press({ button: 2 })).toBe(true);
  button.blur();
  expect(press({ shiftKey: true })).toBe(true);
  button.focus();
  for (const flags of [...modifiers, { detail: 2 }]) expect(press(flags)).toBe(false);
  for (const flags of [...modifiers, { button: 1 }, { button: 2 }, { detail: 2 }]) {
    await act(async () => { button.dispatchEvent(new MouseEvent('click', { bubbles: true, ...flags })); });
  }
  const cancelled = new MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 });
  cancelled.preventDefault();
  await act(async () => { button.dispatchEvent(cancelled); });
  expect(lookup).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(button);
  await click(load);
  expect(lookup).toHaveBeenCalledOnce();
  expect(document.activeElement).toBe(filter());
});

it('holds the outline while the normal old-size probe refreshes stale text', async () => {
  vi.mocked(workspaceFileStat).mockResolvedValue({ path, exists: true, size: 1, mtime_ms: 3 });
  let finish!: (file: WorkspaceFileContent | null) => void;
  const refresh = vi.fn(() => new Promise<WorkspaceFileContent | null>(resolve => { finish = resolve; }));
  await draw({ onRefresh: refresh });
  expect(refresh).toHaveBeenCalledOnce();
  expect(get(toggle)).toBeNull();
  expect(lookup).not.toHaveBeenCalled();
  await act(async () => finish(null));
});

async function filterSymbols(value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(filter(), value);
    filter().dispatchEvent(new Event('input', { bubbles: true }));
  });
}

const symbolIndex = () => get('.file-outline [aria-selected="true"]')?.dataset.choiceIndex;
const duplicates: FileSymbols = {
  truncated: false,
  symbols: Array.from({ length: 21 }, (_, i) => ({
    name: [0, 4, 10].includes(i) ? 'RenderTile' : 'Routine' + i, kind: 'method' as const,
    depth: 0, line: 2, column: i === 4 ? 4 : 1, end_line: 2,
  })),
};

it('retains a specific duplicate and UTF-16 column across narrowing and widening, without another lookup', async () => {
  lookup.mockResolvedValue(duplicates);
  await draw();
  await click(toggle);
  await click(load);
  for (let i = 0; i < 4; i++) await key('ArrowDown');
  expect(symbolIndex()).toBe('4');
  await filterSymbols('tile');
  expect(symbolIndex()).toBe('1');
  await filterSymbols('RenderTile');
  expect(symbolIndex()).toBe('1');
  await filterSymbols('');
  expect(symbolIndex()).toBe('4');
  await filterSymbols('Tile');
  const selected = get('.file-outline [aria-selected="true"]');
  expect(filter().getAttribute('aria-activedescendant')).toBe(selected?.id);
  expect(selected?.textContent).toContain('2:4');
  await key('Enter');
  expect(document.activeElement).toBe(get('[data-line="2"] button'));
  expect(get('.file-viewer-code')?.getAttribute('aria-description')).toContain('Line 2, column 4');
  await click(toggle);
  expect(symbolIndex()).toBe('0');
  expect(lookup).toHaveBeenCalledOnce();
});

it('pages the file symbol filter without overriding text editing, IME or explicit fresh search defaults', async () => {
  lookup.mockResolvedValue(duplicates);
  await draw();
  await click(toggle);
  await click(load);
  expect(filter().getAttribute('aria-keyshortcuts')).toContain('PageUp PageDown');
  expect(filter().getAttribute('aria-keyshortcuts')).toContain('Home End');
  for (const options of [{ ctrlKey: true }, { shiftKey: true }, { metaKey: true }, { altKey: true },
    { isComposing: true }, { keyCode: 229 }]) expect(await key('PageDown', options)).toBe(false);
  filter().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
  expect(await key('PageDown')).toBe(false);
  expect(await key('End')).toBe(false);
  expect(await key('Enter')).toBe(false);
  filter().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
  expect(symbolIndex()).toBe('0');
  expect(await key('PageDown')).toBe(true);
  expect(symbolIndex()).toBe('8');
  expect(await key('End')).toBe(true);
  expect(symbolIndex()).toBe('20');
  expect(await key('PageUp')).toBe(true);
  expect(symbolIndex()).toBe('12');
  expect(await key('Home')).toBe(true);
  expect(symbolIndex()).toBe('0');
  await filterSymbols('Routine');
  expect(symbolIndex()).toBe('0');
  expect(filter().getAttribute('aria-keyshortcuts')).not.toContain('Home');
  expect(await key('Home')).toBe(false);
  expect(await key('End')).toBe(false);
  await filterSymbols('');
  expect(symbolIndex()).toBe('0');
  await key('ArrowDown');
  await filterSymbols('no result');
  expect(symbolIndex()).toBeUndefined();
  await filterSymbols('Routine');
  expect(symbolIndex()).toBe('0');
  expect(lookup).toHaveBeenCalledOnce();
  expect(document.activeElement).toBe(filter());
});

it.each(['snapshot', 'path', 'session'])('drops a filtered symbol on a replaced %s with the same source bytes', async reason => {
  lookup.mockResolvedValue(duplicates);
  await draw();
  await click(toggle);
  await click(load);
  await key('End');
  await filterSymbols('Routine');
  const original = filter();
  const next = { ...file, name: 'other.rs', path: 'src/other.rs' };
  if (reason === 'path') await draw({
    file: next, path: next.path, tabs: { ...tabs, tabs: { ...tabs.tabs, active: next.path, paths: [next.path] } },
  });
  else await draw(reason === 'snapshot' ? { file: { ...file } } : { outlineSession: 'another' });
  expect(original.isConnected).toBe(false);
  original.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  expect(get('[data-jump]')).toBeNull();
  await click(toggle);
  expect(get(load)).not.toBeNull();
  expect(lookup).toHaveBeenCalledOnce();
});

it('filters locally, observes IME and jumps in the same file without reusing a prior range or quoting', async () => {
  await draw({ initialLine: 1, initialEndLine: 3 });
  await click(toggle);
  await click(load);
  expect(get(panel)?.textContent).toContain('Some symbols were omitted.');
  expect(document.activeElement).toBe(filter());
  expect(await key('Enter', { isComposing: true })).toBe(false);
  expect(await key('Enter', { keyCode: 229 })).toBe(false);
  expect(await key('ArrowUp')).toBe(true);
  expect(get('[role="option"][aria-selected="true"]')?.textContent).toContain('δ<fn>');
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(filter(), 'METHOD');
    filter().dispatchEvent(new Event('input', { bubbles: true }));
  });
  expect(host.querySelectorAll('[role="option"]')).toHaveLength(1);
  expect(filter().getAttribute('aria-activedescendant')).toBe(get('[role="option"]')?.id);
  await key('Enter');
  expect(document.activeElement).toBe(get('[data-line="2"] button'));
  expect(get('.file-viewer-code')?.getAttribute('aria-description')).toContain('Line 2, column 4');
  expect(get('[data-jump-range], .file-viewer-line[data-selected]')).toBeNull();
  await click(toggle);
  expect(filter().value).toBe('');
  await key('Escape');
  expect(lookup).toHaveBeenCalledOnce();
  expect(cancel).not.toHaveBeenCalled();
  await draw({ file: { ...file } });
  expect(get('[data-jump]')).toBeNull();
});

it.each(['watch', 'workspace', 'session', 'snapshot', 'suspend', 'owner', 'unmount'])(
  'cancels exactly its own request and discards its late result on %s', async change => {
    let finish!: (result: FileSymbols) => void;
    lookup.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    await draw();
    await click(toggle);
    await click(load);
    const request = lookup.mock.calls[0]![3];
    if (change === 'watch') {
      vi.mocked(workspaceFileStat).mockResolvedValue({ path, exists: false, size: 0, mtime_ms: 0 });
      await draw({ watchEvent: { seq: 3, kind: 'removed' } });
      expect(get(toggle)).toBeNull();
    }
    if (change === 'workspace') await draw({ expectedWorkspace: 'C:/Else' });
    if (change === 'session') await draw({ outlineSession: 'new' });
    if (change === 'snapshot') await draw({ file: { ...file, content: content.replace('first', 'other') } });
    if (change === 'suspend') await draw({ suspended: true });
    if (change === 'owner') { current = false; await draw(); }
    if (change === 'unmount') act(() => root.render(null));
    expect(cancel).toHaveBeenCalledExactlyOnceWith(request);
    expect(get(panel)).toBeNull();
    await act(async () => finish(reply));
    expect(get('[role=option], [data-jump]')).toBeNull();
    expect(cancel).toHaveBeenCalledOnce();
  },
);

it.each(['active', 'other control', 'blur', 'left', 'background', 'modal', 'owner', 'session', 'tabs', 'unrelated render'])(
  'restores the selected tab only for a watched, focused lookup (%s)', async state => {
    const focused = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    const overlay = document.createElement('div');
    let finish!: (result: FileSymbols) => void;
    lookup.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    try {
      await draw();
      await click(toggle);
      await click(load);
      const tab = get('.file-tabs [aria-selected=true]')!;
      const close = get('.file-viewer-close')!;
      expect(get(panel)?.contains(document.activeElement)).toBe(true);
      if (state === 'other control') await act(async () => close.focus());
      if (state === 'blur') await act(async () => { window.dispatchEvent(new Event('blur')); });
      if (state === 'left') await act(async () => { (document.activeElement as HTMLElement).blur(); });
      if (state === 'background') focused.mockReturnValue(false);
      if (state === 'modal') {
        overlay.setAttribute('aria-modal', 'true');
        document.body.append(overlay);
      }
      if (state === 'owner') current = false;
      vi.mocked(workspaceFileStat).mockResolvedValue({ path, exists: false, size: 0, mtime_ms: 0 });
      if (state === 'unrelated render') await draw({ file: { ...file } });
      else await draw({
        watchEvent: { seq: 2, kind: 'removed' },
        outlineSession: state === 'session' ? 'elsewhere' : 'owner',
        tabs: state === 'tabs' ? { ...tabs, tabs: { ...tabs.tabs } } : tabs,
      });
      expect(get(panel)).toBeNull();
      expect(document.activeElement).toBe(state === 'active' ? tab : state === 'other control' ? close : document.body);
      await act(async () => close.focus());
      await act(async () => finish(reply));
      expect(document.activeElement).toBe(close);
      expect(lookup).toHaveBeenCalledOnce();
      expect(cancel).toHaveBeenCalledExactlyOnceWith(lookup.mock.calls[0]![3]);
    } finally {
      focused.mockRestore();
      overlay.remove();
    }
  },
);

it('drops a canceled answer after retry and does not expose host error strings or resend', async () => {
  let finish!: (result: FileSymbols) => void;
  lookup.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockRejectedValueOnce('PRIVATE /tmp/internal');
  await draw();
  await click(toggle);
  await click(load);
  await key('Escape');
  await click(toggle);
  await click(load);
  await act(async () => finish(reply));
  expect(get(panel)?.textContent).not.toContain('PRIVATE');
  expect(get(panel + ' [role="alert"]')).not.toBeNull();
  expect(lookup).toHaveBeenCalledTimes(2);
  await click(load);
  const consumer = lookup.mock.calls[0]![3].consumer;
  expect(lookup.mock.calls.map(call => call[3])).toEqual([1, 2, 3].map(sequence => ({ consumer, sequence })));
  expect(cancel).toHaveBeenCalledExactlyOnceWith({ consumer, sequence: 1 });
  expect(get('[role=option]')).not.toBeNull();
});

it('keeps the outline retry deliberate and focused after a stopped server', async () => {
  lookup.mockRejectedValueOnce('The configured language server is unavailable.')
    .mockRejectedValueOnce('The configured language server is unavailable.');
  await draw();
  await click(toggle);
  for (let attempt = 1; attempt <= 2; attempt++) {
    await click(load);
    expect(get(panel + ' [role="alert"]')?.textContent).toContain('“Load file symbols”');
    expect(document.activeElement).toBe(get(load));
    expect(await key('Enter', { repeat: true })).toBe(true);
    expect(lookup).toHaveBeenCalledTimes(attempt);
  }
  await click(load);
  expect(get(panel + ' [role="alert"]')).toBeNull();
  expect(lookup.mock.calls.map(call => call[3].sequence)).toEqual([1, 2, 3]);
  expect(get(panel + ' [role=option]')).not.toBeNull();
  expect(document.activeElement).toBe(filter());
});

describe('Go to definition', () => {
  const show = '.file-definition-toggle';
  const action = '.file-definition .button-primary';
  const option = '.file-definition [role=option]';
  const selected = option + '[aria-selected=true]';
  const input = () => get('.file-definition input') as HTMLInputElement;
  const enter = vi.fn();
  const find = vi.mocked(workspaceFileDefinitions);
  const locate = vi.fn<typeof workspaceFileLocations>();
  const open = vi.mocked(openWorkspaceDefinition);
  const props = { onOpenDefinition: enter };
  const all = { ...props, findLocations: locate };
  const same = { id: 'aabbccdd-4455-4678-9393-777777777771', path, line: 2, column: 4 };
  const other = { ...same, id: 'aabbccdd-4455-4678-9393-777777777772', path: 'src/other.rs' };
  const result = { locations: [same, other], truncated: true };
  const destination = { ...file, path: other.path, name: 'other.rs' };
  const opened = { file: destination, line: 2, column: 4 };

  const type = (value: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input(), value);
    input().dispatchEvent(new Event('input', { bubbles: true }));
  });
  const begin = async () => {
    await click(show);
    await type('2:4');
    await click(action);
  };
  beforeEach(() => {
    find.mockReset().mockResolvedValue(result);
    locate.mockReset().mockResolvedValue(result);
    open.mockReset().mockResolvedValue(opened);
    enter.mockReset();
  });
  afterEach(() => document.getSelection()?.removeAllRanges());

  it('does not load automatically, on an invalid point or outside a trusted source', async () => {
    await draw();
    expect(get(show)).toBeNull();
    for (const overrides of [
      { file: { ...file, outline_ticket: undefined } }, { file: { ...file, truncated: true } },
      { outlineSession: undefined }, { expectedWorkspace: 'C:/Else' }, { currentFile: undefined },
    ]) {
      await draw({ ...props, ...overrides });
      expect(get(show)).toBeNull();
    }
    await draw(props);
    await click(show);
    expect(document.activeElement).toBe(input());
    expect(get('.file-definition')?.textContent).toContain('configured local language server');
    for (const value of ['2:3', '2:5', '0:1', '4:1']) {
      await type(value);
      expect(input().getAttribute('aria-invalid')).toBe('true');
      expect((get(action) as HTMLButtonElement).disabled).toBe(true);
      await click(action);
    }
    await type('2:4');
    await key('Enter');
    expect(await key('F12')).toBe(false);
    expect(await key('Escape')).toBe(true);
    expect(document.activeElement).toBe(get(show));
    expect(find).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
  });

  it('reaches Find from the approved position and leaves both outer Tab stops to the viewer', async () => {
    await draw(all);
    await click(show);
    await type('2:4');
    const field = input();
    const button = get(action)!;
    const layout = vi.spyOn(HTMLElement.prototype, 'offsetParent', 'get').mockReturnValue(host);
    try {
      field.setSelectionRange(0, 2, 'backward');
      expect(await key('Tab', { shiftKey: true })).toBe(false);
      expect(await key('Tab')).toBe(true);
      expect(document.activeElement).toBe(button);
      expect(await key('Tab')).toBe(false);
      expect(await key('Tab', { shiftKey: true })).toBe(true);
      expect(document.activeElement).toBe(field);
      expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([0, 2, 'backward']);
      expect(await key('Tab')).toBe(true);
      expect(document.activeElement).toBe(button);
      expect(await key('Enter', { repeat: true })).toBe(true);
      expect(await key(' ', { isComposing: true })).toBe(true);
      expect(find).not.toHaveBeenCalled();
      expect(locate).not.toHaveBeenCalled();
      expect(open).not.toHaveBeenCalled();
      await key('Escape');
      expect(document.activeElement).toBe(get(show));
    } finally {
      layout.mockRestore();
    }
  });

  it.each(['invalid', 'hidden', 'inert', 'stale', 'blur', 'wrong target', 'modified', 'IME'])(
    'keeps an unavailable Find control out of the Tab route (%s)', async mode => {
      await draw(props);
      await click(show);
      await type(mode === 'invalid' ? '2:3' : '2:4');
      const field = input();
      const button = get(action)!;
      if (mode === 'hidden') button.hidden = true;
      if (mode === 'inert') button.setAttribute('inert', '');
      if (mode === 'stale') current = false;
      const focused = mode === 'blur' ? vi.spyOn(document, 'hasFocus').mockReturnValue(false) : null;
      const layout = vi.spyOn(HTMLElement.prototype, 'offsetParent', 'get').mockReturnValue(host);
      try {
        const target = mode === 'wrong target' ? get(show)! : field;
        for (const flags of mode === 'modified' ? [{ altKey: true }, { metaKey: true }] :
          mode === 'IME' ? [{ isComposing: true }, { keyCode: 229 }] : [{}]) {
          const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Tab', ...flags });
          await act(async () => { target.dispatchEvent(event); });
          expect(event.defaultPrevented).toBe(false);
          expect(document.activeElement).toBe(field);
        }
        expect(find).not.toHaveBeenCalled();
        expect(open).not.toHaveBeenCalled();
      } finally {
        focused?.mockRestore();
        layout.mockRestore();
      }
    },
  );

  it('retains a focused approval button on rejected modified presses only', async () => {
    await draw(props);
    await click(show);
    await type('2:4');
    const button = get(action)!;
    const press = (flags: MouseEventInit) => button.dispatchEvent(new MouseEvent('mousedown', {
      bubbles: true, cancelable: true, detail: 1, ...flags,
    }));
    expect(press({ altKey: true })).toBe(true);
    button.focus();
    expect(press({ altKey: true })).toBe(false);
    expect(press({ detail: 2 })).toBe(false);
    expect(press({})).toBe(true);
    expect(press({ button: 2 })).toBe(true);
    expect(find).not.toHaveBeenCalled();
    expect(locate).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
  });

  it('uses the start of a reversed DOM selection across syntax runs and rejects mixed source rows', () => {
    const node = document.createElement('div');
    node.innerHTML = '<div class="file-viewer-code"><div data-line="1"><code class="file-viewer-text">α<span>🕊z</span>x</code></div>'
      + '<div data-line="2"><code class="file-viewer-text">next</code></div></div>';
    host.appendChild(node);
    const selection = document.getSelection()!;
    const first = node.querySelector('span')!.firstChild!;
    const last = node.querySelector('code')!.lastChild!;
    const lines = ['α🕊zx', 'next'];
    selection.setBaseAndExtent(last, 1, first, 2);
    expect(selectedPoint(node, lines)).toBe('1:4');
    expect(selectedPoint(node, ['other', 'next'])).toBe('');
    selection.setBaseAndExtent(first, 1, last, 1);
    expect(selectedPoint(node, lines)).toBe('');
    selection.setBaseAndExtent(first, 2, node.querySelector('[data-line="2"] code')!.firstChild!, 2);
    expect(selectedPoint(node, lines)).toBe('');
    node.remove();
  });

  it('keeps the original UTF-16 point even when the painted grapheme starts earlier', async () => {
    const text = 'a\u0301b\n';
    const source = { ...file, content: text, size: new TextEncoder().encode(text).length };
    await draw({ ...props, file: source, initialLine: 1, initialColumn: 2 });
    await click(show);
    expect(input().value).toBe('1:2');
    expect(find).not.toHaveBeenCalled();
  });

  it('never silently normalizes a link into the middle of a surrogate pair', async () => {
    await draw({ ...props, initialLine: 2, initialColumn: 3 });
    await click(show);
    expect(input().value).toBe('');
    expect((get(action) as HTMLButtonElement).disabled).toBe(true);
    expect(find).not.toHaveBeenCalled();
  });

  it('scopes F12 to source, protects IME, and commits a same-file move without an old quote', async () => {
    await draw(props);
    const line = '[data-line="1"] button';
    await click(line);
    get(line)!.focus();
    for (const modifier of [{ isComposing: true }, { ctrlKey: true }, { shiftKey: true }, { altKey: true }, { metaKey: true }]) {
      expect(await key('F12', modifier)).toBe(false);
    }
    expect(await key('F12', { repeat: true })).toBe(true);
    expect(get('.file-definition')).toBeNull();
    expect(await key('F12')).toBe(true);
    expect(input().value).toBe('1:1');
    expect(find).not.toHaveBeenCalled();
    await click(action);
    const request = find.mock.calls[0]![5];
    expect(find).toHaveBeenCalledExactlyOnceWith(file.outline_ticket, path, workspace, 1, 1, request);
    expect(request.sequence).toBe(1);
    expect(get('.file-definition')?.textContent).toContain('Some results were omitted.');
    expect(document.activeElement).toBe(get(selected));
    expect(await key('Enter', { isComposing: true })).toBe(true);
    expect(await key('Enter', { repeat: true })).toBe(true);
    expect(open).not.toHaveBeenCalled();
    open.mockResolvedValueOnce({ ...opened, file });
    await click(selected);
    expect(open).toHaveBeenCalledExactlyOnceWith(file.outline_ticket, path, workspace, same.id, expect.any(Object));
    expect(open.mock.calls[0]![4].consumer).not.toBe(request.consumer);
    expect(document.activeElement).toBe(get('[data-line="2"] button'));
    expect(get('.file-viewer-code')?.getAttribute('aria-description')).toContain('Line 2, column 4');
    expect(get('[data-selected].file-viewer-line, [data-jump-range], .file-definition')).toBeNull();
    await click('[data-line="3"] button');
    get(show)!.focus();
    await click(show);
    expect(input().value).toBe('3:1');
    expect(enter).not.toHaveBeenCalled();
  });

  it.each([
    ['implementation', 'Implementations', { ctrlKey: true }],
    ['references', 'References', { shiftKey: true }],
  ] as const)('opens %s from Source without automatically searching or opening a result', async (kind, name, modifiers) => {
    await draw(all);
    expect(get(show)?.getAttribute('aria-keyshortcuts')).toBe('F12 Control+F12 Shift+F12');
    get(show)!.focus();
    expect(await key('F12', modifiers)).toBe(false);
    const line = '[data-line="1"] button';
    await click(line);
    get(line)!.focus();
    for (const other of [{ isComposing: true }, { metaKey: true }, { altKey: true }, { ctrlKey: true, shiftKey: true }]) {
      expect(await key('F12', { ...modifiers, ...other })).toBe(false);
    }
    expect(await key('F12', { ...modifiers, repeat: true })).toBe(true);
    expect(get('.file-definition')).toBeNull();
    expect(await key('F12', modifiers)).toBe(true);
    expect(document.activeElement).toBe(input());
    expect(input().value).toBe('1:1');
    expect(get('[data-lookup-kind][aria-pressed=true]')?.dataset.lookupKind).toBe(kind);
    expect(get(action)?.textContent).toBe('Find ' + name.toLowerCase());
    await type('2:3');
    expect((get(action) as HTMLButtonElement).disabled).toBe(true);
    await click(action);
    await type('2:4');
    expect(await key('F12', modifiers)).toBe(false);
    const modified = (selector: string) => act(async () => {
      for (const fields of [modifiers, { button: 1 }, { detail: 2 }]) {
        get(selector)!.dispatchEvent(new MouseEvent('click', { bubbles: true, ...fields }));
      }
    });
    const focused = vi.spyOn(document, 'hasFocus').mockReturnValue(false);
    try {
      await click(action);
    } finally {
      focused.mockRestore();
    }
    await modified(action);
    expect(locate).not.toHaveBeenCalled();
    await click(action);
    expect(locate).toHaveBeenCalledExactlyOnceWith(file.outline_ticket, path, workspace,
      { kind, line: 2, column: 4 }, { consumer: expect.any(String), sequence: 1 });
    expect(find).not.toHaveBeenCalled();
    expect(get('.file-definition [role=listbox]')?.getAttribute('aria-label')).toBe(name);
    expect(get('.file-definition [role=status]')?.textContent).toContain('2 ' + name.toLowerCase());
    expect(document.activeElement).toBe(get(selected));
    expect(await key('End')).toBe(true);
    expect(await key('Enter', modifiers)).toBe(true);
    await modified(selected);
    expect(open).not.toHaveBeenCalled();
    await click(selected);
    expect(open).toHaveBeenCalledExactlyOnceWith(file.outline_ticket, path, workspace, other.id,
      { consumer: expect.any(String), sequence: 2 });
    expect(enter).toHaveBeenCalledExactlyOnceWith(opened);
    expect(unexpected).not.toHaveBeenCalled();
  });

  it('changes the lookup type with the keyboard, preserving the point but never a pending lookup or old result', async () => {
    let finish!: (value: typeof result) => void;
    locate.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    await draw(all);
    await click(show);
    await type('2:4');
    const mode = () => get('[data-lookup-kind][tabindex="0"]');
    const change = async (stroke: string, kind: string) => {
      expect(await key(stroke)).toBe(true);
      expect(document.activeElement).toBe(mode());
      expect(mode()?.dataset.lookupKind).toBe(kind);
      expect(input().value).toBe('2:4');
      expect(get(option)).toBeNull();
    };
    mode()!.focus();
    await change('ArrowLeft', 'references');
    await change('Home', 'definition');
    await change('ArrowRight', 'implementation');
    expect(locate).not.toHaveBeenCalled();
    await click(action);
    const request = locate.mock.calls[0]![4];
    await click('[data-lookup-kind="references"]');
    expect(cancel).toHaveBeenCalledExactlyOnceWith(request);
    await click(action);
    expect(locate.mock.calls[1]![4]).toEqual({ ...request, sequence: 2 });
    await act(async () => finish({ locations: [], truncated: false }));
    expect(get(selected)?.textContent).toContain(path);
    mode()!.focus();
    await change('ArrowRight', 'definition');
    await change('End', 'references');
    expect(await key('Escape')).toBe(true);
    expect(document.activeElement).toBe(get(show));
    expect(locate).toHaveBeenCalledTimes(2);
    expect(find).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
  });

  it.each(['visibility', 'session', 'host', 'workspace'])('discards delayed references after a %s change', async reason => {
    let finish!: (value: typeof result) => void;
    locate.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    await draw(all);
    await click(show);
    await type('2:4');
    await click('[data-lookup-kind="references"]');
    await click(action);
    const request = locate.mock.calls[0]![4];
    if (reason === 'session') await draw({ ...all, outlineSession: 'other' });
    if (reason === 'host') await draw(props);
    if (reason === 'workspace') await draw({ ...all, expectedWorkspace: 'C:/Else' });
    if (reason === 'visibility') {
      const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
      try {
        await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
        await click(show);
      } finally {
        hidden.mockRestore();
      }
    }
    expect(cancel).toHaveBeenCalledExactlyOnceWith(request);
    await act(async () => finish(result));
    expect(get('.file-definition')).toBeNull();
    expect(open).not.toHaveBeenCalled();
    expect(enter).not.toHaveBeenCalled();
  });

  it('keeps distinct confirmed UTF-16 columns on the same line without a second lookup', async () => {
    const sourceHistory = new SourceJumpHistory(workspace, tabs.tabs.root);
    const visit = vi.fn(async (_step: SourceStep) => {});
    const digest = vi.spyOn(crypto.subtle, 'digest');
    try {
      await draw({ ...props, sourceHistory, onVisitSource: visit });
      await act(async () => { await Promise.all(digest.mock.results.map(result => result.value)); });
      await click(show);
      await type('2:2');
      await click(action);
      expect(get('.file-viewer-locations')).toBeNull();
      open.mockResolvedValueOnce({ file, line: 2, column: 4 });
      await click(selected);
      expect(sourceHistory.current).toMatchObject({ path, line: 2, column: 4 });
      const previous = '[aria-label="Previous source location"]';
      const button = get(previous)!;
      expect((get('[aria-label="Next source location"]') as HTMLButtonElement).disabled).toBe(true);
      button.focus();
      expect(await key('Enter', { repeat: true })).toBe(true);
      expect(await key(' ', { isComposing: true })).toBe(true);
      await act(async () => { button.dispatchEvent(new MouseEvent('click', { bubbles: true, shiftKey: true })); });
      expect(visit).not.toHaveBeenCalled();
      await click(previous);
      expect(visit).toHaveBeenCalledOnce();
      expect(visit.mock.calls[0][0].to).toMatchObject({ path, line: 2, column: 2 });
      expect(find).toHaveBeenCalledOnce();
      expect(open).toHaveBeenCalledOnce();
    } finally {
      digest.mockRestore();
    }
  });

  it('opens only the verified choice, never following a row path as a link', async () => {
    await draw(props);
    await begin();
    expect(await key('End')).toBe(true);
    expect(document.activeElement?.textContent).toContain(other.path);
    expect(await key('ArrowDown')).toBe(true);
    expect(document.activeElement?.textContent).toContain(path);
    expect(await key('ArrowUp')).toBe(true);
    await click(selected);
    expect(open).toHaveBeenCalledExactlyOnceWith(file.outline_ticket, path, workspace, other.id,
      { consumer: expect.any(String), sequence: 2 });
    expect(enter).toHaveBeenCalledExactlyOnceWith(opened);
  });

  it('keeps the reviewed point for a manual server retry and drops it on owner change', async () => {
    await draw(props);
    find.mockRejectedValueOnce('The configured language server is unavailable.');
    await begin();
    expect(get('.file-definition [role=alert]')?.textContent).toContain('“Find definitions”');
    expect(input().value).toBe('2:4');
    expect(find).toHaveBeenCalledOnce();
    await click(action);
    expect(find).toHaveBeenCalledTimes(2);
    expect(get(selected)).not.toBeNull();
    expect(get('.file-definition [role=alert]')).toBeNull();
    current = false;
    await draw(props);
    expect(get(option)).toBeNull();
    expect(find).toHaveBeenCalledTimes(2);
  });

  it('refuses malformed or expired results, clears a changed position and retries only on demand', async () => {
    await draw(props);
    find.mockRejectedValueOnce('PRIVATE path').mockResolvedValueOnce({ locations: [{ ...other, path: '.env' }], truncated: false });
    await begin();
    for (let i = 0; i < 2; i++) {
      expect(get('.file-definition [role=alert]')).not.toBeNull();
      expect(get(option)).toBeNull();
      expect(host.textContent).not.toMatch(/PRIVATE|\.env/);
      await click(action);
    }
    await type('2:2');
    expect(get(option)).toBeNull();
    expect(find).toHaveBeenCalledTimes(3);
    await click(action);
    open.mockRejectedValueOnce('The definition changed or expired. Find definitions again.');
    await click(selected);
    expect(get('.file-definition [role=alert]')?.textContent).toContain('expired');
    expect(get(option)).toBeNull();
    await click(action);
    await click(selected); // Same-file id, mismatched destination.
    expect(get('.file-definition [role=alert]')).not.toBeNull();
    expect(get(option)).toBeNull();
    expect(enter).not.toHaveBeenCalled();
  });

  it.each(['watch', 'workspace', 'session', 'snapshot', 'suspend', 'owner', 'unmount', 'Escape', 'blur'])(
    'cancels only this opening and ignores a late arrival after %s', async change => {
      let complete!: (result: typeof opened) => void;
      open.mockReturnValueOnce(new Promise(resolve => { complete = resolve; }));
      await draw(props);
      await begin();
      await key('End');
      await click(selected);
      const request = open.mock.calls[0]![4];
      if (change === 'watch') {
        const refresh = vi.fn(async () => ({ ...file }));
        await draw({ ...props, onRefresh: refresh, watchEvent: { seq: 3, kind: 'changed' } });
        expect(refresh).toHaveBeenCalledOnce();
      }
      if (change === 'workspace') await draw({ ...props, expectedWorkspace: 'C:/Else' });
      if (change === 'session') await draw({ ...props, outlineSession: 'new' });
      if (change === 'snapshot') await draw({ ...props, file: { ...file } });
      if (change === 'suspend') await draw({ ...props, suspended: true });
      if (change === 'owner') { current = false; await draw(props); }
      if (change === 'unmount') act(() => root.render(null));
      if (change === 'Escape') await key('Escape');
      if (change === 'blur') await act(async () => { window.dispatchEvent(new Event('blur')); });
      expect(cancel).toHaveBeenCalledExactlyOnceWith(request);
      await act(async () => complete(opened));
      expect(get('.file-definition')).toBeNull();
      expect(enter).not.toHaveBeenCalled();
    },
  );

  it('ignores stale lookups after retry and closes the chooser when switching to outline', async () => {
    let finish!: (value: typeof result) => void;
    find.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    await draw(props);
    await begin();
    await key('Escape');
    expect(cancel).toHaveBeenCalledExactlyOnceWith(find.mock.calls[0]![5]);
    await begin();
    expect(find.mock.calls[1]![5]).toEqual({ ...find.mock.calls[0]![5], sequence: 2 });
    await act(async () => finish({ locations: [], truncated: false }));
    expect(get(selected)?.textContent).toContain(path);
    await click(toggle);
    expect(get('.file-definition')).toBeNull();
    expect(get(panel)).not.toBeNull();
    expect(lookup).not.toHaveBeenCalled();
  });
});
