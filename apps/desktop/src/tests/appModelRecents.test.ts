// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { ModelSetupReview, SetupInfo, WorkspaceSnapshot } from '../contract';
import { loadRecentModels, RECENT_MODELS_KEY } from '../lib/modelRecents';
import { setFieldValue } from '../lib/fieldEdit';
import { loadQueueStore, enqueuePrompt, saveQueueStore, queueForSession } from '../lib/followups';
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
      case 'get_setup_info': return inspect();
      case 'prepare_model_setup': return prepare(args);
      case 'complete_model_setup': return complete(args);
      case 'cancel_model_setup': return cancel(args);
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

describe('a saved custom primary missing from the available routes', () => {
  const hidden = 'retired-agent';
  const offered = { name: 'helper', mode: 'primary', scope: 'global', description: 'Example', tools: 'All', model: null };
  const target = { workspace: initial.workspace_path, session_id: owner.id, model: initial.model_id, agent: hidden };
  const trigger = '.composer-agent-trigger';
  const option = '[data-agent-option="build"]';
  const calls = (command: string) => native.invoke.mock.calls.filter(([name]) => name === command);
  const field = () => host.querySelector<HTMLTextAreaElement>('.composer-input')!;
  const enter = (flags: KeyboardEventInit = {}) => act(async () => {
    field().dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Enter', code: 'Enter', bubbles: true, cancelable: true, ...flags,
    }));
  });
  const type = (text: string) => act(async () => {
    field().focus();
    setFieldValue(field(), text, text.length);
  });
  const start = async (options: Partial<WorkspaceSnapshot> = {}) => {
    const base = native.invoke.getMockImplementation()!;
    native.invoke.mockImplementation(async (command, args) => {
      if (command === 'bootstrap') return { ...initial, agent: hidden, agents: [], ...options };
      if (command === 'set_agent') {
        if (args.agentId === offered.name) return { ...initial, agent: offered.name, agents: [] };
        return initial;
      }
      return base(command, args);
    });
    await mount();
  };

  it.each([false, true])('keeps the ID off passive surfaces, gates Send and permits Build with sibling=%s', async sibling => {
    await start({ agents: sibling ? [offered] : [] });
    await type('Continue here');
    expect(host.innerHTML).not.toContain(hidden);
    expect(get(trigger).getAttribute('aria-label')).toBe('Agent: Unavailable');
    expect(get(trigger).title).toContain('Choose Build');
    expect(get(trigger).hasAttribute('data-agent')).toBe(false);
    expect(calls('set_agent')).toEqual([]);
    await enter();
    await enter({ altKey: true });
    await click('.composer-send');
    expect(calls('send_prompt')).toEqual([]);
    expect(calls('set_agent')).toEqual([]);
    expect(get('.toast-stack').textContent).toContain('Choose Build');
    expect(get('.toast-stack').textContent?.match(/Choose Build/g)).toHaveLength(1);
    expect(field().value).toBe('Continue here');
    expect(loadQueueStore()).toEqual({});
    await click(trigger);
    expect(get(option).getAttribute('aria-checked')).toBe('false');
    expect(host.innerHTML).not.toContain(hidden);
    await click(option);
    expect(calls('set_agent')).toEqual([['set_agent', { agentId: 'build', target }]]);
    expect(field().value).toBe('Continue here');
    expect(calls('send_prompt')).toEqual([]);
    expect(host.innerHTML).not.toContain(hidden);
    expect(get('.toast-stack').textContent).toContain('Agent: Build.');
    expect(get('.toast-stack').textContent).not.toContain('Choose Build');
    await enter();
    expect(calls('send_prompt')).toHaveLength(1);
  });

  it('preserves model switching as an explicit recovery, with the actual source agent', async () => {
    await start();
    await type('Work in progress');
    await choose();
    expect(calls('set_model')).toEqual([['set_model', { modelId: selection.id, target }]]);
    expect(calls('set_agent')).toEqual([]);
    expect(host.innerHTML).not.toContain(hidden);
    expect(field().value).toBe('Work in progress');
    expect(host.textContent).not.toContain('Agent unavailable');
  });

  it('keeps a rejected recovery private and accepts a later explicit /agent build', async () => {
    await start();
    await type('/agent build');
    native.invoke.mockRejectedValueOnce(new Error('Internal route ' + hidden));
    await enter();
    expect(calls('set_agent')).toHaveLength(1);
    expect(field().value).toBe('/agent build');
    expect(host.innerHTML).not.toContain(hidden);
    await enter();
    expect(calls('set_agent')).toHaveLength(2);
    expect(field().value).toBe('');
    expect(calls('send_prompt')).toHaveLength(0);
  });

  it('leaves the exact new choice unavailable if its successful snapshot no longer offers it', async () => {
    await start({ agents: [offered] });
    await click(trigger);
    await click('[data-agent-option="helper"]');
    expect(calls('set_agent')).toEqual([['set_agent', { agentId: offered.name, target }]]);
    expect(get('.toast-stack').textContent).not.toContain('helper');
    expect(get(trigger).textContent).toContain('Unavailable');
    await type('Go');
    await enter();
    expect(calls('send_prompt')).toHaveLength(0);
    await click(trigger);
    await click(option);
    expect(calls('set_agent')[1]).toEqual(['set_agent', { agentId: 'build', target: { ...target, agent: offered.name } }]);
  });

  it('blocks steering and queueing during a live run without disabling Stop', async () => {
    await start({ running_session_id: owner.id, running_session_ids: [owner.id], busy: true,
      steer_turn_id: 'ffffffff-ffff-4fff-8fff-ffffffffffff' });
    await type('Hold this thought');
    await enter();
    await enter({ altKey: true });
    expect(field().value).toBe('Hold this thought');
    expect(get('.composer-stop').disabled).toBe(false);
    expect(calls('steer_prompt')).toEqual([]);
    expect(calls('steer_active_turn')).toEqual([]);
    expect(calls('send_prompt')).toEqual([]);
    expect(loadQueueStore()).toEqual({});
    expect(get(trigger).disabled).toBe(true);
  });

  it('keeps a queued prompt for deliberate resumption after Build is selected', async () => {
    const result = enqueuePrompt({}, owner.id, 'Queued', {
      target: { kind: 'chat', sessionId: owner.id, workspace: initial.workspace_path, createdAt: owner.created_at },
    });
    saveQueueStore(result.store);
    await start();
    await click('.followup-queue-send-next');
    expect(queueForSession(loadQueueStore(), owner.id).map(item => item.text)).toEqual(['Queued']);
    expect(calls('send_prompt')).toEqual([]);
    await click(trigger);
    await click(option);
    expect(calls('send_prompt')).toEqual([]);
    expect(queueForSession(loadQueueStore(), owner.id).map(item => item.text)).toEqual(['Queued']);
  });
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

