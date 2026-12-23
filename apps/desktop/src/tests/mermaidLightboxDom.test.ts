// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import { MarkdownView } from '../components/MarkdownView';
import { domOverlayOpen } from '../lib/browser';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const render = vi.hoisted(() => vi.fn());
vi.mock('../lib/mermaid', async original => ({
  ...await original<typeof import('../lib/mermaid')>(),
  renderMermaidDiagram: render,
}));
vi.mock('../contract', async original => ({
  ...await original<typeof import('../contract')>(),
  workspaceFileStat: async () => ({ exists: true, size: 42, mtime_ms: 1 }),
}));

const drawing = (label: string, box = '2000 80') => ({
  diagramType: 'flowchart',
  svg: '<svg viewBox="0 0 ' + box + '"><text>' + label + '</text></svg>',
});
const fence = (name: string) => ['~~~mermaid', 'graph LR', 'a-->' + name, '~~~'].join('\n');
const original = Object.getOwnPropertyDescriptor(SVGSVGElement.prototype, 'viewBox');
const modal = () => document.querySelector<HTMLElement>('[data-mermaid-lightbox]');
const stage = () => modal()!.querySelector<HTMLElement>('.mermaid-lightbox-view')!;
const zoom = () => modal()!.querySelector('output')!.textContent;
const expand = (index = 0) => container.querySelectorAll<HTMLButtonElement>('.mermaid-expand')[index];
let root: Root;
let container: HTMLElement;
const markdown = async (text: string) => {
  await act(async () => root.render(createElement(MarkdownView, { text, mermaid: 'closed' })));
};
function key(key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  act(() => { document.activeElement!.dispatchEvent(event); });
  return event.defaultPrevented;
}

beforeEach(() => {
  render.mockReset().mockImplementation(async ({ code }: { code: string }) =>
    drawing(code.split('-->').pop()!));
  Object.defineProperty(SVGSVGElement.prototype, 'viewBox', { configurable: true, get(this: SVGSVGElement) {
    const [, , width, height] = this.getAttribute('viewBox')!.split(' ').map(Number);
    return { baseVal: { width, height } };
  } });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  expect(modal()).toBeNull();
  container.remove();
  document.getSelection()?.removeAllRanges();
  if (original) Object.defineProperty(SVGSVGElement.prototype, 'viewBox', original);
  else Reflect.deleteProperty(SVGSVGElement.prototype, 'viewBox');
  vi.restoreAllMocks();
});

