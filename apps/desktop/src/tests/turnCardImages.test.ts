// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { TurnCard } from '../components/TurnCard';
import { buildTurnsFromMessages, type TurnStatus } from '../lib/ledger';
import { imageBudget } from '../lib/markdownImage';
import type { FileNavigation } from '../lib/fileNavigation';
import { assistantMessage, MESSAGE_ID, MESSAGE_ID_2, reasoningPart, SESSION_ID, textPart, toolMessage, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const copy = vi.fn();
const command = Object.getOwnPropertyDescriptor(document, 'execCommand');
const fallback = vi.fn(() => true);
const source = [
  'Look here ![Plot](./art/chart%201.png "not the destination") and here.',
  '', '![Remote](https://bad.invalid/image.png) ![Embedded](data:image/png;base64,AAAA) ![Outside](../file.png)',
  '', '[![Inside link](ignored.png)](notes.md) ![Absolute](/project/chart.png) ![Private](.git/token.png)',
  '', '~~~txt', '![Code](example.png)', '~~~', '', '<img src="bundled.png">', '',
].join('\n');
const [turn] = buildTurnsFromMessages([
  userMessage(MESSAGE_ID, '![Input](input.png)'),
  assistantMessage(MESSAGE_ID_2, [reasoningPart('![Reasoning](reason.png)'), textPart(source)]),
]);
const navigation: FileNavigation = {
  sessionId: SESSION_ID, workspace: '/project', open: vi.fn(),
  pictures: { budget: imageBudget(), current: vi.fn(() => true) },
};
let host: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
beforeEach(() => {
  copy.mockClear();
  fallback.mockClear();
  Object.defineProperty(document, 'execCommand', { configurable: true, value: fallback });
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('navigator', { platform: 'Win32', clipboard: { writeText: copy } });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  if (command) Object.defineProperty(document, 'execCommand', command);
  else Reflect.deleteProperty(document, 'execCommand');
  vi.unstubAllGlobals();
  expect(invoke).not.toHaveBeenCalled();
  expect(navigation.open).not.toHaveBeenCalled();
  expect(navigation.pictures!.current).not.toHaveBeenCalled();
});
const noop = () => {};
const response = () => host.querySelector<HTMLButtonElement>('.turn-copy-button')!;
function render(status: TurnStatus, options?: FileNavigation, view = turn) {
  act(() => root.render(createElement(TurnCard, {
    turn: { ...view, status }, selectedCallId: null, onSelectTool: noop, onForkHere: noop,
    onRewindHere: noop, onQuote: noop, sessionLinks: new Map(), onOpenSessionLink: noop,
    navigation: options,
  })));
}

it.each(['other chat', 'removed button', 'other command', 'focus round trip', 'window', 'hidden', 'newer code'])(
  'retires a rejected response copy after %s without touching the live selection', async (change) => {
    let refuse!: () => void;
    copy.mockImplementationOnce(() => new Promise<void>((_, reject) => { refuse = () => reject(new Error()); }));
    render('completed', navigation);
    const editor = document.createElement('textarea');
    host.append(editor);
    editor.value = 'New draft 🥝 here';
    editor.setSelectionRange(4, 12, 'backward');
    const button = response();
    button.focus();
    act(() => button.click());
    expect(copy).toHaveBeenCalledExactlyOnceWith(source);
    if (change === 'other chat') {
      render('completed', { ...navigation, sessionId: 'replacement' });
      render('completed', navigation);
    } else if (change === 'removed button') render('streaming', navigation);
    else if (change === 'other command') {
      button.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, key: 'c', ctrlKey: true }));
    } else if (change === 'focus round trip') {
      editor.focus();
      button.focus();
    } else if (change === 'window') {
      window.dispatchEvent(new Event('blur'));
      window.dispatchEvent(new Event('focus'));
    } else if (change === 'hidden') {
      button.closest('.turn')!.setAttribute('inert', '');
    } else {
      await act(async () => host.querySelector<HTMLButtonElement>('[data-code-copy]')!.click());
      expect(copy).toHaveBeenLastCalledWith('![Code](example.png)');
    }
    const origin = document.activeElement;
    await act(async () => refuse());
    expect(fallback).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(origin);
    expect([editor.selectionStart, editor.selectionEnd, editor.selectionDirection]).toEqual([4, 12, 'backward']);
    expect(host.querySelector('.turn-actions')?.textContent ?? '').toBe('');
    expect(host.querySelector('.turn-copy-button.is-copied, .turn-copy-button.is-failed')).toBeNull();
  },
);

