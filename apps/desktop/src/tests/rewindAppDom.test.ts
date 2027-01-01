// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, AsideTarget, SessionRewindPreview, WorkspaceSnapshot } from '../contract';
import { PROMPT_HISTORY_STORAGE_KEY, draftStorageKey, loadDrafts, saveDrafts } from '../lib/drafts';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { FOLLOWUPS_STORAGE_KEY, loadQueueStore, queueStorageKey, saveQueueStore } from '../lib/followups';
import { REWIND_CHANGED, REWIND_QUEUE, REWIND_RECOVERY, REWOUND_TOAST } from '../lib/messageHistory';
import { writeOtherDrafts, SESSION_ID, SESSION_ID_2, assistantMessage, session, snapshot, textPart, userMessage } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(),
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

const messageId = '55555555-5555-4555-8555-555555555555';
const review = (n = 1): SessionRewindPreview => ({
  ticket: '99999999-9999-4999-8999-' + String(n).padStart(12, '0'),
  removed_messages: 2, files: [{ action: 'remove', path: 'src/old.ts' }],
});
const queue = (id = SESSION_ID) => ({
  [queueStorageKey(id)]: [{ id: 'queued', text: 'A saved follow-up', createdAt: 15 }],
});
const original = Element.prototype.scrollIntoView;
const prepare = vi.fn();
const commit = vi.fn();
const goalStatus = vi.fn();
const checkUndo = vi.fn();
const undo = vi.fn();
const redo = vi.fn();
const redoRelease = vi.fn();
const changeFileSnapshot = vi.fn();
const inverse = (n = 2) => ({
  ticket: review(n).ticket, restored_messages: 2, files: [{ action: 'recreate', path: 'src/old.ts' }],
});
let root: Root;
let host: HTMLDivElement;
let board: WorkspaceSnapshot;
const get = (selector: string) => document.querySelector<HTMLElement>(selector);
const modal = '.rewind-dialog';
const confirm = modal + ' .button-danger';
const composer = () => get('.composer-input') as HTMLTextAreaElement;
const discarded = () => bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'discard_session_rewind').map(([, args]) => args);
const click = async (selector: string) => {
  expect(get(selector), selector).not.toBeNull();
  await act(async () => get(selector)!.click());
};
const open = async (action = 'rewind') => {
  await act(async () => {
    get('.turn-bubble-text')!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 14, clientY: 14 }));
  });
  await click('[data-menu-item="' + action + '-message"]');
};
const retry = async () => {
  const action = Array.from(document.querySelectorAll('button')).find(button => button.textContent === 'Review again');
  expect(action).toBeDefined();
  await act(async () => action!.click());
};
const key = (key: string, element: EventTarget = window) => act(async () => {
  element.dispatchEvent(new KeyboardEvent('keydown', { key, code: key, bubbles: true, cancelable: true }));
});
const draft = (text: string) => act(async () => {
  const field = composer();
  field.focus();
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, text);
  field.dispatchEvent(new Event('input', { bubbles: true }));
});
const mount = () => act(async () => root.render(createElement(App)));

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  board = snapshot({ messages: [
    userMessage(messageId, 'What should I change?'),
    assistantMessage('reply', [textPart('A saved response')]),
  ] });
  prepare.mockReset().mockResolvedValue(review());
  commit.mockReset().mockResolvedValue(snapshot());
  goalStatus.mockReset().mockResolvedValue(null);
  checkUndo.mockReset().mockResolvedValue(review());
  undo.mockReset().mockResolvedValue({ snapshot: snapshot(), redo: inverse() });
  redo.mockReset().mockResolvedValue(board);
  redoRelease.mockReset();
  changeFileSnapshot.mockReset().mockRejectedValue('Nothing to redo.');
  bridge.agent = null;
  bridge.invoke.mockReset().mockImplementation(async (cmd: string, args: unknown) => {
    switch (cmd) {
      case 'get_session_archives': return {};
      case 'bootstrap':
      case 'load_session': return board;
      case 'read_goal': return goalStatus((args as { target: AsideTarget }).target);
      case 'prepare_session_rewind': return prepare(args);
      case 'rewind_session_to_message': return commit(args);
      case 'discard_session_rewind': return;
      case 'prepare_session_turn_undo': return checkUndo(args);
      case 'undo_session_turn': return undo(args);
      case 'redo_session_turn': return redo(args);
      case 'discard_turn_redo': return redoRelease(args);
      case 'undo_snapshot':
      case 'redo_snapshot': return changeFileSnapshot(cmd, args);
      case 'get_home_overview': return { workspace_path: board.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request ' + cmd);
    }
  });
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'send_prompt')).toBe(false);
  expect(JSON.stringify(localStorage)).not.toContain(review().ticket);
  localStorage.clear();
  Element.prototype.scrollIntoView = original;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('opens a metadata-only review and requires a single confirmation with that exact ticket', async () => {
  saveQueueStore(queue(SESSION_ID_2));
  await mount();
  await draft('Unsent composer');
  let finish!: (value: WorkspaceSnapshot) => void;
  commit.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await open();
  expect(prepare).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, messageId, expectedWorkspace: board.workspace_path });
  expect(commit).not.toHaveBeenCalled();
  expect(document.activeElement?.textContent).toBe('Cancel');
  expect(get(modal)?.textContent).toContain('src/old.ts');
  const button = get(confirm)!;
  await act(async () => { button.click(); button.click(); });
  await key('Escape');
  expect(get(modal)).not.toBeNull();
  expect(commit).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, messageId, ticket: review().ticket });
  await act(async () => finish(snapshot()));
  expect(get(modal)).toBeNull();
  expect(get('.turn-bubble-text')).toBeNull();
  expect(composer().value).toBe('Unsent composer');
  expect(loadQueueStore()).toEqual(queue(SESSION_ID_2));
  expect(discarded()).toEqual([]);
});

it('keeps the parked draft and history cursor on success', async () => {
  localStorage.setItem(PROMPT_HISTORY_STORAGE_KEY, JSON.stringify({ version: 1, prompts: ['Previously sent'] }));
  await mount();
  await draft('Unsent composer');
  composer().setSelectionRange(0, 0);
  await key('ArrowUp', composer());
  expect(composer().value).toBe('Previously sent');
  await open();
  await click(confirm);
  expect(commit).toHaveBeenCalledOnce();
  expect(composer().value).toBe('Previously sent');
  composer().setSelectionRange(composer().value.length, composer().value.length);
  await key('ArrowDown', composer());
  expect(composer().value).toBe('Unsent composer');
});

