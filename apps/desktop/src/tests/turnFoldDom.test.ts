// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { TurnCard } from '../components/TurnCard';
import { buildTurnsFromMessages } from '../lib/ledger';
import { MESSAGE_ID, userMessage } from './fixtures';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('keeps Read more below the folded prompt and sticks only Show less while expanded', async () => {
  // jsdom gives import.meta.url an HTTP origin and Vitest stubs CSS imports.
  const { readFileSync } = await import('node:fs' as string) as { readFileSync(path: string, encoding: 'utf8'): string };
  const { resolve } = await import('node:path' as string) as { resolve(...parts: string[]): string };
  const styles = readFileSync(resolve(expect.getState().testPath!, '../../styles/workbench.css'), 'utf8');
  const style = document.createElement('style');
  style.textContent = styles.match(/^[^\n{}]*\.turn-fold-toggle[^\n{}]*\{[^}]*\}/gm)?.join('\n') ?? '';
  document.head.append(style);
  const container = document.createElement('div');
  document.body.append(container);
  const root = createRoot(container);
  const text = Array.from({ length: 24 }, (_, i) => 'Source line ' + i).join('\n');
  const turn = buildTurnsFromMessages([userMessage(MESSAGE_ID, text)])[0]!;
  const noop = () => {};
  try {
    act(() => root.render(createElement(TurnCard, {
      turn, selectedCallId: null, onSelectTool: noop, onForkHere: noop, onRewindHere: noop, onQuote: noop,
      sessionLinks: new Map(), onOpenSessionLink: noop, foldUserMessages: true,
    })));
    const toggle = container.querySelector<HTMLButtonElement>('.turn-fold-toggle')!;
    const message = document.getElementById(toggle.getAttribute('aria-controls')!)!;
    expect(style.sheet?.cssRules.length).toBeGreaterThan(1);
    expect(message.nextElementSibling).toBe(toggle);
    expect(message.classList.contains('is-folded')).toBe(true);
    expect(toggle.textContent).toBe('Read more');
    expect(getComputedStyle(toggle).position).toBe('static');
    toggle.focus();
    act(() => toggle.click());
    expect(document.activeElement).toBe(toggle);
    expect(toggle.textContent).toBe('Show less');
    expect(toggle.getAttribute('aria-expanded')).toBe('true');
    expect(getComputedStyle(toggle).position).toBe('sticky');
    expect(message.textContent).toBe(text);
    act(() => toggle.click());
    expect(document.activeElement).toBe(toggle);
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    expect(getComputedStyle(toggle).position).toBe('static');
  } finally {
    act(() => root.unmount());
    container.remove();
    style.remove();
  }
});

it('records only the reader’s explicit choice, never Find or focus-based reveals', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const turn = buildTurnsFromMessages([userMessage(MESSAGE_ID, 'Long request\n'.repeat(28))])[0]!;
  const folds = { restore: vi.fn(() => null), change: vi.fn() };
  const noop = () => {};
  const show = (revealPrompts: boolean) => act(() => root.render(createElement(TurnCard, {
    turn, onSelectTool: noop, onForkHere: noop, onRewindHere: noop, onQuote: noop,
    sessionLinks: new Map(), onOpenSessionLink: noop, foldUserMessages: true, promptFolds: folds, revealPrompts,
  })));
  const toggle = () => host.querySelector<HTMLButtonElement>('.turn-fold-toggle')!;
  try {
    await show(false);
    await show(true);
    expect(toggle()).toBeNull();
    await show(false);
    expect(toggle().textContent).toBe('Read more');
    const content = host.querySelector<HTMLElement>('.turn-bubble-text')!;
    content.tabIndex = 0;
    act(() => content.focus());
    expect(toggle().textContent).toBe('Show less');
    expect(folds.change).not.toHaveBeenCalled();
    act(() => toggle().click());
    act(() => toggle().click());
    expect(folds.change.mock.calls).toEqual([[turn.request, false], [turn.request, true]]);
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});

it.each(['click', 'type', 'timeout', 'replace'])('rejects a delayed expansion after %s', async (kind) => {
  vi.useFakeTimers();
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  let resolve!: (valid: boolean) => void;
  const checked = new Promise<boolean>(done => { resolve = done; });
  const folds = { restore: vi.fn((): Promise<boolean> | null => null).mockReturnValueOnce(checked), change: vi.fn() };
  const noop = () => {};
  const show = (content: string) => act(() => root.render(createElement(TurnCard, {
    turn: buildTurnsFromMessages([userMessage(MESSAGE_ID, content.repeat(25))])[0]!,
    onSelectTool: noop, onForkHere: noop, onRewindHere: noop, onQuote: noop, sessionLinks: new Map(),
    onOpenSessionLink: noop, foldUserMessages: true, promptFolds: folds,
  })));
  const toggle = () => host.querySelector<HTMLButtonElement>('.turn-fold-toggle')!;
  try {
    await show('prompt\n');
    expect(toggle().textContent).toBe('Read more');
    if (kind === 'click') {
      act(() => toggle().click());
      act(() => toggle().click());
    } else if (kind === 'type') {
      host.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }));
    } else if (kind === 'timeout') {
      vi.advanceTimersByTime(1000);
    } else {
      await show('edited\n');
    }
    await act(async () => { resolve(true); });
    expect(toggle().textContent).toBe('Read more');
    expect(vi.getTimerCount()).toBe(0);
  } finally {
    act(() => root.unmount());
    host.remove();
    vi.useRealTimers();
  }
});
