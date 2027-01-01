// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import {
  DRAFTS_STORAGE_KEY, draftStorageKey, loadDraftState, loadDrafts, saveDrafts, saveNamedDraft,
} from '../lib/drafts';
import { defaultPreferences, PREFS_STORAGE_KEY, savePreferences, type InterfaceLayout } from '../lib/preferences';
import { loadSessionState, parseSessionState, saveSessionState } from '../lib/sessionState';
import { NOW, session, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
const events = vi.hoisted(() => new Map<string, (event: { payload: unknown }) => void>());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, listener: (event: { payload: unknown }) => void) => {
    events.set(name, listener);
    return () => { if (events.get(name) === listener) events.delete(name); };
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const sessions = Array.from({ length: 12 }, (_, i) => session({
  id: '11111111-1111-4111-8111-' + String(i + 1).padStart(12, '0'),
  title: 'Parser ' + (i + 1), updated_at: NOW - i * 1000,
}));
const id = (i: number) => sessions[i].id;
const initial = snapshot({ sessions, session: sessions[0] });
const scroll = Element.prototype.scrollIntoView;
const open = vi.fn();
const archives = vi.fn();
let displayed = initial;
let holder: HTMLDivElement;
let root: Root;
const row = (i: number) => holder.querySelector<HTMLElement>('.inbox-row[data-session-id="' + id(i) + '"]');
const composer = () => holder.querySelector<HTMLTextAreaElement>('.composer-input')!;
const step = (key: string) => act(async () => {
  const field = composer();
  field.focus();
  const event = new KeyboardEvent('keydown', {
    key, code: key, altKey: true, shiftKey: true, bubbles: true, cancelable: true,
  });
  field.dispatchEvent(event);
  expect(event.defaultPrevented).toBe(true);
});
const mount = async (interfaceLayout: InterfaceLayout, inboxNeedsAttentionOnly: boolean) => {
  expect(savePreferences({ ...defaultPreferences(), interfaceLayout, inboxNeedsAttentionOnly })).toBe(true);
  await act(async () => root.render(createElement(App)));
};

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  holder = document.body.appendChild(document.createElement('div'));
  root = createRoot(holder);
  displayed = initial;
  archives.mockReset().mockResolvedValue({});
  open.mockReset().mockImplementation(async ({ sessionId }) =>
    displayed = { ...initial, session: sessions.find(chat => chat.id === sessionId)! });
  invoke.mockReset().mockImplementation(async (name, args) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'get_session_archives': return archives();
      case 'open_session_anywhere': return open(args);
      case 'get_home_overview': return { workspace_path: initial.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'pending_questions': case 'pending_secret_requests': case 'list_projects': case 'list_empty_sessions':
        return [];
      default: throw new Error('Unexpected request ' + name);
    }
  });
});

afterEach(() => {
  act(() => root.unmount());
  holder.remove();
  Element.prototype.scrollIntoView = scroll;
  localStorage.clear();
  vi.unstubAllGlobals();
});

it.each([
  ['inbox', true, 10], ['inbox', false, 1], ['side', true, 1], ['top', true, 1],
] as const)('keeps unseen shortcuts in display order in %s with requests only %s', async (
  interfaceLayout, inboxNeedsAttentionOnly, first,
) => {
  const opened = () => open.mock.calls.map(([args]) => args.sessionId);
  expect(saveSessionState(parseSessionState({ pinned: [id(10)], unread: [id(1), id(10), id(11)] }))).toBe(true);
  await mount(interfaceLayout, inboxNeedsAttentionOnly);
  if (interfaceLayout === 'inbox') {
    expect(row(first)?.dataset.inboxSection).toBe(inboxNeedsAttentionOnly ? 'pinned' : 'needs');
    expect(row(first)?.dataset.unread).toBe('true');
    if (inboxNeedsAttentionOnly) expect(row(11)).toBeNull();
  }
  await step('ArrowDown');
  expect(opened()).toEqual([id(first)]);
  expect(open).toHaveBeenCalledExactlyOnceWith({
    sessionId: id(first), expectedWorkspace: initial.workspace_path, expectedCreatedAt: sessions[first].created_at,
  });
  await step('ArrowUp');
  expect(opened()).toEqual([id(first), id(11)]);
  if (interfaceLayout === 'inbox') {
    expect(row(11)?.getAttribute('aria-current')).toBe('true');
    expect(row(11)?.dataset.unread).toBeUndefined();
    expect(row(11)?.dataset.inboxSection).toBe('recent');
  }
  await step('ArrowDown');
  expect(opened()).toEqual([id(first), id(11), id(first === 1 ? 10 : 1)]);
  await step('ArrowDown');
  expect(opened()).toHaveLength(3);
});

