// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import * as recordings from '../lib/recordings';
import type { AgentEvent, AsideTarget, WorkspaceSnapshot } from '../contract';
import { DRAFTS_STORAGE_KEY, draftStorageKey, saveDrafts } from '../lib/drafts';
import {
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, model, session, snapshot, SESSION_ID_2,
  textPart, userMessage,
} from './fixtures';
import { defaultPreferences, savePreferences } from '../lib/preferences';

const bridge = vi.hoisted(() => ({
  invoke: async (_name: string, _args?: unknown): Promise<unknown> => undefined,
  event: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: (name: string, args?: unknown) => bridge.invoke(name, args) }));
// Entering any saved chat reads its goal. Track that pre-existing mount
// query separately so a recovery itself must perform no reads at all.
const status = vi.hoisted(() => vi.fn(async (target: AsideTarget) => ({
  session_id: target.chat.session_id, created_at: target.created_at,
  workspace: target.chat.workspace, active_turn: null, goal: null,
})));
vi.mock('../contract', async original => ({ ...await original<typeof import('../contract')>(), readGoal: status }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.event) => {
    if (name === 'agent-event') bridge.event = receive;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const first = session(), other = session({ id: SESSION_ID_2, title: 'Other chat' });
const photo = '資料 例 • café ☕.png';
const png = 'iVBORw0KGgo=';
const pdf = btoa('%PDF-1.4\n%%EOF');
let displayed: WorkspaceSnapshot;
let root: Root;
let host: HTMLElement;
let calls: string[];
let read: string[];
const scroll = Element.prototype.scrollIntoView;
const button = (label: string) => host.querySelector<HTMLButtonElement>('button[aria-label="' + label + '"]')!;
const restore = () => button('Restore unsent attachments');
const tray = () => [...host.querySelectorAll('.composer-attachment')];
const editor = () => host.querySelector<HTMLTextAreaElement>('.composer-input')!;
const pick = (id: string) => act(async () => host.querySelector<HTMLElement>('.session-row[data-session-id="' + id + '"]')!.click());
const click = (target: HTMLElement) => act(async () => { target.focus(); target.click(); });
async function type(value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(editor(), value);
    editor().dispatchEvent(new Event('input', { bubbles: true }));
  });
}
async function attach(name = photo, data = png, mime = 'image/png') {
  const bytes = Uint8Array.from(atob(data), ch => ch.charCodeAt(0));
  const file = new File([bytes], name, { type: mime });
  await act(async () => {
    const paste = new Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(paste, 'clipboardData', { value: { files: [file], types: ['Files'] } });
    editor().dispatchEvent(paste);
  });
}
async function roundTrip() {
  await pick(other.id);
  expect(restore()).toBeNull();
  expect(tray()).toHaveLength(0);
  await pick(first.id);
  expect(tray()).toHaveLength(0);
  expect(restore()).toBeTruthy();
}

beforeEach(async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  localStorage.clear();
  calls = [];
  read = [];
  vi.stubGlobal('FileReader', class {
    result = '';
    onload?: () => void;
    readAsDataURL(file: File) {
      read.push(file.name);
      this.result = 'data:' + file.type + ';base64,' + (file.type === 'application/pdf' ? pdf : png);
      queueMicrotask(() => this.onload?.());
    }
  });
  Element.prototype.scrollIntoView = vi.fn();
  displayed = snapshot({
    session: first, sessions: [first, other],
    models: [model({ input_media: { images: [], pdf: 'unsupported' } })],
  });
  bridge.event = null;
  bridge.invoke = async (name, args) => {
    calls.push(name);
    switch (name) {
      case 'bootstrap': return displayed;
      case 'load_session': {
        const id = (args as { sessionId: string }).sessionId;
        displayed = { ...displayed, session: id === first.id ? first : other };
        return displayed;
      }
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects: [], sessions: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected fixture request');
    }
  };
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  await act(async () => root.render(createElement(App)));
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Element.prototype.scrollIntoView = scroll;
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(calls.filter(name => /^(send_|queue_|steer_|read_|save_)/.test(name))).toEqual([]);
});

it('offers a count only, then restores ordered Unicode files with ordinary media conflicts and no new reads', async () => {
  await attach();
  await attach('plan.pdf', pdf, 'application/pdf');
  expect(tray()).toHaveLength(2);
  const before = [...read];
  await roundTrip();
  expect(host.textContent).toContain('2 unsent attachments');
  expect(host.innerHTML).not.toContain(photo);
  expect(host.innerHTML).not.toContain('plan.pdf');
  expect(JSON.stringify(localStorage)).not.toContain(photo);
  expect(JSON.stringify(localStorage)).not.toContain(png);
  expect(JSON.stringify(localStorage)).not.toContain(pdf);
  const readsBeforeRestore = status.mock.calls.length;
  expect(readsBeforeRestore).toBeGreaterThan(0);
  await click(restore());
  expect(status).toHaveBeenCalledTimes(readsBeforeRestore);
  expect(restore()).toBeNull();
  expect(tray()).toHaveLength(2);
  expect(tray()[0].querySelector('img')?.alt).toBe(photo);
  expect(tray()[0].contains(button('Remove 資料-例-café-.png'))).toBe(true);
  expect(tray()[1].contains(button('Remove plan.pdf'))).toBe(true);
  expect(host.querySelector('.composer-media-conflict')).toBeTruthy();
  expect(host.querySelector<HTMLButtonElement>('.composer-send')!.disabled).toBe(true);
  expect(read).toEqual(before);
  expect(document.activeElement).toBe(editor());
});

