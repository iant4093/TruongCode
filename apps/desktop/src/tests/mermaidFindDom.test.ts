// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import type { FileTabControls } from '../components/FileTabsBar';
import type { WorkspaceFileContent } from '../contract';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const renderer = vi.hoisted(() => vi.fn());
vi.mock('../lib/mermaid', async (original) => ({
  ...await original<typeof import('../lib/mermaid')>(),
  renderMermaidDiagram: renderer,
}));
vi.mock('../contract', async (original) => ({
  ...await original<typeof import('../contract')>(),
  workspaceFileStat: async () => ({ exists: true, size: 42, mtime_ms: 1 }),
}));

const source = 'flowchart LR\n%% internal comment\n A[Build package] --> B[Ready]';
const file: WorkspaceFileContent = {
  path: 'docs/pipeline.mmd', name: 'pipeline.mmd', dir: 'docs', extension: 'mmd', language: 'Mermaid',
  size: 42, mtime_ms: 1, truncated: false, binary: false, content: source,
};
const tabs: FileTabControls = {
  tabs: { workspace: '/work', root: 'chat', active: file.path, paths: [file.path], closed: [] },
  overrides: {}, isMac: false, onNew: vi.fn(), onAction: vi.fn(),
};
const output = {
  diagramType: 'flowchart',
  svg: '<svg viewBox="0 0 2000 70"><title>alt title</title><desc>alt description</desc>' +
    '<text x="20"><tspan>Build</tspan><tspan> package</tspan></text>' +
    '<text x="75">Ready</text><text x="1500">Ready</text><text hidden>ignored</text></svg>',
};

const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');
const fragments = Object.getOwnPropertyDescriptor(Range.prototype, 'getClientRects');
const close = vi.fn();
const open = vi.fn();
let container: HTMLDivElement;
let root: Root;
const get = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const viewport = () => get('.file-preview-mermaid-scroll');
const zoom = () => get('[data-diagram-size]');
const input = () => get('.file-find-bar input') as HTMLInputElement;
const status = () => get('.file-find-bar [role=status]').textContent;
const active = () => get('.file-find-highlights .is-current')?.dataset.fileMatch;
const trigger = () => get('.file-find-toggle');

beforeEach(() => {
  vi.clearAllMocks();
  renderer.mockReset().mockResolvedValue(output);
  vi.spyOn(document, 'hasFocus').mockReturnValue(false);
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    if (this.localName === 'text') return new DOMRect(Number(this.getAttribute('x')), 10, 40, 12);
    return new DOMRect(0, 0, this.localName === 'svg' ? 2000 : 420, 90);
  });
  Object.defineProperty(Range.prototype, 'getBoundingClientRect', {
    configurable: true, value(this: Range) {
      return this.startContainer.parentElement?.closest('text')?.getBoundingClientRect() ?? new DOMRect();
    },
  });
  Object.defineProperty(Range.prototype, 'getClientRects', {
    configurable: true, value(this: Range) { return [this.getBoundingClientRect()]; },
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  document.getSelection()?.removeAllRanges();
  container.remove();
  vi.restoreAllMocks();
  delete document.documentElement.dataset.resolvedScheme;
  for (const [key, descriptor] of [['getBoundingClientRect', original], ['getClientRects', fragments]] as const) {
    if (descriptor) Object.defineProperty(Range.prototype, key, descriptor);
    else Reflect.deleteProperty(Range.prototype, key);
  }
});

async function show(changes: Partial<ComponentProps<typeof FileViewer>> = {}) {
  await act(async () => root.render(createElement(FileViewer, {
    path: file.path, file, loading: false, error: null, tabs, expectedWorkspace: '/work',
    editors: [], revealLabel: 'Reveal', onClose: close, onRetry: vi.fn(), onRefresh: async () => null,
    onOpenFile: open, onOpenInEditor: open, onReveal: open, ...changes,
  })));
}
function key(key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  act(() => { (document.activeElement ?? window).dispatchEvent(event); });
  return event.defaultPrevented;
}
const find = () => key('f', { code: 'KeyF', ctrlKey: true });
function type(value: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input(), value);
    input().dispatchEvent(new Event('input', { bubbles: true }));
  });
}

it('uses rendered labels only, keeps the sanitized drawing intact and preserves native selection', async () => {
  await show();
  const canvas = get('[data-mermaid-svg] svg');
  const before = canvas.outerHTML;
  viewport().focus();
  const word = get('[data-mermaid-svg] tspan').firstChild!;
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(word, 5, word, 0);
  expect(find()).toBe(true);
  expect(document.activeElement).toBe(input());
  for (const query of ['flowchart LR', 'internal comment', 'alt title', 'alt description', 'ignored', 'packageReady']) {
    type(query);
    expect(status(), query).toBe('No matches');
  }
  type('build package');
  expect(status()).toBe('1 of 1');
  expect(active()).toBe('0');
  expect(get('[data-mermaid-svg] svg')).toBe(canvas);
  expect(canvas.outerHTML).toBe(before);
  expect(get('[data-mermaid-svg] [data-file-match]')).toBeNull();
  expect(renderer).toHaveBeenCalledOnce();
  selection.removeAllRanges();
  key('Escape');
  expect(document.activeElement).toBe(viewport());
  expect([selection.toString(), selection.anchorOffset, selection.focusOffset]).toEqual(['Build', 5, 0]);
  expect(close).not.toHaveBeenCalled();
  expect(open).not.toHaveBeenCalled();
});

