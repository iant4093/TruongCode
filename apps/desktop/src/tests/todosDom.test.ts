// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it } from 'vitest';
import { Inspector } from '../components/Inspector';
import { projectTodos, type TodoView } from '../lib/todos';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('renders only inert plan text, isolated direction and status labels without provider IDs or actions', () => {
  const container = document.createElement('div');
  const root = createRoot(container);
  const show = ({ todos, todoInfo }: TodoView) => act(() => root.render(createElement(Inspector, {
    open: true, tool: null, warnings: [], diagnostics: {}, todos, todoSummary: todoInfo,
  })));
  try {
    const raw = '<img src="https://untrusted.invalid/x" onerror="alert(1)"> [Open](file:///private)';
    show(projectTodos([
      { id: 'provider-private-id', content: raw, status: 'pending' },
      { content: 'בדיקה', status: 'completed' },
      { content: 'ghp_private', status: 'cancelled' },
      { content: 'Compile', status: 'in_progress' },
    ], 'history'));
    const list = container.querySelector('.todo-list')!;
    expect(list.querySelector('a,img,button,iframe,svg a,script,[tabindex]')).toBeNull();
    expect(list.innerHTML).not.toMatch(/provider-private-id|ghp_private/);
    expect(Array.from(list.querySelectorAll('bdi.todo-text'), (row) => row.textContent))
      .toEqual([raw, 'בדיקה', '[label hidden]', 'Compile']);
    expect(Array.from(list.querySelectorAll('.sr-only'), (row) => row.textContent))
      .toEqual(['pending', 'completed', 'cancelled', 'in progress']);
    expect(container.querySelector('[role=progressbar]')?.getAttribute('aria-valuenow')).toBe('25');
    show(projectTodos([], 'live'));
    expect(container.querySelector('.todo-list,[role=progressbar]')).toBeNull();
    expect(container.innerHTML).not.toContain('private');
  } finally {
    act(() => root.unmount());
  }
});

it('limits large plans and reports accurate progress across the complete list', () => {
  const container = document.createElement('div');
  const root = createRoot(container);
  try {
    const { todos, todoInfo } = projectTodos(Array.from({ length: 512 }, (_, i) => ({
      content: 'Step ' + i, status: i < 256 ? 'pending' : 'completed',
    })), 'live');
    act(() => root.render(createElement(Inspector, {
      open: true, tool: null, warnings: [], diagnostics: {}, todos, todoSummary: todoInfo,
    })));
    expect(container.querySelectorAll('.todo-list li')).toHaveLength(256);
    expect(container.textContent).toContain('Showing the first 256 tasks.');
    expect(container.textContent).toContain('Step 255');
    expect(container.textContent).not.toContain('Step 256');
    expect(container.querySelector('[role=progressbar]')?.getAttribute('aria-valuetext')).toBe('256 of 512 tasks done');
    expect(container.querySelector('[role=progressbar]')?.getAttribute('aria-valuenow')).toBe('50');
  } finally {
    act(() => root.unmount());
  }
});
