// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, ComposerCommand, WorkspaceSnapshot } from '../contract';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { SESSION_ID, SESSION_ID_2, model, session, snapshot } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(), send: vi.fn(),
  agent: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.agent) => {
    if (name === 'agent-event') bridge.agent = receive;
    return () => {};
  },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const primary = session({ model_id: 'test' });
const displayTarget = { kind: 'chat', workspace: '/work/demo', sessionId: SESSION_ID, createdAt: primary.created_at };
const supported = model({ id: 'test', provider: 'openai', supports_fast: true });
const target = {
  sessionId: SESSION_ID, workspace: '/work/demo', provider: 'openai', modelId: 'test', mode: 'build', agent: 'build',
};
const inspector = {
  name: 'inspector', mode: 'primary', scope: 'project', description: 'Review changes', model: null, tools: 'Only read',
};
let displayed: WorkspaceSnapshot;
let root: Root;
let container: HTMLDivElement;
let commands: ComposerCommand[];
const originalScroll = Element.prototype.scrollIntoView;

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({
    matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn(),
  }));
  Element.prototype.scrollIntoView = vi.fn();
  commands = [];
  displayed = snapshot({ session: primary, sessions: [primary], model_id: supported.id, models: [supported] });
  bridge.agent = null;
  bridge.send.mockReset().mockResolvedValue({ session_id: SESSION_ID });
  bridge.invoke.mockReset().mockImplementation(async (name: string, args: unknown) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'send_prompt': return bridge.send(args);
      case 'steer_prompt': return { session_id: SESSION_ID, message_id: 'steer' };
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands, skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request ' + name);
    }
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
});

const mount = async () => act(async () => root.render(createElement(App)));
const input = () => container.querySelector<HTMLTextAreaElement>('.composer-input')!;
const speed = () => container.querySelector<HTMLButtonElement>('button.composer-speed')!;
const dialog = () => container.querySelector('.fast-confirm');
const option = (label: string) => container.querySelector<HTMLElement>('.palette-command-row[aria-label="' + label + '"]')!;
const click = async (button: HTMLElement) => act(async () => button.click());
const confirm = () => click(dialog()!.querySelector<HTMLButtonElement>('.button-primary')!);
async function key(key: string, target: EventTarget = window, options: KeyboardEventInit = {}) {
  await act(async () => {
    target.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options }));
  });
}
async function type(value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(input(), value);
    input().dispatchEvent(new Event('input', { bubbles: true }));
  });
}
async function arm() {
  await click(speed());
  await confirm();
  expect(speed().getAttribute('aria-pressed')).toBe('true');
  expect(dialog()).toBeNull();
}
async function refresh(next: Partial<WorkspaceSnapshot> = {}) {
  displayed = { ...displayed, ...next };
  await act(async () => bridge.agent?.({
    payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 },
  }));
}

it('shows an explicit price, focuses Cancel and cycles back to standard without touching bindings', async () => {
  const keymapOverrides = { commandPalette: ['Mod+Shift+Y'] };
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides }));
  await mount();
  await type('Keep this prompt');
  expect(speed().textContent).toContain('Standard');
  await key('y', window, { code: 'KeyY', ctrlKey: true, shiftKey: true });
  await click(option('Fast mode'));
  expect(dialog()?.getAttribute('role')).toBe('alertdialog');
  expect(dialog()?.textContent).toContain('2×');
  expect(dialog()?.textContent).toContain('openai / test');
  expect(document.activeElement?.textContent).toBe('Cancel');
  await key('Escape');
  expect(dialog()).toBeNull();
  expect(speed().getAttribute('aria-pressed')).toBe('false');
  await key('y', window, { code: 'KeyY', ctrlKey: true, shiftKey: true });
  await click(option('Cycle model speed'));
  await confirm();
  expect(speed().textContent).toContain('Fast · 1 turn');
  await key('y', window, { code: 'KeyY', ctrlKey: true, shiftKey: true });
  await click(option('Cycle model speed'));
  expect(speed().getAttribute('aria-pressed')).toBe('false');
  expect(dialog()).toBeNull();
  expect(input().value).toBe('Keep this prompt');
  expect(JSON.parse(localStorage.getItem(PREFS_STORAGE_KEY)!)).toMatchObject({ keymapOverrides });
  expect(bridge.send).not.toHaveBeenCalled();
});