it('retains the archived display path without restoring the chat or dropping its marker early', async () => {
  expect(saveSessionState(parseSessionState({ archived: [id(1)], unread: [id(1)] }))).toBe(true);
  await mount('inbox', true);
  await step('ArrowDown');
  expect(open).toHaveBeenCalledExactlyOnceWith({
    sessionId: id(1), expectedWorkspace: initial.workspace_path, expectedCreatedAt: sessions[1].created_at,
    expectedArchived: 'legacy',
  });
  expect(row(1)?.dataset.inboxSection).toBe('archived');
  expect(row(1)?.getAttribute('aria-current')).toBe('true');
  expect(loadSessionState()).toMatchObject({ archived: [id(1)], unread: [] });
});

const archiveWrites = () => invoke.mock.calls.filter(([cmd]) =>
  ['replay_session_archives', 'set_session_archived', 'load_session', 'send_prompt'].includes(cmd));
const archiveDrafts = {
  [draftStorageKey(id(0))]: 'Keep this exact selection',
  [draftStorageKey(id(1))]: 'Only for the original owner',
};
async function mountArchive() {
  expect(saveSessionState(parseSessionState({ archived: [id(1)], unread: [id(1)] }))).toBe(true);
  saveDrafts(archiveDrafts);
  archives.mockResolvedValue({ [id(1)]: true });
  await mount('inbox', true);
  archives.mockClear();
  composer().focus();
  composer().setSelectionRange(2, 10, 'backward');
}

it.each(['read', 'legacy', 'draft'])('binds a %s Inbox archive to its displayed owner without restoring', async kind => {
  if (kind === 'draft') await mountArchive();
  else {
    expect(saveSessionState(parseSessionState({ archived: [id(1)] }))).toBe(true);
    if (kind === 'read') archives.mockResolvedValue({ [id(1)]: true });
    await mount('inbox', true);
    await act(async () => holder.querySelector<HTMLElement>('[data-testid="inbox-archived-toggle"]')!.click());
  }
  expect(row(1)?.dataset.inboxSection).toBe(kind === 'draft' ? 'drafts' : 'archived');
  await act(async () => { row(1)!.focus(); row(1)!.click(); });
  expect(open).toHaveBeenCalledExactlyOnceWith({
    sessionId: id(1), expectedWorkspace: initial.workspace_path, expectedCreatedAt: sessions[1].created_at,
    expectedArchived: kind === 'legacy' ? 'legacy' : true,
  });
  expect(row(1)?.getAttribute('aria-current')).toBe('true');
  if (kind === 'draft') {
    expect(composer().value).toBe(archiveDrafts[draftStorageKey(id(1))]);
    expect(loadDrafts()).toMatchObject(archiveDrafts);
  }
  await act(async () => row(1)!.click());
  expect(open).toHaveBeenCalledOnce();
  expect(loadSessionState()).toMatchObject({ archived: [id(1)], unread: [] });
  expect(archiveWrites()).toEqual([]);
});

