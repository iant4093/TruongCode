// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { StepInspector } from '../components/StepInspector';
import { contextReading } from '../lib/contextHistory';
import { stepTarget } from '../lib/contextStep';
import { createTurn, type TurnView } from '../lib/ledger';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('retires a detail on losing its association, even if the same message ids are later reused', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const entry = {
    ...contextReading({ input_tokens: 25, output_tokens: 3, cache_read_tokens: 0, cache_write_tokens: 0 },
      28, undefined, 'a'), order: 1,
  };
  const entries = [entry];
  const turn = createTurn('turn', { id: 'prompt', text: 'Visible prompt', createdAt: 0 }, 0);
  turn.blocks.push({ kind: 'text', seq: 1, id: 'block', messageId: 'a', text: 'Reply' });
  const target = stepTarget(entry, entries, [turn])!;
  const onJump = vi.fn();
  const onBack = vi.fn();
  const show = (turns: TurnView[]) => act(async () => {
    root.render(createElement(StepInspector, { target, entries, turns, onBack, onJump }));
  });
  try {
    await show([turn]);
    expect(host.querySelector('pre')?.textContent).toBe('Visible prompt');
    const jump = host.querySelector<HTMLButtonElement>('section > button')!;
    jump.focus();
    await show([turn, { ...turn, id: 'ambiguous' }]);
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('no longer available');
    expect(document.activeElement?.textContent).toBe('Back to chart');
    await show([{ ...turn, request: { ...turn.request!, text: 'Replacement' } }]);
    expect(host.querySelector('pre')).toBeNull();
    expect(host.textContent).not.toContain('Replacement');
    expect(host.textContent).not.toContain('Jump');
    await act(async () => {
      jump.click();
      host.querySelector('button')?.click();
    });
    expect(onJump).not.toHaveBeenCalled();
    expect(onBack).toHaveBeenCalledOnce();
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