it.each([false, true])('pays for only one direct turn and keeps normal requests unchanged (draft %s)', async (draft) => {
  if (draft) displayed = { ...displayed, session: null, messages: [] };
  await mount();
  await type('Run the checks');
  await arm();
  expect(bridge.send).not.toHaveBeenCalled();
  await key('Enter', input());
  expect(bridge.send.mock.calls).toEqual([[
    {
      prompt: 'Run the checks', fast: { ...target, sessionId: draft ? null : SESSION_ID },
      displayTarget: draft ? { kind: 'draft', workspace: '/work/demo' } : displayTarget,
    },
  ]]);
  expect(speed().getAttribute('aria-pressed')).toBe('false');
  await refresh({ session: primary });
  await type('Continue');
  await key('Enter', input());
  // A legacy response with a previously listed ID has no creation
  // receipt. A finished event alone cannot adopt that row for a draft.
  expect(bridge.send).toHaveBeenLastCalledWith({
    displayTarget: draft ? { kind: 'draft', workspace: '/work/demo' } : displayTarget,
    prompt: 'Continue',
  });
});

it('restores a rejected draft at standard speed and never saves consent across reloads', async () => {
  bridge.send.mockRejectedValueOnce(new Error('Stale target'));
  await mount();
  await type('Try again');
  await arm();
  await key('Enter', input());
  expect(input().value).toBe('Try again');
  expect(speed().getAttribute('aria-pressed')).toBe('false');
  await arm();
  act(() => root.unmount());
  root = createRoot(container);
  await mount();
  expect(input().value).toBe('Try again');
  expect(speed().getAttribute('aria-pressed')).toBe('false');
  await key('Enter', input());
  expect(bridge.send.mock.calls).toEqual([[{ displayTarget, prompt: 'Try again', fast: target }], [{ displayTarget, prompt: 'Try again' }]]);
});

it('disarms on replacement and never reuses a dismissed confirmation after a permission request', async () => {
  await mount();
  await arm();
  await refresh({ models: [{ ...supported, provider: 'alternative' }] });
  expect(speed().getAttribute('aria-pressed')).toBe('false');
  await arm();
  await refresh({ workspace_path: '/work/next' });
  expect(speed().getAttribute('aria-pressed')).toBe('false');
  await arm();
  await refresh({ agent: 'inspector' });
  expect(speed().getAttribute('aria-pressed')).toBe('false');
  // A saved route is ineligible until it appears in the current inventory.
  expect(speed().disabled).toBe(true);
  expect(speed().title).toContain('Agent unavailable');
  await click(speed());
  expect(dialog()).toBeNull();
  expect(bridge.send).not.toHaveBeenCalled();
  await refresh({ agents: [inspector] });
  expect(speed().disabled).toBe(false);
  expect(speed().getAttribute('aria-pressed')).toBe('false');
  await arm();
  await refresh({ mode: 'plan', session: { ...primary, mode: 'plan' } });
  expect(speed().getAttribute('aria-pressed')).toBe('false');
  await click(speed());
  const oldButton = dialog()!.querySelector<HTMLButtonElement>('.button-primary')!;
  const request = { id: 'read', session_id: SESSION_ID, action: 'read' as const, target: '/work/next' };
  await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request } }));
  expect(dialog()).toBeNull();
  expect(container.querySelector('.permission-target')?.textContent).toBe('/work/next');
  await click(oldButton);
  expect(speed().getAttribute('aria-pressed')).toBe('false');
  expect(bridge.send).not.toHaveBeenCalled();
});

it('revokes Fast confirmation when the same agent disappears and does not re-arm on return', async () => {
  await mount();
  await refresh({ agent: inspector.name, agents: [inspector] });
  await type('Keep this private draft');
  await click(speed());
  const stale = dialog()!.querySelector<HTMLButtonElement>('.button-primary')!;
  await refresh({ agents: [] });
  expect(dialog()).toBeNull();
  expect(speed().disabled).toBe(true);
  await click(stale);
  await key('Enter', input());
  expect(input().value).toBe('Keep this private draft');
  expect(bridge.send).not.toHaveBeenCalled();
  await refresh({ agents: [inspector] });
  expect(speed().getAttribute('aria-pressed')).toBe('false');
  await arm();
  await refresh({ agents: [inspector, { ...inspector, mode: 'all' }] });
  expect(speed().disabled).toBe(true);
  expect(speed().getAttribute('aria-pressed')).toBe('false');
  await refresh({ agents: [inspector] });
  await key('Enter', input());
  expect(bridge.send.mock.calls).toEqual([[{ displayTarget, prompt: 'Keep this private draft' }]]);
});

it('keeps saved submit chords local, live and subject to confirmation, IME and anti-repeat guards', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: {
    composerSend: ['F2'], composerSendMod: [], composerQueue: ['F4'], composerNewline: ['F3'],
  } }));
  await mount();
  await type('Send it');
  expect(input().getAttribute('aria-keyshortcuts')).toBe('F2 F4 F3');
  expect(input().title).toContain('F2 sends · F3 newline');
  input().setSelectionRange(4, 5);
  await key('F3', input());
  expect(input().value).toBe('Send\nit');
  await key('F2', window);
  await key('Enter', input());
  await key('Enter', input(), { ctrlKey: true });
  await click(speed());
  await key('F2', input());
  expect(dialog()).not.toBeNull();
  await confirm();
  await key('F2', input(), { isComposing: true });
  await key('F2', input(), { repeat: true });
  expect(bridge.send).not.toHaveBeenCalled();
  await key('F2', input());
  expect(bridge.send.mock.calls).toEqual([[{ displayTarget, prompt: 'Send\nit', fast: target }]]);
});