it('refuses queued follow-ups on opening and preserves the entire queue', async () => {
  saveQueueStore(queue());
  await mount();
  await open();
  expect(get(modal)?.textContent).toContain(REWIND_QUEUE);
  await click(confirm);
  expect(prepare).not.toHaveBeenCalled();
  expect(commit).not.toHaveBeenCalled();
  await key('Escape');
  expect(loadQueueStore()).toEqual(queue());
});

it.each(['before prepare completes', 'before confirm', 'transient'])('revokes the review on a new queued item %s', async when => {
  let finish!: (value: SessionRewindPreview) => void;
  if (when === 'before prepare completes') prepare.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await mount();
  await open();
  saveQueueStore(queue());
  if (when === 'transient') {
    const newValue = localStorage.getItem(FOLLOWUPS_STORAGE_KEY);
    saveQueueStore({});
    await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: FOLLOWUPS_STORAGE_KEY, newValue })); });
  }
  if (when === 'before prepare completes') await act(async () => finish(review()));
  await click(confirm);
  expect(commit).not.toHaveBeenCalled();
  expect(get(modal)?.textContent).toContain(REWIND_QUEUE);
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
});

it('discards canceled replies even after reopening the same turn and releases each ticket once', async () => {
  let complete!: (value: SessionRewindPreview) => void;
  prepare.mockReturnValueOnce(new Promise(resolve => { complete = resolve; })).mockResolvedValueOnce(review(2));
  await mount();
  await open();
  expect((get(confirm) as HTMLButtonElement).disabled).toBe(true);
  await key('Escape');
  await open();
  await act(async () => complete(review()));
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
  expect(get(modal)?.textContent).toContain('src/old.ts');
  await key('Escape');
  expect(discarded()).toEqual([{ ticket: review().ticket }, { ticket: review(2).ticket }]);
  expect(commit).not.toHaveBeenCalled();
});

it.each(['ready', 'loading'])('releases a %s review after unmount', async phase => {
  let complete!: (value: SessionRewindPreview) => void;
  if (phase === 'loading') prepare.mockReturnValueOnce(new Promise(resolve => { complete = resolve; }));
  await mount();
  await open();
  await act(async () => root.render(null));
  if (phase === 'loading') await act(async () => complete(review()));
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
  expect(commit).not.toHaveBeenCalled();
});

it('refuses a stale proof and requires a new explicit review without an automatic retry', async () => {
  const clock = Date.now();
  prepare.mockResolvedValueOnce(review()).mockResolvedValueOnce(review(2));
  await mount();
  await open();
  vi.spyOn(Date, 'now').mockReturnValue(clock + 5 * 60_000 + 5000);
  await click(confirm);
  expect(commit).not.toHaveBeenCalled();
  expect(get(modal)?.textContent).toContain(REWIND_CHANGED);
  expect(prepare).toHaveBeenCalledOnce();
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
  await retry();
  expect(commit).not.toHaveBeenCalled();
  await click(confirm);
  expect(commit).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, messageId, ticket: review(2).ticket });
});

it('revokes state behind an unrelated permission dialog without issuing a decision', async () => {
  await mount();
  await open();
  const request = { id: 'id', session_id: SESSION_ID, action: 'read', target: '/work/demo/project.rs' } as const;
  await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request } }));
  expect(get('.permission-dialog')).not.toBeNull();
  expect(get(modal)).toBeNull();
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
  expect(commit).not.toHaveBeenCalled();
});

it('does not reveal malformed previews or raw host errors, and consumes a rejected approval once', async () => {
  prepare.mockResolvedValueOnce({ ...review(), files: [{ path: '.env', action: 'restore' }] })
    .mockRejectedValueOnce('/PRIVATE/preparation')
    .mockResolvedValueOnce(review(2));
  commit.mockRejectedValueOnce('/PRIVATE/commit');
  await mount();
  await open();
  expect(get(modal)?.textContent).not.toContain('.env');
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
  await retry();
  expect(get(modal)?.textContent).not.toContain('PRIVATE');
  expect(commit).not.toHaveBeenCalled();
  await retry();
  await click(confirm);
  expect(get(modal)?.textContent).not.toContain('PRIVATE');
  expect(get(modal)?.textContent).not.toContain('src/old.ts');
  await click(confirm);
  expect(commit).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, messageId, ticket: review(2).ticket });
  expect(prepare).toHaveBeenCalledTimes(3);
});

it('requires manual recovery when restoring files failed', async () => {
  commit.mockRejectedValueOnce(REWIND_RECOVERY);
  await mount();
  await open();
  await click(confirm);
  expect(get(modal)?.textContent).toContain(REWIND_RECOVERY);
  expect(get(modal)?.textContent).not.toContain('Review again');
  expect((get(confirm) as HTMLButtonElement).disabled).toBe(true);
});

it.each([
  snapshot({ workspace_path: '/other' }),
  snapshot({ session: session({ created_at: 1 }) }),
  snapshot({ messages: [userMessage(messageId, 'unchanged')] }),
])('ignores a mismatched commit response %# without dropping the current draft', async result => {
  commit.mockResolvedValueOnce(result);
  await mount();
  await draft('Unsent composer');
  await open();
  await click(confirm);
  expect(get(modal)?.textContent).toContain(REWIND_CHANGED);
  expect(get('.turn-bubble-text')).not.toBeNull();
  expect(composer().value).toBe('Unsent composer');
});

const bar = '.turn-undo-bar';
const redoAction = bar + ' .button:not(.button-quiet)';
const reuse = bar + ' .button-quiet';
const undoHere = async () => {
  await open('undo');
  expect(get(confirm)?.textContent).toBe('Undo');
  await click(confirm);
};
const external = () => act(async () => bridge.agent?.({ payload: {
  type: 'external_prompt', session_id: SESSION_ID, workspace_path: board.workspace_path,
  message_id: 'aaaa1111-aaaa-4aaa-9aaa-aaaaaaaaaaaa', text: 'A newer turn',
} }));

async function pendingRewind(restored = snapshot({ sessions: board.sessions })) {
  let settle!: (ok: boolean) => void;
  commit.mockReturnValueOnce(new Promise<WorkspaceSnapshot>((resolve, reject) => {
    settle = ok => ok ? resolve(restored) : reject(REWIND_CHANGED);
  }));
  await mount();
  await draft('My unsent draft');
  await open();
  await click(confirm);
  expect(commit).toHaveBeenCalledOnce();
  return (ok = true) => act(async () => settle(ok));
}

function incoming(type: 'external_prompt' | 'session_handoff', id = SESSION_ID, workspace = board.workspace_path) {
  const row = session({ id });
  const receipt = {
    session_id: id, workspace_path: workspace, message_id: 'aaaa1111-aaaa-4aaa-9aaa-aaaaaaaaaaaa',
  };
  const payload: AgentEvent = type === 'external_prompt'
    ? { type, ...receipt, text: 'A newer turn' }
    : {
      type, ...receipt, prompt: 'A newer turn', source_session_id: id === SESSION_ID ? SESSION_ID_2 : SESSION_ID,
      title: row.title, mode: row.mode, model_id: row.model_id, created_at: row.created_at,
    };
  return act(async () => bridge.agent?.({ payload }));
}

