// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, WorkspaceSnapshot } from '../contract';
import { draftForSessionId, loadDrafts } from '../lib/drafts';
import { setFieldValue } from '../lib/fieldEdit';
import { MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), open: vi.fn(), review: vi.fn(), confirm: vi.fn(), cancel: vi.fn(), direct: vi.fn(),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: host.open }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: (event: { payload: unknown }) => void) => {
    host.listeners.set(name, receive);
    return () => { if (host.listeners.get(name) === receive) host.listeners.delete(name); };
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const owner = { workspacePath: 'C:/projects/Desk', sessionId: SESSION_ID };
const current = session();
const created = session({ id: SESSION_ID_2, title: 'Imported chat', created_at: NOW });
const source = snapshot({ workspace_path: owner.workspacePath, messages: [userMessage(MESSAGE_ID, 'Original prompt')] });
const imported = snapshot({
  workspace_path: owner.workspacePath, session: created, sessions: [created, current],
  messages: [userMessage(MESSAGE_ID_2, 'Imported test content', NOW, created.id)],
});
const path = 'C:\\never-display\\chat.json';
const ticket = 'a4dbd541-a00d-4d9d-accc-1c0c32100019';
const receipt = { ticket, messages: 3, images: 2, documents: 1, attachmentBytes: 8192 };
const failure = new Error(path + ' private-import-content');
const draft = 'Remember this draft';
const fileLabel = 'Import OpenCode conversation with files…';
const textLabel = 'Import OpenCode conversation (text only)…';
const jsonLabel = 'Import session JSON…';

let root: Root;
let container: HTMLElement;
const scroll = Element.prototype.scrollIntoView;
const composer = () => container.querySelector<HTMLTextAreaElement>('.composer-input')!;
const dialog = () => container.querySelector<HTMLElement>('.conversation-import');
const confirm = () => dialog()!.querySelector<HTMLButtonElement>('.button-primary')!;
const cancel = () => dialog()!.querySelector<HTMLButtonElement>('.button-quiet')!;
const feed = () => container.querySelector('.turn-bubble-text')?.textContent;
const input = () => container.querySelector<HTMLInputElement>('.palette-search-input');
const click = (control: HTMLElement) => act(async () => control.click());
const focusReturned = () => act(async () => { await new Promise(requestAnimationFrame); });
const key = (key: string, init: KeyboardEventInit = {}) => act(async () => {
  (document.activeElement ?? window).dispatchEvent(new KeyboardEvent('keydown', {
    key, ...init, bubbles: true, cancelable: true,
  }));
});
const event = (payload: AgentEvent) => host.listeners.get('agent-event')!({ payload });
function announce(row: typeof current) {
  event({
    type: 'session_created', workspace_path: owner.workspacePath, session_id: row.id, title: row.title,
    parent_id: null, created_at: row.created_at, mode: row.mode, model_id: row.model_id,
  });
}
function retireOwner() {
  // A reused ID followed immediately by the old creation timestamp must
  // still retire an operation, even if React batches both events.
  act(() => {
    announce({ ...current, created_at: current.created_at + 1 });
    announce(current);
  });
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  host.open.mockReset().mockResolvedValue(path);
  host.review.mockReset().mockResolvedValue(receipt);
  host.confirm.mockReset().mockResolvedValue(imported);
  host.cancel.mockReset().mockResolvedValue(undefined);
  host.direct.mockReset().mockResolvedValue(imported);
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  expect(document.body.innerHTML).not.toMatch(/never-display|private-import-content|a4dbd541/);
  expect(JSON.stringify(localStorage)).not.toMatch(/never-display|private-import-content|a4dbd541/);
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = scroll;
  localStorage.clear();
  vi.unstubAllGlobals();
  expect(host.invoke.mock.calls.filter(([name]) => [
    'send_prompt', 'fork_session', 'set_model', 'reload_workspace', 'answer_question', 'cancel_turn', 'reply_permission',
  ].includes(name))).toEqual([]);
});

