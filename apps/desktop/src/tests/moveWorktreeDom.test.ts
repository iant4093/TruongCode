// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import type { WorktreeCreateResult } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { MESSAGE_ID, session, snapshot, SESSION_ID, SESSION_ID_2, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const source = '/work/demo';
const destination = '/managed/fix';
const head = 'a'.repeat(40);
const commit = 'b'.repeat(40);
const creationId = 'aabbbbbb-1111-4111-8111-111111111119';
const branch = 'truongcode/fix';
const script = 'review this startup';
const startup = { status: 'failed' as const, exit_code: 1, output: 'private output', duration_ms: 5, truncated: false };
const worktree = { name: 'fix', path: destination, branch, head: commit, is_main: false, is_current: false,
  detached: false, prunable: false, locked: false };
const scroll = Element.prototype.scrollIntoView;
let root: Root;
let container: HTMLDivElement;
let listed: boolean;
let changed: boolean;
let failMove: boolean;
const create = vi.fn<() => Promise<WorktreeCreateResult>>();
const calls = (name: string) => invoke.mock.calls.filter(([cmd]) => cmd === name).map(([, args]) => args);
const composer = () => container.querySelector<HTMLTextAreaElement>('.composer-input')!;
const modal = () => document.querySelector<HTMLElement>('[data-testid="move-session-dialog"]')!;
const button = (id: string) => modal().querySelector<HTMLButtonElement>('[data-testid="' + id + '"]')!;
const click = async (id: string) => act(async () => button(id).click());

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  container = document.body.appendChild(document.createElement('div'));
  root = createRoot(container);
  listed = changed = failMove = false;
  const displayed = snapshot({
    sessions: [session(), session({ id: SESSION_ID_2, title: 'Other chat' })],
    messages: [userMessage(MESSAGE_ID, 'Private excerpt')],
  });
  create.mockReset().mockResolvedValue({ worktree, startup });
  invoke.mockReset().mockImplementation(async (cmd, args) => {
    switch (cmd) {
      case 'bootstrap': return displayed;
      case 'get_session_archives': return {};
      case 'get_home_overview': return { workspace_path: source, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'pending_questions': case 'pending_secret_requests': case 'list_projects': case 'list_empty_sessions':
        return [];
      case 'list_worktrees': return {
        repo_root: source, repo_name: 'demo', worktrees_dir: '/managed', branches: ['main', 'release'],
        creation: { id: creationId, head, startup: script, branches: [['main', head], ['release', commit]] },
        worktrees: [
          { ...worktree, name: 'demo', path: source, branch: 'main', head, is_current: true, is_main: true },
          ...(listed ? [worktree] : []),
        ],
      };
      case 'get_worktree_settings': return { config_path: source + '/opencode.toml', startup: script };
      case 'create_worktree': {
        const result = await create();
        listed = true;
        return result;
      }
      case 'move_session_targets': return {
        workspace_path: source, session_id: args.sessionId,
        groups: [{ project_path: source, project_name: 'demo', is_current: true, is_active: true,
          locations: [
            { name: 'earlier', path: '/another', kind: 'worktree', branch: 'earlier', is_current: false, is_active: false },
            ...(listed ? [{ name: 'fix', path: destination, kind: 'worktree', branch: changed ? 'other' : branch,
              is_current: false, is_active: false }] : []),
          ],
        }],
      };
      case 'prepare_session_move': return {
        session_id: args.sessionId, source, destination: args.workspacePath, workers: 0, snapshots: 3,
        title: 'Active chat', branch: listed ? branch : 'earlier',
        review_id: 'review-' + calls('prepare_session_move').length,
      };
      case 'discard_session_move': return;
      case 'move_session':
        if (failMove) throw Error('Destination busy');
        return { ...displayed, workspace_path: args.workspacePath };
      default: throw Error('Unexpected request ' + cmd);
    }
  });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = scroll;
  vi.unstubAllGlobals();
  localStorage.clear();
});