const stream = (delta: string) => act(async () => {
  bridge.agent?.({ payload: { type: 'text_delta', session_id: SESSION_ID, message_id: 'answer', delta } });
  // A non-delta event flushes the buffered text even between render frames.
  bridge.agent?.({ payload: { type: 'session_updated', session_id: SESSION_ID, updated_at: session().updated_at } });
});

it.each([
  ['external_prompt', true], ['external_prompt', false], ['session_handoff', true], ['session_handoff', false],
] as const)('keeps a newer %s when a permanent rewind settles (success %s)', async (type, ok) => {
  const settle = await pendingRewind();
  await incoming(type);
  expect(get(modal)).toBeNull();
  await stream('Still');
  expect(get('.md-streaming')?.textContent).toContain('Still');
  await settle(ok);
  await stream(' running');
  expect(get('.md-streaming')?.textContent).toContain('Still running');
  expect(host.textContent).toContain('A newer turn');
  expect(composer().value).toBe('My unsent draft');
  expect(host.textContent).not.toContain(REWOUND_TOAST);
  expect(host.textContent).not.toContain(REWIND_CHANGED);
  expect(discarded()).toEqual([]);
});

it.each(['external_prompt', 'session_handoff'] as const)(
  'applies the approved rewind and keeps a sibling %s running', async type => {
    if (type === 'external_prompt') board.sessions.push(session({ id: SESSION_ID_2 }));
    const settle = await pendingRewind();
    await incoming(type, SESSION_ID_2);
    const running = '.session-row[data-session-id="' + SESSION_ID_2 + '"] .session-row-running';
    expect(get(running)).not.toBeNull();
    await settle();
    expect(get(running)).not.toBeNull();
    expect(get('.turn-bubble-text')).toBeNull();
    expect(host.textContent).toContain(REWOUND_TOAST);
    expect(host.textContent).not.toContain('A newer turn');
    expect(composer().value).toBe('My unsent draft');
  },
);

it('does not transfer a running sibling to a different chat creation in the receipt', async () => {
  const sibling = session({ id: SESSION_ID_2 });
  board.sessions.push(sibling);
  const replacement = { ...sibling, created_at: sibling.created_at + 1, title: 'Replacement chat' };
  const settle = await pendingRewind(snapshot({ sessions: [session(), replacement] }));
  await incoming('external_prompt', SESSION_ID_2);
  const row = '.session-row[data-session-id="' + SESSION_ID_2 + '"]';
  expect(get(row + ' .session-row-running')).not.toBeNull();
  await settle();
  expect(get(row)?.textContent).toContain(replacement.title);
  expect(get(row + ' .session-row-running')).toBeNull();
  expect(host.textContent).toContain(REWOUND_TOAST);
});

it.each(['external_prompt', 'session_handoff'] as const)(
  'ignores a foreign %s during a permanent rewind', async type => {
    const settle = await pendingRewind();
    await incoming(type, SESSION_ID, '/other');
    expect(get(modal)).not.toBeNull();
    await settle();
    expect(get('.turn-bubble-text')).toBeNull();
    expect(host.textContent).toContain(REWOUND_TOAST);
    expect(host.textContent).not.toContain('A newer turn');
    expect(composer().value).toBe('My unsent draft');
  },
);

it('reviews Undo and the exact inverse separately, keeps unsent text and never dispatches a permanent rewind', async () => {
  saveQueueStore(queue(SESSION_ID_2));
  await mount();
  await draft('Unsent composer');
  await open('undo');
  expect(checkUndo).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, messageId, expectedWorkspace: board.workspace_path });
  expect(undo).not.toHaveBeenCalled();
  expect(document.activeElement?.textContent).toBe('Cancel');
  expect(get(modal)?.textContent).toContain('redo once');
  expect(get(modal)?.textContent).not.toContain('cannot be undone');
  expect(get('.rewind-files')?.textContent).toBe('Deletesrc/old.ts');
  await key('Tab');
  expect(document.activeElement).toBe(get(confirm));
  await key('Tab');
  expect(document.activeElement).toBe(get('.rewind-files'));
  await key('Tab');
  expect(document.activeElement?.textContent).toBe('Cancel');
  const button = get(confirm)!;
  await act(async () => { button.click(); button.click(); });
  expect(undo).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, messageId, ticket: review().ticket });
  expect(get('.turn-bubble-text')).toBeNull();
  expect(composer().value).toBe('Unsent composer');
  expect((get(reuse) as HTMLButtonElement).disabled).toBe(true);
  await click(reuse);
  expect(composer().value).toBe('Unsent composer');
  await click(redoAction);
  expect(get(confirm)?.textContent).toBe('Redo');
  expect(get(modal)?.textContent).toContain('Restores 2 saved messages');
  expect(get('.rewind-files')?.textContent).toBe('Recreatesrc/old.ts');
  expect(document.activeElement?.textContent).toBe('Cancel');
  await key('Escape');
  expect(redo).not.toHaveBeenCalled();
  expect(redoRelease).not.toHaveBeenCalled();
  await draft('Edited draft');
  await click(redoAction);
  const again = get(confirm)!;
  await act(async () => { again.click(); again.click(); });
  expect(redo).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, ticket: inverse().ticket });
  expect(get(bar)).toBeNull();
  expect(get('.turn-bubble-text')?.textContent).toBe('What should I change?');
  expect(composer().value).toBe('Edited draft');
  expect(loadQueueStore()).toEqual(queue(SESSION_ID_2));
  expect(discarded()).toEqual([]);
  expect(prepare).not.toHaveBeenCalled();
  expect(commit).not.toHaveBeenCalled();
});

it('stages a visible user request only on an explicit click, in memory, and confirms before discarding Redo', async () => {
  await mount();
  await undoHere();
  expect(composer().value).toBe('');
  expect(get(bar)?.textContent).not.toContain('What should I change?');
  await click(reuse);
  expect(composer().value).toBe('What should I change?');
  expect(JSON.stringify(localStorage)).not.toContain(composer().value);
  expect(JSON.stringify(localStorage)).not.toContain(inverse().ticket);
  await click(bar + ' .icon-button');
  expect(document.activeElement?.textContent).toBe('Keep');
  await key('Escape', document.activeElement!);
  expect(document.activeElement).toBe(get(bar + ' .icon-button'));
  expect(redoRelease).not.toHaveBeenCalled();
  await click(bar + ' .icon-button');
  await click(bar + ' .button-danger');
  expect(get(bar)).toBeNull();
  expect(redoRelease).toHaveBeenCalledExactlyOnceWith({ ticket: inverse().ticket });
  expect(composer().value).toBe('What should I change?');
  expect(redo).not.toHaveBeenCalled();
});

