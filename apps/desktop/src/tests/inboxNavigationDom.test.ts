// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { draftStorageKey, loadDrafts, saveDrafts } from '../lib/drafts';
import { defaultPreferences, savePreferences, type InterfaceLayout } from '../lib/preferences';
import { loadSessionState, parseSessionState, saveSessionState } from '../lib/sessionState';
import { NOW, session, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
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