it('does not route local composer bindings through the shell or into a paid queue drain', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: {
    composerQueue: ['F4'], composerSend: ['F2'],
  } }));
  await mount();
  await key('!', input(), { code: 'Digit1', shiftKey: true });
  expect(container.querySelector('.shell-composer')).not.toBeNull();
  await key('F2', input());
  expect(bridge.send).not.toHaveBeenCalled();
  await key('Escape', input());
  expect(container.querySelector('.shell-composer')).toBeNull();
  await arm();
  await type('Standard only');
  await key('F4', input());
  expect(bridge.send.mock.calls).toEqual([[{
    prompt: 'Standard only',
    queueTarget: { kind: 'chat', workspace: '/work/demo', sessionId: SESSION_ID, createdAt: primary.created_at },
  }]]);
  expect(speed().getAttribute('aria-pressed')).toBe('false');
});

it('sends idle Queue first directly at standard speed and never consumes consent on an empty keypress', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: { composerQueueFirst: ['F2'] } }));
  await mount();
  await arm();
  await key('F2', input());
  expect(bridge.send).not.toHaveBeenCalled();
  expect(speed().getAttribute('aria-pressed')).toBe('true');
  await type('Queue first while idle');
  await key('F2', input());
  expect(bridge.send.mock.calls).toEqual([[{ displayTarget, prompt: 'Queue first while idle' }]]);
  expect(speed().getAttribute('aria-pressed')).toBe('false');
});

it('keeps in-place a one-turn display choice without bypassing Fast confirmation', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: { composerInPlace: ['F3'] } }));
  await mount();
  await type('Stay here');
  await click(speed());
  await key('F3', input());
  expect(bridge.send).not.toHaveBeenCalled();
  await confirm();
  await key('F3', input());
  expect(bridge.send.mock.calls).toEqual([[{ displayTarget, prompt: 'Stay here', fast: target }]]);
  expect(speed().getAttribute('aria-pressed')).toBe('false');
});

it('keeps an idle Alt+Enter queue drain at standard speed', async () => {
  await mount();
  await arm();
  await type('Send from queue');
  await key('Enter', input(), { altKey: true });
  expect(bridge.send.mock.calls).toEqual([[{
    prompt: 'Send from queue',
    queueTarget: { kind: 'chat', workspace: '/work/demo', sessionId: SESSION_ID, createdAt: primary.created_at },
  }]]);
  expect(speed().getAttribute('aria-pressed')).toBe('false');
});

it('accepts only one simultaneous submit and never includes an opt-in on a steer', async () => {
  await mount();
  await type('First');
  await arm();
  await act(async () => {
    for (let i = 0; i < 2; i++) input().dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Enter', bubbles: true, cancelable: true,
    }));
  });
  expect(bridge.send.mock.calls).toEqual([[{ displayTarget, prompt: 'First', fast: target }]]);
  await type('Prioritize tests');
  await key('Enter', input());
  expect(bridge.invoke).toHaveBeenCalledWith('steer_prompt', { prompt: 'Prioritize tests' });
  expect(bridge.send).toHaveBeenCalledTimes(1);
});

it.each([false, true])('only direct Enter can send an attachment with priority (Alt %s)', async (altKey) => {
  const data = 'iVBORw0KGgo=';
  vi.stubGlobal('FileReader', class {
    onload?: () => void;
    result = 'data:image/png;base64,' + data;
    readAsDataURL() { queueMicrotask(() => this.onload?.()); }
  });
  await mount();
  const file = new File([Uint8Array.from(atob(data), (ch) => ch.charCodeAt(0))], 'a.png', { type: 'image/png' });
  await act(async () => {
    const event = new Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'clipboardData', { value: { files: [file] } });
    input().dispatchEvent(event);
  });
  expect(container.querySelector('[data-testid="composer-attachment"]')).not.toBeNull();
  await arm();
  await key('Enter', input(), { altKey });
  expect(bridge.send.mock.calls).toEqual([[
    {
      displayTarget, prompt: '', attachments: [{ media_type: 'image/png', name: 'a.png', data }],
      ...(altKey ? {} : { fast: target }),
    },
  ]]);
});