describe('Model choices shared between windows', () => {
  const star = '[data-favourite-for="' + selection.id + '"]';
  const row = '[data-model-id="' + selection.id + '"]';
  const use = '[data-preset-slot="1"] .preset-use';
  const preset = { slot: 1, modelId: selection.id, provider: selection.provider, effort: null };
  const local = { ...preset, modelId: owner.model_id, provider: models[0].provider };
  const external = (changes: object) => {
    const previous = JSON.parse(localStorage.getItem(PREFS_STORAGE_KEY) ?? '{}');
    const value = JSON.stringify({ ...previous, ...changes });
    localStorage.setItem(PREFS_STORAGE_KEY, value);
    return value;
  };
  const changed = (newValue: string | null, key: string | null = PREFS_STORAGE_KEY) => act(async () => {
    window.dispatchEvent(new StorageEvent('storage', { key, newValue }));
  });
  const draft = () => host.querySelector<HTMLTextAreaElement>('.composer-input')!;

  it('updates an open picker from the latest saved values without selecting a model or touching the draft', async () => {
    await mount();
    await act(async () => {
      draft().focus();
      setFieldValue(draft(), 'Keep this draft', 15);
    });
    await open();
    expect(get(star).getAttribute('aria-pressed')).toBe('false');
    const old = external({ hiddenModels: [selection.id] });
    const latest = external({ hiddenModels: [], favouriteModels: [selection.id], modelPresets: [preset] });
    await changed(old);
    expect(get(star).getAttribute('aria-pressed')).toBe('true');
    expect(get('.model-picker-row.is-active').dataset.modelId).toBe(owner.model_id);
    expect(localStorage.getItem(PREFS_STORAGE_KEY)).toBe(latest);
    await click('.model-picker-action');
    expect(get(use).title).toBe(selection.id);
    expect(get(use).disabled).toBe(false);
    await changed(external({ hiddenModels: [selection.id] }));
    expect(get(use).disabled).toBe(true);
    await changed(external({ hiddenModels: [], modelPresets: [local] }));
    expect(get(use).title).toBe(owner.model_id);
    localStorage.clear();
    await changed(null, null);
    expect(get(use).disabled).toBe(true);
    expect(get(use).textContent).toContain('Empty');
    expect(localStorage.getItem(PREFS_STORAGE_KEY)).toBeNull();
    expect(draft().value).toBe('Keep this draft');
    expect(native.change).not.toHaveBeenCalled();
  });

  it('recovers missed hide and unhide events on focus and ignores a broken record', async () => {
    await mount();
    await open();
    expect(get(row)).not.toBeNull();
    external({ hiddenModels: [selection.id] });
    await act(async () => { window.dispatchEvent(new FocusEvent('focus')); });
    expect(get(row)).toBeNull();
    localStorage.setItem(PREFS_STORAGE_KEY, '{');
    await changed('{');
    expect(get(row)).toBeNull();
    localStorage.removeItem(PREFS_STORAGE_KEY);
    await changed(null);
    expect(get(row)).not.toBeNull();
    expect(native.change).not.toHaveBeenCalled();
  });

  it('retires the pressed preset row when its ownership changes during a held click', async () => {
    external({ modelPresets: [preset] });
    await mount();
    await open();
    await click('.model-picker-action');
    const held = get(use);
    await act(async () => {
      held.focus();
      held.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0 }));
    });
    expect(document.activeElement).toBe(held);
    await changed(external({ favouriteModels: [selection.id] }));
    expect(get(use)).toBe(held);
    expect(document.activeElement).toBe(held);
    await changed(external({ modelPresets: [local] }));
    expect(held.isConnected).toBe(false);
    expect(document.activeElement).toBe(get('[aria-label="Back to models"]'));
    await act(async () => { held.click(); });
    expect(native.change).not.toHaveBeenCalled();
    expect(get(use).title).toBe(owner.model_id);
  });

  it.each(['Use', 'Replace', 'Clear'])('rejects %s against a replaced profile before its event arrives', async action => {
    external({ modelPresets: [preset] });
    await mount();
    await open();
    await click('.model-picker-action');
    expect(get(use).title).toBe(selection.id);
    const latest = external({ modelPresets: [local] });
    await click(action === 'Use' ? use : '[aria-label="' + action + ' preset 1"]');
    expect(get(use).title).toBe(owner.model_id);
    expect(localStorage.getItem(PREFS_STORAGE_KEY)).toBe(latest);
    expect(native.change).not.toHaveBeenCalled();
  });

  it('does not unstar a newly starred route or pick a model hidden just before a click', async () => {
    await mount();
    await open();
    const marked = external({ favouriteModels: [selection.id] });
    await click(star);
    expect(localStorage.getItem(PREFS_STORAGE_KEY)).toBe(marked);
    expect(get(star).getAttribute('aria-pressed')).toBe('true');
    const hidden = external({ hiddenModels: [selection.id] });
    await click(row);
    expect(get(row)).toBeNull();
    expect(localStorage.getItem(PREFS_STORAGE_KEY)).toBe(hidden);
    expect(native.change).not.toHaveBeenCalled();
  });
});