async function openMove(id = SESSION_ID) {
  await act(async () => root.render(createElement(App)));
  await act(async () => setFieldValue(composer(), 'Keep this draft', 15));
  await act(async () => {
    container.querySelector('.session-row[data-session-id="' + id + '"]')!
      .dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, button: 2 }));
  });
  await act(async () => document.querySelector<HTMLButtonElement>('[data-session-action="move"]')!.click());
}

async function begin() {
  await openMove();
  const previous = calls('list_worktrees').length;
  await click('move-worktree-new');
  expect(calls('list_worktrees')).toHaveLength(previous + 1);
  expect(calls('discard_session_move')).toEqual([{ reviewId: 'review-1' }]);
  await act(async () => {
    setFieldValue(modal().querySelector<HTMLInputElement>('#move-worktree-name')!, 'fix', 3);
    const select = modal().querySelector<HTMLSelectElement>('select')!;
    select.value = 'release';
    select.dispatchEvent(new Event('change', { bubbles: true }));
  });
  expect(modal().textContent).toContain(script);
  expect(modal().textContent).toContain(commit);
  expect(modal().textContent).toContain(destination);
  expect(modal().textContent).toContain('Uncommitted edits stay');
  expect(button('move-worktree-create').disabled).toBe(false);
  await click('move-worktree-create');
}

function stayed() {
  expect(composer().value).toBe('Keep this draft');
  for (const cmd of ['open_workspace', 'open_worktree', 'remove_worktree', 'send_prompt', 'set_worktree_settings']) {
    expect(calls(cmd)).toEqual([]);
  }
}

it('uses separate approvals for creation and moving, keeping the checkout on cancellation', async () => {
  await begin();
  expect(calls('create_worktree')).toEqual([{ expectedWorkspace: source, name: 'fix', base: 'release', creationId, commit }]);
  expect(calls('prepare_session_move').map(row => row.workspacePath)).toEqual(['/another', destination]);
  expect(calls('move_session')).toEqual([]);
  expect(modal().textContent).toContain('Startup script failed');
  expect(modal().textContent).not.toContain(startup.output);
  expect(modal().querySelectorAll('input[type=radio]')).toHaveLength(1);
  expect(button('move-session-confirm').dataset.targetPath).toBe(destination);
  await click('move-session-cancel');
  expect(calls('discard_session_move')).toContainEqual({ reviewId: 'review-2' });
  stayed();
});

it('keeps the exact checkout after a rejected move and requests a fresh approval before retry', async () => {
  failMove = true;
  await begin();
  await click('move-session-confirm');
  expect(modal().textContent).toContain('Destination busy');
  expect(modal().textContent).toContain(destination);
  expect(modal().textContent).toContain('Startup script failed');
  stayed();
  failMove = false;
  await click('move-session-confirm');
  expect(calls('move_session')).toEqual(['review-2', 'review-3'].map(reviewId =>
    ({ sessionId: SESSION_ID, workspacePath: destination, reviewId })));
  expect(calls('create_worktree')).toHaveLength(1);
  expect(modal()).toBeNull();
});

it('keeps a changed branch out of review even when another selectable destination is present', async () => {
  changed = true;
  await begin();
  expect(button('move-session-confirm').disabled).toBe(true);
  expect(modal().textContent).toContain('Could not verify the new checkout');
  expect(modal().textContent).toContain(destination);
  expect(calls('prepare_session_move')).toHaveLength(1);
  changed = false;
  await click('move-session-retry');
  expect(button('move-session-confirm').dataset.targetPath).toBe(destination);
  expect(calls('create_worktree')).toHaveLength(1);
  expect(calls('move_session')).toEqual([]);
  stayed();
});