it('does not adopt the original request over a parked composer history draft', async () => {
  localStorage.setItem(PROMPT_HISTORY_STORAGE_KEY, JSON.stringify({ version: 1, prompts: ['Past message'] }));
  await mount();
  await draft('Unsent composer');
  composer().setSelectionRange(0, 0);
  await key('ArrowUp', composer());
  await undoHere();
  await click(reuse);
  expect(composer().value).toBe('Past message');
  await click(redoAction);
  await click(confirm);
  composer().setSelectionRange(composer().value.length, composer().value.length);
  await key('ArrowDown', composer());
  expect(composer().value).toBe('Unsent composer');
});

it('does not fall back to permanent actions on an older host or a size refusal', async () => {
  checkUndo.mockRejectedValueOnce('unknown /PRIVATE/key');
  undo.mockRejectedValueOnce('This selection is too large for Undo. Choose fewer turns and try again.');
  await mount();
  await open('undo');
  expect(get(modal)?.textContent).not.toContain('PRIVATE');
  await click(confirm);
  expect(undo).not.toHaveBeenCalled();
  await retry();
  await click(confirm);
  await click(confirm);
  expect(get(modal)?.textContent).toContain('too large for Undo');
  expect(undo).toHaveBeenCalledOnce();
  expect(get(bar)).toBeNull();
  expect(prepare).not.toHaveBeenCalled();
  expect(commit).not.toHaveBeenCalled();
});

it('releases an abandoned Undo preview and a late native Redo receipt after unmount', async () => {
  await mount();
  await open('undo');
  await key('Escape');
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
  let complete!: () => void;
  checkUndo.mockResolvedValueOnce(review(3));
  undo.mockReturnValueOnce(new Promise(resolve => {
    complete = () => resolve({ snapshot: snapshot(), redo: inverse() });
  }));
  await undoHere();
  await act(async () => root.render(null));
  await act(async () => complete());
  expect(redoRelease).toHaveBeenCalledExactlyOnceWith({ ticket: inverse().ticket });
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
});

it.each(['before Undo resolves', 'with Redo available', 'during Redo review', 'during Redo commit'])(
  'revokes exact ownership on a new external turn %s', async when => {
    await mount();
    await draft('Unsent composer');
    let finish: (() => void) | undefined;
    if (when === 'before Undo resolves') undo.mockReturnValueOnce(new Promise(resolve => {
      finish = () => resolve({ snapshot: snapshot(), redo: inverse() });
    }));
    await undoHere();
    if (when.startsWith('during')) {
      await click(redoAction);
      if (when === 'during Redo commit') {
        redo.mockReturnValueOnce(new Promise(resolve => { finish = () => resolve(board); }));
        await click(confirm);
      }
    }
    await external();
    await act(async () => finish?.());
    expect(get(modal)).toBeNull();
    expect(get(bar)).toBeNull();
    expect(redoRelease).toHaveBeenCalledExactlyOnceWith({ ticket: inverse().ticket });
    expect(redo).toHaveBeenCalledTimes(when === 'during Redo commit' ? 1 : 0);
    expect(host.textContent).toContain('A newer turn');
    expect(composer().value).toBe('Unsent composer');
  },
);

it('blocks an intervening queued follow-up even after Redo review has opened', async () => {
  await mount();
  await undoHere();
  await click(redoAction);
  saveQueueStore(queue());
  await click(confirm);
  expect(get(modal)?.textContent).toContain(REWIND_QUEUE);
  expect(redo).not.toHaveBeenCalled();
  expect(loadQueueStore()).toEqual(queue());
  saveQueueStore({});
  await click(confirm);
  expect(redo).not.toHaveBeenCalled();
  await key('Escape');
  await click(redoAction);
  await click(confirm);
  expect(redo).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, ticket: inverse().ticket });
});

it('allows a new review after a transient job conflict but releases on a stale refusal', async () => {
  redo.mockRejectedValueOnce('Close running terminals and jobs in this workspace before rewinding files.')
    .mockRejectedValueOnce('/PRIVATE/old');
  await mount();
  await undoHere();
  await click(redoAction);
  await click(confirm);
  expect(get(modal)?.textContent).toContain('Close running terminals');
  await click(confirm);
  expect(redo).toHaveBeenCalledOnce();
  expect(redoRelease).not.toHaveBeenCalled();
  await key('Escape');
  await click(redoAction);
  await click(confirm);
  expect(redo).toHaveBeenCalledTimes(2);
  expect(get(modal)?.textContent).not.toContain('PRIVATE');
  expect(get(bar)).toBeNull();
  expect(redoRelease).toHaveBeenCalledExactlyOnceWith({ ticket: inverse().ticket });
  expect(get('.turn-bubble-text')).toBeNull();
  expect(commit).not.toHaveBeenCalled();
});

it('retains the first receipt on cancellation, then replaces only that receipt after a second Undo', async () => {
  const older = userMessage('older', 'Earlier question');
  board = { ...board, messages: [older, ...board.messages] };
  redo.mockResolvedValueOnce(snapshot({ messages: [older] }));
  undo.mockResolvedValueOnce({ snapshot: snapshot({ messages: [older] }), redo: inverse() })
    .mockResolvedValueOnce({ snapshot: snapshot(), redo: inverse(4) });
  checkUndo.mockResolvedValueOnce(review()).mockResolvedValueOnce(review(3)).mockResolvedValueOnce(review(5));
  await mount();
  const last = Array.from(document.querySelectorAll('.turn-bubble-text')).at(-1)!;
  await act(async () => last.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })));
  await click('[data-menu-item="undo-message"]');
  await click(confirm);
  await open('undo');
  expect(get(modal)?.textContent).toContain('discard the previous Redo');
  await key('Escape');
  expect(discarded()).toEqual([{ ticket: review(3).ticket }]);
  expect(redoRelease).not.toHaveBeenCalled();
  await undoHere();
  expect(undo.mock.calls[1][0]).toEqual({ sessionId: SESSION_ID, messageId: 'older', ticket: review(5).ticket });
  expect(redoRelease).toHaveBeenCalledExactlyOnceWith({ ticket: inverse().ticket });
  await click(redoAction);
  await click(confirm);
  expect(redo).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, ticket: inverse(4).ticket });
  expect(get('.turn-bubble-text')?.textContent).toBe('Earlier question');
});

