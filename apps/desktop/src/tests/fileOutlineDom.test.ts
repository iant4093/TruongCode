// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import {
  cancelWorkspaceFileSymbols, workspaceFileSymbols, workspaceFileStat, type FileSymbols, type WorkspaceFileContent,
} from '../contract';

vi.mock('../contract', async original => ({
  ...await original<typeof import('../contract')>(),
  workspaceFileSymbols: vi.fn(), cancelWorkspaceFileSymbols: vi.fn(),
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
