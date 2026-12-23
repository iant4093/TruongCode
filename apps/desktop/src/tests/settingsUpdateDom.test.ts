// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, WorkspaceSnapshot } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { saveQueueStore } from '../lib/followups';
import { MESSAGE_ID, SESSION_ID, SESSION_ID_2, snapshot, userMessage } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), install: vi.fn(), check: vi.fn(),
  event: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof host.event) => {
    if (name === 'agent-event') host.event = receive;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let container: HTMLElement;
const scroll = Element.prototype.scrollIntoView;
const get = <T extends HTMLElement = HTMLElement>(selector: string) => container.querySelector<T>(selector);
async function open() {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key: ',', ctrlKey: true, cancelable: true }));
  });
  await act(async () => { await vi.dynamicImportSettled(); });
}
const click = (selector: string) => act(async () => {
  const element = get(selector);
  expect(element, selector).toBeTruthy();
  element!.click();
});
const about = () => click('#settings-tab-about');
const offer = '.update-release-head .button-primary';
const restart = '.update-confirm .button-primary';
const checkbox = '.update-confirm input[type=checkbox]';
const check = '.update-actions .button-primary';
const review = async () => { await about(); await click(check); await click(offer); };
const edit = (selector: string, text: string) => act(async () => {
  const field = get<HTMLTextAreaElement>(selector)!;
  field.focus();
  setFieldValue(field, text, text.length);
});