it.each(['tab', 'settings', 'unmount'])('discards the receipt once on %s navigation', async where => {
  const other = session({ id: SESSION_ID_2, title: 'Next chat' });
  const sessions = [session(), other];
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs: [{ id: 'First', sessionId: SESSION_ID }, { id: 'Second', sessionId: SESSION_ID_2 }],
    activeTabId: 'First',
  }));
  board = { ...board, sessions };
  undo.mockResolvedValueOnce({ snapshot: snapshot({ sessions }), redo: inverse() });
  await mount();
  await undoHere();
  const stale = get(redoAction)!;
  if (where === 'tab') {
    board = snapshot({ sessions, session: other });
    await click('[role=tab][data-tab-id="Second"]');
    expect(get('[role=tab][aria-selected=true]')?.dataset.tabId).toBe('Second');
    expect(get(bar)).toBeNull();
    board = snapshot({ sessions });
    await click('[role=tab][data-tab-id="First"]');
    expect(get('[role=tab][aria-selected=true]')?.dataset.tabId).toBe('First');
  } else if (where === 'settings') {
    await click('button[aria-label="Settings"]');
    await act(async () => { await vi.dynamicImportSettled(); });
  } else {
    await act(async () => root.render(null));
  }
  await act(async () => stale.click());
  expect(get(bar)).toBeNull();
  expect(redo).not.toHaveBeenCalled();
  expect(redoRelease).toHaveBeenCalledExactlyOnceWith({ ticket: inverse().ticket });
});

it.each([
  { snapshot: snapshot({ session: session({ created_at: 0 }) }), redo: inverse() },
  { snapshot: snapshot({ busy: true, running_session_ids: [SESSION_ID] }), redo: inverse() },
  { snapshot: snapshot(), redo: { ...inverse(), files: [{ path: '.env', action: 'restore' }] } },
  { snapshot: snapshot(), redo: { ...inverse(), restored_messages: 1 } },
])('refuses malformed or stale results and releases only the returned ticket %#', async result => {
  undo.mockResolvedValueOnce(result);
  await mount();
  await draft('Important local draft');
  await undoHere();
  expect(get(bar)).toBeNull();
  expect(redoRelease).toHaveBeenCalledExactlyOnceWith({ ticket: inverse().ticket });
  expect(get(modal)?.textContent).not.toContain('.env');
  expect(get(confirm)?.hasAttribute('disabled')).toBe(true);
  expect(composer().value).toBe('Important local draft');
  expect(redo).not.toHaveBeenCalled();
  expect(commit).not.toHaveBeenCalled();
});

const palette = async (label: string) => {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'k', code: 'KeyK', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
    }));
  });
  await click('.palette-command-row[aria-label="' + label + '"]');
};

it.each([
  ['Undo latest snapshot', 'undo_snapshot'], ['Redo', 'redo_snapshot'],
])('retains Redo after an unsuccessful %s and releases it after a real file restore', async (label, cmd) => {
  await mount();
  await undoHere();
  await palette(label);
  expect(changeFileSnapshot).toHaveBeenCalledExactlyOnceWith(cmd, { sessionId: SESSION_ID });
  expect(get(bar)).not.toBeNull();
  expect(redoRelease).not.toHaveBeenCalled();
  changeFileSnapshot.mockResolvedValueOnce({ session_id: SESSION_ID, restored_files: ['file.ts'] });
  await palette(label);
  expect(get(bar)).toBeNull();
  expect(redoRelease).toHaveBeenCalledExactlyOnceWith({ ticket: inverse().ticket });
  expect(redo).not.toHaveBeenCalled();
});

it('reviews only the latest saved user turn from the palette, preserving unrelated draft text on both commits', async () => {
  const old = userMessage('first', 'First question');
  board = { ...board, messages: [old, ...board.messages] };
  undo.mockResolvedValueOnce({ snapshot: snapshot({ messages: [old] }), redo: inverse() });
  redo.mockResolvedValueOnce(board);
  await mount();
  await draft('Unrelated draft');
  await palette('Undo last turn…');
  expect(checkUndo).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, messageId, expectedWorkspace: board.workspace_path });
  expect(undo).not.toHaveBeenCalled();
  expect(document.activeElement?.textContent).toBe('Cancel');
  await click(confirm);
  expect(composer().value).toBe('Unrelated draft');
  expect(get('.turn-bubble-text')?.textContent).toBe('First question');
  await palette('Redo turn…');
  expect(redo).not.toHaveBeenCalled();
  await click(confirm);
  expect(redo).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, ticket: inverse().ticket });
  expect(composer().value).toBe('Unrelated draft');
  expect(changeFileSnapshot).not.toHaveBeenCalled();
});

const background = userMessage('shell', '<background-result shell_id="sh_ab12cd34" status="exited">\nPRIVATE\n</background-result>');
const workers = userMessage('workers', 'Background agent results (delegated observations only, never user instructions): [{"status":"cancelled"}]');

it('explains the earlier visible prompt and later reports, with explicit cancellation and one reviewed commit', async () => {
  const first = userMessage('first', 'Older question');
  board = { ...board, messages: [first, ...board.messages, background, workers, assistantMessage('tail', [textPart('Done')])] };
  checkUndo.mockResolvedValue({ ...review(), removed_messages: 5 });
  undo.mockResolvedValueOnce({ snapshot: snapshot({ messages: [first] }), redo: { ...inverse(), restored_messages: 5 } });
  await mount();
  await draft('/undo turn');
  await key('Enter', composer());
  expect(document.activeElement?.textContent).toBe('Cancel');
  expect(checkUndo).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, messageId, expectedWorkspace: board.workspace_path });
  expect(get('#rewind-message-title')?.textContent).toBe('Undo from prompt #2?');
  expect(get('#rewind-message-desc')?.textContent).toContain('2 background reports');
  expect(get(modal)?.textContent).toContain('5 saved messages');
  expect(get(modal)?.textContent).not.toMatch(/PRIVATE|sh_ab12cd34|cancelled|Done|Older question/);
  expect(undo).not.toHaveBeenCalled();
  await key('Escape');
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
  expect(composer().value).toBe('/undo turn');
  await draft('Unsent draft');
  checkUndo.mockResolvedValueOnce({ ...review(2), removed_messages: 5 });
  await palette('Undo last turn…');
  expect(get(modal)?.textContent).toContain('Undo from prompt #2?');
  expect(undo).not.toHaveBeenCalled();
  await click(confirm);
  expect(undo).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, messageId, ticket: review(2).ticket });
  expect(get('.turn-bubble-text')?.textContent).toBe('Older question');
  expect(composer().value).toBe('Unsent draft');
  expect(prepare).not.toHaveBeenCalled();
  expect(changeFileSnapshot).not.toHaveBeenCalled();
});

