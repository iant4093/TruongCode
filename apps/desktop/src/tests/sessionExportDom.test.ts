// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { session, snapshot } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const active = session();
const other = session({
  id: '10000000-1000-4000-8000-000000000035', created_at: active.created_at - 7, title: 'Earlier chat',
});
const board = snapshot({ session: active, sessions: [active, other] });
const calls = (name: string) => invoke.mock.calls.filter(([cmd]) => cmd === name);
const originalScroll = Element.prototype.scrollIntoView;
let root: Root;
let container: HTMLDivElement;
let pick: () => Promise<string | null>;

beforeEach(async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  pick = async () => '/private/Transcript.md';
  invoke.mockReset().mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case 'bootstrap': return board;
      case 'get_home_overview': return { workspace_path: board.workspace_path, sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects':
      case 'list_empty_sessions':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      case 'save_session_markdown': return pick();
      case 'export_session_json': return '{}';
      default: throw new Error('Unavailable ' + cmd);
    }
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => root.render(createElement(App)));
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  vi.unstubAllGlobals();
  localStorage.clear();
});

async function choose(id: string, format = 'markdown') {
  await act(async () => {
    document.querySelector<HTMLButtonElement>('.session-row-wrap[data-session-id="' + id + '"] .session-row-actions')!.click();
  });
  await act(async () => {
    document.querySelector<HTMLButtonElement>('[data-session-action="save-' + format + '"]')!.click();
  });
}

it('saves the inactive menu row by identity without asking the webview for any message or path', async () => {
  await choose(other.id);
  expect(calls('save_session_markdown')).toEqual([['save_session_markdown', {
    sessionId: other.id, workspace: board.workspace_path, createdAt: other.created_at,
  }]]);
  expect(calls('open_session')).toEqual([]);
  expect(calls('export_session_json')).toEqual([]);
  expect(calls('write_session_export')).toEqual([]);
  expect(document.body.textContent).toContain('Markdown saved to Transcript.md.');
  expect(document.body.textContent).not.toContain('/private');
});

it('keeps JSON and Markdown saves mutually exclusive on one row until the native picker closes', async () => {
  let dismiss = () => {};
  pick = () => new Promise((resolve) => { dismiss = () => resolve(null); });
  await choose(other.id);
  await choose(other.id, 'json');
  await choose(other.id);
  expect(calls('export_session_json')).toHaveLength(0);
  expect(calls('save_session_markdown')).toHaveLength(1);
  await act(async () => dismiss());
  expect(document.body.textContent).not.toContain('Markdown saved');
  expect(document.body.textContent).not.toContain('Could not save');
  await choose(other.id, 'json');
  expect(calls('export_session_json')).toEqual([['export_session_json', { sessionId: other.id }]]);
});

it('binds the command palette save to the active row and explains native failures', async () => {
  pick = async () => { throw new Error('Choose a new file name.'); };
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'k', code: 'KeyK', ctrlKey: true, bubbles: true, cancelable: true,
    }));
  });
  const action = Array.from(document.querySelectorAll<HTMLElement>('.palette-row-label'))
    .find((label) => label.textContent === 'Save session Markdown…');
  expect(action).toBeDefined();
  await act(async () => action!.click());
  expect(calls('save_session_markdown')).toEqual([['save_session_markdown', {
    sessionId: active.id, workspace: board.workspace_path, createdAt: active.created_at,
  }]]);
  expect(document.body.textContent).toContain('Choose a new file name.');
  expect(document.body.textContent).not.toContain('Markdown saved');
});
