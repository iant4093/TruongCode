// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { DiagnosticsDialog } from '../components/DiagnosticsDialog';
import type { AgentEvent } from '../contract';
import { captureJson, createDiagnosticCapture, type DiagnosticAction } from '../lib/diagnostics';
import { initialState } from '../lib/workbench';
import { SESSION_ID, snapshot, userMessage } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), copy: vi.fn(), refresh: vi.fn(), close: vi.fn(),
  event: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.2.3' }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (event: string, receive: typeof host.event) => {
    if (event === 'agent-event') host.event = receive;
    return () => {};
  },
}));
vi.mock('../lib/clipboard', async (original) => ({
  ...await original<typeof import('../lib/clipboard')>(), copyToClipboard: host.copy,
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const live = createDiagnosticCapture(initialState(), {
  appVersion: '1.2.3', platform: 'mac', desktop: true, narrow: false, running: 1,
});
const saved = { ...live, platform: 'windows' as const, version: '5.6.7', fast: true };

let container: HTMLDivElement;
let root: Root;
beforeEach(() => {
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  host.event = null;
  host.invoke.mockReset();
  host.copy.mockReset().mockResolvedValue(true);
  host.refresh.mockReset().mockReturnValue({ ...live, version: '2.0.0' });
  host.close.mockReset();
  localStorage.clear();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
  localStorage.clear();
});

const dialog = () => container.querySelector<HTMLElement>('.diagnostics-dialog');
const button = (label: string) => Array.from(container.querySelectorAll('button')).find((item) =>
  item.textContent?.trim() === label || item.getAttribute('aria-label') === label)!;
const click = (label: string) => act(async () => button(label).click());

async function key(key: string, init: KeyboardEventInit = {}) {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }));
  });
}

async function render(action: DiagnosticAction = 'inspect', desktop = true) {
  if (desktop) vi.stubGlobal('__TAURI_INTERNALS__', {});
  await act(async () => root.render(createElement(StrictMode, null, createElement(DiagnosticsDialog, {
    action, capture: desktop ? live : { ...live, runtime: 'preview' },
    onClose: host.close, onRefresh: host.refresh,
  }))));
}

