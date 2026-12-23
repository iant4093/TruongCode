// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { DiagnosticsDialog } from '../components/DiagnosticsDialog';
import type { AgentEvent } from '../contract';
import type { ProviderReport } from '../lib/providerDiagnostics';
import { DiagnosticHistory } from '../lib/diagnosticHistory';
import { captureJson, createDiagnosticCapture } from '../lib/diagnostics';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { initialState } from '../lib/workbench';
import { MESSAGE_ID, SESSION_ID, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), copy: vi.fn(), receive: null as ((e: { payload: AgentEvent }) => void) | null,
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof host.receive) => {
    if (name === 'agent-event') host.receive = receive;
    return () => { if (receive === host.receive) host.receive = null; };
  },
}));
vi.mock('../lib/clipboard', async (original) => ({
  ...await original<typeof import('../lib/clipboard')>(), copyToClipboard: host.copy,
}));

const initial = createDiagnosticCapture(initialState(), {
  appVersion: '1.2.3', platform: 'windows', desktop: true, narrow: false, running: 0,
});
const scroll = Element.prototype.scrollIntoView;
let root: Root;
let container: HTMLDivElement;
const one = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const dialog = () => one('.diagnostics-dialog');
const indicator = () => one('.diagnostic-recording-bar');
const slider = () => dialog().querySelector<HTMLInputElement>('[type=range]')!;
const button = (label: string, owner = dialog()) => [...owner.querySelectorAll('button')].find(
  (item) => item.getAttribute('aria-label') === label || item.textContent?.trim() === label,
)!;
const click = (label: string, owner = dialog()) => act(async () => button(label, owner).click());
const tick = (duration: number) => act(async () => { await vi.advanceTimersByTimeAsync(duration); });
const key = (target: EventTarget, key: string, init: KeyboardEventInit = {}) => act(async () => {
  target.dispatchEvent(new KeyboardEvent('keydown', { key, cancelable: true, bubbles: true, ...init }));
});

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  host.receive = null;
  host.invoke.mockReset();
  host.copy.mockReset().mockResolvedValue(true);
  localStorage.clear();
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  Element.prototype.scrollIntoView = scroll;
  localStorage.clear();
});

it('requires Start, compares frames, scopes keyboard playback and keeps v1 file and clipboard actions separate', async () => {
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  const observe = vi.fn(() => initial);
  const history = new DiagnosticHistory();
  const onRecord = (resume: boolean) => resume ? history.resume(observe) : history.start(observe);
  await act(async () => root.render(createElement(StrictMode, null, createElement(DiagnosticsDialog, {
    action: 'inspect', capture: initial, recording: { history, onRecord }, onRefresh: observe, onClose: vi.fn(),
  }))));
  await click('Replay');
  await tick(1000);
  expect(observe).not.toHaveBeenCalled();
  expect(dialog().textContent).toContain('Recording continues when you close Diagnostics');
  expect(button('Save…')).toBeUndefined();
  await click('Start recording');
  expect(observe).toHaveBeenCalledOnce();
  expect(document.activeElement).toBe(button('Pause recording'));
  observe.mockReturnValue({ ...initial, agents: 5, running: 1, activity: 'running' });
  await tick(250);
  observe.mockReturnValue({ ...initial, agents: 8, running: 1, activity: 'running' });
  await tick(250);
  await click('Pause recording');
  expect(document.activeElement).toBe(slider());
  expect(slider().getAttribute('aria-valuetext')).toBe('Frame 3 of 3 · 0.50 s');
  expect(one('[data-changed]').textContent).toMatch(/Previously 5.*Now 8/);
  await key(slider(), 'Home');
  expect(slider().value).toBe('0');
  expect(one('[data-changed]')).toBeNull();
  await key(slider(), 'ArrowRight');
  expect(slider().value).toBe('1');
  expect(dialog().querySelectorAll('[data-changed]')).toHaveLength(2);
  await key(slider(), 'End');
  expect(slider().value).toBe('2');
  await key(slider(), 'ArrowLeft');
  expect(slider().value).toBe('1');
  await key(slider(), ' ', { isComposing: true });
  await key(slider(), 'ArrowLeft', { ctrlKey: true });
  expect(slider().value).toBe('1');
  await click('Previous frame');
  await key(slider(), ' ');
  expect(button('Pause replay')).toBeDefined();
  await tick(250);
  expect(slider().value).toBe('1');
  await click('Pause replay');
  await tick(1000);
  expect(slider().value).toBe('1');
  await click('Next frame');
  await click('Play replay');
  expect(slider().value).toBe('0');
  await tick(250);
  await tick(250);
  expect(button('Play replay')).toBeDefined();
  expect(slider().value).toBe('2');
  expect(observe).toHaveBeenCalledTimes(3);
  await click('Resume recording');
  await tick(250);
  await click('Stop recording');
  expect(history.snapshot().frames).toHaveLength(4);
  expect(dialog().textContent).toContain('No changes from the previous frame');
  expect(button('Next change').disabled).toBe(true);
  await key(slider(), 'ArrowLeft', { shiftKey: true });
  expect(slider().value).toBe('2');
  await click('Previous change');
  expect(slider().value).toBe('1');
  await key(slider(), 'Home');
  await click('Next change');
  expect(slider().value).toBe('1');
  await key(slider(), 'ArrowRight', { shiftKey: true });
  expect(slider().value).toBe('2');
  expect(button('Next change').disabled).toBe(true);
  expect(host.invoke).not.toHaveBeenCalled();
  expect(host.copy).not.toHaveBeenCalled();
  expect(localStorage.length).toBe(0);
  await click('Snapshot');
  await click('Copy JSON');
  expect(host.copy.mock.calls).toEqual([[captureJson(initial)]]);
  host.invoke.mockResolvedValueOnce(true);
  await click('Save…');
  expect(host.invoke.mock.calls).toEqual([['save_diagnostics_capture', { capture: captureJson(initial) }]]);
  await click('Replay');
  await click('Clear recording');
  expect(document.activeElement).toBe(button('Start recording'));
  expect(history.snapshot().frames).toHaveLength(0);
});