it('rejects a stale send between the key event and native invocation', async () => {
  await mount();
  await type('Keep my draft');
  await arm();
  await act(async () => {
    input().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    bridge.agent?.({ payload: { type: 'permission_requested', request: {
      id: 'interrupt', session_id: SESSION_ID, action: 'read', target: '/work/demo',
    } } });
  });
  expect(bridge.send).not.toHaveBeenCalled();
  expect(input().value).toBe('Keep my draft');
  expect(speed().getAttribute('aria-pressed')).toBe('false');
});

it('never lets an old project menu commandeer a custom /fast in the current project', async () => {
  const original = bridge.invoke.getMockImplementation()!;
  let finish!: () => void;
  const pending = new Promise((resolve) => {
    finish = () => resolve({ commands: [], files: [], skills: [], mcp_prompts: [] });
  });
  bridge.invoke.mockImplementation(async (name: string, args: unknown) => {
    if (name === 'get_composer_menu' && displayed.workspace_path === '/work/demo') return pending;
    return original(name, args);
  });
  await mount();
  commands = [{ name: 'fast', description: 'Local procedure', builtin: false, hint: null,
    template: 'Check $ARGUMENTS', agent: 'plan' }];
  await refresh({ workspace_path: '/work/next' });
  await act(async () => finish());
  await arm();
  await type('/fast lint');
  await key('Enter', input());
  expect(bridge.send.mock.calls).toEqual([[{
    displayTarget: { ...displayTarget, workspace: '/work/next' },
    prompt: 'Check lint', overrides: { agent: 'plan', model: null, subtask: false },
  }]]);
  expect(dialog()).toBeNull();
});

it('discovers slash aliases, preserves a custom /fast and sends its expansion at standard speed', async () => {
  commands = [{ name: 'fast', description: 'Custom procedure', builtin: false, hint: null, template: 'Review $ARGUMENTS' }];
  await mount();
  await type('/speed');
  expect(container.querySelector('.composer-popup-name')?.textContent).toBe('/speed');
  await key('Enter', input());
  await confirm();
  expect(input().value).toBe('');
  expect(bridge.send).not.toHaveBeenCalled();
  await type('/fast changes');
  await key('Enter', input());
  expect(bridge.send.mock.calls).toEqual([[{ displayTarget, prompt: 'Review changes' }]]);
  expect(speed().getAttribute('aria-pressed')).toBe('false');
});

it.each(['worker', 'busy', 'unknown', 'disabled'])('prevents priority processing for %s', async (kind) => {
  if (kind === 'worker') displayed.session = { ...primary, parent_id: SESSION_ID_2 };
  if (kind === 'busy') displayed = { ...displayed, busy: true, running_session_id: SESSION_ID };
  if (kind === 'unknown') displayed.models = [{ ...supported, supports_fast: undefined }];
  if (kind === 'disabled') displayed.models = [{ ...supported, supports_fast: false }];
  await mount();
  if (kind === 'busy') expect(speed().disabled).toBe(true);
  else expect(speed()).toBeNull();
  await key('k', window, { code: 'KeyK', ctrlKey: true, shiftKey: true });
  for (const label of ['Fast mode', 'Cycle model speed']) {
    expect(option(label).getAttribute('aria-disabled')).toBe('true');
    await click(option(label));
    expect(dialog()).toBeNull();
  }
  expect(bridge.send).not.toHaveBeenCalled();
});

it('restores a direct draft after a late destination mismatch without submitting to the new display', async () => {
  await mount();
  const prompt = 'This belongs only in the original chat';
  let refuse!: (reason: Error) => void;
  bridge.send.mockReturnValueOnce(new Promise((_, reject) => { refuse = reject; }));
  await type(prompt);
  await key('Enter', input());
  expect(bridge.send.mock.calls).toEqual([[{ prompt, displayTarget }]]);
  await act(async () => {
    refuse(new Error('The displayed chat or project changed. Check the destination before sending again.'));
  });
  expect(input().value).toBe(prompt);
  expect(bridge.send.mock.calls).toEqual([[{ prompt, displayTarget }]]);
  expect(bridge.invoke.mock.calls.filter(([name]) => name === 'send_prompt_to_session' || name === 'steer_prompt')).toEqual([]);
});

it('binds the second prompt to the exact chat in a verified first-send receipt', async () => {
  displayed = { ...displayed, session: null, sessions: [], messages: [] };
  bridge.send.mockResolvedValueOnce({
    session_id: primary.id, created_session_at: primary.created_at, created_workspace: '/work/demo',
  });
  await mount();
  await type('Start');
  await arm();
  await key('Enter', input());
  await refresh({ session: primary, sessions: [primary] });
  await type('Continue');
  await key('Enter', input());
  expect(bridge.send.mock.calls).toEqual([
    [{ prompt: 'Start', displayTarget: { kind: 'draft', workspace: '/work/demo' }, fast: { ...target, sessionId: null } }],
    [{ prompt: 'Continue', displayTarget }],
  ]);
});