it('expands only the requested diagram and does not remount or reparse on zoom or tabbing', async () => {
  const text = [fence('build'), fence('ship')].join('\n\n');
  await markdown(text);
  const figures = container.querySelectorAll('figure');
  expect(figures).toHaveLength(2);
  expect(render).toHaveBeenCalledTimes(2);
  const origin = expand(1);
  expect(origin.getAttribute('aria-haspopup')).toBe('dialog');
  await act(async () => { origin.click(); origin.click(); });
  expect(modal()?.getAttribute('aria-modal')).toBe('true');
  expect(domOverlayOpen()).toBe(true);
  expect(modal()?.querySelector('svg text')?.textContent).toBe('ship');
  expect(document.activeElement).toBe(stage());
  expect(zoom()).toBe('100%');
  for (const name of ['ArrowRight', 'ArrowDown', '+']) expect(key(name)).toBe(true);
  expect(zoom()).toBe('125%');
  expect(stage().scrollLeft).toBeGreaterThan(0);
  const out = modal()!.querySelector('[aria-label="Zoom out"]');
  expect(key('Tab')).toBe(true);
  expect(document.activeElement).toBe(out);
  for (let i = 0; i < 12; i++) key('-');
  expect(out?.getAttribute('aria-disabled')).toBe('true');
  expect(document.activeElement).toBe(out);
  key('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(stage());
  key('0');
  expect(zoom()).not.toBe('125%');
  expect(key('Escape', { repeat: true })).toBe(true);
  expect(key('Escape', { isComposing: true })).toBe(false);
  expect(modal()).not.toBeNull();
  await markdown(text + '\n\nStill streaming');
  expect(render).toHaveBeenCalledTimes(3);
  expect(modal()).not.toBeNull();
  expect(key('Escape')).toBe(true);
  expect(modal()).toBeNull();
  expect(domOverlayOpen()).toBe(false);
  expect(document.activeElement).toBe(origin);
  expect(container.querySelectorAll('figure')[1]).toBe(figures[1]);
});

it('drops stale drawings and late completions when a transcript row changes owner or unmounts', async () => {
  await markdown(fence('previous'));
  let release!: () => void;
  render.mockImplementationOnce(() => new Promise(resolve => {
    release = () => resolve(drawing('late'));
  }));
  await act(async () => expand().click());
  expect(modal()?.querySelector('[data-mermaid-state="loading"]')).not.toBeNull();
  await markdown(fence('different'));
  expect(modal()).toBeNull();
  await act(async () => expand().click());
  expect(modal()?.querySelector('text')?.textContent).toBe('different');
  await act(async () => release());
  expect(modal()?.querySelector('text')?.textContent).toBe('different');
  await markdown('a different row');
  expect(modal()).toBeNull();
  expect(domOverlayOpen()).toBe(false);
});

it('keeps partial, failed, unsafe-sized and hidden graphs inert', async () => {
  await markdown(fence('partial').slice(0, -3));
  expect(render).not.toHaveBeenCalled();
  expect(expand()).toBeUndefined();
  render.mockResolvedValueOnce(drawing('huge', '8192 8192'));
  await markdown(fence('huge'));
  expect(expand()).toBeUndefined();
  render.mockRejectedValueOnce(new Error('invalid input'));
  await markdown(fence('broken'));
  expect(container.querySelector('[data-mermaid-source]')?.textContent).toContain('broken');
  expect(expand()).toBeUndefined();
  await markdown(fence('safe'));
  container.hidden = true;
  await act(async () => expand().click());
  expect(modal()).toBeNull();
  container.hidden = false;
  await act(async () => expand().click());
  expect(modal()).not.toBeNull();
  await act(async () => container.setAttribute('inert', ''));
  expect(modal()).toBeNull();
  expect(document.activeElement).not.toBe(expand());
});

it('retires a progress diagram when its disclosure closes during a turn', async () => {
  const show = (open: boolean) => act(async () => root.render(
    createElement('details', { open },
      createElement('summary', {}, 'Progress'),
      createElement(MarkdownView, { text: fence('build'), mermaid: 'closed' })),
  ));
  await show(true);
  await act(async () => expand().click());
  expect(modal()).not.toBeNull();
  await show(false);
  expect(modal()).toBeNull();
  await act(async () => expand().click());
  expect(modal()).toBeNull();
  expect(document.activeElement).not.toBe(expand());
});

it('yields to a later modal without restoring focus or allowing a hidden second expansion', async () => {
  await markdown(fence('build'));
  await act(async () => expand().click());
  const other = document.createElement('div');
  other.setAttribute('aria-modal', 'true');
  const field = document.createElement('input');
  other.append(field);
  document.body.append(other);
  try {
    act(() => field.focus());
    expect(modal()).toBeNull();
    await act(async () => expand().click());
    expect(modal()).toBeNull();
    expect(document.activeElement).toBe(field);
  } finally {
    other.remove();
  }
});

it('protects existing file Find, quote selection, tab shortcuts and Escape behind the active graph', async () => {
  const close = vi.fn(), onAction = vi.fn(), onAdd = vi.fn(), open = vi.fn();
  const file = {
    path: 'docs/pipeline.md', name: 'pipeline.md', dir: 'docs', extension: 'md', language: 'Markdown',
    size: 42, mtime_ms: 1, truncated: false, binary: false, content: 'Select these words\n\n' + fence('build'),
  };
  await act(async () => root.render(createElement(FileViewer, {
    path: file.path, file, loading: false, error: null, expectedWorkspace: '/work',
    tabs: { tabs: { workspace: '/work', root: 'chat', active: file.path, paths: [file.path], closed: [] },
      overrides: {}, isMac: false, onNew: vi.fn(), onAction },
    editors: [], revealLabel: 'Reveal', onClose: close, onRetry: vi.fn(), onRefresh: async () => null,
    onOpenFile: open, onOpenInEditor: open, onReveal: open,
    fileContext: { onAdd, shortcut: 'Ctrl+Q', matches: event => event.ctrlKey && event.key === 'q' },
  })));
  const origin = expand();
  const find = () => key('f', { code: 'KeyF', ctrlKey: true });
  origin.focus();
  expect(find()).toBe(true);
  const bar = container.querySelector('.file-find-bar input')!;
  expect(bar).not.toBeNull();
  const text = container.querySelector('.md-body p')!.firstChild!;
  document.getSelection()!.setBaseAndExtent(text, 12, text, 0);
  await act(async () => origin.click());
  for (const k of ['f', 'w', 'p', 'q']) expect(key(k, { code: 'Key' + k.toUpperCase(), ctrlKey: true })).toBe(true);
  expect(document.activeElement).toBe(stage());
  expect(key('Escape')).toBe(true);
  expect(document.activeElement).toBe(origin);
  expect(document.getSelection()!.toString()).toBe('Select these');
  expect(container.querySelector('.file-find-bar input')).toBe(bar);
  expect(modal()).toBeNull();
  expect(onAction).not.toHaveBeenCalled();
  expect(close).not.toHaveBeenCalled();
  expect(open).not.toHaveBeenCalled();
  expect(onAdd).not.toHaveBeenCalled();
  expect(key('q', { code: 'KeyQ', ctrlKey: true })).toBe(true);
  expect(onAdd).toHaveBeenCalledTimes(1);
});