it.each(['missing', 'wrong'])('does not retry a %s creation acknowledgment or reuse its receipt', async kind => {
  if (kind === 'missing') create.mockRejectedValueOnce(Error('Private output'));
  else create.mockResolvedValueOnce({ worktree: { ...worktree, path: '/another' }, startup });
  await begin();
  expect(modal().textContent).toContain('Could not confirm creation');
  expect(modal().textContent).not.toContain('Private output');
  expect(button('move-worktree-create').disabled).toBe(true);
  expect(calls('prepare_session_move')).toHaveLength(1);
  expect(calls('move_session')).toEqual([]);
  stayed();
});

it('offers only the existing target picker for a background chat', async () => {
  await openMove(SESSION_ID_2);
  expect(button('move-worktree-new')).toBeNull();
  expect(button('move-session-confirm').disabled).toBe(false);
  stayed();
});

const consent = () => modal().querySelector<HTMLInputElement>('.move-session-loss input')!;

async function editQuote() {
  await act(async () => root.render(createElement(App)));
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  await act(async () => {
    container.querySelector('.turn-bubble-text')!
      .dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    const action = getContextMenuRequest()?.sections.flatMap(group => group.items)
      .find(item => item.id === 'quote-message');
    hideContextMenu();
    await action!.onSelect();
  });
  await act(async () => container.querySelector<HTMLButtonElement>('.composer-quote-note')!.click());
  const note = container.querySelector<HTMLTextAreaElement>('.quote-comment-editor textarea')!;
  await act(async () => setFieldValue(note, 'Private comment', 7));
  note.setSelectionRange(1, 6, 'backward');
  return note;
}

it.each(['save', 'cancel'])('returns to an unfinished quote before %s and confirms only the count afterward', async action => {
  const note = await editQuote();
  await openMove();
  expect(calls('move_session_targets')).toEqual([]);
  expect(modal()).toBeNull();
  expect(document.activeElement).toBe(note);
  expect([note.value, note.selectionStart, note.selectionEnd, note.selectionDirection])
    .toEqual(['Private comment', 1, 6, 'backward']);
  const selector = action === 'save' ? '.button-primary' : '.button-quiet';
  await act(async () => container.querySelector<HTMLButtonElement>('.quote-comment-editor ' + selector)!.click());
  await openMove();
  expect(modal().textContent).toContain('1 unsent quote');
  expect(modal().textContent).not.toContain('Private');
  expect(button('move-session-confirm').disabled).toBe(true);
  expect(button('move-worktree-new').disabled).toBe(false);
  await click('move-session-cancel');
  expect(container.querySelector('.composer-quote')?.textContent).toContain('Private excerpt');
  expect(container.querySelector('.composer-quote')?.textContent?.includes('Private comment')).toBe(action === 'save');
  expect(calls('move_session')).toEqual([]);
  stayed();
});

it('does not clear or disclose a quote during creation or carry consent across a rejected move', async () => {
  await editQuote();
  await act(async () => container.querySelector<HTMLButtonElement>('.quote-comment-editor .button-primary')!.click());
  await begin();
  expect(modal().textContent).not.toContain('Private');
  expect(consent().checked).toBe(false);
  expect(button('move-session-confirm').disabled).toBe(true);
  await act(async () => consent().click());
  failMove = true;
  await click('move-session-confirm');
  expect(consent().checked).toBe(false);
  expect(button('move-session-confirm').disabled).toBe(true);
  expect(container.querySelector('.composer-quote')?.textContent).toContain('Private comment');
  stayed();
  failMove = false;
  await act(async () => consent().click());
  await click('move-session-confirm');
  expect(container.querySelector('.composer-quote')).toBeNull();
  expect(calls('move_session')).toHaveLength(2);
  for (const cmd of ['create_worktree', 'prepare_session_move', 'move_session']) {
    expect(JSON.stringify(calls(cmd))).not.toContain('Private');
  }
});

it('keeps an unrelated active quote edit intact while reviewing a background move', async () => {
  const note = await editQuote();
  await openMove(SESSION_ID_2);
  expect(consent()).toBeNull();
  expect(button('move-session-confirm').disabled).toBe(false);
  await click('move-session-cancel');
  expect(note.isConnected).toBe(true);
  expect(note.value).toBe('Private comment');
});