it('keeps provider checks separate from the saved file, clipboard and recording', async () => {
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  const history = new DiagnosticHistory();
  const saved = { ...initial, version: '9.8.7' };
  const read = vi.fn<() => Promise<ProviderReport>>().mockResolvedValue({
    status: 'ready', key: 'environment', custom: true, required: false, tools: false,
    thinking: false, caching: false, fast: false, media: { images: '', pdf: '', recordings: '' },
  });
  const owner = {};
  await act(async () => root.render(createElement(StrictMode, null, createElement(DiagnosticsDialog, {
    action: 'inspect', capture: initial, recording: { history, onRecord: vi.fn() },
    provider: { owner, read }, onRefresh: () => initial, onClose: vi.fn(),
  }))));
  host.invoke.mockResolvedValueOnce(saved);
  await click('Open…');
  expect(dialog().textContent).toContain('9.8.7');
  expect(dialog().textContent).toContain('On at least one model');
  await click('Replay');
  expect(read).not.toHaveBeenCalled();
  await click('Provider');
  expect(read.mock.calls).toEqual([[owner]]);
  expect(button('Provider').getAttribute('aria-pressed')).toBe('true');
  expect(dialog().textContent).toContain('Environment · Optional');
  expect(dialog().textContent).toContain('Chat only');
  expect(dialog().textContent).not.toContain('On at least one model');
  expect(dialog().textContent).toContain('No provider request or key test');
  expect(dialog().textContent).not.toContain('9.8.7');
  expect(button('Copy JSON')).toBeUndefined();
  expect(button('Save…')).toBeUndefined();
  expect(button('Start recording')).toBeUndefined();
  expect(history.snapshot().frames).toHaveLength(0);
  expect(host.copy).not.toHaveBeenCalled();
  await click('Provider');
  expect(read).toHaveBeenCalledOnce();
  read.mockRejectedValueOnce(new Error('PRIVATE key and address'));
  await click('Refresh');
  expect(dialog().textContent).toContain('Could not read local settings');
  expect(dialog().textContent).not.toMatch(/PRIVATE|Environment/);
  await click('Snapshot');
  expect(dialog().textContent).toContain('9.8.7');
  await click('Copy JSON');
  expect(host.copy.mock.calls).toEqual([[captureJson(saved)]]);
  host.invoke.mockResolvedValueOnce(true);
  await click('Save…');
  expect(host.invoke.mock.calls).toEqual([
    ['open_diagnostics_capture'], ['save_diagnostics_capture', { capture: captureJson(saved) }],
  ]);
  expect(localStorage.length).toBe(0);
});

