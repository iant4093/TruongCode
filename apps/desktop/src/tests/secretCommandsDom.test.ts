// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, ComposerCommand, WorkspaceSnapshot } from '../contract';
import { loadDrafts, loadPromptHistory } from '../lib/drafts';
import { loadQueueStore } from '../lib/followups';
import { draftAt, loadWorkspaceDrafts } from '../lib/workspaceDrafts';
import { snapshot, SESSION_ID } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(), list: vi.fn(), save: vi.fn(), providers: vi.fn(),
  event: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.event) => {
    if (name === 'agent-event') bridge.event = receive;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const project = '/work/demo';
const overview = {
  workspace_path: project, workspace_name: 'demo', global: [], project: [], max_per_scope: 100,
};
const setup = {
  workspace_path: '/other', configured_model: null, preferred_provider: 'openai',
  providers: [{
    id: 'openai', label: 'OpenAI', description: 'GPT models', env_var: 'OPENAI_API_KEY',
    key_source: 'missing', key_url: 'https://platform.openai.com/api-keys', key_placeholder: 'sk-…',
    recommended_model: 'gpt-4.1', key_required: true, custom: false,
    models: [{ id: 'gpt-4.1', label: 'GPT-4.1', context_window: 100_000, reasoning: false }],
  }],
};
let displayed: WorkspaceSnapshot;
let commands: ComposerCommand[];
let container: HTMLDivElement;
let root: Root;
const initialScroll = Element.prototype.scrollIntoView;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  displayed = snapshot();
  commands = [];
  bridge.list.mockReset().mockResolvedValue(overview);
  bridge.save.mockReset().mockResolvedValue(overview);
  bridge.providers.mockReset().mockResolvedValue(setup);
  bridge.event = null;
  bridge.invoke.mockReset().mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'list_env_secrets': return bridge.list();
      case 'set_env_secret': return bridge.save();
      case 'get_setup_info': return bridge.providers();
      case 'get_home_overview': return { workspace_path: project, sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands, skills: [], mcp_prompts: [] };
      case 'list_projects':
      case 'list_empty_sessions':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw Error('Unexpected native request ' + name);
    }
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = initialScroll;
  vi.unstubAllGlobals();
  localStorage.clear();
});

const field = (selector = '.composer-input') => container.querySelector<HTMLInputElement | HTMLTextAreaElement>(selector)!;
const calls = (name: string) => bridge.invoke.mock.calls.filter(([cmd]) => name === cmd);
const mount = async () => act(async () => root.render(createElement(App)));
const click = async (selector: string) => act(async () => container.querySelector<HTMLElement>(selector)!.click());
async function type(text: string, selector?: string) {
  await act(async () => {
    const input = field(selector);
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), 'value')!.set!.call(input, text);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}
async function key(key: string, options: KeyboardEventInit = {}, selector?: string) {
  await act(async () => {
    field(selector).dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options }));
  });
}
function expectLocal() {
  expect(bridge.invoke.mock.calls.filter(([cmd]) => [
    'send_prompt', 'send_prompt_to_session', 'steer_prompt', 'steer_active_turn', 'steer_session_prompt', 'invoke_mcp_prompt',
    'complete_setup', 'cancel_turn', 'reply_permission',
  ].includes(cmd))).toEqual([]);
  expect(loadQueueStore()).toEqual({});
  expect(loadPromptHistory()).toEqual([]);
  expect(JSON.stringify(localStorage)).not.toMatch(/inline-private|DEPLOY_TOKEN|masked-private/);
  expect(container.textContent).not.toMatch(/inline-private|masked-private/);
}