it.each(['removed', 'unarchived', 'failure', 'reused', 'changed response'])(
  'never applies a saved archived draft to an unreviewed Inbox owner (%s)', async change => {
    await mountArchive();
    let release!: (value: unknown) => void;
    archives.mockImplementationOnce(() => new Promise(resolve => { release = resolve; }));
    if (change === 'reused') open.mockRejectedValueOnce(new Error('The closed chat has moved or changed.'));
    if (change === 'changed response') {
      const replacement = { ...sessions[1], created_at: sessions[1].created_at + 12 };
      open.mockResolvedValueOnce({ ...initial, session: replacement, sessions: [replacement] });
    }
    const button = row(1)!;
    await act(async () => button.click());
    expect(open).not.toHaveBeenCalled();
    expect(archives).toHaveBeenCalledOnce();
    if (change === 'removed') await act(async () => {
      holder.querySelector<HTMLElement>('[data-testid="inbox-toggle-drafts"]')!.click();
    });
    if (change === 'unarchived') expect(saveSessionState(parseSessionState({ unread: [id(1)] }))).toBe(true);
    await act(async () => release(change === 'failure' ? undefined : { [id(1)]: true }));
    expect(open).toHaveBeenCalledTimes(change === 'reused' || change === 'changed response' ? 1 : 0);
    expect(composer().value).toBe(archiveDrafts[draftStorageKey(id(0))]);
    expect(loadDrafts()).toMatchObject(archiveDrafts);
    expect(loadSessionState().unread).toEqual([id(1)]);
    expect(archiveWrites()).toEqual([]);
  },
);

it('checks both native archive state and history owner before displaying an archived unseen chat', async () => {
  await mountArchive();
  await step('ArrowUp');
  expect(archives).toHaveBeenCalled();
  expect(open).toHaveBeenCalledExactlyOnceWith({
    sessionId: id(1), expectedWorkspace: initial.workspace_path, expectedCreatedAt: sessions[1].created_at,
    expectedArchived: true,
  });
  expect(composer().value).toBe(archiveDrafts[draftStorageKey(id(1))]);
  expect(loadSessionState()).toMatchObject({ archived: [id(1)], unread: [] });
  expect(archiveWrites()).toEqual([]);
});

it.each(['failure', 'missing', 'false', 'changed', 'read', 'rejected', 'replacement'])(
  'keeps the prior draft, selection and ownership when archived unseen navigation is refused (%s)', async scenario => {
    await mountArchive();
    let release!: (reply: unknown) => void;
    archives.mockImplementationOnce(() => new Promise(resolve => { release = resolve; }));
    if (scenario === 'rejected') open.mockRejectedValueOnce(new Error('The closed chat has moved or changed.'));
    if (scenario === 'replacement') {
      const next = { ...sessions[1], created_at: sessions[1].created_at + 1 };
      open.mockResolvedValueOnce({ ...initial, sessions: [next], session: next,
        messages: [userMessage('wrong', 'Replacement text', NOW, next.id)] });
    }
    await step('ArrowDown');
    expect(archives).toHaveBeenCalledOnce();
    expect(open).not.toHaveBeenCalled();
    if (scenario === 'changed') expect(saveSessionState(parseSessionState({ unread: [id(1)] }))).toBe(true);
    if (scenario === 'read') expect(saveSessionState(parseSessionState({ archived: [id(1)] }))).toBe(true);
    await act(async () => release(scenario === 'failure' ? Promise.reject(new Error('Private lookup')) :
      scenario === 'missing' ? undefined : { [id(1)]: scenario !== 'false' }));
    expect(open).toHaveBeenCalledTimes(['rejected', 'replacement'].includes(scenario) ? 1 : 0);
    expect(document.activeElement).toBe(composer());
    expect(composer().value).toBe(archiveDrafts[draftStorageKey(id(0))]);
    expect([composer().selectionStart, composer().selectionEnd, composer().selectionDirection]).toEqual([2, 10, 'backward']);
    expect(loadSessionState().unread).toEqual(scenario === 'read' ? [] : [id(1)]);
    expect(loadDrafts()).toMatchObject(archiveDrafts);
    expect(holder.textContent).not.toMatch(/Private lookup|Replacement text/);
    expect(archiveWrites()).toEqual([]);
  },
);