async function mount(initial: WorkspaceSnapshot = source) {
  host.invoke.mockReset().mockImplementation(async (name: string, args?: unknown) => {
    switch (name) {
      case 'bootstrap': return initial;
      case 'review_opencode_import': return host.review(args);
      case 'confirm_opencode_import': return host.confirm(args);
      case 'cancel_opencode_import': return host.cancel(args);
      case 'import_session_file': return host.direct(args);
      case 'get_home_overview': return { workspace_path: initial.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'get_session_archives': return {};
      case 'list_empty_sessions': case 'prune_empty_sessions': case 'list_projects':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request');
    }
  });
  await act(async () => root.render(createElement(App)));
  await focusReturned();
  composer().focus();
  act(() => setFieldValue(composer(), draft, draft.length));
}

async function choose(label = fileLabel, blocked = false) {
  composer().focus();
  await key('k', { ctrlKey: true });
  expect(input()).not.toBeNull();
  act(() => setFieldValue(input()!, '>import', 7));
  const row = container.querySelector<HTMLElement>('.palette-row[aria-label="' + label + '"]')!;
  expect(row).toBeTruthy();
  expect(row.getAttribute('aria-disabled')).toBe(blocked ? 'true' : null);
  await click(row);
}

it('shows only local project and exact anonymous totals, waits for explicit approval and restores the draft on Escape', async () => {
  await mount();
  await choose();
  expect(host.open).not.toHaveBeenCalled();
  expect(host.direct).not.toHaveBeenCalled();
  expect(host.review).toHaveBeenCalledExactlyOnceWith({ owner });
  expect(dialog()?.textContent).toContain('Create a new chat in Desk.');
  expect(dialog()?.textContent).not.toMatch(/C:|Imported chat|Original prompt/);
  expect([...dialog()!.querySelectorAll('dd')].map((el) => el.textContent)).toEqual(['3', '2', '1', (8192).toLocaleString() + ' bytes']);
  expect(dialog()?.textContent).toContain('send text and attachments to your model provider');
  expect(document.activeElement).toBe(cancel());
  expect(composer().closest('[inert]')).not.toBeNull();
  await key('Tab');
  expect(document.activeElement).toBe(confirm());
  await key('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(cancel());
  await key('k', { ctrlKey: true });
  expect(input()).toBeNull();
  await key('Escape');
  await focusReturned();
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith({ ticket });
  expect(host.confirm).not.toHaveBeenCalled();
  expect(dialog()).toBeNull();
  expect(document.activeElement).toBe(composer());
  expect(composer().value).toBe(draft);
  expect(feed()).toContain('Original prompt');
});

it('reviews embedded recordings before importing even without images or PDFs', async () => {
  host.review.mockResolvedValueOnce({ ...receipt, images: 0, documents: 0, recordings: 2 });
  await mount();
  await choose();
  expect(dialog()?.textContent).toContain('Recordings2');
  expect(dialog()?.textContent).toContain('audio or video');
  expect(dialog()?.textContent).toContain('model provider');
  expect(confirm().textContent).toBe('Import with files');
  await click(cancel());
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith({ ticket });
  expect(host.confirm).not.toHaveBeenCalled();
  expect(host.direct).not.toHaveBeenCalled();
});

it('keeps a text-only receipt clear and lets the user decline without importing', async () => {
  host.review.mockResolvedValueOnce({ ...receipt, images: 0, documents: 0, attachmentBytes: 0 });
  await mount();
  await choose();
  expect(dialog()?.textContent).toContain('No supported embedded images or PDFs');
  expect(confirm().textContent).toBe('Import text only');
  await click(cancel());
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith({ ticket });
  expect(host.confirm).not.toHaveBeenCalled();
  expect(host.direct).not.toHaveBeenCalled();
});

it('accepts a single committed receipt despite a preceding creation event and keeps the original draft parked', async () => {
  let finish!: (value: WorkspaceSnapshot) => void;
  host.confirm.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
  await mount();
  await choose();
  const button = confirm();
  await act(async () => { button.click(); button.click(); });
  expect(host.confirm).toHaveBeenCalledExactlyOnceWith({ owner, ticket });
  expect(confirm().disabled).toBe(true);
  await key('Escape');
  expect(dialog()?.getAttribute('aria-busy')).toBe('true');
  act(() => announce(created));
  expect(feed()).toContain('Original prompt');
  expect(composer().value).toBe(draft);
  await act(async () => finish(imported));
  await focusReturned();
  expect(dialog()).toBeNull();
  expect(feed()).toContain('Imported test content');
  expect(host.cancel).not.toHaveBeenCalled();
  expect(composer().value).toBe('');
  expect(draftForSessionId(loadDrafts(), SESSION_ID)).toBe(draft);
});

it.each([jsonLabel, textLabel])('retains the existing picker and pins the current owner for %s', async (label) => {
  await mount();
  await choose(label);
  expect(host.open).toHaveBeenCalledOnce();
  expect(host.direct).toHaveBeenCalledExactlyOnceWith({ owner, path, ...(label === textLabel ? { fromOpencode: true } : {}) });
  expect(host.review).not.toHaveBeenCalled();
  expect(host.confirm).not.toHaveBeenCalled();
  expect(feed()).toContain('Imported test content');
  expect(draftForSessionId(loadDrafts(), SESSION_ID)).toBe(draft);
});

it('sends a null owner ID for a new draft and does not discard it on picker cancellation', async () => {
  host.review.mockResolvedValueOnce(null);
  await mount(snapshot({ session: null, sessions: [] }));
  await choose();
  expect(host.review).toHaveBeenCalledExactlyOnceWith({ owner: { workspacePath: '/work/demo', sessionId: null } });
  expect(host.cancel).not.toHaveBeenCalled();
  expect(host.confirm).not.toHaveBeenCalled();
  expect(dialog()).toBeNull();
  expect(composer().value).toBe(draft);
});

it.each([fileLabel, textLabel])('drops a late picker reply after the old owner returns for %s', async (label) => {
  let finish!: (value: unknown) => void;
  (label === fileLabel ? host.review : host.open).mockImplementationOnce(() =>
    new Promise((resolve) => { finish = resolve; }));
  await mount();
  await choose(label);
  act(() => window.dispatchEvent(new Event('focus')));
  retireOwner();
  await act(async () => finish(label === fileLabel ? receipt : path));
  expect(host.cancel).toHaveBeenCalledTimes(label === fileLabel ? 1 : 0);
  expect(host.confirm).not.toHaveBeenCalled();
  expect(host.direct).not.toHaveBeenCalled();
  expect(dialog()).toBeNull();
  expect(feed()).toContain('Original prompt');
  expect(composer().value).toBe(draft);
});

it('closes an uncommitted review for an incoming permission and rejects late activation', async () => {
  await mount();
  await choose();
  const retired = confirm();
  act(() => event({ type: 'permission_requested', request: {
    id: MESSAGE_ID_2, session_id: SESSION_ID, action: 'read', target: 'demo.rs',
  } }));
  expect(dialog()).toBeNull();
  await click(retired);
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith({ ticket });
  expect(host.confirm).not.toHaveBeenCalled();
});

it('ignores the old confirmation result after the owner changes even if the same session UUID returns', async () => {
  let finish!: (value: WorkspaceSnapshot) => void;
  host.confirm.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
  await mount();
  await choose();
  await click(confirm());
  retireOwner();
  await act(async () => finish(imported));
  expect(dialog()).toBeNull();
  expect(feed()).toContain('Original prompt');
  expect(composer().value).toBe(draft);
});

it('retires the native review on unmount', async () => {
  await mount();
  await choose();
  await act(async () => root.render(null));
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith({ ticket });
  expect(host.confirm).not.toHaveBeenCalled();
});

it('rejects malformed counts and unrelated snapshots without exposing errors or extra fields', async () => {
  host.review.mockRejectedValueOnce(failure).mockResolvedValueOnce({ ...receipt, title: path });
  host.confirm.mockRejectedValueOnce(failure).mockResolvedValueOnce({ ...imported, workspace_path: '/other' });
  await mount();
  await choose();
  expect(dialog()).toBeNull();
  await choose();
  expect(dialog()).toBeNull();
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith({ ticket });
  await choose();
  await click(confirm());
  await choose();
  await click(confirm());
  expect(dialog()).toBeNull();
  expect(feed()).toContain('Original prompt');
  expect(composer().value).toBe(draft);
});

it('keeps pending files with the draft and disables all import commands until the user deals with them', async () => {
  await mount();
  const data = '%PDF-1.4\n%%EOF';
  vi.stubGlobal('FileReader', class {
    result = 'data:application/pdf;base64,' + btoa(data);
    onload?: () => void;
    readAsDataURL() { queueMicrotask(() => this.onload?.()); }
  });
  const file = new File([data], 'draft.pdf', { type: 'application/pdf' });
  const paste = new Event('paste', { bubbles: true, cancelable: true });
  Object.defineProperty(paste, 'clipboardData', { value: { files: [file], types: ['Files'] } });
  await act(async () => { composer().dispatchEvent(paste); });
  expect(container.querySelectorAll('.composer-attachment')).toHaveLength(1);
  await choose(fileLabel, true);
  for (const label of [jsonLabel, textLabel, fileLabel]) {
    const row = container.querySelector('.palette-row[aria-label="' + label + '"]');
    expect(row?.getAttribute('aria-disabled')).toBe('true');
    expect(row?.getAttribute('aria-description')).toBe('Send or remove staged context first');
  }
  await key('Escape');
  expect(host.review).not.toHaveBeenCalled();
  expect(host.open).not.toHaveBeenCalled();
  expect(container.querySelectorAll('.composer-attachment')).toHaveLength(1);
  expect(composer().value).toBe(draft);
});

it('does not overwrite a newer edit when a direct import command returns late', async () => {
  let finish!: (value: WorkspaceSnapshot) => void;
  host.direct.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
  await mount();
  await choose(textLabel);
  expect(host.direct).toHaveBeenCalledExactlyOnceWith({ owner, path, fromOpencode: true });
  act(() => setFieldValue(composer(), 'A later edit', 5));
  await act(async () => finish(imported));
  expect(composer().value).toBe('A later edit');
  expect(feed()).toContain('Original prompt');
});

it('returns a ticket from a picker that finishes after unmount without opening a hidden review', async () => {
  let finish!: (value: unknown) => void;
  host.review.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
  await mount();
  await choose();
  await act(async () => root.render(null));
  await act(async () => finish(receipt));
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith({ ticket });
  expect(host.confirm).not.toHaveBeenCalled();
});

it.each([fileLabel, jsonLabel])('Escape retires a picker before its delayed reply for %s', async (label) => {
  let finish!: (value: unknown) => void;
  (label === fileLabel ? host.review : host.open).mockImplementationOnce(() =>
    new Promise((resolve) => { finish = resolve; }));
  await mount();
  await choose(label);
  await key('Escape');
  await act(async () => finish(label === fileLabel ? receipt : path));
  expect(host.cancel).toHaveBeenCalledTimes(label === fileLabel ? 1 : 0);
  expect(host.confirm).not.toHaveBeenCalled();
  expect(host.direct).not.toHaveBeenCalled();
  expect(dialog()).toBeNull();
  expect(feed()).toContain('Original prompt');
  expect(composer().value).toBe(draft);
});
