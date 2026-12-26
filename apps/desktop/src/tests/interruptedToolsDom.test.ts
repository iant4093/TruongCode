// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { Inspector } from '../components/Inspector';
import { ToolTimeline } from '../components/ToolTimeline';
import { stateFromSnapshot } from '../lib/workbench';
import { assistantMessage, snapshot, toolCallPart, toolMessage, toolResultPart, userMessage } from './fixtures';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('explains unknown outcomes without a clock, success icon, generated output or hidden tool details', () => {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container);
  const messages = [userMessage('u', 'Review'), assistantMessage('a', [
    toolCallPart('empty', 'edit', { path: 'file.txt' }),
    toolCallPart('hidden', 'todowrite', { text: 'private plan' }),
  ])];
  const select = vi.fn();
  const render = (saved: boolean) => {
    const { tools } = stateFromSnapshot(snapshot({ messages: saved
      ? [...messages, toolMessage('r', [toolResultPart('empty', 'edit', 'Exact output')])]
      : messages,
    })).turns[0];
    act(() => root.render(createElement('div', null,
      createElement(ToolTimeline, { tools, selectedCallId: null, onSelectTool: select }),
      createElement(Inspector, {open: true, tool: tools[0], todos: [], warnings: [], diagnostics: {}}),
    )));
  };
  try {
    render(false);
    expect(container.querySelectorAll('.tool-step')).toHaveLength(1);
    expect(container.textContent).toContain('Outcome unknown');
    expect(container.textContent).toContain('1 outcome unknown');
    expect(container.textContent).not.toMatch(/private plan|todowrite|Running|Failed/i);
    expect(container.querySelector('.tool-elapsed, .tool-status-completed, .tool-status-error, .spin')).toBeNull();
    expect(container.querySelector('.inspector-panel')?.textContent).toContain('No result was recorded.');
    act(() => container.querySelector<HTMLButtonElement>('.tool-expand')!.click());
    expect(container.querySelector('.tool-preview')?.textContent).toContain('Check the current state');
    expect(select).not.toHaveBeenCalled();
    render(true);
    expect(container.textContent).not.toContain('unknown');
    expect(container.querySelector('.inspector-panel')?.textContent).toContain('Exact output');
  } finally {
    act(() => root.unmount());
    container.remove();
  }
});