it('keeps @mentions linked only after explicit recovery, and discard consumes the old tray once', async () => {
  await attach('plan.pdf', pdf, 'application/pdf');
  await type('Look ');
  await click(button('Mention @plan.pdf'));
  expect(editor().value).toBe('Look @plan.pdf ');
  await roundTrip();
  editor().setSelectionRange(1, 4, 'backward');
  await click(restore());
  expect([editor().selectionStart, editor().selectionEnd, editor().selectionDirection]).toEqual([1, 4, 'backward']);
  expect(editor().value).toBe('Look @plan.pdf ');
  await click(button('Remove plan.pdf'));
  expect(editor().value).toBe('Look ');
  await attach();
  await roundTrip();
  await click(button('Discard unsent attachments'));
  expect(document.activeElement).toBe(editor());
  await pick(other.id);
  await pick(first.id);
  expect(restore()).toBeNull();
  expect(tray()).toHaveLength(0);
  expect(editor().value).toBe('Look ');
});

it('keeps an image-only draft out of empty-chat pruning after its last tab closes', async () => {
  act(() => root.unmount());
  root = createRoot(host);
  localStorage.clear();
  savePreferences({ ...defaultPreferences(), interfaceLayout: 'side', activeTabId: 'original',
    openTabs: [{ id: 'original', sessionId: first.id }, { id: 'other', sessionId: other.id }] });
  let release!: (archives: Record<string, boolean>) => void;
  const archives = new Promise<Record<string, boolean>>(resolve => { release = resolve; });
  const prior = bridge.invoke;
  let keep: string[] = [];
  bridge.invoke = async (name, args) => {
    if (name === 'get_session_archives') return archives;
    if (name === 'list_empty_sessions') return [first.id];
    if (name === 'prune_empty_sessions') {
      keep = (args as { keepIds: string[] }).keepIds;
      return [];
    }
    return prior(name, args);
  };
  await act(async () => root.render(createElement(App)));
  await attach();
  await pick(other.id);
  const tab = host.querySelector<HTMLElement>('[role=tab][data-tab-id="original"]')!;
  await act(async () => {
    tab.dispatchEvent(new MouseEvent('auxclick', { bubbles: true, button: 1 }));
  });
  expect(tab.isConnected).toBe(false);
  await act(async () => release({}));
  expect(keep).toContain(first.id);
  await pick(first.id);
  expect(restore()).toBeTruthy();
  expect(tray()).toHaveLength(0);
});

it.each(['edit', 'attachment', 'external', 'intervening', 'blur'])('rejects a stale restore after %s', async change => {
  await type('Keep this');
  await attach();
  await roundTrip();
  const old = restore();
  if (change === 'edit') {
    await type('Changed');
    await type('Keep this');
  } else if (change === 'attachment') {
    await attach('plan.pdf', pdf, 'application/pdf');
    await click(button('Remove plan.pdf'));
  } else if (change === 'external') {
    saveDrafts({ [draftStorageKey(first.id)]: 'Changed elsewhere' });
  } else if (change === 'intervening') {
    await act(async () => {
      window.dispatchEvent(new StorageEvent('storage', { key: DRAFTS_STORAGE_KEY, newValue: '{"version":1,"drafts":{}}' }));
    });
  } else vi.mocked(document.hasFocus).mockReturnValue(false);
  await click(old);
  expect(tray()).toHaveLength(0);
  expect(editor().value).toBe('Keep this');
  if (change !== 'blur') expect(restore()).toBeNull();
});

const quoted = () => Array.from(host.querySelectorAll<HTMLElement>('[data-testid="composer-quote-preview"]'));
const prompt = 'Inspect the apple tree';
const response = 'Fresh apples 🌳 in the garden';
const comment = 'What about pears 🍐?';
const mixed = () => button('Restore unsent attachments and quotes');
const quotesOnly = () => button('Restore unsent quotes');
async function transcript() {
  const proof = vi.spyOn(recordings, 'attachmentDigest');
  const previous = bridge.invoke;
  const messages = [userMessage(MESSAGE_ID, prompt), assistantMessage(MESSAGE_ID_2, [textPart(response)])];
  bridge.invoke = async (name, args) => {
    const result = await previous(name, args);
    if (name !== 'load_session') return result;
    displayed = { ...displayed, messages: displayed.session?.id === first.id ? messages : [] };
    return displayed;
  };
  await pick(other.id);
  await pick(first.id);
  async function settle() {
    await act(async () => { await Promise.all(proof.mock.results.map(r => r.value)); });
  }
  return { messages, settle, proof };
}
async function quote(role: 'user' | 'assistant') {
  const target = host.querySelector(role === 'user' ? '.turn-bubble-text' : '.turn-feed .md-body')!;
  await act(async () => {
    target.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    const action = getContextMenuRequest()?.sections.flatMap(section => section.items)
      .find(item => item.id === 'quote-message');
    expect(action).toBeDefined();
    hideContextMenu();
    await action!.onSelect();
  });
}