const inspect = vi.fn();
const prepare = vi.fn();
const complete = vi.fn();
const cancel = vi.fn();
const setupRow = '[data-setup-for="' + selection.id + '"]';
const check = '.model-check-action';
const confirm = '.model-setup .button-primary';
const password = () => host.querySelector<HTMLInputElement>('.model-setup [type=password]')!;
const provider = () => host.querySelector<HTMLSelectElement>('#model-serving-provider')!;
const search = () => host.querySelector<HTMLInputElement>('.model-picker-search-input')!;
const review: ModelSetupReview = {
  review_id: 'abcdef01-1234-45ab-bcde-123456abcdef', provider: selection.provider,
  model_id: selection.id, origin: 'https://example.test:4433', key_source: 'missing', key_required: true,
};
function key(key: string, composing = false) {
  act(() => {
    document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', {
      key, bubbles: true, cancelable: true, isComposing: composing,
    }));
  });
}

async function filtered() {
  await mount();
  await open();
  act(() => {
    provider().value = selection.provider;
    provider().dispatchEvent(new Event('change', { bubbles: true }));
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(search(), '6.3 sol');
    search().dispatchEvent(new Event('input', { bubbles: true }));
  });
  expect(get('.model-picker-row.is-active').dataset.modelId).toBe(selection.id);
  expect(inspect).not.toHaveBeenCalled();
}

