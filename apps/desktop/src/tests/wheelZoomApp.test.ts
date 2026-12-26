// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { setFieldValue } from '../lib/fieldEdit';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));

let root: Root;
let container: HTMLDivElement;
let editor: HTMLTextAreaElement;
const originalScroll = Element.prototype.scrollIntoView;
const saved = () => JSON.parse(localStorage.getItem(PREFS_STORAGE_KEY)!);
const zoom = () => document.documentElement.dataset.zoom;
const wheel = () => {
  const event = new WheelEvent('wheel', {
    bubbles: true, cancelable: true, ctrlKey: true, deltaY: -1, deltaMode: 1,
  });
  editor.dispatchEvent(event);
  expect(event.defaultPrevented).toBe(true);
};

beforeEach(async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ zoom: 100, future: 'preserve' }));
  invoke.mockReset().mockImplementation(async name => {
    switch (name) {
      case 'bootstrap': return snapshot({ messages: [userMessage('m', 'Original chat', 1)] });
      case 'get_home_overview': return { workspace_path: '/work/demo', projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': case 'list_projects': case 'pending_questions':
      case 'prune_empty_sessions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request ' + name);
    }
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root.render(createElement(App)));
  editor = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  localStorage.clear();
  Element.prototype.scrollIntoView = originalScroll;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(invoke.mock.calls.filter(([name]) => ['send_prompt', 'new_session', 'reply_permission'].includes(name))).toEqual([]);
});

it('shares the persisted keyboard zoom and coalesces wheel feedback without disturbing the prompt', async () => {
  await act(async () => {
    editor.focus();
    setFieldValue(editor, 'Keep this draft', 4);
  });
  await act(async () => {
    wheel();
    wheel();
    wheel();
  });
  expect(zoom()).toBe('120');
  expect(saved()).toMatchObject({ zoom: 120, future: 'preserve' });
  expect(document.activeElement).toBe(editor);
  expect(editor.value).toBe('Keep this draft');
  expect(editor.selectionStart).toBe(4);
  expect(container.textContent).toContain('Interface zoom: 120%.');
  expect(container.textContent).not.toContain('Interface zoom: 110%.');
  await act(async () => {
    editor.dispatchEvent(new KeyboardEvent('keydown', {
      key: '0', code: 'Digit0', ctrlKey: true, bubbles: true, cancelable: true,
    }));
  });
  expect(zoom()).toBe('100');
  expect(saved()).toMatchObject({ zoom: 100, future: 'preserve' });
  expect(container.textContent).not.toContain('Interface zoom: 120%.');
});

it('keeps the newer preference and does not announce a rejected wheel edit as saved', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ ...saved(), zoom: 90 }));
  await act(async () => wheel());
  expect(zoom()).toBe('90');
  expect(saved().zoom).toBe(90);
  expect(container.textContent).toContain('Preferences changed in another window');
  expect(container.textContent).not.toContain('Interface zoom: 110%.');
});