it('accepts the latest response only, keeps exact fallback focus and clears feedback on replacement', async () => {
  let finish!: () => void;
  copy.mockImplementationOnce(() => new Promise<void>(resolve => { finish = resolve; }));
  render('completed', navigation);
  const button = response();
  button.focus();
  act(() => button.click());
  copy.mockRejectedValueOnce(new Error());
  fallback.mockReturnValueOnce(false);
  await act(async () => button.click());
  expect(fallback).toHaveBeenCalledExactlyOnceWith('copy');
  expect(document.activeElement).toBe(button);
  expect(button.getAttribute('aria-label')).toBe('Copy failed — try again');
  await act(async () => finish());
  expect(button.getAttribute('aria-label')).toBe('Copy failed — try again');
  copy.mockRejectedValueOnce(new Error());
  await act(async () => button.click());
  expect(button.getAttribute('aria-label')).toBe('Response copied to clipboard');
  expect(document.activeElement).toBe(button);
  render('completed', { ...navigation, workspace: '/replacement' });
  expect(response().getAttribute('aria-label')).toBe('Copy response');
});

it('keeps a new editor focused when a listener takes over during the temporary selection', async () => {
  render('completed', navigation);
  const editor = document.createElement('textarea');
  host.append(editor);
  const takeOver = (event: FocusEvent) => {
    if (event.target instanceof HTMLTextAreaElement && event.target.readOnly) editor.focus();
  };
  document.addEventListener('focusin', takeOver, true);
  try {
    copy.mockRejectedValueOnce(new Error());
    response().focus();
    await act(async () => response().click());
    expect(document.activeElement).toBe(editor);
    expect(fallback).not.toHaveBeenCalled();
    expect(response().getAttribute('aria-label')).toBe('Copy response');
    expect(document.querySelector('body > textarea')).toBeNull();
  } finally { document.removeEventListener('focusin', takeOver, true); }
});

it('refuses normalized fallback for original Markdown while preserving an exact direct retry', async () => {
  const raw = 'A 🧪 e\u0301\r\n**line**\r\nnext';
  const [view] = buildTurnsFromMessages([
    userMessage(MESSAGE_ID, 'Text'), assistantMessage(MESSAGE_ID_2, [reasoningPart('hidden'), textPart(raw)]),
  ]);
  render('completed', navigation, view);
  copy.mockRejectedValueOnce(new Error());
  await act(async () => response().click());
  expect(copy).toHaveBeenCalledExactlyOnceWith(raw);
  expect(fallback).not.toHaveBeenCalled();
  expect(response().getAttribute('aria-label')).toBe('Copy failed — try again');
  await act(async () => response().click());
  expect(copy).toHaveBeenLastCalledWith(raw);
  expect(response().getAttribute('aria-label')).toBe('Response copied to clipboard');
});

it('keeps attachments separate from the visible tool galleries in one reply and retires both on switches', () => {
  const shot = { media_type: 'image/png', data: 'AAAB', name: 'First.png' };
  const call = (id: string) => ({ type: 'tool_call', name: 'browser_screenshot', call_id: id, arguments: {} }) as const;
  const result = (id: string) => ({
    type: 'tool_result' as const, name: 'browser_screenshot', call_id: id, is_error: false,
    output: 'Done', truncated: false, images: [{ ...shot, name: id + '.png' }],
  });
  const [view] = buildTurnsFromMessages([
    { ...userMessage(MESSAGE_ID, ''), parts: [
      textPart('Compare'), { type: 'image', ...shot },
      { type: 'document', name: 'Doc.pdf', media_type: 'application/pdf', data: 'SECRET' },
      { type: 'image', media_type: 'image/svg+xml', data: 'unsafe', name: 'unsafe.svg' },
      { type: 'image', ...shot, name: 'Second.png' },
    ] },
    assistantMessage(MESSAGE_ID_2, [call('left')]),
    toolMessage('result1', [result('left')]),
    assistantMessage('step', [textPart('Check the other layout.'), call('right')]),
    toolMessage('result2', [result('right')]),
    assistantMessage('answer', [textPart('Done')]),
  ]);
  const dialog = () => document.querySelector('.image-lightbox');
  const next = () => act(() => { dialog()?.querySelector<HTMLButtonElement>('[data-gallery-next]')!.click(); });
  const count = () => dialog()?.querySelector('[role=status]')?.textContent;
  const alt = () => dialog()?.querySelector('img')?.alt;
  render('completed', navigation, view);
  const attachments = host.querySelectorAll<HTMLButtonElement>('button.turn-attachment');
  expect(attachments).toHaveLength(2);
  act(() => attachments[0].click());
  expect(count()).toBe('1 of 2');
  expect(alt()).toBe('First.png');
  next();
  expect(alt()).toBe('Second.png');
  expect(dialog()?.outerHTML).not.toMatch(/SECRET|unsafe|Doc.pdf|left.png|right.png/);
  render('completed', { ...navigation, sessionId: 'new' }, view);
  expect(dialog()).toBeNull();
  const tools = host.querySelectorAll<HTMLButtonElement>('[data-testid="tool-card-image-thumb"]');
  expect(tools).toHaveLength(2);
  act(() => tools[0].click());
  expect(count()).toBe('1 of 2');
  expect(alt()).toBe('Tool result image: left.png');
  next();
  expect(alt()).toBe('Tool result image: right.png');
  expect(count()).toBe('2 of 2');
  render('completed', { ...navigation, sessionId: 'new', workspace: '/another' }, view);
  expect(dialog()).toBeNull();
  render('completed', navigation, view);
  expect(dialog()).toBeNull();
  expect(document.body.innerHTML).not.toContain('SECRET');
});