it('revokes ready and pending provider checks on each route or settings change without auto-refreshing', async () => {
  const success: ProviderReport = {
    status: 'ready', key: 'stored', custom: false, required: true, tools: null, thinking: false,
    caching: false, fast: false, media: { images: '', pdf: '', recordings: '' },
  };
  const read = vi.fn<() => Promise<ProviderReport>>().mockResolvedValue(success);
  const render = (owner: object) => act(async () => root.render(createElement(DiagnosticsDialog, {
    action: 'inspect', capture: initial, provider: { owner, read }, onRefresh: () => initial, onClose: vi.fn(),
  })));
  const a = {};
  await render(a);
  await click('Provider');
  expect(dialog().textContent).toContain('Saved locally');
  await render(a);
  expect(dialog().textContent).toContain('Saved locally');
  await render({});
  expect(dialog().textContent).toContain('selection or catalog changed');
  expect(dialog().textContent).not.toContain('Saved locally');
  expect(read).toHaveBeenCalledOnce();
  let complete!: (value: ProviderReport) => void;
  read.mockReturnValueOnce(new Promise((resolve) => { complete = resolve; }));
  await click('Refresh');
  expect(button('Refresh').getAttribute('aria-disabled')).toBe('true');
  await click('Refresh');
  expect(read).toHaveBeenCalledTimes(2);
  await render({});
  expect(dialog().textContent).toContain('selection or catalog changed');
  await click('Refresh');
  await act(async () => complete({ ...success, key: 'environment' }));
  expect(dialog().textContent).toContain('Saved locally');
  expect(dialog().textContent).not.toContain('Environment');
  expect(read).toHaveBeenCalledTimes(3);
});

async function mount() {
  const main = session({ title: 'PRIVATE title' });
  const other = session({ id: SESSION_ID_2, title: 'Other project' });
  const workspace = '/PRIVATE/project';
  const remote = '/PRIVATE/other';
  const board = (id: string) => {
    const selected = id === SESSION_ID ? main : other;
    return snapshot({
      session: selected, sessions: [selected], workspace_path: selected === main ? workspace : remote,
      warnings: ['PRIVATE warning'], messages: [userMessage(MESSAGE_ID, 'PRIVATE prompt', undefined, id)],
    });
  };
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs: [{ id: 'main', sessionId: main.id }, { id: 'other', sessionId: other.id }], activeTabId: 'main',
  }));
  host.invoke.mockImplementation(async (name, args) => {
    switch (name) {
      case 'bootstrap': return board(SESSION_ID);
      case 'open_session_anywhere': return board(args.sessionId);
      case 'get_home_overview': return { workspace_path: workspace, projects: [], sessions: [
        { ...main, workspace_path: workspace }, { ...other, workspace_path: remote },
      ] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unsupported fixture request');
    }
  });
  await act(async () => root.render(createElement(StrictMode, null, createElement(App))));
  await tick(100);
}

async function review() {
  await key(window, 'k', { ctrlKey: true, shiftKey: true, code: 'KeyK' });
  await act(async () => one('.palette-command-row[aria-label="Inspect diagnostics"]').click());
  await act(async () => { await vi.dynamicImportSettled(); });
  await click('Replay');
}