it.each(['rejected', 'replaced', 'other display', 'ambiguous'])(
  'keeps local drafts and unread marks after a stale unseen selection (%s)', async scenario => {
    expect(saveSessionState(parseSessionState({ unread: [id(1)] }))).toBe(true);
    const drafts = { [draftStorageKey(id(0))]: 'Keep my draft', [draftStorageKey(id(3))]: 'Another draft' };
    saveDrafts(drafts);
    const replacement = { ...sessions[1], title: 'Different owner', created_at: NOW };
    if (scenario === 'ambiguous') displayed = { ...initial, sessions: [...sessions, replacement] };
    open.mockImplementationOnce(async () => {
      if (scenario === 'rejected') throw new Error('private host error');
      if (scenario === 'other display') displayed = { ...initial, session: sessions[3] };
      return { ...initial, session: replacement, sessions: [replacement],
        messages: [userMessage('private', 'Unverified content', NOW, replacement.id)] };
    });
    await mount('inbox', true);
    expect(composer().value).toBe('Keep my draft');
    await step('ArrowDown');
    expect(open).toHaveBeenCalledTimes(scenario === 'ambiguous' ? 0 : 1);
    expect(invoke.mock.calls.filter(([name]) => name === 'bootstrap'))
      .toHaveLength(scenario === 'replaced' || scenario === 'other display' ? 2 : 1);
    expect(composer().value).toBe(scenario === 'other display' ? 'Another draft' : 'Keep my draft');
    expect(row(scenario === 'other display' ? 3 : 0)?.getAttribute('aria-current')).toBe('true');
    expect(holder.textContent).not.toMatch(/private host error|Unverified content/);
    expect(loadSessionState().unread).toEqual([id(1)]);
    expect(loadDrafts()).toMatchObject(drafts);
  },
);

const localChat = { ...sessions[0], workspace_path: initial.workspace_path };
const foreignChat = { ...sessions[1], workspace_path: '/work/project', title: 'Foreign chat' };
const localText = 'Keep the current editor';
const foreignText = 'Draft intended for the original project';
const openRow = (i: number) => act(async () => {
  const button = row(i)!;
  button.focus();
  button.click();
});
const originalOwner = {
  kind: 'chat' as const, sessionId: id(0), workspace: initial.workspace_path, createdAt: sessions[0].created_at,
};
function localRows() {
  const source = invoke.getMockImplementation()!;
  invoke.mockImplementation(async (name, args) => name === 'load_session'
    ? { ...initial, session: sessions.find(chat => chat.id === args.sessionId), messages: [] } : source(name, args));
}
const savedWire = () => localStorage.getItem(DRAFTS_STORAGE_KEY);
const preview = () => holder.querySelector<HTMLElement>('[aria-label="Saved draft"]');
const review = () => Array.from(holder.querySelectorAll('summary')).find(node => node.textContent === 'Review saved text');
const edit = (text: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(composer(), text);
  composer().dispatchEvent(new Event('input', { bubbles: true }));
});

it.each(['workspace', 'creation time'])('keeps a saved draft out of a replacement %s until explicit review', async cause => {
  localRows();
  const original = cause === 'workspace' ? { ...originalOwner, workspace: '/original' } :
    { ...originalOwner, createdAt: originalOwner.createdAt - 1 };
  const text = '<strong>Private local text</strong>\nSecond line';
  expect(saveNamedDraft(id(0), '', text, {}, localStorage, original)).toBe(true);
  const wire = savedWire();
  await mount('inbox', false);
  expect(composer().value).toBe('');
  expect(composer().readOnly || composer().disabled).toBe(true);
  expect(row(0)?.dataset.inboxSection).toBe('recent');
  expect(holder.innerHTML).not.toContain('Private local text');
  expect(review()?.closest('details')?.open).toBe(false);
  await act(async () => review()!.click());
  expect(preview()?.textContent).toBe(text);
  expect(preview()?.childElementCount).toBe(0);
  expect(preview()?.tabIndex).toBe(0);
  expect(composer().value).toBe('');
  await act(async () => {
    preview()!.focus();
    preview()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  });
  expect(document.activeElement).toBe(review());
  expect(holder.innerHTML).not.toContain('Private local text');
  for (const [target, event] of [[window, 'blur'], [document, 'visibilitychange'], [window, 'pagehide']] as const) {
    await act(async () => review()!.click());
    expect(preview()?.textContent).toBe(text);
    await act(async () => { target.dispatchEvent(new Event(event)); });
    expect(holder.innerHTML).not.toContain('Private local text');
  }
  for (const key of [DRAFTS_STORAGE_KEY, PREFS_STORAGE_KEY]) {
    await act(async () => review()!.click());
    expect(preview()?.textContent).toBe(text);
    await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key })); });
    expect(holder.innerHTML).not.toContain('Private local text');
  }
  await act(async () => review()!.click());
  await openRow(1);
  expect(review()).toBeUndefined();
  expect(holder.innerHTML).not.toContain('Private local text');
  await openRow(0);
  expect(review()?.closest('details')?.open).toBe(false);
  expect(preview()).toBeNull();
  expect(composer().value).toBe('');
  expect(savedWire()).toBe(wire);
  expect(archiveWrites()).toEqual([
    ['load_session', { sessionId: id(1), target: { workspace: initial.workspace_path, created_at: sessions[1].created_at, parent_id: null } }], ['load_session', { sessionId: id(0), target: { workspace: initial.workspace_path, created_at: sessions[0].created_at, parent_id: null } }],
  ]);
});