it('groups code images outside selectable text and keeps explicit image priority and raw copy', async () => {
  const text = [
    'Compare `views/left.png` with `views/right.webp`. See `./views/left.png`.',
    '', '## `headers/hero.jpg`',
    '', '- Parent `p.jpg`', '  - Child `./c.jpeg`',
    '', '| Chart |', '| --- |', '| `res/图.png` |',
    '', 'Mentioned elsewhere `other.png`.', '', '![Authored](./other.png)',
    '', '~~`retired.png`~~ [`linked.png`](nested.md) `../../private.png`',
    '', '~~~md', '`code.png`', '~~~',
  ].join('\n');
  const [view] = buildTurnsFromMessages([
    userMessage(MESSAGE_ID, '`input.png`'),
    assistantMessage(MESSAGE_ID_2, [reasoningPart('`thoughts.png`'), textPart(text)]),
  ]);
  render('completed', navigation, view);
  const inline = [...host.querySelectorAll<HTMLButtonElement>('.reply-images .md-picture-action')];
  expect(inline.map(node => node.title)).toEqual([
    'views/left.png', 'views/right.webp', 'headers/hero.jpg', 'p.jpg', 'c.jpeg', 'res/图.png',
  ]);
  expect(host.querySelectorAll('p + .reply-images .md-picture-action')).toHaveLength(2);
  expect(host.querySelectorAll('h2 + .reply-images,table + .reply-images')).toHaveLength(2);
  expect(host.querySelectorAll('li > .reply-images')).toHaveLength(2);
  expect(host.querySelectorAll('li > .reply-images + ul')).toHaveLength(1);
  expect(host.querySelectorAll('.md-picture-action')).toHaveLength(7);
  expect(host.querySelector('[data-md-picture] .md-picture-action')?.getAttribute('aria-description')).toBe('Authored');
  expect(host.querySelector('.turn-bubble .reply-images, code .md-picture, button button, a button, img[src]')).toBeNull();
  const code = host.querySelector<HTMLElement>('p code[data-inline-file][role=link]')!;
  expect(code.textContent).toBe('views/left.png');
  expect(code.tabIndex).toBe(0);
  expect(code.title).toContain('views/left.png');
  expect(inline.every(node => node.closest('[data-quote-ignore]'))).toBe(true);
  inline.forEach(node => node.click());
  await act(async () => host.querySelector<HTMLButtonElement>('.turn-copy-button')!.click());
  expect(copy).toHaveBeenCalledExactlyOnceWith(text);
  for (const status of ['streaming', 'error', 'cancelled', 'max_steps'] as const) {
    render(status, navigation, view);
    expect(host.querySelector('.reply-images')).toBeNull();
  }
  expect(inline.every(node => !node.isConnected)).toBe(true);
  render('completed', { ...navigation, pictures: undefined }, view);
  expect(host.querySelector('[data-md-image-mention],.reply-images')).toBeNull();
  render('completed', { ...navigation, sessionId: null }, view);
  expect(host.querySelector('[data-md-image-mention],.reply-images')).toBeNull();
});

it('offers one explicit named local file only for the completed answer and keeps Copy response byte-for-byte', async () => {
  render('completed', navigation);
  expect(host.querySelectorAll('.md-picture-action')).toHaveLength(1);
  const button = host.querySelector<HTMLButtonElement>('.turn-feed .md-picture-action')!;
  expect(button.getAttribute('aria-label')).toBe('Load image · art/chart 1.png');
  expect(button.title).toBe('art/chart 1.png');
  expect(button.getAttribute('aria-description')).toBe('Plot');
  expect(host.querySelector('.md-reply-link button, a button, .turn-bubble .md-picture, img[src]')).toBeNull();
  expect(host.querySelector('.md-reply-link')?.getAttribute('data-reply-link')).toBe('notes.md');
  expect(host.querySelector('code')?.textContent).toContain('![Code](example.png)');
  expect(host.querySelector('.turn-feed')?.textContent).not.toContain('Load image');
  button.click();
  await act(async () => host.querySelector<HTMLButtonElement>('.turn-copy-button')!.click());
  expect(copy).toHaveBeenCalledExactlyOnceWith(source);
});

it('keeps images inert while streaming and for failed, cancelled, detached or unowned history', () => {
  for (const status of ['streaming', 'error', 'max_steps', 'cancelled'] as const) {
    render(status, navigation);
    expect(host.querySelector('[data-md-picture],img[src]')).toBeNull();
  }
  for (const options of [undefined, { ...navigation, pictures: undefined },
    { ...navigation, sessionId: null }, { ...navigation, workspace: '' }]) {
    render('completed', options);
    expect(host.querySelector('[data-md-picture],img[src]')).toBeNull();
  }
});