it('reads setup once on request and ignores late results after a private prompt or project switch', async () => {
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  await mount();
  await review();
  const reads = () => host.invoke.mock.calls.filter(([name]) => name === 'get_setup_info');
  const provider = {
    id: 'anthropic', label: 'PRIVATE', env_var: 'PRIVATE_KEY', key_source: 'environment',
    key_required: true, custom: false, models: [{ id: 'claude-sonnet-4-5', context_window: 200_000 }],
  };
  const project = { workspace_path: '/PRIVATE/project', providers: [provider] };
  expect(reads()).toHaveLength(0);
  host.invoke.mockResolvedValueOnce(project);
  await click('Provider');
  expect(reads()).toEqual([['get_setup_info']]);
  expect(dialog().textContent).toContain('Environment · Required');
  expect(dialog().textContent).not.toMatch(/PRIVATE|claude|anthropic/);
  let finish!: () => void;
  host.invoke.mockReturnValueOnce(new Promise((resolve) => { finish = () => resolve(project); }));
  await click('Refresh');
  await key(window, 'Escape');
  await act(async () => one('[role=tab][data-tab-id="other"]').click());
  await tick(50);
  await review();
  host.invoke.mockResolvedValueOnce(project);
  await click('Provider');
  await act(async () => finish());
  expect(dialog().textContent).toContain('selection or catalog changed');
  expect(dialog().textContent).not.toContain('Environment');
  host.invoke.mockReturnValueOnce(new Promise((resolve) => {
    finish = () => resolve({ ...project, workspace_path: '/PRIVATE/other' });
  }));
  await click('Refresh');
  await act(async () => host.receive!({ payload: { type: 'permission_requested', request: {
    id: 'PRIVATE approval', session_id: SESSION_ID_2, action: 'read', target: 'PRIVATE target',
  } } }));
  await act(async () => finish());
  expect(dialog()).toBeNull();
  expect(one('[role=alertdialog] .permission-target').textContent).toBe('PRIVATE target');
  expect(reads()).toHaveLength(4);
});

async function start() {
  await review();
  await click('Start recording');
  await key(window, 'Escape');
  await tick(30);
  expect(dialog()).toBeNull();
  expect(indicator().textContent).toContain('Recording diagnostics');
}

it('keeps a visible recording bar, samples structural counters only and automatically pauses for approval', async () => {
  await mount();
  expect(indicator()).toBeNull();
  await start();
  host.invoke.mockClear();
  await act(async () => host.receive!({ payload: {
    type: 'diagnostics_updated', session_id: SESSION_ID, path: '/PRIVATE/file',
    diagnostics: [{ path: '/PRIVATE/file', severity: 'error', message: 'PRIVATE diagnostic', line: 17, column: 23 }],
  } }));
  await tick(250);
  await click('Pause recording', indicator());
  expect(indicator().textContent).toContain('Diagnostics paused');
  const anchor = button('Review', indicator());
  expect(document.activeElement).toBe(anchor);
  anchor.focus();
  await click('Review', indicator());
  expect(slider().max).toBe('1');
  expect(dialog().textContent).toContain('1 error · 0 warnings');
  expect(dialog().textContent).not.toMatch(/PRIVATE|project|warning text|API_KEY|@example/);
  expect(indicator().closest('[inert]')).not.toBeNull();
  await key(window, 'Escape');
  await tick(30);
  expect(document.activeElement).toBe(anchor);
  expect(host.invoke).not.toHaveBeenCalled();
  await click('Review', indicator());
  await click('Resume recording');
  await act(async () => host.receive!({ payload: { type: 'permission_requested', request: {
    id: 'PRIVATE approval', session_id: SESSION_ID, action: 'read', target: 'PRIVATE target',
  } } }));
  expect(dialog()).toBeNull();
  expect(indicator().textContent).toContain('Diagnostics paused');
  expect(one('[role=alertdialog] .permission-target').textContent).toBe('PRIVATE target');
  const paused = indicator().textContent;
  await tick(4000);
  expect(indicator().textContent).toBe(paused);
  expect(indicator().textContent).not.toContain('PRIVATE');
  expect(host.copy).not.toHaveBeenCalled();
});

it('stops from the workbench, clears on a project switch and never revives data after returning', async () => {
  await mount();
  await start();
  await tick(300);
  await click('Stop recording', indicator());
  expect(indicator().textContent).toContain('Recording stopped');
  await click('Review', indicator());
  expect(slider().max).toBe('1');
  await click('Clear recording');
  await click('Start recording');
  await key(window, 'Escape');
  const switchTo = (id: string) => act(async () => one('[role=tab][data-tab-id="' + id + '"]').click());
  await switchTo('other');
  expect(indicator()).toBeNull();
  await switchTo('main');
  expect(host.invoke.mock.calls.filter(([name]) => name === 'open_session_anywhere')).toEqual([
    ['open_session_anywhere', { sessionId: SESSION_ID_2 }], ['open_session_anywhere', { sessionId: SESSION_ID }],
  ]);
  await tick(1200);
  expect(indicator()).toBeNull();
  await review();
  expect(button('Start recording')).toBeDefined();
  expect(slider()).toBeNull();
});