it.each(['hidden', 'archived'])('blocks explicit draft review for a replacement marked %s', async key => {
  expect(saveNamedDraft(id(0), '', foreignText, {}, localStorage, { ...originalOwner, workspace: '/previous' })).toBe(true);
  const wire = savedWire();
  await mount('inbox', false);
  expect(review()).toBeDefined();
  expect(saveSessionState(parseSessionState({ [key]: [id(0)] }))).toBe(true);
  await act(async () => review()!.click());
  expect(preview()).toBeNull();
  expect(composer().value).toBe('');
  expect(holder.innerHTML).not.toContain(foreignText);
  expect(savedWire()).toBe(wire);
});

it('restores exact and legacy drafts without stamping on mount and binds only the edited chat', async () => {
  localRows();
  const named = { [draftStorageKey(id(1))]: foreignText };
  expect(saveDrafts(named)).toBe(true);
  expect(saveNamedDraft(id(0), '', localText, named, localStorage, originalOwner)).toBe(true);
  const wire = savedWire();
  await mount('inbox', false);
  expect(composer().value).toBe(localText);
  expect(review()).toBeUndefined();
  await openRow(1);
  expect(composer().value).toBe(foreignText);
  expect(savedWire()).toBe(wire);
  await edit('Updated in this project');
  expect(loadDraftState().owners).toEqual(new Map([
    [id(0), originalOwner], [id(1), { ...originalOwner, sessionId: id(1), createdAt: sessions[1].created_at }],
  ]));
  expect(loadDrafts()).toEqual({ [draftStorageKey(id(0))]: localText, [draftStorageKey(id(1))]: 'Updated in this project' });
});