it('pans the selected occurrence into view at actual size and keeps keyboard panning local', async () => {
  await show();
  const pane = viewport();
  Object.defineProperties(pane, { clientWidth: { value: 420 }, scrollWidth: { value: 2050 } });
  expect(zoom().textContent).toContain('Actual size');
  expect(zoom().getAttribute('tabindex')).toBe('0');
  expect(pane.getAttribute('tabindex')).toBe('0');
  expect(get('[role=img] [data-diagram-size]')).toBeNull();
  expect(get('[data-mermaid-preview]').style.width).toBe('');
  find();
  type('ready');
  expect(status()).toBe('1 of 2');
  key('Enter', { shiftKey: true });
  expect(active()).toBe('1');
  expect(pane.scrollLeft).toBeGreaterThan(1000);
  pane.scrollLeft = 0;
  act(() => zoom().click());
  expect(zoom().textContent).toContain('Fit to width');
  expect(active()).toBe('1');
  expect(pane.scrollLeft).toBeGreaterThan(1000);
  expect(get('[data-mermaid-preview]').style.width).toBe('2034px');
  pane.focus();
  const offset = pane.scrollLeft;
  expect(key('ArrowLeft', { shiftKey: true })).toBe(false);
  expect(key('ArrowLeft', { isComposing: true })).toBe(false);
  expect(pane.scrollLeft).toBe(offset);
  expect(key('ArrowLeft')).toBe(true);
  expect(pane.scrollLeft).toBeLessThan(offset);
  expect(key('ArrowRight')).toBe(true);
  expect(pane.scrollLeft).toBe(offset);
  act(() => zoom().click());
  expect(active()).toBe('1');
  expect(get('[data-mermaid-preview]').style.width).toBe('');
  expect(renderer).toHaveBeenCalledOnce();
});

it('does not provide diagram controls for loading, errors, partial data, Source or a late success', async () => {
  let finish!: (result: typeof output) => void;
  renderer.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await show();
  expect(trigger()).toBeNull();
  expect(zoom()).toBeNull();
  await show({ file: { ...file, truncated: true } });
  await act(async () => finish(output));
  expect(get('[data-mermaid-truncated]')).not.toBeNull();
  expect(get('[data-mermaid-svg]')).toBeNull();
  expect(trigger()).toBeNull();
  renderer.mockRejectedValueOnce(new Error('invalid'));
  await show();
  expect(get('[data-mermaid-error]')).not.toBeNull();
  expect(trigger()).toBeNull();
  await act(async () => get('[data-mermaid-retry]').click());
  expect(trigger()).not.toBeNull();
  find();
  type('ready');
  await act(async () => get('[data-file-view-mode="source"]').click());
  expect(zoom()).toBeNull();
  expect(input()).toBeNull();
  find();
  type('internal comment');
  expect(status()).toBe('1 of 1');
});

it('drops stale queries and zoom when the drawing is changed or a new diagram is rendered', async () => {
  await show();
  find();
  type('Ready');
  act(() => zoom().click());
  const loaded = get('[data-mermaid-svg] svg');
  await act(async () => loaded.querySelector('text')!.setAttribute('hidden', ''));
  expect(input()).toBeNull();
  expect(active()).toBeUndefined();
  expect(zoom().dataset.diagramSize).toBe('fit');
  find();
  type('Build');
  expect(status()).toBe('No matches');
  await act(async () => {
    document.documentElement.dataset.resolvedScheme = 'light';
    window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT));
  });
  expect(renderer).toHaveBeenCalledTimes(2);
  expect(get('[data-mermaid-svg] svg')).not.toBe(loaded);
  expect(input()).toBeNull();
  expect(active()).toBeUndefined();
});

it('releases search on owner, active file, revision or modal changes and refuses a stale zoom button', async () => {
  for (const change of [
    { tabs: { ...tabs, tabs: { ...tabs.tabs, root: 'next' } } },
    { tabs: { ...tabs, tabs: { ...tabs.tabs, workspace: '/moved' } } },
    { tabs: { ...tabs, tabs: { ...tabs.tabs, active: 'other.mmd' } } },
    { file: { ...file } }, { suspended: true }, { loading: true }, { error: 'unavailable' },
  ]) {
    await show();
    expect(find()).toBe(true);
    type('Ready');
    expect(active()).toBe('0');
    await show(change);
    expect(input()).toBeNull();
    expect(active()).toBeUndefined();
  }
  await show({ currentFile: () => false });
  expect(find()).toBe(false);
  act(() => zoom().click());
  expect(zoom().dataset.diagramSize).toBe('fit');
});
