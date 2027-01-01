// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { SideAnswer } from '../components/SideAnswer';

const copy = vi.hoisted(() => vi.fn(async () => true));
vi.mock('../lib/clipboard', async original => ({
  ...await original<typeof import('../lib/clipboard')>(), copyToClipboard: copy,
}));

const grid = '| Platform | Time |\n|:---|---:|\n| Windows | 120 ms |\n| macOS | 98 ms |';
const text = '# Notes\n\n**Results** and *details* for `project/main.rs`.\n\n' + grid;
const fetch = vi.fn();
let root: Root;
let host: HTMLDivElement;
const content = () => host.querySelector<HTMLElement>('[data-side-answer]')!;
const trigger = () => host.querySelector('button')!;
const render = (source = text, label?: string) => act(() => {
  root.render(createElement(SideAnswer, { text: source, label }));
});
const toggle = () => act(() => { trigger().focus(); trigger().click(); });
const key = (target: HTMLElement, name: string, extra?: KeyboardEventInit) => {
  const event = new KeyboardEvent('keydown', { bubbles: true, key: name, cancelable: true, ...extra });
  target.dispatchEvent(event);
  return event;
};

beforeEach(() => {
  copy.mockClear();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('ResizeObserver', undefined);
  vi.stubGlobal('fetch', fetch.mockClear());
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
});

afterEach(() => {
  expect(fetch).not.toHaveBeenCalled();
  act(() => root.unmount());
  hideContextMenu();
  document.getSelection()?.removeAllRanges();
  host.remove();
  vi.unstubAllGlobals();
});

it('reads a structured answer, toggles its exact source and focuses only on explicit changes', () => {
  const source = text + '\n\n> Keep **this** note.\n\n0. First\n1. Next\n\n- [x] Done\n- [ ] Later\n\n';
  render(source, 'Previous answer 2');
  expect(document.activeElement).toBe(document.body);
  expect(content().getAttribute('aria-label')).toBe('Previous answer 2');
  expect(content().tabIndex).toBe(0);
  expect(trigger().getAttribute('aria-controls')).toBe(content().id);
  expect(trigger().textContent).toBe('Show exact text');
  expect(content().querySelector('h4')?.textContent).toBe('Notes');
  expect(content().querySelector('strong')?.textContent).toBe('Results');
  expect(content().querySelector('em')?.textContent).toBe('details');
  expect(content().querySelector('code')?.textContent).toBe('project/main.rs');
  expect(content().querySelector('blockquote')?.textContent).toContain('Keep this note.');
  expect(content().querySelector('ol')?.start).toBe(0);
  expect(content().querySelector('ul')?.textContent).toBe('[x] Done[ ] Later');
  expect(content().querySelector('input')).toBeNull();
  toggle();
  expect(trigger().textContent).toBe('Show formatted answer');
  expect(document.activeElement).toBe(content());
  expect(content().tagName).toBe('PRE');
  expect(content().textContent).toBe(source);
  expect(content().children).toHaveLength(0);
  toggle();
  expect(document.activeElement).toBe(content());
  expect(content().querySelector('table')?.rows).toHaveLength(3);
});

it.each(['mermaid', 'svg', 'ui', 'html', 'javascript', 'diff', 'ts title="data"'])(
  'keeps %s fences and remote or local destinations passive', language => {
    const lines = [
      '<img src="https://example.invalid/image">',
      '[local file](file:///private/file.txt)',
      '![remote](https://example.invalid/blocked.png)',
      '[external](https://example.invalid/ "article")',
      '<a href="https://example.invalid/">raw link</a>',
      '@session:10000000-0000-4000-8000-000000000001',
    ];
    const code = '  graph LR; A-->B;\n<div>Text</div>';
    const source = ['## Details', ...lines, '```' + language + '\n' + code + '\n```'].join('\n\n');
    render(source);
    for (const line of lines) expect(content().textContent).toContain(line);
    expect(content().querySelector('pre code')?.textContent).toBe(code);
    expect(content().querySelector(
      'a,button,script,style,template,link,svg,canvas,img,iframe,video,audio,object,embed,form,input,[src],[href],[style]',
    )).toBeNull();
    expect(host.querySelectorAll('button')).toHaveLength(1);
    toggle();
    expect(content().textContent).toBe(source);
  },
);

it('does not discard headers, alignments or literal pipes and scrolls only overflowing tables by keyboard', () => {
  render(grid.replace('Windows', 'Windows \\| ARM'));
  const table = content().querySelector('table')!;
  expect(table.tHead?.rows[0].cells[0].scope).toBe('col');
  expect(table.rows[1].cells[0].textContent).toBe('Windows | ARM');
  expect(table.rows[1].cells[1].getAttribute('align')).toBe('right');
  let width = 940;
  Object.defineProperties(table, {
    clientWidth: { value: 320 }, scrollWidth: { get: () => width },
  });
  window.dispatchEvent(new Event('resize'));
  expect(table.tabIndex).toBe(0);
  expect(table.getAttribute('aria-keyshortcuts')).toContain('ArrowRight');
  table.focus();
  expect(key(table, 'ArrowRight').defaultPrevented).toBe(true);
  expect(table.scrollLeft).toBe(240);
  expect(key(table, 'Home', { shiftKey: true }).defaultPrevented).toBe(false);
  expect(key(table, 'End').defaultPrevented).toBe(true);
  expect(table.scrollLeft).toBe(620);
  width = 320;
  window.dispatchEvent(new Event('resize'));
  expect(document.activeElement).toBe(table);
  expect(table.tabIndex).toBe(-1);
  expect(table.hasAttribute('aria-keyshortcuts')).toBe(false);
  toggle();
  expect(table.isConnected).toBe(false);
  expect(content().textContent).toBe(grid.replace('Windows', 'Windows \\| ARM'));
});