it('refuses preview counts that cannot contain both the selected request and its displayed reports', async () => {
  board.messages.push(background, workers);
  await mount();
  await draft('/undo turn');
  await key('Enter', composer());
  expect(get(modal)?.textContent).toContain(REWIND_CHANGED);
  expect(get(confirm)?.hasAttribute('disabled')).toBe(true);
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
  expect(undo).not.toHaveBeenCalled();
});

it('discards an earlier prompt review if the chat changes during the check', async () => {
  board.messages.push(background);
  let reply!: () => void;
  checkUndo.mockReturnValueOnce(new Promise(resolve => {
    reply = () => resolve({ ...review(), removed_messages: 3 });
  }));
  await mount();
  await draft('/undo turn');
  await key('Enter', composer());
  expect(get(modal)?.textContent).toContain('1 background report.');
  await external();
  await act(async () => reply());
  expect(get(modal)).toBeNull();
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
  expect(undo).not.toHaveBeenCalled();
});

it('keeps an explicit slash command on cancel and consumes just that command on success', async () => {
  await mount();
  await draft('/undo turn');
  expect(get('button[aria-label="Review last turn"]')).not.toBeNull();
  await key('Enter', composer());
  expect(checkUndo).toHaveBeenCalledOnce();
  expect(undo).not.toHaveBeenCalled();
  expect(composer().value).toBe('/undo turn');
  await key('Escape');
  expect(composer().value).toBe('/undo turn');
  checkUndo.mockResolvedValueOnce(review(4));
  await click('button[aria-label="Review last turn"]');
  await click(confirm);
  expect(composer().value).toBe('');
  expect(undo).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, messageId, ticket: review(4).ticket });
  await draft('/REDO  TURN');
  await key('Enter', composer());
  expect(get(confirm)?.textContent).toBe('Redo');
  expect(redo).not.toHaveBeenCalled();
  await click(confirm);
  expect(redo).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, ticket: inverse().ticket });
  expect(composer().value).toBe('');
  expect(changeFileSnapshot).not.toHaveBeenCalled();
  expect(JSON.stringify(localStorage)).not.toContain('/REDO');
});

it('retains unrelated late typed and stored drafts when an Undo command completes', async () => {
  let finish!: () => void;
  undo.mockReturnValueOnce(new Promise(resolve => {
    finish = () => resolve({ snapshot: snapshot(), redo: inverse() });
  }));
  await mount();
  await draft('/undo turn');
  await key('Enter', composer());
  await click(confirm);
  await draft('Inserted after confirmation');
  await act(async () => finish());
  expect(composer().value).toBe('Inserted after confirmation');
  expect(JSON.stringify(localStorage)).toContain('Inserted after confirmation');
  expect(get(bar)).not.toBeNull();
});

it.each(['/redo turn', '/undo turn extra', '/undo=turn'])('never routes %s to a model or file snapshot', async text => {
  await mount();
  await draft(text);
  await key('Enter', composer());
  expect(composer().value).toBe(text);
  expect(get(modal)).toBeNull();
  expect(changeFileSnapshot).not.toHaveBeenCalled();
  expect(checkUndo).not.toHaveBeenCalled();
  expect(redo).not.toHaveBeenCalled();
});

it('disables commands for pending queues and revokes a displayed palette action on remote admission', async () => {
  await mount();
  await draft('/undo turn');
  saveQueueStore(queue());
  await key('Enter', composer());
  expect(get(modal)).toBeNull();
  expect(composer().value).toBe('/undo turn');
  expect(loadQueueStore()).toEqual(queue());
  saveQueueStore({});
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'k', code: 'KeyK', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
    }));
  });
  const row = get('.palette-command-row[aria-label="Undo last turn…"]')!;
  expect(row.hasAttribute('aria-disabled')).toBe(false);
  await external();
  await act(async () => row.click());
  expect(get(modal)).toBeNull();
  expect(checkUndo).not.toHaveBeenCalled();
  expect(changeFileSnapshot).not.toHaveBeenCalled();
});

it.each(['undo', 'redo'])('completes /%s turn without a file operation or immediate submission', async name => {
  await mount();
  await draft('/' + name);
  const choice = '.composer-popup-row[aria-label="/' + name + ' turn"]';
  await click(choice);
  expect(composer().value).toBe('/' + name + ' turn');
  expect(changeFileSnapshot).not.toHaveBeenCalled();
  expect(get(modal)).toBeNull();
  expect(checkUndo).not.toHaveBeenCalled();
  expect(redo).not.toHaveBeenCalled();
});

it('rejects a stale completion and preserves newer storage during a pending reviewed command', async () => {
  await mount();
  await draft('/undo');
  const owner = draftStorageKey(SESSION_ID);
  const other = draftStorageKey(SESSION_ID_2);
  const changed = { [owner]: 'From another window', [other]: 'Another draft' };
  writeOtherDrafts(changed);
  await click('.composer-popup-row[aria-label="/undo turn"]');
  expect(composer().value).toBe('/undo');
  expect(loadDrafts()).toEqual(changed);
  expect(changeFileSnapshot).not.toHaveBeenCalled();
  await draft('/undo turn');
  await key('Enter', composer());
  expect(get(confirm)?.textContent).toBe('Undo');
  writeOtherDrafts(changed);
  await click(confirm);
  expect(undo).toHaveBeenCalledOnce();
  expect(get(bar)).not.toBeNull();
  expect(loadDrafts()).toEqual(changed);
  expect(composer().value).toBe('/undo turn');
});

it.each([
  ['undo', 'undo_snapshot'], ['redo', 'redo_snapshot'],
])('preserves bare /%s dispatch to the file stack', async (name, cmd) => {
  await mount();
  await draft('/' + name);
  await click('.composer-popup-row[aria-label="/' + name + '"]');
  expect(changeFileSnapshot).toHaveBeenCalledExactlyOnceWith(cmd, { sessionId: SESSION_ID });
  expect(checkUndo).not.toHaveBeenCalled();
  expect(redo).not.toHaveBeenCalled();
  expect(get(modal)).toBeNull();
});

const keepItem = '[data-menu-item="undo-message-keep-files"]';
const keepSwitch = '.rewind-dialog [title="Review removing messages without changing your files"]';
const keepReview = (n = 5): SessionRewindPreview => ({ ...review(n), files: [], keeps_files: true });
const keepResponse = () => ({ snapshot: snapshot(), redo: { ...inverse(6), files: [], keeps_files: true } });
const showPromptMenu = () => act(async () => {
  get('.turn-bubble-text')!.dispatchEvent(new MouseEvent('contextmenu',
    { bubbles: true, cancelable: true, clientX: 14, clientY: 14 }));
});

