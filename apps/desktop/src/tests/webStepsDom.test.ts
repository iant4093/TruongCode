// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { TurnSources } from '../components/TurnSources';
import type { FileNavigation } from '../lib/fileNavigation';
import { buildTurnsFromMessages, type TurnView } from '../lib/ledger';
import { assistantMessage, textPart, toolCallPart, toolMessage, toolResultPart, userMessage } from './fixtures';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function makeTurn() {
  const output = 'Web search results for "private"\n\nProvider: Tavily\nUntrusted web content: private\n\n' +
    '1. private\nURL: https://one.example/doc\n\n2. private\nURL: https://two.example/doc?private';
  return buildTurnsFromMessages([
    userMessage('q', 'Look it up'),
    assistantMessage('a', [
      toolCallPart('s', 'websearch', { query: 'private' }),
      toolCallPart('f', 'webfetch', { url: 'https://one.example/doc#private' }),
      toolCallPart('x', 'webfetch', { url: 'https://bad.example/private' }),
    ]),
    toolMessage('r', [
      toolResultPart('s', 'websearch', output),
      toolResultPart('f', 'webfetch', 'private'),
      toolResultPart('x', 'webfetch', 'private failure', true),
    ]),
    assistantMessage('b', [textPart('Done')]),
  ])[0];
}

let host: HTMLElement;
let root: ReturnType<typeof createRoot>;
const navigation: FileNavigation = { workspace: '/project', open: vi.fn() };
const show = (turn: TurnView, nav = navigation) => act(async () => {
  if (!host?.isConnected) {
    host = document.createElement('div');
    document.body.append(host);
    root = createRoot(host);
  }
  root.render(createElement(TurnSources, { turn, navigation: nav }));
});
const click = (selector: string) => act(async () => host.querySelector<HTMLButtonElement>(selector)!.click());
const summary = '.turn-sources-toggle';
const details = '.turn-steps-toggle';
const steps = () => host.querySelector<HTMLOListElement>('[aria-label="Web steps"]');
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.clearAllMocks();
});

it('locates a public or hidden entry locally and escapes without opening it', async () => {
  await show(makeTurn());
  expect(host.textContent).toContain('2 sources');
  await click(summary);
  expect(steps()).toBeNull();
  await click(details);
  expect(steps()?.children).toHaveLength(3);
  expect(steps()?.textContent).toContain('Failed');
  const disclosure = 'Some addresses are hidden. Links with query parameters stay private.';
  expect(host.innerHTML).toContain(disclosure);
  expect(host.innerHTML.replace(disclosure, '')).not.toMatch(/private|bad\.example|href=|<img/);
  const pages = host.querySelectorAll('[aria-label="Web sources"] li');
  await click('[aria-label="Locate source 2 from step 1"]');
  expect(document.activeElement).toBe(pages[1]);
  expect(pages[1].querySelector('button')).toBeNull();
  await click('[aria-label="Locate source 1 from step 2"]');
  expect(document.activeElement).toBe(pages[0]);
  expect(navigation.open).not.toHaveBeenCalled();
  await act(async () => {
    document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  });
  expect(document.activeElement).toBe(host.querySelector(summary));
  expect(steps()).toBeNull();
});

it('explains an empty source list without showing the failed address or offering a link', async () => {
  const turn = makeTurn();
  await show({ ...turn, tools: turn.tools.slice(-1) });
  expect(host.textContent).toContain('1 web step');
  await click(summary);
  expect(host.textContent).toContain('No pages could be listed');
  expect(steps()?.textContent).toContain('Failed');
  expect(host.innerHTML).not.toMatch(/private|bad\.example/);
  expect(host.querySelectorAll('button')).toHaveLength(1);
  expect(navigation.open).not.toHaveBeenCalled();
});

it('keeps attempt navigation bounded and forgets disclosure after an owner or workspace change', async () => {
  const turn = makeTurn();
  turn.tools = Array.from({ length: 23 }, (_, i) => ({ ...turn.tools[0], callId: String(i) }));
  await show(turn);
  await click(summary);
  await click(details);
  expect(steps()?.children).toHaveLength(10);
  const prev = '.turn-step-controls button:first-child';
  const next = '.turn-step-controls button:last-child';
  await click(prev);
  expect(steps()?.start).toBe(1);
  await click(next);
  await click(next);
  await click(next);
  expect(steps()?.start).toBe(21);
  expect(steps()?.children).toHaveLength(3);
  await click(prev);
  expect(steps()?.start).toBe(11);
  await show({ ...turn, request: { ...turn.request!, id: 'other' } });
  expect(steps()).toBeNull();
  await show(turn);
  expect(host.querySelector(summary)?.getAttribute('aria-expanded')).toBe('false');
  await click(summary);
  await click(details);
  await show(turn, { ...navigation, workspace: '/other' });
  expect(steps()).toBeNull();
  await show(turn);
  expect(steps()).toBeNull();
  expect(navigation.open).not.toHaveBeenCalled();
});