it.each([
  'Ordinary text.\n\nTwo spaces.  ',
  'Example <img src="https://example.invalid">\n[a](file:///tmp/file)',
  '# Title\n\n```ts\nNo closing fence',
  '## Table\n\n| A | B |\n|---|---|\n| A | B | Secret third column |',
  '# Oversized\n' + 'line\n'.repeat(800),
  '**Long** ' + 'a'.repeat(5000),
  '## Limit\n' + ('a'.repeat(100) + '\n').repeat(248),
  '## Invalid\nUnicode\u200bcontrol',
  '| A | B |\n|---|---|\n' + '| x | y |\n'.repeat(400),
  '> '.repeat(15) + '**nested**',
  '**x** '.repeat(900),
  '`x` '.repeat(1100),
])('retains the complete literal answer for plain or unsupported input %#', source => {
  render(source);
  expect(content().tagName).toBe('PRE');
  expect(content().textContent).toBe(source);
  expect(content().childNodes).toHaveLength(1);
  expect(trigger()).toBeNull();
});

it('retains the source and mode on repeated keys, modified keystrokes or double clicks', () => {
  render();
  for (const init of [{ repeat: true }, { ctrlKey: true }, { isComposing: true }]) {
    expect(key(trigger(), 'Enter', init).defaultPrevented).toBe(true);
  }
  act(() => { trigger().dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 2 })); });
  expect(content().querySelector('table')).toBeTruthy();
  render('Another plain answer');
  expect(content().textContent).toBe('Another plain answer');
  expect(trigger()).toBeNull();
});

function menu(node: HTMLElement = content()) {
  const event = new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 12, clientY: 40 });
  act(() => { node.dispatchEvent(event); });
  expect(event.defaultPrevented).toBe(true);
  const request = getContextMenuRequest()!;
  expect(request.anchor).toBe(content());
  const items = request.sections.flatMap(section => section.items);
  expect(items.map(item => item.id)).toEqual(['generic-copy', 'generic-select-all']);
  return { request, copyItem: items[0], all: items[1] };
}

it('selects only this reply from a cell menu and preserves rendered or exact text on explicit copy', async () => {
  const source = '**Report**\n\n' + grid + '\n\n  ';
  render(source);
  content().focus();
  const selection = document.getSelection()!;
  selection.selectAllChildren(trigger());
  const first = menu(content().querySelector('td')!);
  expect(first.copyItem.enabled).toBe(false);
  hideContextMenu();
  expect(first.request.textActions!.nativeCopy()).toBeUndefined();
  await act(async () => first.all.onSelect());
  expect(document.activeElement).toBe(content());
  expect(selection.toString()).toBe(content().textContent);
  const next = menu();
  expect(next.copyItem.enabled).toBe(true);
  hideContextMenu();
  const rendered = 'Report\nPlatform\tTime\nWindows\t120 ms\nmacOS\t98 ms';
  expect(next.request.textActions!.nativeCopy()).toBe(rendered);
  expect(copy).not.toHaveBeenCalled();
  await act(async () => next.copyItem.onSelect());
  expect(copy).toHaveBeenCalledExactlyOnceWith(rendered, expect.any(Function), content(), { exact: true });
  toggle();
  expect(selection.isCollapsed).toBe(true);
  const raw = menu();
  hideContextMenu();
  await act(async () => raw.all.onSelect());
  expect(selection.toString()).toBe(source);
  const exact = menu();
  hideContextMenu();
  expect(exact.request.textActions!.nativeCopy()).toBe(source);
  expect(copy).toHaveBeenCalledOnce();
});

it.each(['view', 'owner', 'blur', 'hidden', 'revision'] as const)(
  'retires a pending answer menu and copy intent on %s', async change => {
    render();
    const region = content();
    region.focus();
    document.getSelection()!.selectAllChildren(region);
    const old = menu();
    if (change === 'view') toggle();
    if (change === 'owner') render(text, 'Previous answer 1');
    if (change === 'blur') window.dispatchEvent(new Event('blur'));
    if (change === 'hidden') document.dispatchEvent(new Event('visibilitychange'));
    if (change === 'revision') render(text + '\nNew answer');
    expect(getContextMenuRequest()).toBeNull();
    expect(document.getSelection()?.isCollapsed).toBe(true);
    const active = document.activeElement;
    await act(async () => old.copyItem.onSelect());
    await act(async () => old.all.onSelect());
    expect(old.request.textActions!.nativeCopy()).toBeUndefined();
    expect(document.activeElement).toBe(active);
    expect(document.getSelection()?.isCollapsed).toBe(true);
    expect(copy).not.toHaveBeenCalled();
  },
);