it.each(['confirmed', 'replaced', 'updated', 'refused', 'background', 'unverified'])(
  'carries only the same reviewed draft through a %s Move', async outcome => {
    const background = outcome === 'background' || outcome === 'unverified';
    const index = background ? 1 : 0;
    const chat = sessions[index];
    const owner = { ...originalOwner, sessionId: chat.id, createdAt: chat.created_at };
    const source = initial.workspace_path;
    const destination = '/work/next';
    const before = invoke.getMockImplementation()!;
    invoke.mockImplementation(async (name, args) => {
      switch (name) {
        case 'move_session_targets': return {
          session_id: chat.id, workspace_path: source, warnings: [],
          groups: [{ project_name: 'Demo', project_path: source, is_active: true, is_current: true, locations: [
            { path: source, name: 'Demo', kind: 'root', branch: null, is_current: true, is_active: true },
            { path: destination, name: 'Next', kind: 'worktree', branch: 'next', is_current: false, is_active: false },
          ] }],
        };
        case 'prepare_session_move': return {
          session_id: chat.id, review_id: 'review', source, destination, branch: 'next',
          workers: 0, snapshots: 0, title: chat.title,
        };
        case 'closed_chat_owners': return outcome === 'unverified' ? [] :
          [{ id: chat.id, workspace_path: destination, created_at: chat.created_at }];
        case 'move_session': {
          if (outcome === 'refused') throw new Error('Move refused');
          if (outcome === 'updated') {
            if (!saveNamedDraft(chat.id, localText, foreignText, loadDrafts(), localStorage, owner)) {
              throw new Error('Competing edit failed');
            }
          }
          if (background) return { ...initial, sessions: sessions.filter(row => row !== chat) };
          const row = outcome === 'replaced' ? { ...chat, created_at: chat.created_at + 1 } : chat;
          return { ...initial, workspace_path: destination, session: row, sessions: [row] };
        }
        default: return before(name, args);
      }
    });
    const other = { [draftStorageKey(id(2))]: 'Unrelated' };
    expect(saveDrafts(other)).toBe(true);
    expect(saveNamedDraft(chat.id, '', localText, other, localStorage, owner)).toBe(true);
    await mount('inbox', false);
    await act(async () => {
      row(index)!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, button: 2, cancelable: true }));
    });
    await act(async () => document.querySelector<HTMLElement>('[data-session-action="move"]')!.click());
    await act(async () => document.querySelector<HTMLButtonElement>('[data-testid="move-session-confirm"]')!.click());
    expect(invoke).toHaveBeenCalledWith('move_session', { sessionId: chat.id, workspacePath: destination, reviewId: 'review' });
    const saved = loadDraftState();
    expect(saved.drafts).toEqual({ ...other, [draftStorageKey(chat.id)]: outcome === 'updated' ? foreignText : localText });
    expect(saved.owners.get(chat.id)).toEqual(
      ['confirmed', 'background'].includes(outcome) ? { ...owner, workspace: destination } : owner);
    if (outcome === 'replaced' || outcome === 'updated') {
      expect(composer().value).toBe('');
      expect(composer().readOnly || composer().disabled).toBe(true);
      expect(preview()).toBeNull();
      await act(async () => review()!.click());
      expect(preview()?.textContent).toBe(localText);
    } else {
      expect(composer().value).toBe(background ? '' : localText);
      expect(review()).toBeUndefined();
    }
  },
);

const foreignTarget = {
  sessionId: foreignChat.id, expectedWorkspace: foreignChat.workspace_path, expectedCreatedAt: foreignChat.created_at,
};

async function mountProjectInbox(draft: boolean) {
  let foreign = foreignChat;
  const source = invoke.getMockImplementation()!;
  displayed = { ...initial, sessions: [sessions[0]] };
  invoke.mockImplementation(async (name, args) => {
    if (name !== 'get_home_overview') return source(name, args);
    const sessions = [localChat, foreign];
    return {
      workspace_path: displayed.workspace_path, sessions,
      projects: sessions.map(({ workspace_path: path, updated_at }) =>
        ({ path, name: path.split('/').at(-1), session_count: 1, updated_at })),
    };
  });
  open.mockImplementation(async ({ sessionId }) => {
    const target = sessionId === id(1) ? foreign : localChat;
    return displayed = snapshot({ workspace_path: target.workspace_path, session: target, sessions: [target],
      messages: [userMessage('message', 'Original message', NOW, sessionId)] });
  });
  saveDrafts({ [draftStorageKey(id(0))]: localText, ...(draft ? { [draftStorageKey(id(1))]: foreignText } : {}) });
  expect(saveSessionState(parseSessionState({ unread: [id(1)] }))).toBe(true);
  await mount('inbox', false);
  expect(composer().value).toBe(localText);
  expect(row(1)?.dataset.inboxSection).toBe(draft ? 'drafts' : 'needs');
  return (chat: typeof foreignChat) => act(async () => {
    foreign = chat;
    events.get('agent-event')!({ payload: { type: 'session_updated', session_id: foreign.id, updated_at: NOW + 1 } });
  });
}

it.each([false, true])('checks the exact nonarchived project before opening from Inbox (draft=%s)', async draft => {
  await mountProjectInbox(draft);
  await openRow(1);
  expect(open).toHaveBeenCalledExactlyOnceWith(foreignTarget);
  expect(row(1)?.getAttribute('aria-current')).toBe('true');
  expect(composer().value).toBe(draft ? foreignText : '');
  expect(loadSessionState().unread).toEqual([]);
  expect(archiveWrites()).toEqual([]);
});