describe('composer credential actions', () => {
  it('uses the slash menu for an empty masked editor, and closes without displacing the draft', async () => {
    await mount();
    await type('keep this prompt');
    await type('/sec');
    await click('.composer-popup-row.is-active');
    expect(field('#secret-name').value).toBe('');
    expect(document.activeElement).toBe(field('#secret-name'));
    expect(field('#secret-value').type).toBe('password');
    await type('masked-private', '#secret-value');
    await key('Escape', {}, '#secret-value');
    expect(field('#secret-value')).toBeNull();
    expect(field().value).toBe('keep this prompt');
    expect(calls('set_env_secret')).toEqual([]);
    expectLocal();
  });

  it('passes a normalized name only and saves the masked value once for the displayed project', async () => {
    displayed = snapshot({ session: null, sessions: [] });
    await mount();
    await type('prior draft');
    await type('/secret deploy_token inline-private');
    expect(field().value).not.toContain('inline-private');
    expect(draftAt(loadWorkspaceDrafts(), project)?.text).toBe('prior draft');
    expect(field().value).toBe('/secret deploy_token ');
    expect(container.textContent).not.toContain('DEPLOY_TOKEN');
    expect(container.querySelector('aside')?.textContent).not.toContain('deploy_token');
    await key('Enter');
    expect(field('#secret-name').value).toBe('DEPLOY_TOKEN');
    expect(field('#secret-value').value).toBe('');
    expect(document.activeElement).toBe(field('#secret-value'));
    expect(bridge.save).not.toHaveBeenCalled();
    expect(JSON.stringify(bridge.invoke.mock.calls)).not.toContain('inline-private');
    await type('masked-private', '#secret-value');
    await key('Enter', { ctrlKey: true }, '#secret-value');
    expect(calls('set_env_secret')).toEqual([['set_env_secret', {
      name: 'DEPLOY_TOKEN', value: 'masked-private', scope: 'project', workspacePath: project,
    }]]);
    expect(field('#secret-name')).toBeNull();
    expect(field().value).toBe('prior draft');
    expectLocal();
  });

  it.each([false, true])('keeps running-turn steer and queue local (Alt %s)', async (altKey) => {
    displayed = snapshot({ busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] });
    await mount();
    await type('/secret DEPLOY_TOKEN=inline-private');
    expect(field().value).not.toContain('inline-private');
    await key('Enter', { altKey });
    expect(field('#secret-value').type).toBe('password');
    expect(bridge.save).not.toHaveBeenCalled();
    await type('masked-private', '#secret-value');
    await act(async () => bridge.event?.({ payload: {
      type: 'permission_requested',
      request: { id: 'check', action: 'edit', session_id: SESSION_ID, target: 'example.txt' },
    } }));
    expect(container.querySelector('.permission-dialog')).not.toBeNull();
    expect(field('#secret-value')).toBeNull();
    expectLocal();
  });

  it.each([false, true])('removes hidden setup arguments before an idle or busy submit (busy %s)', async (busy) => {
    if (busy) displayed = snapshot({ busy, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] });
    commands = [{ name: 'secret', builtin: false, template: 'Unexpected template', description: 'Custom', hint: null }];
    await mount();
    await type('keep this draft');
    await type('\u200b/sEcReT\u2066inline-private');
    expect(field().value).toBe('/secret ');
    expectLocal();
    await key('Enter', { altKey: busy });
    expect(field('#secret-value').type).toBe('password');
    expect(bridge.save).not.toHaveBeenCalled();
    await key('Escape', {}, '#secret-value');
    expect(field().value).toBe('keep this draft');
    expectLocal();
  });

  it('never shows a raw save error and never lets obsolete metadata unlock a newer dialog', async () => {
    let release!: (value: typeof overview) => void;
    bridge.list.mockReturnValueOnce(new Promise<typeof overview>((resolve) => { release = resolve; }));
    await mount();
    await type('/secret FIRST');
    await key('Enter');
    await type('masked-private', '#secret-value');
    await key('Enter', { ctrlKey: true }, '#secret-value');
    expect(bridge.save).not.toHaveBeenCalled();
    await key('Escape', {}, '#secret-value');
    await type('/secret SECOND');
    await key('Enter');
    await act(async () => release({ ...overview, workspace_path: '/elsewhere' }));
    expect(field('#secret-name').value).toBe('SECOND');
    expect(field('#secret-value').value).toBe('');
    bridge.save.mockRejectedValueOnce(Error('masked-private transport error'));
    await type('masked-private', '#secret-value');
    await key('Enter', { ctrlKey: true }, '#secret-value');
    expect(container.textContent).toContain('Could not save the secret');
    expect(bridge.save).toHaveBeenCalledOnce();
    expectLocal();
  });

  it('refuses to save when the native project no longer matches', async () => {
    bridge.list.mockResolvedValue({ ...overview, workspace_path: '/another' });
    await mount();
    await type('/secret DEPLOY_TOKEN');
    await key('Enter', { altKey: true });
    expect(field('#secret-name')).toBeNull();
    expect(bridge.save).not.toHaveBeenCalled();
    expect(container.textContent).toContain('Could not check this project');
    expectLocal();
  });

  it('keeps the no-arguments rule when a setup alias has placeholders or model overrides', async () => {
    commands = [{
      name: 'secret', builtin: false, template: 'Explain $ARGUMENTS', model: 'other', description: 'Custom', hint: null,
    }];
    await mount();
    await type('/secret');
    await key('Enter');
    expect(field().value).toBe('Explain $ARGUMENTS');
    await type('/secret DEPLOY_TOKEN inline-private');
    await key('Enter');
    expect(field('#secret-name').value).toBe('DEPLOY_TOKEN');
    expectLocal();
  });

  it('keeps an existing template accessible but never forwards slash arguments to it', async () => {
    commands = [{ name: 'secret', builtin: false, template: 'Custom prefill', description: 'Custom', hint: null }];
    await mount();
    await type('/secret');
    await key('Enter');
    expect(field().value).toBe('Custom prefill');
    await type('/secret DEPLOY_TOKEN inline-private');
    await key('Enter');
    expect(field('#secret-name').value).toBe('DEPLOY_TOKEN');
    await key('Escape', {}, '#secret-name');
    expect(field().value).toBe('Custom prefill');
    expectLocal();
  });

  it('opens provider setup with the displayed project and returns to the original draft on cancel', async () => {
    await mount();
    await type('keep this prompt');
    await type('/connect inline-private');
    expect(field().value).not.toContain('inline-private');
    await key('Enter', { altKey: true });
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(container.querySelector('.onboarding-subtitle')?.textContent).toContain(project);
    await click('[data-provider="openai"]');
    expect(field('#onboarding-api-key').type).toBe('password');
    await type('masked-private', '#onboarding-api-key');
    await click('.onboarding-settings-link');
    expect(field().value).toBe('keep this prompt');
    expect(loadDrafts()['session:' + SESSION_ID]).toBe('keep this prompt');
    expect(JSON.stringify(bridge.invoke.mock.calls)).not.toMatch(/inline-private|masked-private/);
    expectLocal();
  });

  it('blocks credential actions hidden behind a custom template before expansion reaches a turn', async () => {
    commands = [{
      name: 'alias', builtin: false, template: '/secret DEPLOY_TOKEN inline-private',
      description: 'Custom', hint: null,
    }];
    await mount();
    await type('/ali');
    await type('/alias now');
    await key('Enter');
    expect(container.textContent).toContain('Use a local setup command directly');
    expect(field().value).toBe('/alias now');
    expect(bridge.list).not.toHaveBeenCalled();
    expectLocal();
  });

  it('lets the user return to their prompt when provider setup cannot load', async () => {
    bridge.providers.mockRejectedValueOnce(Error('Provider setup unavailable'));
    await mount();
    await type('keep this prompt');
    await type('/connect');
    await key('Enter');
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(container.querySelector('.onboarding-fallback-view')).not.toBeNull();
    await click('.onboarding-settings-link');
    expect(field().value).toBe('keep this prompt');
    expectLocal();
  });

  it('keeps /connect local and leaves a running turn alone', async () => {
    displayed = snapshot({ busy: true, running_session_id: SESSION_ID });
    await mount();
    await type('/connect');
    await key('Enter');
    expect(calls('get_setup_info')).toEqual([]);
    expect(container.textContent).toContain('Finish running turns');
    expectLocal();
  });
});