it('keeps the displayed capture stable through open, copy, save, cancel and local refresh', async () => {
  await render();
  expect(host.invoke).not.toHaveBeenCalled();
  expect(host.copy).not.toHaveBeenCalled();
  expect(dialog()?.getAttribute('aria-modal')).toBe('true');
  expect(dialog()?.getAttribute('aria-describedby')).toBe('diagnostics-privacy');
  expect(document.activeElement).toBe(button('Close diagnostics'));
  await key('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(button('Copy JSON'));
  await key('Tab');
  expect(document.activeElement).toBe(button('Close diagnostics'));
  host.invoke.mockResolvedValueOnce(saved).mockResolvedValueOnce(true)
    .mockResolvedValueOnce(null).mockResolvedValueOnce(false);
  await click('Open…');
  expect(host.invoke.mock.calls).toEqual([['open_diagnostics_capture']]);
  expect(dialog()?.textContent).toContain('Saved file');
  expect(dialog()?.textContent).toContain('Windows');
  expect(dialog()?.textContent).toContain('5.6.7');
  await click('Copy JSON');
  expect(host.copy.mock.calls).toEqual([[captureJson(saved)]]);
  await click('Save…');
  expect(host.invoke.mock.calls[1]).toEqual(['save_diagnostics_capture', { capture: captureJson(saved) }]);
  expect(dialog()?.querySelector('[role=status]')?.textContent).toBe('Saved diagnostics.');
  await click('Open…');
  expect(dialog()?.textContent).toContain('Open canceled.');
  await click('Save…');
  expect(dialog()?.textContent).toContain('Save canceled.');
  expect(dialog()?.textContent).toContain('5.6.7');
  await click('Show current');
  expect(host.refresh).toHaveBeenCalledOnce();
  expect(dialog()?.textContent).toContain('2.0.0');
  expect(dialog()?.textContent).not.toContain('5.6.7');
  expect(localStorage.length).toBe(0);
  await key('Escape');
  expect(host.close).toHaveBeenCalledOnce();
});

it.each(['open', 'save'] as const)('runs an explicit %s action just once in StrictMode', async (action) => {
  host.invoke.mockResolvedValueOnce(action === 'open' ? saved : true);
  await render(action);
  expect(host.invoke.mock.calls).toEqual(action === 'open'
    ? [['open_diagnostics_capture']]
    : [['save_diagnostics_capture', { capture: captureJson(live) }]]);
});

it('rejects injected capture fields and keeps native and clipboard failure details private', async () => {
  await render();
  const secret = '/PRIVATE/<img src="https://example.invalid">';
  host.invoke.mockResolvedValueOnce({ ...saved, workspace: secret })
    .mockRejectedValueOnce(new Error(secret)).mockRejectedValueOnce(new Error(secret));
  host.copy.mockResolvedValueOnce(false);
  for (const label of ['Open…', 'Open…', 'Save…', 'Copy JSON']) {
    await click(label);
    expect(dialog()?.querySelector('[role=alert]')?.textContent).toContain('Could not');
    expect(dialog()?.textContent).not.toContain('PRIVATE');
    expect(dialog()?.querySelector('img, script')).toBeNull();
    expect(dialog()?.textContent).toContain('1.2.3');
  }
  expect(host.copy.mock.calls).toEqual([[captureJson(live)]]);
});

it('serializes picker actions and discards an old picker result after close', async () => {
  let resolve!: (value: typeof saved) => void;
  host.invoke.mockReturnValueOnce(new Promise((finish) => { resolve = finish; }));
  await render('open');
  expect(button('Open…').disabled).toBe(true);
  expect(button('Save…').disabled).toBe(true);
  expect(button('Copy JSON').disabled).toBe(true);
  await click('Save…');
  await click('Close diagnostics');
  expect(host.close).toHaveBeenCalledOnce();
  await act(async () => root.render(null));
  await render();
  await act(async () => resolve(saved));
  expect(host.invoke).toHaveBeenCalledOnce();
  expect(dialog()?.textContent).toContain('This window');
  expect(dialog()?.textContent).not.toContain('5.6.7');
});

it('supports preview inspection and copy without requesting any picker', async () => {
  await render('inspect', false);
  expect(dialog()?.textContent).toContain('available in the desktop app');
  expect(button('Provider')).toBeUndefined();
  expect(button('Open…').disabled).toBe(true);
  expect(button('Save…').disabled).toBe(true);
  await click('Copy JSON');
  expect(host.copy.mock.calls).toEqual([[captureJson({ ...live, runtime: 'preview' })]]);
  expect(host.invoke).not.toHaveBeenCalled();
});

it('opens from Settings and the palette, restores focus and yields to a permission request', async () => {
  const state = snapshot({ messages: [userMessage('message', 'PRIVATE prompt')] });
  host.invoke.mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return state;
      case 'get_home_overview': return { workspace_path: state.workspace_path, sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects':
      case 'list_empty_sessions':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unavailable in preview');
    }
  });
  await act(async () => root.render(createElement(App)));
  const palette = () => key('k', { ctrlKey: true, shiftKey: true, code: 'KeyK' });
  const command = (label: string) => container.querySelector<HTMLElement>(
    '.palette-command-row[aria-label="' + label + '"]',
  )!;
  await palette();
  await act(async () => command('Settings').click());
  await act(async () => { await vi.dynamicImportSettled(); });
  await act(async () => container.querySelector<HTMLButtonElement>('#settings-tab-about')!.click());
  const trigger = button('Inspect diagnostics');
  trigger.focus();
  await act(async () => trigger.click());
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(dialog()?.textContent).toContain('This window');
  expect(dialog()?.textContent).not.toContain('PRIVATE');
  expect(trigger.closest('[inert]')).not.toBeNull();
  await palette();
  expect(container.querySelector('.palette-search-input')).toBeNull();
  await key('Escape');
  await act(async () => { await new Promise(requestAnimationFrame); });
  expect(dialog()).toBeNull();
  expect(document.activeElement).toBe(trigger);
  await palette();
  expect(command('Save diagnostics…').getAttribute('aria-disabled')).toBe('true');
  await act(async () => command('Inspect diagnostics').click());
  expect(dialog()?.textContent).toContain('1.2.3');
  const request = { id: 'test', session_id: SESSION_ID, action: 'read' as const, target: 'file' };
  await act(async () => host.event?.({ payload: { type: 'permission_requested', request } }));
  expect(dialog()).toBeNull();
  expect(container.querySelector('[role=alertdialog] .permission-target')?.textContent).toBe('file');
  expect(host.invoke.mock.calls.filter(([name]) => name.endsWith('_diagnostics_capture'))).toEqual([]);
  expect(host.copy).not.toHaveBeenCalled();
});