it('restores verified quote cards, comments and files only together on explicit action in their original chat', async () => {
  const { settle } = await transcript();
  await type('Summarize');
  await quote('user');
  await click(host.querySelector('.composer-quote-note')!);
  const note = host.querySelector<HTMLTextAreaElement>('.quote-comment-editor textarea')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(note, comment);
    note.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await click(host.querySelector('.quote-comment-editor .button-primary')!);
  await quote('assistant');
  await attach();
  expect(quoted()).toHaveLength(2);
  await pick(other.id);
  expect(quoted()).toHaveLength(0);
  expect(mixed()).toBeNull();
  expect(host.textContent).not.toContain(comment);
  await pick(first.id);
  await settle();
  expect(quoted()).toHaveLength(0);
  expect(tray()).toHaveLength(0);
  expect(mixed()).toBeTruthy();
  const notice = host.querySelector('.parked-attachments')!;
  expect(notice.textContent).toContain('1 unsent attachment · 2 unsent quotes');
  for (const text of [prompt, response, comment, photo]) {
    expect(notice.innerHTML).not.toContain(text);
    expect(JSON.stringify(localStorage)).not.toContain(text);
  }
  const before = [...calls];
  await click(mixed());
  expect(quoted().map(elem => elem.getAttribute('title'))).toEqual([prompt, response]);
  expect(host.querySelector('.composer-quote-comment')?.textContent).toBe(comment);
  expect(tray()).toHaveLength(1);
  expect(editor().value).toBe('Summarize');
  expect(editor()).toBe(document.activeElement);
  expect(calls).toEqual(before);
});

it('keeps a quote-only prompt recoverable and discards it once without restoring or sending', async () => {
  const { settle } = await transcript();
  await quote('assistant');
  await pick(other.id);
  await pick(first.id);
  await settle();
  expect(quotesOnly()).toBeTruthy();
  expect(restore()).toBeNull();
  const old = quotesOnly();
  await click(button('Discard unsent quotes'));
  await click(old);
  await pick(other.id);
  await pick(first.id);
  await settle();
  expect(quotesOnly()).toBeNull();
  expect(quoted()).toHaveLength(0);
  expect(editor().value).toBe('');
});

it('drops the entire quote set on a changed reply while still offering an explicit file-only recovery', async () => {
  const { messages, settle } = await transcript();
  await quote('user');
  await quote('assistant');
  await attach();
  await pick(other.id);
  messages[1] = assistantMessage(MESSAGE_ID_2, [textPart(response + ' updated')]);
  await pick(first.id);
  await settle();
  expect(mixed()).toBeNull();
  expect(restore()).toBeTruthy();
  await click(restore());
  expect(quoted()).toHaveLength(0);
  expect(tray()).toHaveLength(1);
});

it('ignores a late verification when the source chat has been left or edited', async () => {
  const { proof, settle } = await transcript();
  await quote('user');
  await pick(other.id);
  await settle();
  const digest = await proof.mock.results[0].value;
  let done!: (value: string) => void;
  proof.mockReturnValueOnce(new Promise(resolve => { done = resolve; }));
  await pick(first.id);
  expect(quotesOnly()).toBeNull();
  await type('Different text');
  await pick(other.id);
  await act(async () => done(digest));
  await pick(first.id);
  await settle();
  expect(editor().value).toBe('Different text');
  expect(quoted()).toHaveLength(0);
  expect(quotesOnly()).toBeNull();
});

it.each([false, true])('drops armed restores through a delayed refresh, replacement %s', async replace => {
  await attach();
  await roundTrip();
  const old = restore();
  await act(async () => {
    old.dispatchEvent(new PointerEvent('pointerdown', { button: 0, isPrimary: true, bubbles: true }));
  });
  const prior = bridge.invoke;
  let release!: (snapshot: WorkspaceSnapshot) => void;
  bridge.invoke = (name, args) => name === 'bootstrap' ? new Promise(resolve => { release = resolve; }) : prior(name, args);
  await act(async () => {
    bridge.event!({ payload: { type: 'turn_finished', session_id: first.id, reason: 'completed', steps: 1 } });
  });
  expect(old.isConnected).toBe(false);
  const row = replace ? { ...first, created_at: first.created_at + 1 } : first;
  await act(async () => release({ ...displayed, session: row, sessions: [row, other] }));
  await act(async () => {
    (restore() ?? old).dispatchEvent(new MouseEvent('click', { button: 0, detail: 1, bubbles: true }));
  });
  expect(tray()).toHaveLength(0);
  if (replace) expect(restore()).toBeNull();
  else {
    expect(restore()).not.toBe(old);
    await click(restore());
    expect(tray()).toHaveLength(1);
  }
});
