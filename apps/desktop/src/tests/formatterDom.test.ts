// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { PreferencesPanel } from '../components/SettingsPages';
import { defaultPreferences } from '../lib/preferences';
import { initialState } from '../lib/workbench';

const host = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', async (original) => {
  const api = await original<typeof import('@tauri-apps/api/core')>();
  return {
    ...api,
    invoke: (command: string, args?: Record<string, unknown>) =>
      command === 'get_formatter_status' ? host.invoke(command, args) : api.invoke(command, args),
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('gates format on edit on the saved setting, idle state, and project opt-outs', () => {
  const container = document.createElement('div');
  const root = createRoot(container);
  const save = vi.fn();
  const render = (enabled?: boolean, busy = false, pending = false, locked = false) => {
    act(() => root.render(createElement(PreferencesPanel, {
      phase: 'ready', board: { ...initialState(), busy }, locked,
      preferences: defaultPreferences(), onChangePreferences: vi.fn(),
      onOpenWorkspace: vi.fn(), onOpenSetup: vi.fn(), canChangeSetup: true,
      autoResume: true, autoResumeReady: true, autoResumePending: false,
      autoResumeError: null, onSetAutoResume: vi.fn(),
      formatOnEdit: enabled, formatterCount: 0, formatPending: pending, onSetFormatOnEdit: save,
    })));
    return container.querySelector<HTMLButtonElement>('button[aria-label="Format on edit"]')!;
  };
  try {
    expect(render().disabled).toBe(true);
    expect(render(false, true).disabled).toBe(true);
    expect(render(false, false, true).disabled).toBe(true);
    expect(render(false, false, false, true).disabled).toBe(true);
    const toggle = render(false);
    expect(toggle.getAttribute('aria-checked')).toBe('false');
    act(() => toggle.click());
    expect(save).toHaveBeenCalledWith(true);
    expect(render(true).getAttribute('aria-checked')).toBe('true');
    expect(container.textContent).toContain('No formatting rules are active in this project');
  } finally {
    act(() => root.unmount());
  }
});

it('shows billing and project veto before changing the classification opt-in', () => {
  const container = document.createElement('div');
  const root = createRoot(container);
  const save = vi.fn();
  const render = (enabled?: boolean, busy = false, pending = false, locked = false) => {
    act(() => root.render(createElement(PreferencesPanel, {
      phase: 'ready', board: { ...initialState(), busy }, locked,
      preferences: defaultPreferences(), onChangePreferences: vi.fn(),
      onOpenWorkspace: vi.fn(), onOpenSetup: vi.fn(), canChangeSetup: true,
      autoResume: true, autoResumeReady: true, autoResumePending: false,
      autoResumeError: null, onSetAutoResume: vi.fn(),
      openaiDecisions: enabled, decisionsBlocked: true, decisionsPending: pending,
      onSetOpenaiDecisions: save,
    })));
    return container.querySelector<HTMLButtonElement>('button[aria-label="OpenAI classifications"]')!;
  };
  try {
    expect(render().disabled).toBe(true);
    expect(render(false, true).disabled).toBe(true);
    expect(render(false, false, true).disabled).toBe(true);
    expect(render(false, false, false, true).disabled).toBe(true);
    const toggle = render(false);
    expect(toggle.getAttribute('aria-checked')).toBe('false');
    expect(container.textContent).toContain('separately billed');
    expect(container.textContent).toContain('Accept all');
    expect(container.textContent).not.toContain('This project has disabled classifications');
    expect(save).not.toHaveBeenCalled();
    act(() => toggle.click());
    expect(save).toHaveBeenCalledWith(true);
    expect(render(true).getAttribute('aria-checked')).toBe('true');
    expect(container.textContent).toContain('This project has disabled classifications');
  } finally {
    act(() => root.unmount());
  }
});

it('checks active formatter programs on demand, refreshes on retry and rejects stale results', async () => {
  const container = document.createElement('div');
  const root = createRoot(container);
  const render = (workspacePath: string, count = 2, enabled = true, pending = false) => {
    act(() => root.render(createElement(PreferencesPanel, {
      phase: 'ready', board: { ...initialState(), workspacePath }, locked: false,
      preferences: defaultPreferences(), onChangePreferences: vi.fn(),
      onOpenWorkspace: vi.fn(), onOpenSetup: vi.fn(), canChangeSetup: true,
      autoResume: true, autoResumeReady: true, autoResumePending: false,
      autoResumeError: null, onSetAutoResume: vi.fn(),
      formatOnEdit: enabled, formatterCount: count, formatPending: pending, onSetFormatOnEdit: vi.fn(),
    })));
    return container.querySelector<HTMLDetailsElement>('details.settings-formatters');
  };
  async function toggle(panel: HTMLDetailsElement) {
    await act(async () => {
      const changed = new Promise<void>((resolve) => panel.addEventListener('toggle', () => resolve(), { once: true }));
      panel.querySelector('summary')!.click();
      await changed;
    });
  }
  const snapshot = {
    total: 2,
    entries: [
      { name: 'rustfmt', extensions: ['rs'], extension_count: 1, found: true },
      { name: 'other', extensions: ['jsx', 'ts'], extension_count: 5, found: false },
    ],
  };
  let late!: (result: typeof snapshot) => void;
  const delayed = () => new Promise<typeof snapshot>((resolve) => { late = resolve; });
  host.invoke.mockReset();
  try {
    expect(render('')).toBeNull();
    expect(render('/one', 0)).toBeNull();
    expect(render('/one', 2, false)).toBeNull();
    expect(render('/one', 2, true, true)).toBeNull();
    const one = render('/one')!;
    expect(host.invoke).not.toHaveBeenCalled();
    host.invoke.mockImplementationOnce(delayed);
    await toggle(one);
    expect(host.invoke).toHaveBeenCalledWith('get_formatter_status', { workspacePath: '/one' });
    expect(one.textContent).toContain('Checking for formatter programs');
    act(() => one.querySelector('button')!.click());
    expect(host.invoke).toHaveBeenCalledTimes(1);
    await toggle(one);
    host.invoke.mockRejectedValueOnce(new Error('private/path/secret'));
    await toggle(one);
    expect(one.textContent).toContain('Could not check formatters');
    expect(one.textContent).not.toContain('private');
    await act(async () => late(snapshot));
    expect(one.querySelector('ul')).toBeNull();
    host.invoke.mockResolvedValueOnce(snapshot);
    await act(async () => one.querySelector('button')!.click());
    expect(one.textContent).toContain('Found 1 of 2 programs.');
    expect(one.querySelectorAll('li')).toHaveLength(2);
    expect(one.textContent).toContain('.rs');
    expect(one.textContent).toContain('Not found');
    expect(one.textContent).toContain('.jsx, .ts and 3 more');
    host.invoke.mockImplementationOnce(delayed);
    act(() => one.querySelector('button')!.click());
    expect(one.querySelector('ul')).toBeNull();
    const two = render('/two')!;
    expect(two.open).toBe(false);
    host.invoke.mockResolvedValueOnce({ total: 3, entries: snapshot.entries });
    await toggle(two);
    expect(host.invoke).toHaveBeenLastCalledWith('get_formatter_status', { workspacePath: '/two' });
    await act(async () => late(snapshot));
    expect(two.textContent).toContain('Could not check formatters');
    expect(two.textContent).not.toContain('rustfmt');
    host.invoke.mockResolvedValueOnce({ total: 2, entries: snapshot.entries.slice(0, 1) });
    await act(async () => two.querySelector('button')!.click());
    expect(two.textContent).toContain('Showing the first 1 of 2 rules.');
    expect(render('/two', 3)?.open).toBe(false);
  } finally {
    act(() => root.unmount());
    host.invoke.mockReset();
  }
});