beforeEach(() => {
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  host.invoke.mockReset();
  host.check.mockReset().mockResolvedValue({ available: true, version: '3.0.8', notes: 'Local fixture' });
  host.install.mockReset().mockRejectedValue('Download interrupted');
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

async function mount(overrides: Partial<WorkspaceSnapshot> = {}) {
  const workspace = snapshot(overrides);
  host.invoke.mockImplementation(async (name: string, args: unknown) => {
    switch (name) {
      case 'bootstrap': return workspace;
      case 'check_update_feed': return host.check();
      case 'install_native_update': return host.install(args);
      case 'get_home_overview': return { workspace_path: workspace.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'review_changes': return {
        session_id: SESSION_ID, source: 'session', ignore_whitespace: false,
        baseline: { snapshot_id: 'before', created_at: 1, snapshots: 1 },
        review_ticket: '00000000-0000-4000-8000-000000000005',
        files: [{ path: 'file.rs', status: 'added', additions: 1, deletions: 0, binary: false, truncated: false,
          diff: '--- /dev/null\n+++ b/file.rs\n@@ -0,0 +1 @@\n+fn test() {}\n' }],
        totals: { files: 1, additions: 1, deletions: 0, truncated: false },
      };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('No host configured');
    }
  });
  await act(async () => root.render(createElement(App)));
  await act(async () => { await vi.dynamicImportSettled(); });
}

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = scroll;
  localStorage.clear();
  vi.unstubAllGlobals();
  expect(host.invoke.mock.calls.some(([name]) =>
    ['new_session', 'load_session', 'send_prompt', 'steer_prompt', 'cancel_turn', 'reply_permission',
      'terminal_close', 'stop_session_worker'].includes(name))).toBe(false);
});

it('retires a confirmation across Settings tabs and a return to the chat, even in the same commit', async () => {
  await mount();
  await open();
  await review();
  const first = get<HTMLButtonElement>(restart)!;
  expect(first.disabled).toBe(false);
  expect(document.activeElement).toBe(get('.update-confirm'));
  await act(async () => {
    get('#settings-tab-preferences')!.click();
    get('#settings-tab-about')!.click();
    first.click();
  });
  expect(get(restart)).toBeNull();
  await click(offer);
  await click('.settings-back-link');
  await edit('.composer-input', 'New private draft');
  await open();
  await about();
  expect(get(restart)).toBeNull();
  first.click();
  expect(host.install).not.toHaveBeenCalled();
  await click(offer);
  expect(get('.update-work')?.textContent).toContain('1 draft to review');
  expect(get<HTMLButtonElement>(restart)?.disabled).toBe(true);
  expect(get('.update-card')?.textContent).not.toContain('New private draft');
  await click('.update-confirm .button:not(.button-primary)');
  expect(document.activeElement).toBe(get(offer));
  await click('.settings-back-link');
  expect(get<HTMLTextAreaElement>('.composer-input')?.value).toBe('New private draft');
});

it('acknowledges this restart only, checks the version and never retries a failed download itself', async () => {
  await mount();
  await edit('.composer-input', 'Private draft');
  await open();
  await review();
  await click(restart);
  expect(host.install).not.toHaveBeenCalled();
  await click(checkbox);
  const first = get<HTMLButtonElement>(restart)!;
  expect(first.disabled).toBe(false);
  const held = new KeyboardEvent('keydown', { key: 'Enter', repeat: true, bubbles: true, cancelable: true });
  first.dispatchEvent(held);
  expect(held.defaultPrevented).toBe(true);
  await act(async () => { first.click(); first.click(); });
  expect(host.install).toHaveBeenCalledExactlyOnceWith({ expectedVersion: '3.0.8' });
  expect(get(offer)?.textContent).toContain('Try install again');
  expect(get('.update-card')?.textContent).toContain('Download interrupted');
  await click(offer);
  expect(get<HTMLInputElement>(checkbox)?.checked).toBe(false);
  await click(restart);
  expect(host.install).toHaveBeenCalledTimes(1);
  await click(checkbox);
  await click(restart);
  expect(host.install).toHaveBeenCalledTimes(2);
  expect(host.install).toHaveBeenNthCalledWith(2, { expectedVersion: '3.0.8' });
});

it('invalidates an acknowledged offer if a hidden turn finishes just before the click', async () => {
  await mount({ running_session_id: SESSION_ID_2, running_session_ids: [SESSION_ID_2] });
  await open();
  await review();
  expect(get('.update-work')?.textContent).toContain('1 active turn');
  await click(checkbox);
  await act(async () => {
    host.event!({ payload: { type: 'turn_finished', session_id: SESSION_ID_2, reason: 'completed', steps: 1 } });
    get(restart)!.click();
  });
  expect(host.install).not.toHaveBeenCalled();
  expect(get(restart)).toBeNull();
  expect(get('.update-caution')?.textContent).toContain('Your work changed');
});

it('catches a hidden terminal replacement even before the observer fires', async () => {
  await mount();
  await open();
  const panel = document.createElement('section');
  panel.className = 'terminal-panel';
  const panes = document.createElement('div');
  panes.className = 'terminal-panes';
  const pane = document.createElement('div');
  pane.dataset.terminalKey = '1';
  pane.dataset.status = 'running';
  panes.append(pane);
  const tabs = panes.cloneNode(true) as HTMLElement;
  tabs.className = 'terminal-tabs';
  panel.append(tabs, panes);
  container.append(panel);
  await review();
  expect(get('.update-work')?.textContent).toContain('1 live terminal');
  await click(checkbox);
  await act(async () => {
    pane.replaceWith(pane.cloneNode());
    get(restart)!.click();
  });
  expect(host.install).not.toHaveBeenCalled();
  expect(get(restart)).toBeNull();
  await click(offer);
  await act(async () => { panes.firstElementChild!.setAttribute('data-status', 'exited'); });
  expect(get(restart)).toBeNull();
  expect(get('.update-caution')?.textContent).toContain('Your work changed');
});

it('keeps the current queue edit and hidden rows intact without writing the unfinished text', async () => {
  expect(saveQueueStore({
    ['session:' + SESSION_ID]: [{ id: 'one', text: 'Queued content', createdAt: 1 }],
    ['session:' + SESSION_ID_2]: [{ id: 'two', text: 'Hidden content', createdAt: 2 }],
  })).toBe(true);
  await mount();
  await click('[title="Edit queued prompt"]');
  await edit('.followup-queue-edit-input', 'Unfinished replacement');
  await open();
  await review();
  expect(get('.update-work')?.textContent).toContain('2 queued messages');
  expect(get('.update-work')?.textContent).toContain('1 open queue edit');
  expect(get('.update-card')?.textContent).not.toMatch(/Queued content|Hidden content|Unfinished replacement/);
  expect(JSON.stringify(localStorage)).not.toContain('Unfinished replacement');
  await click('.settings-back-link');
  expect(get<HTMLTextAreaElement>('.followup-queue-edit-input')?.value).toBe('Unfinished replacement');
});

it('keeps the actual Review draft focused on Settings entry until the comment is resolved', async () => {
  await mount({ messages: [userMessage(MESSAGE_ID, 'Review changes')] });
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'r', shiftKey: true, ctrlKey: true, cancelable: true }));
  });
  await act(async () => { await vi.dynamicImportSettled(); });
  await click('[data-review-comment-button="new:1"]');
  const field = get<HTMLTextAreaElement>('[data-review-comment-input]')!;
  await edit('[data-review-comment-input]', 'Unpublished review');
  field.blur();
  await open();
  expect(get('#settings-tab-about')).toBeNull();
  expect(get('[data-review-comment-input]')).toBe(field);
  expect(field.value).toBe('Unpublished review');
  expect(document.activeElement).toBe(field);
  expect(container.textContent).toContain('Save or cancel the comment before opening Settings.');
  expect(JSON.stringify(localStorage)).not.toContain('Unpublished review');
  await click('[data-review-comment-action="cancel-composer"]');
  await click('[data-review-comment-button="new:1"]');
  expect(get<HTMLTextAreaElement>('[data-review-comment-input]')?.value).toBe('');
  await open();
  expect(get('#settings-tab-about')).not.toBeNull();
});

