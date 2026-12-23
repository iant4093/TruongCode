// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it } from 'vitest';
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
