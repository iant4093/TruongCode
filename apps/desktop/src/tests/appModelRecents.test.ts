// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { type WorkspaceSnapshot } from '../contract';
import { loadRecentModels, RECENT_MODELS_KEY } from '../lib/modelRecents';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { model, session, SESSION_ID_2, snapshot } from './fixtures';

const native = vi.hoisted(() => ({ invoke: vi.fn(), change: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const owner = session();
const other = session({ id: SESSION_ID_2, title: 'Second chat' });
const selection = { id: 'openai/gpt-6.3-sol', provider: 'openrouter' };
const models = [model(), model(selection)];
const initial = snapshot({ models, sessions: [owner, other] });
const accepted = snapshot({ model_id: selection.id, base_model_id: selection.id, models,
  sessions: [owner, other], session: { ...owner, model_id: selection.id } });
const oldScroll = Element.prototype.scrollIntoView;
let host: HTMLDivElement;
let root: Root;
const mount = () => act(async () => root.render(createElement(App)));
const get = (selector: string) => host.querySelector<HTMLButtonElement>(selector)!;
const click = (selector: string) => act(async () => get(selector).click());
const open = () => click('.composer-model-trigger');
const choose = async () => {
  await open();
  await click('[data-model-id="' + selection.id + '"]');
};

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  native.change.mockReset().mockResolvedValue(accepted);
  native.invoke.mockReset().mockImplementation(async (command, args) => {
    switch (command) {
      case 'bootstrap': return initial;
      case 'set_model': return native.change(args);
      case 'load_session': return { ...initial, session: other };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'pending_questions': case 'pending_secret_requests': case 'list_projects': case 'list_empty_sessions':
        return [];
      default: throw new Error('Unexpected request ' + command);
    }
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Element.prototype.scrollIntoView = oldScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
});

it('records an explicit route only after acceptance and clears history without switching again', async () => {
  let finish!: (reply: WorkspaceSnapshot) => void;
  native.change.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await mount();
  await choose();
  expect(native.change).toHaveBeenCalledOnce();
  expect(loadRecentModels()).toEqual([]);
  await act(async () => { finish(accepted); });
  expect(loadRecentModels()).toEqual([selection]);
  expect(get('.toast-stack').textContent).toContain('Model switched');
  await open();
  expect(get('.toast-stack').textContent).not.toContain('Model switched');
  expect(get('.model-picker-group--recent [data-model-id]').dataset.modelId).toBe(selection.id);
  await click('.model-picker-clear-recent');
  expect(localStorage.getItem(RECENT_MODELS_KEY)).toBeNull();
  expect(get('.model-picker-group--recent')).toBeNull();
  expect(document.activeElement).toBe(get('.model-picker-search-input'));
  expect(native.change).toHaveBeenCalledOnce();
});

it.each(['failure', 'changed-provider', 'other-chat'])('does not remember a %s reply', async (kind) => {
  if (kind === 'failure') native.change.mockRejectedValueOnce(new Error('Local connection unavailable'));
  if (kind === 'changed-provider') native.change.mockResolvedValueOnce({
    ...accepted, models: [models[0], { ...models[1], provider: 'new-route' }],
  });
  let finish!: (reply: WorkspaceSnapshot) => void;
  if (kind === 'other-chat') native.change.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await mount();
  await choose();
  expect(native.change).toHaveBeenCalledOnce();
  if (kind === 'other-chat') {
    await click('.session-row[data-session-id="' + other.id + '"]');
    expect(native.invoke).toHaveBeenCalledWith('load_session', expect.objectContaining({ sessionId: other.id }));
    await act(async () => { finish(accepted); });
  }
  expect(localStorage.getItem(RECENT_MODELS_KEY)).toBeNull();
});

it('updates after another window clears history without adopting the recent model as a default', async () => {
  localStorage.setItem(RECENT_MODELS_KEY, JSON.stringify([selection]));
  await mount();
  await open();
  expect(get('.model-picker-group--recent [data-model-id]').dataset.modelId).toBe(selection.id);
  expect(get('.model-picker-row.is-active').dataset.modelId).toBe(owner.model_id);
  localStorage.removeItem(RECENT_MODELS_KEY);
  await act(async () => {
    window.dispatchEvent(new StorageEvent('storage', { key: RECENT_MODELS_KEY, newValue: null }));
  });
  expect(get('.model-picker-group--recent')).toBeNull();
  expect(get('.model-picker-row.is-active').dataset.modelId).toBe(owner.model_id);
  expect(native.change).not.toHaveBeenCalled();
});

it('excludes an effort-only preset and includes a preset that explicitly changes models', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ modelPresets: [
    { slot: 1, modelId: owner.model_id, provider: models[0].provider, effort: 'low' },
    { slot: 2, modelId: selection.id, provider: selection.provider, effort: null },
  ] }));
  native.change.mockResolvedValueOnce({ ...initial, reasoning_effort: 'low' });
  await mount();
  await open();
  await click('.model-picker-action');
  await click('[data-preset-slot="1"] .preset-use');
  expect(native.change).toHaveBeenCalledOnce();
  expect(loadRecentModels()).toEqual([]);
  await open();
  await click('.model-picker-action');
  await click('[data-preset-slot="2"] .preset-use');
  expect(native.change).toHaveBeenCalledTimes(2);
  expect(loadRecentModels()).toEqual([selection]);
});