it.each(['moved', 'replaced'])('isolates a reviewed draft when its project row is %s and later restored', async change => {
  const refresh = await mountProjectInbox(true);
  const replacement = change === 'moved' ? { ...foreignChat, workspace_path: '/work/another' }
    : { ...foreignChat, created_at: foreignChat.created_at + 5 };
  let reject!: (error: Error) => void;
  open.mockImplementationOnce(() => new Promise((_, fail) => { reject = fail; }));
  await openRow(1);
  expect(open).toHaveBeenCalledExactlyOnceWith(foreignTarget);
  await refresh(replacement);
  await act(async () => reject(new Error('Private lookup error')));
  expect(composer().value).toBe(localText);
  expect(row(0)?.getAttribute('aria-current')).toBe('true');
  expect(row(1)?.dataset.inboxSection).toBe('needs');
  expect(loadSessionState().unread).toEqual([id(1)]);
  expect(holder.textContent).not.toContain('Private lookup error');
  expect(row(1)?.textContent).not.toContain(foreignText);
  await openRow(1);
  expect(open).toHaveBeenLastCalledWith({
    sessionId: id(1), expectedWorkspace: replacement.workspace_path, expectedCreatedAt: replacement.created_at,
  });
  expect(row(1)?.getAttribute('aria-current')).toBe('true');
  expect(composer().value).toBe('');
  expect(composer().readOnly).toBe(true);
  expect(loadDrafts()[draftStorageKey(id(1))]).toBe(foreignText);
  await openRow(0);
  expect(composer().value).toBe(localText);
  await refresh(foreignChat);
  expect(row(1)?.dataset.inboxSection).toBe('drafts');
  await openRow(1);
  expect(open).toHaveBeenLastCalledWith(foreignTarget);
  expect(composer().value).toBe(foreignText);
  expect(composer().readOnly).toBe(false);
  expect(loadDrafts()[draftStorageKey(id(0))]).toBe(localText);
  expect(archiveWrites()).toEqual([]);
});

it('discards an unexpected Inbox project reply and verifies the native display', async () => {
  await mountProjectInbox(true);
  const replacement = { ...foreignChat, created_at: foreignChat.created_at + 1 };
  open.mockResolvedValueOnce(snapshot({ workspace_path: foreignChat.workspace_path, session: replacement,
    sessions: [replacement], messages: [userMessage('private', 'Unverified content', NOW, id(1))] }));
  await openRow(1);
  expect(open).toHaveBeenCalledExactlyOnceWith(foreignTarget);
  expect(invoke.mock.calls.filter(([name]) => name === 'bootstrap')).toHaveLength(2);
  expect(composer().value).toBe(localText);
  expect(holder.textContent).not.toContain('Unverified content');
  expect(loadSessionState().unread).toEqual([id(1)]);
  expect(loadDrafts()[draftStorageKey(id(1))]).toBe(foreignText);
  expect(archiveWrites()).toEqual([]);
});

it.each(['hidden', 'archived'])('rechecks a project draft marked %s before the storage event', async flag => {
  await mountProjectInbox(true);
  expect(saveSessionState(parseSessionState({ [flag]: [id(1)], unread: [id(1)] }))).toBe(true);
  await openRow(1);
  expect(open).not.toHaveBeenCalled();
  expect(composer().value).toBe(localText);
  expect(loadSessionState().unread).toEqual([id(1)]);
  expect(loadDrafts()[draftStorageKey(id(1))]).toBe(foreignText);
  expect(archiveWrites()).toEqual([]);
});

const backgroundRequest = (payload: unknown, name = 'agent-event') => act(async () => {
  events.get(name)!({ payload });
});