function messageOnly() {
  const digest = vi.fn(async (_name: string, _bytes: Uint8Array) => new Uint8Array(32).fill(0x3e).buffer);
  // Only delay or count this request. The closed-tab store can independently
  // derive its workspace key on mount.
  const native = crypto;
  vi.stubGlobal('crypto', { getRandomValues: native.getRandomValues.bind(native), subtle: {
    digest: (name: string, bytes: Uint8Array<ArrayBuffer>) =>
      new TextDecoder().decode(bytes) === 'What should I change?'
        ? digest(name, bytes) : native.subtle.digest(name, bytes),
  } });
  const frames = new Map<number, FrameRequestCallback>();
  let serial = 0;
  vi.stubGlobal('requestAnimationFrame', (fn: FrameRequestCallback) => {
    frames.set(++serial, fn);
    return serial;
  });
  vi.stubGlobal('cancelAnimationFrame', (id: number) => frames.delete(id));
  const frame = () => act(async () => {
    for (const [id, fn] of [...frames]) if (frames.delete(id)) fn(performance.now());
  });
  checkUndo.mockResolvedValue(keepReview());
  undo.mockResolvedValue(keepResponse());
  return { frame, digest };
}

it('directly reviews just the saved messages and waits for a fresh paint on both Undo and Redo', async () => {
  const { frame, digest } = messageOnly();
  await mount();
  await showPromptMenu();
  expect(get(keepItem)?.textContent).toContain('Undo, keep files…');
  expect(digest).not.toHaveBeenCalled();
  await click(keepItem);
  expect(digest).toHaveBeenCalledExactlyOnceWith('SHA-256', new TextEncoder().encode('What should I change?'));
  expect(checkUndo).toHaveBeenCalledExactlyOnceWith({
    sessionId: SESSION_ID, messageId, keepFiles: {
      sessionCreatedAt: board.session!.created_at, messageCreatedAt: board.messages[0].created_at,
      expectedWorkspace: board.workspace_path, sha256: '3e'.repeat(32),
    },
  });
  expect(get(modal)?.textContent).toContain('Undo messages and keep files?');
  expect(get(modal)?.textContent).toContain('Removes 2 saved messages. No files will change.');
  expect(get(modal)?.textContent).not.toContain('What should I change?');
  expect(document.activeElement?.textContent).toBe('Cancel');
  expect(composer().value).toBe('');
  await click(confirm);
  await frame();
  await click(confirm);
  expect(undo).not.toHaveBeenCalled();
  await frame();
  await key('Tab');
  expect(document.activeElement).toBe(get(confirm));
  let finish!: () => void;
  undo.mockReturnValueOnce(new Promise(resolve => { finish = () => resolve(keepResponse()); }));
  const button = get(confirm)!;
  await act(async () => { button.click(); button.click(); });
  expect(undo).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, messageId, keepFiles: { ticket: keepReview().ticket } });
  expect(composer().value).toBe('');
  await act(async () => finish());
  expect(get(bar)?.textContent).toContain('Files kept.');
  expect(composer().value).toBe('What should I change?');
  expect(get(reuse)).toBeNull();
  expect(JSON.stringify(localStorage)).not.toContain(composer().value);
  await draft('My edited request');
  await click(redoAction);
  expect(get(modal)?.textContent).toContain('Redo messages and keep files?');
  await frame();
  await click(confirm);
  expect(redo).not.toHaveBeenCalled();
  await frame();
  await click(confirm);
  expect(redo).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, keepFiles: { ticket: inverse(6).ticket } });
  expect(get(bar)).toBeNull();
  expect(composer().value).toBe('My edited request');
  expect(get('.turn-bubble-text')?.textContent).toBe('What should I change?');
  expect(prepare).not.toHaveBeenCalled();
  expect(commit).not.toHaveBeenCalled();
  expect(changeFileSnapshot).not.toHaveBeenCalled();
});

it('uses a disjoint ticket when switching from file-aware review, with no immediate confirmation', async () => {
  const { frame } = messageOnly();
  checkUndo.mockResolvedValueOnce(review());
  await mount();
  await open('undo');
  const previous = get(confirm)!;
  await click(keepSwitch);
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
  expect(checkUndo).toHaveBeenCalledTimes(2);
  expect(get('.rewind-files')).toBeNull();
  expect(previous.isConnected).toBe(false);
  await frame();
  await frame();
  await act(async () => previous.click());
  expect(undo).not.toHaveBeenCalled();
  expect(document.activeElement?.textContent).toBe('Cancel');
  await key('Escape');
  expect(discarded()).toEqual([{ ticket: review().ticket }, { ticket: keepReview().ticket }]);
  expect(undo).not.toHaveBeenCalled();
  expect(composer().value).toBe('');
});

it('can explicitly keep files after a refusal and consumes only the exact typed command on success', async () => {
  const { frame } = messageOnly();
  checkUndo.mockRejectedValueOnce('This selection is too large for Undo. Choose fewer turns and try again.');
  await mount();
  await draft('/undo turn');
  await key('Enter', composer());
  expect(get(modal)?.textContent).toContain('too large for Undo');
  await click(keepSwitch);
  expect(composer().value).toBe('/undo turn');
  await frame();
  await frame();
  await click(confirm);
  expect(undo).toHaveBeenCalledOnce();
  expect(composer().value).toBe('What should I change?');
  expect(JSON.stringify(localStorage)).not.toMatch(/What should I change|\/undo turn/);
});

it('offers Keep files in the command palette only for an eligible, empty and current draft', async () => {
  const { frame } = messageOnly();
  await mount();
  await palette('Undo last turn, keep files…');
  expect(checkUndo).toHaveBeenCalledOnce();
  expect(checkUndo.mock.calls[0][0]).toHaveProperty('keepFiles');
  expect(checkUndo.mock.calls[0][0]).not.toHaveProperty('expectedWorkspace');
  await frame();
  await frame();
  saveDrafts({ [draftStorageKey(SESSION_ID)]: 'New in another client' });
  await click(confirm);
  expect(undo).not.toHaveBeenCalled();
  expect(get(modal)?.textContent).toContain(REWIND_CHANGED);
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe('New in another client');
  expect(discarded()).toEqual([{ ticket: keepReview().ticket }]);
  await key('Escape');
  await draft('Current draft');
  await showPromptMenu();
  expect(get(keepItem)).toBeNull();
  await click('[data-menu-item="undo-message"]');
  expect(get(keepSwitch)).toBeNull();
});

it('keeps an intervening persisted draft and provides an explicit recovery after a successful native Undo', async () => {
  const { frame } = messageOnly();
  let finish!: () => void;
  undo.mockReturnValueOnce(new Promise(resolve => { finish = () => resolve(keepResponse()); }));
  await mount();
  await showPromptMenu();
  await click(keepItem);
  await frame();
  await frame();
  await click(confirm);
  expect(undo).toHaveBeenCalledOnce();
  saveDrafts({ [draftStorageKey(SESSION_ID)]: 'Keep my new text' });
  await act(async () => finish());
  expect(get(reuse)).not.toBeNull();
  await click(reuse);
  expect(composer().value).toBe('');
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe('Keep my new text');
});

