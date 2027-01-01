// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { WorkspaceSnapshot } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { loadRecentModels } from '../lib/modelRecents';
import { model, session, SESSION_ID_2, snapshot } from './fixtures';

const native = vi.hoisted(() => ({ invoke: vi.fn(), change: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const owner = session();
const other = session({ id: SESSION_ID_2, title: 'Another chat' });
const route = { id: 'gateway/vendor/orchid-xl', provider: 'gateway' };
const selected = model(route);
const active = model();
const initial = snapshot({ models: [active, selected], session: owner, sessions: [owner, other] });
const switched = { ...owner, model_id: route.id };
const accepted = snapshot({
  model_id: route.id, base_model_id: route.id, session: switched, sessions: [switched, other],
  models: [active, { ...selected, context_window: 8192, release: { name: 'Updated model', released: '2026-07-03' } }],
});

const oldScroll = Element.prototype.scrollIntoView;
let host: HTMLDivElement;
let root: Root;
let start: WorkspaceSnapshot;
const mount = () => act(async () => root.render(createElement(App)));
const trigger = '.composer-model-trigger';
const entry = '[data-model-id="' + route.id + '"]';
const get = (selector: string) => host.querySelector<HTMLButtonElement>(selector)!;
const click = (selector: string) => act(async () => get(selector).click());
const notices = () => get('.toast-stack')?.textContent ?? '';
const search = () => host.querySelector<HTMLInputElement>('.model-picker-search-input')!;

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  start = initial;
  native.change.mockReset().mockResolvedValue(accepted);
  native.invoke.mockReset().mockImplementation(async (command, args) => {
    switch (command) {
      case 'bootstrap': return start;
      case 'set_model': return native.change(args);
      case 'load_session': return { ...initial, session: other };
      case 'get_session_archives': return {};
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'pending_questions': case 'pending_secret_requests': case 'list_projects': case 'list_empty_sessions':
        return [];
      default: throw new Error('Unexpected request ' + command);
    }
  });
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Element.prototype.scrollIntoView = oldScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
});

it.each([
  ['replaced chat', { session: { ...switched, created_at: owner.created_at + 1 } }],
  ['missing model', { models: [active] }],
  ['changed provider', { models: [active, { ...selected, provider: 'other' }] }],
  ['repeated model', { models: [active, selected, selected] }],
  ['ambiguous route', { models: [active, selected, { ...selected, provider: 'other' }] }],
] as const)('reports a stale result (%s) and lets the user retry the exact model', async (_, change) => {
  native.change.mockResolvedValueOnce({ ...accepted, ...change });
  await mount();
  const previous = get(trigger).title;
  await click(trigger);
  act(() => setFieldValue(search(), 'orchid', 6));
  expect(search().value).toBe('orchid');
  expect(get('.model-picker-row.is-active').dataset.modelId).toBe(route.id);
  await click(entry);
  expect(get(trigger).title).toBe(previous);
  expect(notices()).toContain('The chat or model changed.');
  expect(notices()).not.toContain('Model switched');
  expect(loadRecentModels()).toEqual([]);
  expect(native.change).toHaveBeenCalledOnce();
  await click(trigger);
  expect(search().value).toBe('orchid');
  await click(entry);
  expect(native.change).toHaveBeenCalledTimes(2);
  expect(get(trigger).title).toContain('Updated model');
  expect(notices()).toBe('Model switched to Updated model · ' + route.id + '.');
  expect(loadRecentModels()).toEqual([route]);
});

it('drops an old reply quietly after leaving its chat', async () => {
  let finish!: (value: WorkspaceSnapshot) => void;
  native.change.mockReturnValueOnce(new Promise<WorkspaceSnapshot>((resolve) => { finish = resolve; }));
  await mount();
  const previous = get(trigger).title;
  await click(trigger);
  await click(entry);
  expect(native.change).toHaveBeenCalledOnce();
  await click('.session-row[data-session-id="' + other.id + '"]');
  expect(native.invoke).toHaveBeenCalledWith('load_session', expect.objectContaining({ sessionId: other.id }));
  await act(async () => finish(accepted));
  expect(get(trigger).title).toBe(previous);
  expect(notices()).not.toContain('Could not switch model');
  expect(notices()).not.toContain('Model switched');
  expect(loadRecentModels()).toEqual([]);
});

it('confirms the only available model for the loaded chat, retries stale replies and leaves defaults alone', async () => {
  const saved = { ...owner, model_id: 'removed/private' };
  const confirmed = { ...initial, models: [active], base_model_id: active.id };
  start = { ...confirmed, session: saved, sessions: [saved, other] };
  native.change.mockResolvedValueOnce(start).mockResolvedValueOnce(confirmed);
  await mount();
  const marker = '[id$="-model-fallback"]';
  const row = '[data-model-id="' + active.id + '"]';
  expect(get(marker)).not.toBeNull();
  expect(native.change).not.toHaveBeenCalled();
  await click(trigger);
  await click(row);
  const payload = {
    modelId: active.id,
    target: { workspace: start.workspace_path, session_id: saved.id, agent: 'build', model: active.id },
    fallback: { created_at: saved.created_at, saved_model: saved.model_id, provider: active.provider },
  };
  expect(native.change.mock.calls).toEqual([[payload]]);
  expect(get(marker)).not.toBeNull();
  expect(notices()).toContain('The chat or model changed.');
  await click(trigger);
  await click(row);
  expect(get(marker)).toBeNull();
  expect(notices()).toContain('for this chat.');
  expect(notices()).not.toContain(saved.model_id);
  await click(trigger);
  await click(row);
  expect(native.change.mock.calls).toEqual([[payload], [payload]]);
  expect(loadRecentModels()).toEqual([]);
  expect(native.invoke.mock.calls.some(([name]) => name === 'send_prompt' || name === 'save_model')).toBe(false);
});

it('explains a known fallback by the picker and clears it only after a confirmed switch', async () => {
  const stored = { ...owner, model_id: 'old-gateway/unavailable-private-id' };
  start = { ...initial, base_model_id: active.id, session: stored, sessions: [stored, other] };
  native.change.mockResolvedValueOnce({ ...accepted, models: [active, selected, selected] });
  await mount();
  const notice = () => get('[id$="-model-fallback"]');
  expect(notice().getAttribute('role')).toBe('status');
  expect(notice().textContent).toBe('Saved model unavailable. Check the model below before sending.');
  expect(get(trigger).getAttribute('aria-describedby')).toBe(notice().id);
  expect(get('.composer-input').getAttribute('aria-describedby')?.split(' ')).toContain(notice().id);
  expect(get('.composer-wrap').textContent).not.toContain(stored.model_id);
  expect(get(trigger).title).toContain(active.id);
  expect(native.change).not.toHaveBeenCalled();
  await click(trigger);
  await click(entry);
  expect(get(trigger).title).toContain(active.id);
  expect(notice()).not.toBeNull();
  expect(loadRecentModels()).toEqual([]);
  await click(trigger);
  await click(entry);
  expect(get(trigger).title).toContain('Updated model');
  expect(notice()).toBeNull();
  expect(get(trigger).hasAttribute('aria-describedby')).toBe(false);
  expect(loadRecentModels()).toEqual([route]);
  expect(native.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
});