async function startReview() {
  await filtered();
  await click(check);
  await click(setupRow);
}

describe('desktop picker setup', () => {
  let info: SetupInfo;
  beforeEach(() => {
    vi.stubGlobal('__TAURI_INTERNALS__', {});
    info = {
      workspace_path: initial.workspace_path, configured_model: models[0].id, preferred_provider: models[0].provider,
      providers: models.map((row, i) => ({
        id: row.provider, label: 'Repeated label', key_source: i === 1 ? 'missing' : 'stored',
        key_required: true, custom: false, recommended_model: 'ignored', env_var: 'PRIVATE',
        description: 'PRIVATE', key_placeholder: 'PRIVATE', key_url: null,
        models: [{ id: row.id, label: 'Repeated', context_window: row.context_window, reasoning: true }],
      })),
    };
    inspect.mockReset().mockImplementation(() => structuredClone(info));
    prepare.mockReset().mockResolvedValue(review);
    complete.mockReset().mockResolvedValue(accepted);
    cancel.mockReset().mockResolvedValue(undefined);
  });

  it('commits the reviewed route and effort in one switch without saving a shortcut or calling setup', async () => {
    native.change.mockResolvedValueOnce({ ...accepted, reasoning_effort: 'high' });
    await filtered();
    await click('.model-picker-effort');
    expect(native.change).not.toHaveBeenCalled();
    await click('.model-details-effort [data-effort="high"]');
    const target = { session_id: owner.id, workspace: initial.workspace_path };
    expect(native.change).toHaveBeenCalledExactlyOnceWith({
      modelId: selection.id, target: { ...target, model: owner.model_id, agent: 'build' },
      preset: { ...target, provider: selection.provider, effort: 'high' },
    });
    expect(loadRecentModels()).toEqual([selection]);
    expect(get('.toast-stack').textContent).toContain('high');
    expect(get('.toast-stack').textContent).not.toContain('Preset');
    await open();
    expect(get('.model-details-effort [aria-current]').textContent).toBe('High');
    await click('.model-details-effort [data-effort="default"]');
    expect(native.change).toHaveBeenCalledTimes(2);
    expect(native.change).toHaveBeenLastCalledWith({
      modelId: selection.id, target: { ...target, model: selection.id, agent: 'build' },
      preset: { ...target, provider: selection.provider, effort: 'default' },
    });
    expect(native.invoke.mock.calls.map(([name]) => name)).not.toContain('set_reasoning_effort');
    expect(prepare).not.toHaveBeenCalled();
    expect(inspect).not.toHaveBeenCalled();
    expect(complete).not.toHaveBeenCalled();
    await open();
    expect(get('.model-details-effort [aria-current]').textContent).toBe('Default');
    expect(get('.model-picker-star[aria-pressed=true]')).toBeNull();
    await click('.model-picker-action');
    expect(get('.preset-use:enabled')).toBeNull();
  });

  it('retains the failed route for manual retry, and never publishes a mismatched effort or owner', async () => {
    native.change.mockRejectedValueOnce(new Error('Try again'))
      .mockResolvedValueOnce(accepted)
      .mockResolvedValueOnce({ ...accepted, session: { ...owner, model_id: selection.id, created_at: 42 },
        reasoning_effort: 'low' })
      .mockResolvedValueOnce({ ...accepted, reasoning_effort: 'low' });
    await filtered();
    for (let i = 1; i <= 3; i++) {
      await click('.model-details-effort [data-effort="low"]');
      expect(native.change).toHaveBeenCalledTimes(i);
      expect(search()).toBeNull();
      expect(get('.toast-stack').textContent).toContain('Could not switch model');
      expect(loadRecentModels()).toEqual([]);
      await open();
      expect(search().value).toBe('6.3 sol');
      expect(provider().value).toBe(selection.provider);
      expect(get('.model-picker-row.is-active').dataset.modelId).toBe(selection.id);
    }
    await click('.model-details-effort [data-effort="low"]');
    expect(native.change).toHaveBeenCalledTimes(4);
    expect(loadRecentModels()).toEqual([selection]);
  });

  it('does not bypass a detected missing provider key or activate a retired control', async () => {
    await filtered();
    const old = get('.model-details-effort [data-effort="high"]');
    expect(old).toBeTruthy();
    await click(check);
    expect(get('.model-picker-effort')).toBeNull();
    expect(get('.model-details-effort button')).toBeNull();
    expect(old.isConnected).toBe(false);
    act(() => old.click());
    await click(setupRow);
    expect(prepare).toHaveBeenCalledOnce();
    expect(native.change).not.toHaveBeenCalled();
    expect(complete).not.toHaveBeenCalled();
  });

  it('restores failed search and provider on one manual reopen only, never persisting the query', async () => {
    native.change.mockRejectedValueOnce(new Error('Unavailable'));
    await filtered();
    await click('[data-model-id="' + selection.id + '"]');
    expect(search()).toBeNull();
    expect(get('.toast-stack').textContent).toContain('Could not switch model');
    await open();
    expect(get('.toast-stack')?.textContent ?? '').not.toContain('Could not switch model');
    expect(search().value).toBe('6.3 sol');
    expect(provider().value).toBe(selection.provider);
    expect(document.activeElement).toBe(search());
    expect(inspect).not.toHaveBeenCalled();
    key('Escape');
    await open();
    expect(search().value).toBe('');
    expect(provider().value).toBe('');
    expect(JSON.stringify(localStorage)).not.toContain('6.3 sol');
  });

  it('drops a failed search when a different chat opens before the next attempt', async () => {
    native.change.mockRejectedValueOnce(new Error('Unavailable'));
    await filtered();
    await click('[data-model-id="' + selection.id + '"]');
    await click('.session-row[data-session-id="' + other.id + '"]');
    await open();
    expect(search().value).toBe('');
    expect(provider().value).toBe('');
  });

  it('reviews the exact model and origin with no automatic write and discards a cancelled review', async () => {
    await startReview();
    expect(inspect).toHaveBeenCalledTimes(2);
    expect(prepare).toHaveBeenCalledOnce();
    expect(prepare).toHaveBeenCalledWith({
      modelId: selection.id, provider: selection.provider,
      target: { workspace: initial.workspace_path, model: initial.model_id, session_id: owner.id, agent: 'build' },
    });
    for (const value of [review.provider, review.model_id, review.origin]) expect(get('.model-setup').textContent).toContain(value);
    expect(document.activeElement).toBe(password());
    const field = password();
    field.value = 'synthetic-local-key';
    key('Escape', true);
    expect(password()).toBe(field);
    key('Enter');
    expect(complete).not.toHaveBeenCalled();
    key('Escape');
    expect(cancel).toHaveBeenCalledExactlyOnceWith({ reviewId: review.review_id });
    expect(field.value).toBe('');
    expect(document.activeElement).toBe(search());
    expect(provider().value).toBe(selection.provider);
    expect(search().value).toBe('6.3 sol');
    expect(get('.model-picker-row.is-active').dataset.modelId).toBe(selection.id);
    expect(native.change).not.toHaveBeenCalled();
    expect(JSON.stringify(localStorage)).not.toMatch(/synthetic-local-key|PRIVATE|example\.test/);
  });

  it('requires a nonblank key, submits once with the review only, then records the accepted route', async () => {
    await startReview();
    const field = password();
    field.value = ' ';
    await click(confirm);
    expect(complete).not.toHaveBeenCalled();
    for (const invalid of ['a'.repeat(16_385), '界'.repeat(5_462), 'a\tb']) {
      field.value = invalid;
      await click(confirm);
      expect(field.validationMessage).toContain('16 KiB');
      expect(complete).not.toHaveBeenCalled();
    }
    field.value = ' synthetic-local-key ';
    const button = get(confirm);
    await act(async () => { button.click(); button.click(); });
    expect(complete).toHaveBeenCalledExactlyOnceWith({ reviewId: review.review_id, apiKey: 'synthetic-local-key' });
    expect(field.value).toBe('');
    expect(cancel).not.toHaveBeenCalled();
    expect(native.change).not.toHaveBeenCalled();
    expect(loadRecentModels()).toEqual([selection]);
    expect(JSON.stringify(localStorage)).not.toMatch(/synthetic-local-key|PRIVATE|example\.test/);
    expect(native.invoke.mock.calls.some(([cmd]) => cmd === 'complete_setup' || cmd === 'send_prompt')).toBe(false);
  });

  it('offers help from either picker action without requesting a ticket, then confirms a fresh environment', async () => {
    Object.assign(info.providers[1], { env_only: true, env_var: 'SAMPLE_API_KEY' });
    await startReview();
    expect(get('.model-setup').textContent).toContain('Set SAMPLE_API_KEY and restart TruongCode');
    expect(get(confirm)).toBeNull();
    expect(password()).toBeNull();
    await click('.model-setup button');
    expect(document.activeElement).toBe(search());
    expect(search().value).toBe('6.3 sol');
    key('Enter');
    expect(get('.model-setup').textContent).toContain('choose another provider');
    expect(native.change).not.toHaveBeenCalled();
    expect(prepare).not.toHaveBeenCalled();
    expect(complete).not.toHaveBeenCalled();
    await click('.model-setup button');
    info.providers[1].key_source = 'environment';
    prepare.mockResolvedValueOnce({ ...review, key_source: 'environment', env_only: true });
    await click(check);
    await click(setupRow);
    expect(prepare).toHaveBeenCalledOnce();
    expect(get('.model-setup').textContent).toContain('Using SAMPLE_API_KEY');
    expect(get('.model-setup').textContent).not.toMatch(/Settings|saved|PRIVATE/);
    expect(password()).toBeNull();
    await click(confirm);
    expect(complete).toHaveBeenCalledExactlyOnceWith({ reviewId: review.review_id });
    expect(loadRecentModels()).toEqual([selection]);
  });

  it.each(['binding', 'policy', 'ticket'] as const)('refuses changed environment %s before entering or submitting keys', async (change) => {
    Object.assign(info.providers[1], { env_only: true, env_var: 'OLD_KEY', key_source: 'environment' });
    await filtered();
    await click(check);
    if (change === 'binding') info.providers[1].env_var = 'NEW_KEY';
    if (change === 'policy') info.providers[1].env_only = false;
    prepare.mockResolvedValueOnce({ ...review, key_source: 'environment' });
    await click(setupRow);
    expect(get('.model-setup [role=alert]').textContent).toContain('changed');
    expect(get(confirm)).toBeNull();
    expect(password()).toBeNull();
    expect(prepare).toHaveBeenCalledTimes(change === 'ticket' ? 1 : 0);
    expect(cancel).toHaveBeenCalledTimes(change === 'ticket' ? 1 : 0);
    expect(complete).not.toHaveBeenCalled();
  });

  it.each(['environment', 'stored', 'optional'] as const)('does not replace a %s credential', async (kind) => {
    const source = kind === 'optional' ? 'stored' : kind;
    info.providers[1].key_source = source;
    info.providers[1].key_required = kind !== 'optional';
    prepare.mockResolvedValueOnce({ ...review, key_source: source, key_required: kind !== 'optional' });
    await startReview();
    expect(password()).toBeNull();
    if (kind === 'optional') {
      expect(get('.model-setup').textContent).toContain('No API key required');
      expect(get('.model-setup').textContent).not.toContain('Stored key');
    }
    await click(confirm);
    expect(complete).toHaveBeenCalledExactlyOnceWith({ reviewId: review.review_id });
  });

  it('keeps ordinary choices available when a local check fails, and does not show raw errors', async () => {
    inspect.mockRejectedValueOnce(new Error('PRIVATE'));
    await filtered();
    await click(check);
    expect(host.textContent).not.toContain('PRIVATE');
    expect(get(setupRow)).toBeNull();
    expect(get('.model-key-check').textContent).toContain('Could not check');
    await click('[data-model-id="' + selection.id + '"]');
    expect(native.change).toHaveBeenCalledOnce();
    expect(prepare).not.toHaveBeenCalled();
  });

  it.each(['expired', 'route', 'key source', 'host error', 'origin'] as const)(
    'consumes no credentials on %s and requires fresh review', async (kind) => {
      if (kind === 'expired') vi.useFakeTimers();
      if (kind === 'route') prepare.mockResolvedValueOnce({ ...review, model_id: 'other' });
      if (kind === 'key source') prepare.mockResolvedValueOnce({ ...review, key_source: 'stored' });
      if (kind === 'host error') prepare.mockRejectedValueOnce(new Error('PRIVATE'));
      if (kind === 'origin') prepare.mockResolvedValueOnce({ ...review, origin: 'https://example.test?PRIVATE' });
      try {
        await startReview();
        if (kind === 'expired') {
          const field = password();
          field.value = 'synthetic-local-key';
          await act(async () => { await vi.advanceTimersByTimeAsync(600_001); });
          expect(field.value).toBe('');
        }
        expect(get('.model-setup [role=alert]')).not.toBeNull();
        expect(host.textContent).not.toContain('PRIVATE');
        expect(get(confirm)).toBeNull();
        expect(password()).toBeNull();
        expect(complete).not.toHaveBeenCalled();
        expect(cancel).toHaveBeenCalledTimes(kind === 'host error' ? 0 : 1);
      } finally {
        vi.useRealTimers();
      }
    },
  );

  it.each(['key', 'model', 'workspace', 'hidden'] as const)('rechecks %s before requesting a ticket', async (kind) => {
    await filtered();
    await click(check);
    if (kind === 'key') info.providers[1].key_source = 'stored';
    if (kind === 'model') info.providers[1].models[0].context_window += 1;
    if (kind === 'workspace') info.workspace_path += '/elsewhere';
    if (kind === 'hidden') info.providers[1].models = [];
    await click(setupRow);
    expect(get('.model-setup [role=alert]')).not.toBeNull();
    expect(prepare).not.toHaveBeenCalled();
    expect(complete).not.toHaveBeenCalled();
  });

  it('drops a late local check after close without opening or checking the next picker', async () => {
    let finish!: (value: SetupInfo) => void;
    inspect.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    await filtered();
    await click(check);
    key('Escape');
    await open();
    await act(async () => { finish(info); });
    expect(inspect).toHaveBeenCalledOnce();
    expect(get('.model-key-check')).toBeNull();
    expect(get(setupRow)).toBeNull();
    expect(search().value).toBe('');
  });

  it('applies a completed review without overwriting text typed while the model changes', async () => {
    let finish!: (value: WorkspaceSnapshot) => void;
    complete.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    await startReview();
    password().value = 'synthetic-local-key';
    await click(confirm);
    const input = host.querySelector<HTMLTextAreaElement>('.composer-input')!;
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set?.call(input, 'continued typing');
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => { finish(accepted); });
    expect(input.value).toBe('continued typing');
    expect(loadRecentModels()).toEqual([selection]);
  });

  it('keeps a delayed setup completion in the reviewed chat', async () => {
    let finish!: (value: WorkspaceSnapshot) => void;
    complete.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    await startReview();
    password().value = 'synthetic-local-key';
    await click(confirm);
    await click('.session-row[data-session-id="' + other.id + '"]');
    expect(native.invoke).toHaveBeenCalledWith('load_session', expect.objectContaining({ sessionId: other.id }));
    await act(async () => { finish(accepted); });
    expect(loadRecentModels()).toEqual([]);
    await open();
    expect(search().value).toBe('');
    expect(get('.model-picker-row.is-active').dataset.modelId).toBe(initial.model_id);
    expect(password()).toBeNull();
  });

  it('discards a delayed ticket after going back and preserves a more recent search', async () => {
    let finish!: (value: ModelSetupReview) => void;
    prepare.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    await startReview();
    key('Escape');
    await click('.model-picker-clear[aria-label="Clear model search"]');
    await act(async () => { finish(review); });
    expect(cancel).toHaveBeenCalledExactlyOnceWith({ reviewId: review.review_id });
    expect(search().value).toBe('');
    expect(password()).toBeNull();
    expect(complete).not.toHaveBeenCalled();
  });

  it.each(['rejected', 'changed session', 'wrong route'] as const)('never retries a %s save', async (kind) => {
    if (kind === 'rejected') complete.mockRejectedValueOnce(new Error('PRIVATE'));
    if (kind === 'changed session') complete.mockResolvedValueOnce({
      ...accepted, session: { ...accepted.session, created_at: owner.created_at + 1 },
    });
    if (kind === 'wrong route') complete.mockResolvedValueOnce({
      ...accepted, models: [models[0], { ...models[1], provider: 'other' }],
    });
    await startReview();
    password().value = 'synthetic-local-key';
    await click(confirm);
    expect(loadRecentModels()).toEqual([]);
    expect(complete).toHaveBeenCalledOnce();
    expect(native.change).not.toHaveBeenCalled();
    expect(host.textContent).not.toMatch(/PRIVATE|synthetic-local-key/);
    await open();
    expect(search().value).toBe('6.3 sol');
    expect(provider().value).toBe(selection.provider);
    expect(get(setupRow)).toBeNull();
    expect(prepare).toHaveBeenCalledOnce();
    expect(password()).toBeNull();
  });
});