async function mountRunningInbox(concurrent = false) {
  const worker = { ...sessions[2], parent_id: localChat.id };
  const nested = { ...sessions[3], parent_id: worker.id };
  const running = concurrent ? [id(0), id(1)] : [id(0)];
  let local = localChat;
  const source = invoke.getMockImplementation()!;
  displayed = snapshot({ busy: true, running_session_ids: running, running_session_id: id(0),
    session: localChat, sessions: [localChat, worker, nested] });
  invoke.mockImplementation(async (name, args) => {
    if (name !== 'get_home_overview') return source(name, args);
    const sessions = [local, foreignChat];
    return {
      workspace_path: displayed.workspace_path, sessions, running_session_ids: running,
      projects: sessions.map(({ workspace_path: path, updated_at }) =>
        ({ path, name: path.split('/').at(-1), session_count: 1, updated_at })),
    };
  });
  open.mockImplementation(async ({ sessionId }) => {
    const target = sessionId === id(1) ? foreignChat : local;
    return displayed = snapshot({ workspace_path: target.workspace_path, session: target, sessions: [target],
      busy: running.includes(sessionId), running_session_ids: running, running_session_id: running[0],
      messages: [userMessage('message', 'Original message', NOW, sessionId)] });
  });
  await mount('inbox', false);
  await openRow(1);
  expect(open).toHaveBeenCalledExactlyOnceWith(foreignTarget);
  expect(row(0)?.dataset.inboxSection).toBe('working');
  const question = { id: id(6), session_id: nested.id, call_id: 'private-call', created_at: NOW,
    questions: [{ question: 'Private question?', options: [{ label: 'Private option' }] }] };
  const permission = { type: 'permission_requested', request: {
    id: id(7), session_id: worker.id, action: 'read', target: 'private-path',
  } };
  return {
    question, permission,
    refresh(chat: typeof localChat) {
      local = chat;
      return backgroundRequest({ type: 'session_updated', session_id: local.id, updated_at: NOW + 1 });
    },
  };
}

it.each([false, true])('tracks an off-project worker until its last request resolves (concurrent=%s)', async concurrent => {
  const { question, permission } = await mountRunningInbox(concurrent);
  await backgroundRequest(question, 'question-asked');
  expect(row(0)?.dataset.waiting).toBe('question');
  expect(row(0)?.dataset.inboxSection).toBe('needs');
  await backgroundRequest(permission);
  expect(row(0)?.dataset.waiting).toBe('approval');
  expect(row(0)?.textContent).not.toMatch(/private/i);
  expect(row(1)?.dataset.waiting).toBeUndefined();
  await backgroundRequest({ type: 'permission_resolved', request_id: permission.request.id, decision: 'deny' });
  expect(row(0)?.dataset.waiting).toBe('question');
  await backgroundRequest({ id: question.id, status: 'cancelled' }, 'question-resolved');
  expect(row(0)?.dataset.waiting).toBeUndefined();
  expect(row(0)?.dataset.inboxSection).toBe('working');
  expect(open).toHaveBeenCalledTimes(1);
  expect(invoke.mock.calls.some(([cmd]) => ['reply_permission', 'answer_question', 'skip_question'].includes(cmd))).toBe(false);
});

it('groups an off-project secret request without revealing its name or reason', async () => {
  const { question } = await mountRunningInbox();
  const payload = { id: question.id, session_id: question.session_id, call_id: question.call_id, created_at: NOW,
    name: 'PRIVATE_VARIABLE', reason: 'Private reason', scope: 'project' };
  await backgroundRequest(payload, 'secret-requested');
  expect(row(0)?.dataset.waiting).toBe('question');
  expect(row(0)?.textContent).not.toMatch(/private/i);
  await backgroundRequest({ ...payload, status: 'skipped' }, 'secret-resolved');
  expect(row(0)?.dataset.waiting).toBeUndefined();
});

it.each(['moved', 'replaced'])('does not assign an off-project worker request to a %s root', async change => {
  const { permission, refresh } = await mountRunningInbox();
  await backgroundRequest(permission);
  expect(row(0)?.dataset.waiting).toBe('approval');
  await refresh(change === 'moved' ? { ...localChat, workspace_path: '/work/elsewhere' }
    : { ...localChat, created_at: localChat.created_at + 123 });
  expect(row(0)?.dataset.waiting).toBeUndefined();
  expect(row(0)?.dataset.inboxSection).toBe('working');
  expect(open).toHaveBeenCalledTimes(1);
});

it('leaves an unknown worker unattributed even when only one other project is running', async () => {
  const { question } = await mountRunningInbox();
  await backgroundRequest({ ...question, session_id: id(10) }, 'question-asked');
  expect(row(0)?.dataset.waiting).toBeUndefined();
  expect(row(1)?.dataset.waiting).toBeUndefined();
  expect(row(0)?.dataset.inboxSection).toBe('working');
});
