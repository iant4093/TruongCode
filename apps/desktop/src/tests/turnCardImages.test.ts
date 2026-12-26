// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { TurnCard } from '../components/TurnCard';
import { buildTurnsFromMessages, type TurnStatus } from '../lib/ledger';
import { imageBudget } from '../lib/markdownImage';
import type { FileNavigation } from '../lib/fileNavigation';
import { assistantMessage, MESSAGE_ID, MESSAGE_ID_2, reasoningPart, SESSION_ID, textPart, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const copy = vi.fn();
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
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('navigator', { platform: 'Win32', clipboard: { writeText: copy } });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  expect(invoke).not.toHaveBeenCalled();
  expect(navigation.open).not.toHaveBeenCalled();
  expect(navigation.pictures!.current).not.toHaveBeenCalled();
});
const noop = () => {};
function render(status: TurnStatus, options?: FileNavigation) {
  act(() => root.render(createElement(TurnCard, {
    turn: { ...turn, status }, selectedCallId: null, onSelectTool: noop, onForkHere: noop,
    onRewindHere: noop, onQuote: noop, sessionLinks: new Map(), onOpenSessionLink: noop,
    navigation: options,
  })));
}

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