it('does not dismiss a typed local shell command or persist it when Settings is requested', async () => {
  await mount();
  const toggle = () => act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'x', ctrlKey: true, shiftKey: true, cancelable: true }));
  });
  await toggle();
  const selector = '.shell-composer textarea';
  await edit(selector, 'Unsent local command');
  await open();
  expect(get('#settings-tab-about')).toBeNull();
  expect(document.activeElement).toBe(get(selector));
  expect(get<HTMLTextAreaElement>(selector)?.value).toBe('Unsent local command');
  expect(JSON.stringify(localStorage)).not.toContain('Unsent local command');
  await edit(selector, '');
  await open();
  expect(get('#settings-tab-about')).not.toBeNull();
});

it('reviews a parked draft with counts only and resumes it explicitly on returning to Review', async () => {
  await mount({ messages: [userMessage(MESSAGE_ID, 'Changes')] });
  const digest = vi.spyOn(crypto.subtle, 'digest');
  try {
    const reviewDock = async () => {
      await act(async () => {
        window.dispatchEvent(new KeyboardEvent('keydown', { key: 'r', shiftKey: true, ctrlKey: true, cancelable: true }));
      });
      await act(async () => { await vi.dynamicImportSettled(); });
    };
    await reviewDock();
    await click('[data-review-comment-button="new:1"]');
    await edit('[data-review-comment-input]', 'Only in memory');
    await click('#dock-tab-inspector');
    expect(get('[data-review-comment-input]')).toBeNull();
    expect(get('.review-parked')).toBeNull();
    await open();
    await review();
    expect(get('.update-work')?.textContent).toContain('1 unfinished review comment');
    expect(container.textContent).not.toContain('Only in memory');
    expect(JSON.stringify(localStorage)).not.toContain('Only in memory');
    await click('.settings-back-link');
    if (get('#dock-tab-review')) await click('#dock-tab-review');
    else await reviewDock();
    await act(async () => { await Promise.all(digest.mock.results.map(result => result.value)); });
    expect(get('[data-review-comment-input]')).toBeNull();
    await click('[aria-label="Resume unfinished comment"]');
    expect(get<HTMLTextAreaElement>('[data-review-comment-input]')?.value).toBe('Only in memory');
    expect(document.activeElement).toBe(get('[data-review-comment-input]'));
    expect(host.install).not.toHaveBeenCalled();
  } finally {
    digest.mockRestore();
  }
});