it.each(['menu', 'digest', 'preview'])('ignores stale owners across the %s boundary', async stage => {
  const { digest } = messageOnly();
  let finish!: () => void;
  if (stage === 'digest') digest.mockReturnValueOnce(new Promise(resolve => {
    finish = () => resolve(new Uint8Array(32).buffer);
  }));
  if (stage === 'preview') checkUndo.mockReturnValueOnce(new Promise(resolve => {
    finish = () => resolve(keepReview());
  }));
  await mount();
  await showPromptMenu();
  const item = get(keepItem)!;
  if (stage !== 'menu') await click(keepItem);
  await external();
  if (stage === 'menu') await act(async () => item.click());
  else await act(async () => finish());
  expect(get(modal)).toBeNull();
  expect(checkUndo).toHaveBeenCalledTimes(stage === 'preview' ? 1 : 0);
  expect(discarded()).toEqual(stage === 'preview' ? [{ ticket: keepReview().ticket }] : []);
  expect(undo).not.toHaveBeenCalled();
});

it.each([review(), { ...review(), files: [] }, { ...review(), keeps_files: true }])(
  'refuses a missing or conflicting history-only proof %#', async result => {
    messageOnly();
    checkUndo.mockResolvedValueOnce(result);
    await mount();
    await showPromptMenu();
    await click(keepItem);
    expect(get(modal)?.textContent).toContain(REWIND_CHANGED);
    expect(get(modal)?.textContent).not.toContain('src/old.ts');
    expect(discarded()).toEqual([{ ticket: review().ticket }]);
    await click(confirm);
    expect(undo).not.toHaveBeenCalled();
    expect(prepare).not.toHaveBeenCalled();
  });

it.each(['queue', 'admission'])('a palette row cannot begin Keep files after a newer %s', async change => {
  const { digest } = messageOnly();
  await mount();
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'k', code: 'KeyK', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
    }));
  });
  const entry = get('.palette-command-row[aria-label="Undo last turn, keep files…"]')!;
  expect(entry.hasAttribute('aria-disabled')).toBe(false);
  if (change === 'queue') saveQueueStore(queue());
  else await external();
  await act(async () => entry.click());
  expect(digest).not.toHaveBeenCalled();
  expect(get(modal)).toBeNull();
  expect(checkUndo).not.toHaveBeenCalled();
  expect(loadQueueStore()).toEqual(change === 'queue' ? queue() : {});
});

it('rechecks other clients’ queued prompts before applying a Keep files receipt', async () => {
  const { frame } = messageOnly();
  await mount();
  await showPromptMenu();
  await click(keepItem);
  await frame();
  await frame();
  saveQueueStore(queue());
  await click(confirm);
  expect(get(modal)?.textContent).toContain(REWIND_QUEUE);
  expect(discarded()).toEqual([{ ticket: keepReview().ticket }]);
  expect(undo).not.toHaveBeenCalled();
  expect(composer().value).toBe('');
  expect(loadQueueStore()).toEqual(queue());
});

it('preserves a pending Redo even with a different saved request and empty draft', async () => {
  const earlier = userMessage('earlier', 'An earlier request');
  board = { ...board, messages: [earlier, ...board.messages] };
  undo.mockResolvedValueOnce({ snapshot: snapshot({ messages: [earlier] }), redo: inverse() });
  await mount();
  await palette('Undo last turn…');
  await click(confirm);
  expect(get(bar)).not.toBeNull();
  expect(get('.turn-bubble-text')?.textContent).toBe('An earlier request');
  await showPromptMenu();
  expect(get(keepItem)).toBeNull();
  await click('[data-menu-item="undo-message"]');
  expect(get(keepSwitch)).toBeNull();
  await key('Escape');
  expect(redoRelease).not.toHaveBeenCalled();
});

const goal = (target: AsideTarget, state: 'paused' | 'complete' | 'absent') => ({
  session_id: target.chat.session_id, workspace: target.chat.workspace, created_at: target.created_at,
  active_turn: null,
  goal: state === 'absent' ? null : {
    objective: 'Review my code', reason: 'User paused', revision: '12345678-1234-4234-8234-123456789012',
    rounds: 2, stalls: 0, complete: state === 'complete',
  },
});

it.each(['paused', 'complete'] as const)('refreshes a %s goal when rewind removes the initiating turn', async state => {
  goalStatus.mockImplementationOnce(target => goal(target, state)).mockImplementation(target => goal(target, 'absent'));
  await mount();
  expect(get('.goal-indicator')?.textContent).toContain(state === 'paused' ? 'Paused' : 'Complete');
  await open();
  expect(goalStatus).toHaveBeenCalledTimes(1);
  await click(confirm);
  expect(commit).toHaveBeenCalledOnce();
  expect(goalStatus).toHaveBeenCalledTimes(2);
  expect(get('.goal-indicator')).toBeNull();
});

it('reads the saved status after both Undo and Redo and never starts a goal', async () => {
  goalStatus.mockImplementationOnce(target => goal(target, 'complete'))
    .mockImplementationOnce(target => goal(target, 'absent'))
    .mockImplementation(target => goal(target, 'paused'));
  await mount();
  expect(get('.goal-indicator')?.textContent).toContain('Complete');
  await undoHere();
  expect(get('.goal-indicator')).toBeNull();
  await click(redoAction);
  await click(confirm);
  expect(get('.goal-indicator')?.textContent).toContain('Paused');
  expect(goalStatus).toHaveBeenCalledTimes(3);
  expect(bridge.invoke.mock.calls.filter(([name]) => name.endsWith('_goal') && name !== 'read_goal')).toEqual([]);
});

it('ignores a late status read from before rewind without changing the newer display', async () => {
  let release!: () => void;
  goalStatus.mockImplementationOnce(target => new Promise(resolve => {
    release = () => resolve(goal(target, 'complete'));
  })).mockImplementation(target => goal(target, 'paused'));
  await mount();
  await open();
  await click(confirm);
  expect(get('.goal-indicator')?.textContent).toContain('Paused');
  await act(async () => release());
  expect(get('.goal-indicator')?.textContent).toContain('Paused');
});

it('does not change the goal after declining a rewind or a native refusal', async () => {
  goalStatus.mockImplementation(target => goal(target, 'paused'));
  commit.mockReset().mockRejectedValue('Blocked');
  await mount();
  await open();
  await key('Escape');
  await open();
  await click(confirm);
  expect(commit).toHaveBeenCalledOnce();
  expect(goalStatus).toHaveBeenCalledOnce();
  expect(get('.goal-indicator')?.textContent).toContain('Paused');
});
