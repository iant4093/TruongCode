// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import * as recordings from '../lib/recordings';
import * as revisions from '../lib/reviewCommentRevision';
import type { AgentEvent, AsideTarget, QueuedFileRequest, WorkspaceSnapshot } from '../contract';
import { DRAFTS_STORAGE_KEY, draftStorageKey, loadDrafts } from '../lib/drafts';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import {
  writeOtherDrafts,
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, model, session, snapshot, SESSION_ID_2,
  textPart, userMessage,
} from './fixtures';
import { defaultPreferences, savePreferences } from '../lib/preferences';
import {
  enqueuePrompt, FOLLOWUPS_STORAGE_KEY, loadQueueStore, queueForSession, queueStorageKey, saveQueueStore,
} from '../lib/followups';
import { observeTrayVisibility, windowVisible } from '../lib/visibility';
import { MAX_UNSENT_MESSAGES } from '../lib/sendRecovery';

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
  const transcripts = new Map<string, WorkspaceSnapshot['messages']>();
  bridge.invoke = async (name, args) => {
    calls.push(name);
    switch (name) {
      case 'bootstrap': return displayed;
      case 'load_session': {
        const id = (args as { sessionId: string }).sessionId;
        const selected = displayed.sessions.find(chat => chat.id === id)!;
        const key = (chat: typeof selected) =>
          JSON.stringify([displayed.workspace_path, chat.id, chat.created_at, chat.parent_id]);
        expect(args).toEqual({
          sessionId: id,
          target: { workspace: displayed.workspace_path, created_at: selected.created_at, parent_id: selected.parent_id },
        });
        if (displayed.session) transcripts.set(key(displayed.session), displayed.messages);
        displayed = { ...displayed, session: selected, messages: transcripts.get(key(selected)) ?? [] };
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

it.each(['unchanged', 'different owner', 'external edit', 'failed load'])(
  'checks an unsent tray after delayed navigation to a worker and back with %s', async change => {
    act(() => root.unmount());
    root = createRoot(host);
    const worker = { ...other, parent_id: first.id };
    displayed = { ...displayed, sessions: [first, worker] };
    const previous = bridge.invoke;
    let complete!: () => void;
    bridge.invoke = async (name, args) => {
      if (name !== 'load_session') return previous(name, args);
      const returning = (args as { sessionId: string }).sessionId === first.id;
      await new Promise<void>(resolve => { complete = resolve; });
      if (!returning && change === 'failed load') throw new Error('Worker closed');
      const parent = change === 'different owner' ? { ...first, created_at: first.created_at + 4 } : first;
      return { ...displayed, session: returning ? parent : worker };
    };
    await act(async () => root.render(createElement(App)));
    await type('Preserve this draft');
    await attach();
    await pick(worker.id);
    expect(tray()).toHaveLength(1);
    await act(async () => complete());
    if (change === 'failed load') {
      expect(editor().value).toBe('Preserve this draft');
      expect(tray()).toHaveLength(1);
      expect(restore()).toBeNull();
      return;
    }
    expect(host.querySelector('.worker-transcript')).toBeTruthy();
    expect(host.querySelector('.composer-input, .parked-attachments, .composer-attachment')).toBeNull();
    expect(host.innerHTML).not.toContain(photo);
    await pick(first.id);
    expect(restore()).toBeNull();
    if (change === 'external edit') writeOtherDrafts({ [draftStorageKey(first.id)]: 'Changed elsewhere' });
    await act(async () => complete());
    expect(tray()).toHaveLength(0);
    if (change === 'unchanged') {
      expect(editor().value).toBe('Preserve this draft');
      expect(restore()).toBeTruthy();
      await click(restore());
      expect(tray()[0].querySelector('img')?.alt).toBe(photo);
      expect(restore()).toBeNull();
    } else {
      expect(restore()).toBeNull();
    }
    if (change === 'external edit') {
      expect(editor().value).toBe('Preserve this draft');
      await type('New local text');
      expect(editor().value).toBe('New local text');
      expect(loadDrafts()[draftStorageKey(first.id)]).toBe('Changed elsewhere');
      expect(restore()).toBeNull();
    }
    expect(read).toEqual([photo]);
    expect(JSON.stringify(localStorage)).not.toContain(png);
  },
);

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

it.each(['saved', 'unavailable'])('keeps the staged tray when switching during a delayed %s draft', async outcome => {
  await attach();
  vi.stubGlobal('indexedDB', {});
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  let revision: string | undefined;
  vi.spyOn(revisions, 'withReviewRevision').mockImplementation(async (_signal, visit) => {
    await gate;
    if (outcome === 'unavailable') throw new Error('blocked');
    visit({ observed: revision, advance: value => { revision = value; } });
  });
  await type('Latest input');
  await pick(other.id);
  const loads = calls.filter(name => name === 'load_session');
  await act(async () => release());
  expect(loads).toEqual([]);
  if (outcome === 'saved') {
    expect(tray()).toHaveLength(0);
    await pick(first.id);
    expect(restore()).toBeTruthy();
    await click(restore());
  } else {
    expect(calls.filter(name => name === 'load_session')).toEqual([]);
    expect(loadDrafts()).toEqual({});
  }
  expect(editor().value).toBe('Latest input');
  expect(tray()[0].querySelector('img')?.alt).toBe(photo);
  expect(read).toEqual([photo]);
  expect(JSON.stringify(localStorage)).not.toContain(png);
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
    writeOtherDrafts({ [draftStorageKey(first.id)]: 'Changed elsewhere' });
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
async function quote(role: 'user' | 'assistant' | 'selection') {
  const target = host.querySelector(role === 'user' ? '.turn-bubble-text' : '.turn-feed .md-body')!;
  await act(async () => {
    if (role === 'selection') {
      const range = document.createRange();
      range.selectNodeContents(target.querySelector('p')!);
      window.getSelection()!.removeAllRanges();
      window.getSelection()!.addRange(range);
    }
    target.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    const action = getContextMenuRequest()?.sections.flatMap(section => section.items)
      .find(item => item.id === (role === 'selection' ? 'quote-selection' : 'quote-message'));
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

const hold = () => host.querySelector<HTMLButtonElement>('.composer-hold .button')!;
const returnHeld = () => button('Restore held follow-up');
const discardHeld = () => button('Discard held follow-up');
const sent = () => calls.filter(cmd => ['send_prompt', 'send_prompt_to_session', 'steer_prompt'].includes(cmd));

async function remount(busy: boolean) {
  act(() => root.unmount());
  displayed = { ...displayed, busy, running_session_id: busy ? first.id : null, running_session_ids: busy ? [first.id] : [] };
  root = createRoot(host);
  await act(async () => root.render(createElement(App)));
}

async function finishHeld(replace = false) {
  const row = replace ? { ...first, created_at: first.created_at + 1 } : first;
  displayed = { ...displayed, busy: false, running_session_id: null, running_session_ids: [], session: row, sessions: [row, other] };
  await act(async () => {
    bridge.event!({ payload: { type: 'turn_finished', session_id: first.id, reason: 'cancelled', steps: 1 } });
  });
}

it.each(['admission', 'commit'])('keeps files and newer typing through a stale hold at %s', async point => {
  await remount(true);
  await attach();
  await type('Original text');
  vi.stubGlobal('indexedDB', {});
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  let revision: string | undefined;
  vi.spyOn(revisions, 'withReviewRevision').mockImplementation(async (_signal, visit) => {
    if (point === 'admission') await gate;
    visit({ observed: revision, advance: value => { revision = value; } });
    if (point === 'commit') await gate;
  });
  await click(hold());
  expect(editor().value).toBe('Original text');
  expect(tray()).toHaveLength(1);
  expect(loadDrafts()[draftStorageKey(first.id)]).toBe(point === 'admission' ? 'Original text' : undefined);
  await type('Newer input');
  await act(async () => release());
  expect(editor().value).toBe('Newer input');
  expect(loadDrafts()[draftStorageKey(first.id)]).toBe('Newer input');
  expect(returnHeld()).toBeNull();
  expect(tray()[0].querySelector('img')?.alt).toBe(photo);
  expect(JSON.stringify(localStorage)).not.toContain(png);
  expect(sent()).toEqual([]);
});

it('holds ordered files and linked mentions for idle review without persisting, sending or forgetting model checks', async () => {
  await remount(true);
  await attach();
  await attach('plan.pdf', pdf, 'application/pdf');
  await type('Look ');
  await click(button('Mention @plan.pdf'));
  const draft = editor().value;
  expect(draft).toBe('Look @plan.pdf ');
  expect(hold().parentElement!.textContent).toContain('Lost on close or reload');
  await click(hold());
  expect(editor().value).toBe('');
  expect(tray()).toHaveLength(0);
  expect(returnHeld().disabled).toBe(true);
  expect(host.innerHTML).not.toContain('plan.pdf');
  expect(host.innerHTML).not.toContain(photo);
  expect(JSON.stringify(localStorage)).not.toMatch(/iVBOR|plan\.pdf|JVBER|Look/);
  expect(host.querySelector('[data-queue-item]')).toBeNull();
  await pick(other.id);
  expect(returnHeld()).toBeNull();
  await pick(first.id);
  expect(returnHeld().disabled).toBe(true);
  await finishHeld();
  await type('Another thought');
  expect(returnHeld().disabled).toBe(true);
  await type('');
  expect(returnHeld().disabled).toBe(false);
  const before = [...read];
  await click(returnHeld());
  expect(returnHeld()).toBeNull();
  expect(editor().value).toBe(draft);
  expect(tray()[0].querySelector('img')?.alt).toBe(photo);
  expect(tray()[1].contains(button('Remove plan.pdf'))).toBe(true);
  expect(host.querySelector('.composer-media-conflict')).toBeTruthy();
  expect(host.querySelector<HTMLButtonElement>('.composer-send')!.disabled).toBe(true);
  await click(button('Remove plan.pdf'));
  expect(editor().value).toBe('Look ');
  expect(read).toEqual(before);
  expect(sent()).toEqual([]);
});

it.each(['discard', 'reload', 'replacement'])('retires a held files-only prompt on %s without a text queue fallback', async reason => {
  await remount(true);
  await attach();
  await click(hold());
  expect(returnHeld().disabled).toBe(true);
  if (reason === 'reload') await remount(false);
  else if (reason === 'replacement') await finishHeld(true);
  else await click(discardHeld());
  expect(returnHeld()).toBeNull();
  expect(tray()).toHaveLength(0);
  expect(editor().value).toBe('');
  expect(host.querySelector('[data-queue-item]')).toBeNull();
  expect(sent()).toEqual([]);
});

it('preserves both owners when a saved draft changes before a hold or restore', async () => {
  await remount(true);
  await type('Original');
  await attach();
  const key = draftStorageKey(first.id);
  writeOtherDrafts({ [key]: 'Newer' });
  await click(hold());
  expect(editor().value).toBe('Original');
  expect(tray()).toHaveLength(1);
  expect(returnHeld()).toBeNull();
  expect(localStorage.getItem(DRAFTS_STORAGE_KEY)).toContain('Newer');
  writeOtherDrafts({ [key]: 'Original' });
  await click(hold());
  await finishHeld();
  writeOtherDrafts({ [key]: 'External' });
  await click(returnHeld());
  expect(returnHeld()).toBeTruthy();
  expect(editor().value).toBe('');
  expect(tray()).toHaveLength(0);
  expect(localStorage.getItem(DRAFTS_STORAGE_KEY)).toContain('External');
  writeOtherDrafts({});
  await click(returnHeld());
  expect(editor().value).toBe('Original');
  expect(tray()).toHaveLength(1);
  expect(sent()).toEqual([]);
});

it('never transfers a pointer press through a replacement, a cancelled gesture or a new editor revision', async () => {
  await remount(true);
  await type('Original');
  await attach();
  const pointer = async (target: HTMLElement, type: string) => act(async () => {
    target.dispatchEvent(new PointerEvent(type, { button: 0, isPrimary: true, bubbles: true }));
  });
  const release = async (target: HTMLElement) => act(async () => {
    target.dispatchEvent(new MouseEvent('click', { button: 0, detail: 1, bubbles: true }));
  });
  await pointer(hold(), 'pointerdown');
  await pointer(hold(), 'pointercancel');
  await release(hold());
  expect(tray()).toHaveLength(1);
  const firstAction = hold();
  await pointer(firstAction, 'pointerdown');
  await type('Edited');
  await type('Original');
  expect(firstAction.isConnected).toBe(false);
  await release(hold());
  expect(returnHeld()).toBeNull();
  await click(hold());
  await finishHeld();
  await pointer(returnHeld(), 'pointerdown');
  await type('Other');
  await type('');
  await release(returnHeld());
  expect(tray()).toHaveLength(0);
  expect(returnHeld()).toBeTruthy();
  expect(sent()).toEqual([]);
});

it('keeps a later parked files-only draft separate from the earlier held follow-up', async () => {
  await remount(true);
  await type('Held');
  await attach();
  await click(hold());
  await attach('plan.pdf', pdf, 'application/pdf');
  await pick(other.id);
  await pick(first.id);
  await finishHeld();
  expect(returnHeld().disabled).toBe(true);
  await click(restore());
  expect(editor().value).toBe('');
  expect(returnHeld().disabled).toBe(true);
  expect(tray()).toHaveLength(1);
  await click(button('Remove plan.pdf'));
  await click(returnHeld());
  expect(editor().value).toBe('Held');
  expect(tray()).toHaveLength(1);
  expect(tray()[0].querySelector('img')?.alt).toBe(photo);
});

it('keeps every held prompt at capacity, leaves the current tray untouched and restores the selected one only', async () => {
  await remount(true);
  for (let i = 0; i <= MAX_UNSENT_MESSAGES; i++) {
    await type('Request ' + i);
    await attach('sample-' + i + '.png');
    await click(hold());
  }
  const choose = host.querySelector<HTMLSelectElement>('.unsent-picker select')!;
  expect(choose.options).toHaveLength(MAX_UNSENT_MESSAGES);
  expect(editor().value).toBe('Request ' + MAX_UNSENT_MESSAGES);
  expect(tray()[0].querySelector('img')?.alt).toBe('sample-' + MAX_UNSENT_MESSAGES + '.png');
  expect(JSON.stringify(localStorage)).not.toMatch(/iVBOR|sample-|Request 0/);
  await finishHeld();
  await click(button('Remove sample-' + MAX_UNSENT_MESSAGES + '.png'));
  await type('');
  await act(async () => {
    choose.selectedIndex = choose.options.length - 1;
    choose.dispatchEvent(new Event('change', { bubbles: true }));
  });
  await click(returnHeld());
  expect(editor().value).toBe('Request 0');
  expect(tray()[0].querySelector('img')?.alt).toBe('sample-0.png');
  expect(choose.options).toHaveLength(MAX_UNSENT_MESSAGES - 1);
});

it.each(['steer', 'queue'] as const)('retains %s shortcut behavior and requires a distinct Hold action', async followUpBehavior => {
  savePreferences({ ...defaultPreferences(), followUpBehavior });
  await remount(true);
  await type('Review');
  await attach();
  for (const modifiers of [{}, { altKey: true }, { altKey: true, shiftKey: true }]) {
    await act(async () => {
      editor().focus();
      editor().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...modifiers }));
    });
    expect(returnHeld()).toBeNull();
    expect(editor().value).toBe('Review');
    expect(tray()).toHaveLength(1);
    expect(host.querySelector('[data-queue-item]')).toBeNull();
  }
  await click(hold());
  expect(returnHeld()).toBeTruthy();
  expect(tray()).toHaveLength(0);
});


const fileParent = 'aaaa1111-1111-4111-8111-111111111111';
const fileChild = 'bbbb2222-2222-4222-8222-222222222222';
const fileAction = (text: string) => [...host.querySelectorAll<HTMLButtonElement>('.composer-hold button, .unsent-picker button')]
  .find(item => item.textContent === text);

async function busyFiles(response: () => unknown = () => ({ session_id: first.id, turn_id: fileChild }), withFile = true) {
  const previous = bridge.invoke;
  const requests: QueuedFileRequest[] = [];
  bridge.invoke = async (name, args) => {
    if (name !== 'send_queued_files') return previous(name, args);
    requests.push((args as { request: QueuedFileRequest }).request);
    return response();
  };
  displayed = { ...displayed, steer_turn_id: fileParent,
    models: [model({ input_media: { images: ['image/png'], pdf: 'native' } })] };
  await remount(true);
  if (withFile) await attach('brief.pdf', pdf, 'application/pdf');
  return requests;
}

async function completeFiles(overrides: Partial<WorkspaceSnapshot> = {}) {
  displayed = { ...displayed, busy: false, running_session_id: null, running_session_ids: [],
    steer_turn_id: null, ...overrides };
  await act(async () => {
    bridge.event!({ payload: { type: 'turn_finished', session_id: first.id, reason: 'completed', steps: 1 } });
  });
}

it('releases the reviewed files exactly once in order and preserves an independently edited composer', async () => {
  const requests = await busyFiles();
  await attach();
  await type('Check ');
  await click(button('Mention @brief.pdf'));
  await click(fileAction('Queue after turn')!);
  expect(fileAction('Hold instead')).toBeTruthy();
  expect(host.textContent).toContain('Sends after this turn');
  expect(host.textContent).toContain('Review queued follow-up');
  expect(host.textContent).not.toContain('Review held follow-up');
  expect(editor().value).toBe('');
  expect(tray()).toHaveLength(0);
  expect(requests).toEqual([]);
  expect(JSON.stringify(localStorage)).not.toContain(pdf);
  expect(JSON.stringify(localStorage)).not.toContain('Check @brief');
  await type('New draft');
  await completeFiles();
  expect(requests).toEqual([{
    session_id: first.id, workspace_path: displayed.workspace_path, created_at: first.created_at,
    agent: 'build', mode: 'build', model: first.model_id, turn_id: fileParent,
    prompt: expect.stringContaining('[attachment 1 of 2, PDF]'),
    attachments: [
      { name: 'brief.pdf', media_type: 'application/pdf', data: pdf },
      { name: photo, media_type: 'image/png', data: png },
    ],
  }]);
  expect(editor().value).toBe('New draft');
  expect(read).toEqual(['brief.pdf', photo]);
  expect(fileAction('Hold instead')).toBeUndefined();
  expect(host.textContent).not.toContain('Review held follow-up');
  await completeFiles();
  expect(requests).toHaveLength(1);
  expect(editor().value).toBe('New draft');
});

it('can change an attachment-only queue back into manual review without losing bytes', async () => {
  const requests = await busyFiles();
  await click(fileAction('Queue after turn')!);
  await click(fileAction('Hold instead')!);
  expect(returnHeld().disabled).toBe(true);
  await completeFiles();
  await click(returnHeld());
  expect(requests).toEqual([]);
  expect(tray()).toHaveLength(1);
  expect(editor().value).toBe('');
  expect(read).toEqual(['brief.pdf']);
});

it.each(['cancelled', 'other tab', 'blur', 'unsupported', 'new agent', 'new turn'] as const)(
  'revokes automatic file delivery on %s', async kind => {
    const requests = await busyFiles();
    await click(fileAction('Queue after turn')!);
    if (kind === 'other tab') {
      await pick(other.id);
      await pick(first.id);
    }
    if (kind === 'blur') await act(async () => { window.dispatchEvent(new Event('blur')); });
    if (kind === 'cancelled') await finishHeld();
    else await completeFiles(kind === 'unsupported'
      ? { models: [model({ input_media: { pdf: 'unsupported' } })] }
      : kind === 'new agent' ? { agent: 'other' }
      : kind === 'new turn' ? { busy: true, running_session_ids: [first.id],
        running_session_id: first.id, steer_turn_id: fileChild } : {});
    expect(requests).toEqual([]);
    expect(fileAction('Hold instead')).toBeUndefined();
    expect(host.textContent).toContain('Held for review');
  },
);

it('retains an unconfirmed file-only send for explicit review and never retries it', async () => {
  const requests = await busyFiles(() => { throw new Error('private-canary'); });
  await click(fileAction('Queue after turn')!);
  await completeFiles();
  expect(requests.map(r => r.prompt)).toEqual(['']);
  expect(host.textContent).not.toContain('private-canary');
  expect(host.textContent).toContain('Held for review');
  await completeFiles();
  expect(requests).toHaveLength(1);
  await click(returnHeld());
  expect(tray()).toHaveLength(1);
});

it('does not grant automatic authority to a manual hold, restored data or a command', async () => {
  const requests = await busyFiles();
  await type('/tool:read');
  expect(fileAction('Queue after turn')).toBeUndefined();
  await type('ordinary prompt');
  expect(fileAction('Queue after turn')).toBeTruthy();
  await click(hold());
  await completeFiles();
  await click(returnHeld());
  expect(editor().value).toBe('ordinary prompt');
  expect(tray()).toHaveLength(1);
  expect(requests).toEqual([]);
});


it('does not take ownership from an unseen saved queue or bypass a later edit in another window', async () => {
  const requests = await busyFiles();
  const changed = { [queueStorageKey(first.id)]: [{ id: 'later', text: 'Other queue', createdAt: 1 }] };
  await type('Review this');
  expect(saveQueueStore(changed)).toBe(true);
  await click(fileAction('Queue after turn')!);
  expect(tray()).toHaveLength(1);
  expect(editor().value).toBe('Review this');
  expect(requests).toEqual([]);
  localStorage.removeItem(FOLLOWUPS_STORAGE_KEY);
  await click(fileAction('Queue after turn')!);
  expect(fileAction('Hold instead')).toBeTruthy();
  expect(saveQueueStore(changed)).toBe(true);
  await completeFiles();
  expect(requests).toEqual([]);
  expect(host.textContent).toContain('Held for review');
  expect(localStorage.getItem(FOLLOWUPS_STORAGE_KEY)).toContain('Other queue');
  expect(localStorage.getItem(FOLLOWUPS_STORAGE_KEY)).not.toContain('Review this');
});

it('never persists a queued tray or releases text alone after remounting the same pending turn', async () => {
  const requests = await busyFiles();
  await type('Context required');
  await click(fileAction('Queue after turn')!);
  await remount(true);
  expect(fileAction('Hold instead')).toBeUndefined();
  expect(returnHeld()).toBeNull();
  await completeFiles();
  expect(requests).toEqual([]);
  expect(editor().value).toBe('');
  expect(JSON.stringify(localStorage)).not.toMatch(/JVBER|brief\.pdf|Context required/);
});

it('keeps an interrupted admission visible, refuses another submission and retires only a valid receipt', async () => {
  let resolve!: (r: unknown) => void;
  const result = new Promise(r => { resolve = r; });
  const requests = await busyFiles(() => result);
  await click(fileAction('Queue after turn')!);
  await completeFiles();
  expect(requests).toHaveLength(1);
  expect(host.textContent).toContain('Sending queued files');
  expect(fileAction('Hold instead')).toBeUndefined();
  expect(discardHeld()).toBeNull();
  await completeFiles();
  await act(async () => { resolve({ session_id: first.id, turn_id: fileParent }); });
  expect(host.textContent).toContain('Held for review');
  expect(requests).toHaveLength(1);
});


it('keeps the scheduled row selected over both an earlier choice and a newer manual hold', async () => {
  const requests = await busyFiles();
  await type('First note');
  await click(hold());
  await attach('second.pdf', pdf, 'application/pdf');
  await type('Second note');
  await click(hold());
  const picker = () => host.querySelector<HTMLSelectElement>('select[aria-label="Choose an unsent message"]')!;
  await act(async () => {
    picker().selectedIndex = 1;
    picker().dispatchEvent(new Event('change', { bubbles: true }));
  });
  await attach('next.pdf', pdf, 'application/pdf');
  await type('Next note');
  await click(fileAction('Queue after turn')!);
  expect(picker().selectedOptions[0]?.textContent).toContain('queued');
  expect(picker().disabled).toBe(true);
  await attach('last.pdf', pdf, 'application/pdf');
  await type('Last note');
  await click(hold());
  expect(picker().selectedOptions[0]?.textContent).toContain('queued');
  expect(picker().disabled).toBe(true);
  const summary = host.querySelector<HTMLElement>('.unsent-card summary')!;
  expect(summary.textContent).toBe('Review queued follow-up');
  await click(summary);
  await act(async () => {
    summary.parentElement!.dispatchEvent(new Event('toggle'));
  });
  expect(host.querySelector('.unsent-card details')?.textContent).toContain('Next note');
  expect(host.querySelector('.unsent-card details')?.textContent).not.toContain('First note');
  await click(fileAction('Hold instead')!);
  expect(picker().disabled).toBe(false);
  expect(picker().selectedIndex).toBe(1);
  await completeFiles();
  await click(returnHeld());
  expect(editor().value).toBe('Next note');
  expect(requests).toEqual([]);
});

async function busyQuote(withFile = true, selectedAnswer?: string) {
  displayed = { ...displayed, messages: [
    userMessage(MESSAGE_ID, prompt), assistantMessage(MESSAGE_ID_2, [textPart(selectedAnswer ?? response)]),
    userMessage('cccc3333-3333-4333-8333-333333333333', 'Currently running'),
  ] };
  const requests = await busyFiles(undefined, withFile);
  const proof = vi.spyOn(recordings, 'attachmentDigest');
  const direct: { prompt: string; attachments: unknown[] }[] = [];
  const previous = bridge.invoke;
  bridge.invoke = async (name, args) => {
    if (name !== 'send_prompt') return previous(name, args);
    direct.push(args as typeof direct[number]);
    return { session_id: first.id, turn_id: fileChild };
  };
  const settle = async () => act(async () => { await Promise.all(proof.mock.results.map(r => r.value)); });
  if (withFile) {
    await type('Inspect ');
    await click(button('Mention @brief.pdf'));
  }
  await quote(selectedAnswer ? 'selection' : 'user');
  await settle();
  expect(fileAction('Queue after turn')).toBeUndefined();
  expect(hold().textContent).toBe('Hold for review');
  return { proof, requests, settle, direct };
}

async function editQuoteComment(value: string) {
  await click(host.querySelector('.composer-quote-note')!);
  const note = host.querySelector<HTMLTextAreaElement>('.quote-comment-editor textarea')!;
  expect(hold()).toBeNull();
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(note, value);
    note.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await click(host.querySelector('.quote-comment-editor .button-primary')!);
}

it.each(['hold', 'switch', 'change before restoring', 'change before sending'])(
  'keeps only displayed words in a formatted selection through %s', async step => {
    const markdown = 'Check **the** [answer](secret.md) now';
    const visible = 'Check the answer now';
    const { requests, direct, settle } = await busyQuote(false, markdown);
    expect(quoted()[0].textContent).toBe(visible);
    await editQuoteComment(comment);
    const change = () => completeFiles({ messages: [
      displayed.messages[0], assistantMessage(MESSAGE_ID_2, [textPart(markdown.replace('secret.md', 'other.md'))]),
      ...displayed.messages.slice(2),
    ] });
    if (step === 'switch') {
      await completeFiles();
      await pick(other.id);
      await pick(first.id);
      await settle();
      expect(quoted()).toEqual([]);
      await click(quotesOnly());
    } else {
      await click(hold());
      await settle();
      if (step === 'change before restoring') await change();
      else await completeFiles();
      await click(returnHeld());
      await settle();
    }
    expect(requests).toEqual([]);
    expect(direct).toEqual([]);
    expect(JSON.stringify(localStorage)).not.toMatch(/secret\.md|other\.md|Check the answer now/);
    if (step === 'change before restoring') {
      expect(returnHeld()).toBeTruthy();
      expect(quoted()).toEqual([]);
      return;
    }
    expect(quoted()[0].textContent).toBe(visible);
    expect(host.querySelector('.composer-quote-comment')?.textContent).toBe(comment);
    if (step === 'change before sending' || step === 'switch') await change();
    await type('Review it');
    await click(host.querySelector('.composer-send')!);
    await settle();
    if (step === 'hold') {
      expect(direct).toHaveLength(1);
      expect(direct[0].prompt).toBe('Quoted context:\n> [Assistant] ' + visible + '\n\n' + comment + '\n\nReview it');
    } else {
      expect(direct).toEqual([]);
      expect(editor().value).toBe('Review it');
      expect(quoted()[0].textContent).toBe(visible);
    }
    expect(read).toEqual([]);
    expect(requests).toEqual([]);
  });

it.each([
  ['[Source](first.md)', '[Source](second.md)', 'Source'],
  ['Original text', 'Original text revised', 'Original text'],
])('rechecks the source of %s after manual recovery before sending', async (original, changed, visible) => {
  const { requests, direct, settle } = await busyQuote(false, original);
  await completeFiles();
  await pick(other.id);
  await pick(first.id);
  await settle();
  await click(quotesOnly());
  await editQuoteComment(comment);
  await type('Explain');
  await act(async () => {
    editor().focus();
    editor().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', altKey: true, bubbles: true, cancelable: true }));
  });
  expect(host.querySelector('[data-queue-item]')).toBeNull();
  expect(editor().value).toBe('Explain');
  expect(direct).toEqual([]);
  await completeFiles({ messages: [
    displayed.messages[0], assistantMessage(MESSAGE_ID_2, [textPart(changed)]), ...displayed.messages.slice(2),
  ] });
  await click(host.querySelector('.composer-send')!);
  await settle();
  expect(direct).toEqual([]);
  expect(requests).toEqual([]);
  expect(read).toEqual([]);
  expect(editor().value).toBe('Explain');
  expect(quoted().map(card => card.textContent)).toEqual([visible]);
  expect(host.querySelector('.composer-quote-comment')?.textContent).toBe(comment);
  expect(JSON.stringify(localStorage)).not.toMatch(/first\.md|second\.md|Original text|Quoted context/);
  expect(JSON.stringify(localStorage)).not.toContain(comment);
});

it.each(['unchanged', 'new draft', 'new owner'])(
  'checks a recovered user quote during a delayed direct send with %s', async change => {
    const { proof, direct, requests, settle } = await busyQuote(false);
    await completeFiles();
    await pick(other.id);
    await pick(first.id);
    await settle();
    await click(quotesOnly());
    await type('Explain');
    const digest = await proof.mock.results[0].value;
    let release!: () => void;
    proof.mockReturnValueOnce(new Promise(resolve => { release = () => resolve(digest); }));
    const submit = () => act(async () => {
      editor().focus();
      editor().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    const count = proof.mock.calls.length;
    await submit();
    expect(proof).toHaveBeenCalledTimes(count + 1);
    expect(direct).toEqual([]);
    if (change === 'new draft') await type('My newer draft');
    else if (change === 'new owner') await pick(other.id);
    else await submit();
    await act(async () => release());
    await settle();
    expect(requests).toEqual([]);
    expect(read).toEqual([]);
    if (change === 'unchanged') {
      expect(direct).toEqual([{
        prompt: 'Quoted context:\n> [User] ' + prompt + '\n\nExplain',
        displayTarget: { kind: 'chat', sessionId: first.id, workspace: displayed.workspace_path, createdAt: first.created_at },
      }]);
    } else {
      expect(direct).toEqual([]);
      expect(editor().value).toBe(change === 'new owner' ? '' : 'My newer draft');
      expect(quoted()).toHaveLength(change === 'new owner' ? 0 : 1);
    }
  });

async function bareQuoteKeys() {
  for (const altKey of [false, true]) {
    await act(async () => {
      editor().focus();
      editor().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', altKey, bubbles: true, cancelable: true }));
    });
    expect(editor().value).toBe('');
    expect(quoted()).toHaveLength(1);
    expect(localStorage.getItem(FOLLOWUPS_STORAGE_KEY) ?? '').not.toContain(prompt);
  }
}

it('holds and restores a bare transcript quote without permitting Enter, queue or steering to send it', async () => {
  const { requests, direct, proof, settle } = await busyQuote(false);
  expect(editor().title).toContain('Add text or hold for review');
  await bareQuoteKeys();
  await editQuoteComment(comment);
  await click(hold());
  await settle();
  expect(quoted()).toEqual([]);
  expect(returnHeld().disabled).toBe(true);
  expect(host.querySelector('.unsent-card')!.textContent).not.toContain(comment);
  await completeFiles();
  expect(host.querySelector('.unsent-card')!.textContent).toContain('Restore and add text');
  await click(returnHeld());
  await settle();
  expect(returnHeld()).toBeNull();
  await bareQuoteKeys();
  expect(host.querySelector('.composer-quote-comment')?.textContent).toBe(comment);
  expect(direct).toEqual([]);
  expect(requests).toEqual([]);
  await type('Explain');
  const count = proof.mock.calls.length;
  await click(host.querySelector('.composer-send')!);
  await settle();
  expect(proof.mock.calls.length).toBe(count + 1);
  expect(direct).toHaveLength(1);
  expect(direct[0].attachments).toBeUndefined();
  for (const piece of [prompt, comment, 'Explain']) expect(direct[0].prompt.split(piece)).toHaveLength(2);
  expect(read).toEqual([]);
});

it('keeps both ordered transcript quotes through navigation, undo, a held edit and an explicit append', async () => {
  const { requests, direct, settle } = await busyQuote(false);
  await quote('assistant');
  await editQuoteComment(comment);
  await settle();
  await click(hold());
  await settle();
  await pick(other.id);
  expect(returnHeld()).toBeNull();
  await pick(first.id);
  await click(discardHeld());
  expect(returnHeld()).toBeNull();
  await click(undoHeld());
  const collapsed = host.querySelector('.unsent-card')!.textContent!;
  for (const piece of [prompt, response, comment]) {
    expect(collapsed).not.toContain(piece);
    expect(JSON.stringify(localStorage)).not.toContain(piece);
  }
  await toggleDisclosure();
  await click(editHeld());
  await settle();
  expect(heldText().value).toBe('');
  await changeHeld('Follow up');
  await click(saveHeld());
  await settle();
  expect(heldText()).toBeNull();
  const current = 'Newer 🍐 draft';
  await type(current);
  expect(appendHeld()).toBeUndefined();
  await completeFiles();
  await click(appendHeld()!);
  await settle();
  expect(editor().value).toBe(current + '\n\nFollow up');
  expect(quoted()).toHaveLength(2);
  expect(quoted()[0].textContent).toContain(prompt);
  expect(quoted()[1].textContent).toContain(response);
  expect(host.querySelector('.composer-quote-comment')?.textContent).toBe(comment);
  expect(tray()).toEqual([]);
  expect(read).toEqual([]);
  expect(requests).toEqual([]);
  expect(direct).toEqual([]);
});

it.each(['hold', 'restore', 'append', 'send'])('retains a file-free quote on an interrupted %s', async step => {
  const { requests, direct, proof, settle } = await busyQuote(false);
  await type('Question');
  await editQuoteComment(comment);
  if (step !== 'hold') {
    await click(hold());
    await settle();
    await completeFiles();
    if (step === 'append') await type('Newer draft');
    if (step === 'send') {
      await click(returnHeld());
      await settle();
    }
  }
  const answer = await proof.mock.results[0].value;
  let release!: () => void;
  proof.mockReturnValueOnce(new Promise(resolve => { release = () => resolve(answer); }));
  await withTray(async trip => {
    await click(step === 'hold' ? hold() : step === 'append' ? appendHeld()!
      : step === 'restore' ? returnHeld() : host.querySelector('.composer-send')!);
    await act(async () => { trip(); release(); });
    await settle();
  });
  const held = step === 'restore' || step === 'append';
  expect(!!returnHeld()).toBe(held);
  expect(quoted()).toHaveLength(held ? 0 : 1);
  expect(editor().value).toBe(step === 'append' ? 'Newer draft' : held ? '' : 'Question');
  expect(tray()).toEqual([]);
  expect(requests).toEqual([]);
  expect(direct).toEqual([]);
});

it.each(['append', 'send'])('refuses changed transcript history before %s of a file-free hold', async step => {
  const { requests, direct, settle } = await busyQuote(false);
  await click(hold());
  await settle();
  await completeFiles();
  if (step === 'send') {
    await click(returnHeld());
    await settle();
  }
  await type('Keep this');
  await completeFiles({ messages: [userMessage(MESSAGE_ID, prompt + '!'), ...displayed.messages.slice(1)] });
  await click(step === 'send' ? host.querySelector('.composer-send')! : appendHeld()!);
  await settle();
  expect(editor().value).toBe('Keep this');
  expect(!!returnHeld()).toBe(step === 'append');
  expect(quoted()).toHaveLength(step === 'append' ? 0 : 1);
  expect(requests).toEqual([]);
  expect(direct).toEqual([]);
});

it('keeps a file-free quote on a saved draft conflict and retires its hold when the chat is replaced', async () => {
  const { requests, direct, settle } = await busyQuote(false);
  await editQuoteComment(comment);
  writeOtherDrafts({ [draftStorageKey(first.id)]: 'External' });
  await click(hold());
  await settle();
  expect(returnHeld()).toBeNull();
  expect(host.querySelector('.composer-quote-comment')?.textContent).toBe(comment);
  expect(localStorage.getItem(DRAFTS_STORAGE_KEY)).toContain('External');
  writeOtherDrafts({});
  await click(hold());
  await settle();
  const stale = returnHeld();
  expect(stale.disabled).toBe(true);
  await finishHeld(true);
  await click(stale);
  await settle();
  expect(returnHeld()).toBeNull();
  expect(quoted()).toEqual([]);
  expect(editor().value).toBe('');
  expect(JSON.stringify(localStorage)).not.toContain(comment);
  expect(requests).toEqual([]);
  expect(direct).toEqual([]);
});

it('counts each file-free hold against the existing recovery limit and leaves the next draft in place', async () => {
  const { requests, direct, settle } = await busyQuote(false);
  for (let i = 0; i <= MAX_UNSENT_MESSAGES; i++) {
    if (i) await quote('user');
    await type('Question ' + i);
    await click(hold());
    await settle();
  }
  expect(host.querySelector<HTMLSelectElement>('.unsent-picker select')!.options).toHaveLength(MAX_UNSENT_MESSAGES);
  expect(editor().value).toBe('Question ' + MAX_UNSENT_MESSAGES);
  expect(quoted()[0].textContent).toContain(prompt);
  expect(read).toEqual([]);
  expect(requests).toEqual([]);
  expect(direct).toEqual([]);
});

it('holds completed quotes, comments and ordered files together until a separately verified explicit send', async () => {
  const { requests, direct, settle, proof } = await busyQuote();
  await editQuoteComment(comment);
  await quote('assistant');
  await attach();
  await click(hold());
  await settle();
  expect(quoted()).toHaveLength(0);
  expect(tray()).toHaveLength(0);
  expect(editor().value).toBe('');
  expect(returnHeld().disabled).toBe(true);
  const held = host.querySelector('.unsent-picker')!.parentElement!;
  expect(held.textContent).not.toContain(comment);
  expect(held.textContent).not.toContain(prompt);
  const disclosure = held.querySelector('details')!;
  await act(async () => {
    disclosure.open = true;
    disclosure.dispatchEvent(new Event('toggle'));
  });
  for (const piece of [prompt, comment, response, 'Inspect @brief.pdf', '2 attachments · 2 quotes']) {
    expect(disclosure.textContent).toContain(piece);
  }
  await pick(other.id);
  expect(returnHeld()).toBeNull();
  expect(host.textContent).not.toContain(comment);
  await pick(first.id);
  await completeFiles();
  expect(requests).toEqual([]);
  expect(direct).toEqual([]);
  await click(returnHeld());
  await settle();
  expect(returnHeld()).toBeNull();
  expect(tray()).toHaveLength(2);
  expect(quoted()).toHaveLength(2);
  expect(host.querySelector('.composer-quote-comment')?.textContent).toBe(comment);
  expect(editor().value).toBe('Inspect @brief.pdf ');
  expect(read).toEqual(['brief.pdf', photo]);
  await editQuoteComment('Check pears instead');
  await act(async () => {
    editor().focus();
    editor().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', altKey: true, bubbles: true, cancelable: true }));
  });
  await settle();
  expect(direct).toEqual([]);
  expect(quoted()).toHaveLength(2);
  expect(tray()).toHaveLength(2);
  const persisted = JSON.stringify(localStorage);
  for (const value of [prompt, response, comment, 'Check pears instead', pdf, png, photo]) expect(persisted).not.toContain(value);
  expect(direct).toEqual([]);
  const count = proof.mock.calls.length;
  await click(host.querySelector('.composer-send')!);
  await settle();
  expect(proof.mock.calls.length).toBe(count + 2);
  expect(direct).toHaveLength(1);
  for (const piece of [prompt, response, 'Check pears instead', '[attachment 1 of 2, PDF]']) {
    expect(direct[0].prompt.split(piece)).toHaveLength(2);
  }
  expect(direct[0].prompt).not.toContain(comment);
  expect(direct[0].attachments).toEqual([
    { name: 'brief.pdf', media_type: 'application/pdf', data: pdf },
    { name: photo, media_type: 'image/png', data: png },
  ]);
  expect(requests).toEqual([]);
});

it.each(['hold', 'restore', 'send'] as const)('retains the exact manual draft if proof is unavailable at %s', async step => {
  const { proof, requests, direct, settle } = await busyQuote();
  await editQuoteComment(comment);
  if (step === 'hold') proof.mockResolvedValueOnce(null);
  await click(hold());
  await settle();
  if (step !== 'hold') {
    await completeFiles();
    if (step === 'restore') proof.mockResolvedValueOnce(null);
    await click(returnHeld());
    await settle();
    if (step === 'send') {
      proof.mockResolvedValueOnce(null);
      await click(host.querySelector('.composer-send')!);
      await settle();
    }
  }
  if (step === 'restore') {
    expect(returnHeld()).toBeTruthy();
    expect(tray()).toHaveLength(0);
    expect(quoted()).toHaveLength(0);
    expect(editor().value).toBe('');
    await click(returnHeld());
    await settle();
  }
  expect(returnHeld()).toBeNull();
  expect(tray()).toHaveLength(1);
  expect(quoted()).toHaveLength(1);
  expect(editor().value).toBe('Inspect @brief.pdf ');
  expect(host.querySelector('.composer-quote-comment')?.textContent).toBe(comment);
  expect(requests).toEqual([]);
  expect(direct).toEqual([]);
  expect(JSON.stringify(localStorage)).not.toContain(comment);
});

it('keeps a held quote available to review or discard if the source changes before restore', async () => {
  const { requests, direct, settle } = await busyQuote();
  await click(hold());
  await settle();
  await completeFiles({ messages: [userMessage(MESSAGE_ID, prompt + ' today'), ...displayed.messages.slice(1)] });
  await click(returnHeld());
  await settle();
  expect(returnHeld()).toBeTruthy();
  expect(editor().value).toBe('');
  expect(tray()).toHaveLength(0);
  expect(quoted()).toHaveLength(0);
  await click(discardHeld());
  expect(returnHeld()).toBeNull();
  expect(direct).toEqual([]);
  expect(requests).toEqual([]);
});

it.each(['hold', 'restore', 'send'] as const)('does not apply a delayed %s after a newer edit', async step => {
  const { requests, direct, settle, proof } = await busyQuote();
  if (step !== 'hold') {
    await click(hold());
    await settle();
    await completeFiles();
    if (step === 'send') {
      await click(returnHeld());
      await settle();
    }
  }
  const answer = await proof.mock.results[0].value;
  let release!: () => void;
  proof.mockReturnValueOnce(new Promise(resolve => { release = () => resolve(answer); }));
  await click(step === 'hold' ? hold() : step === 'restore' ? returnHeld() : host.querySelector('.composer-send')!);
  await type('Another idea');
  release();
  await settle();
  expect(editor().value).toBe('Another idea');
  expect(!!returnHeld()).toBe(step === 'restore');
  expect(tray()).toHaveLength(step === 'restore' ? 0 : 1);
  expect(quoted()).toHaveLength(step === 'restore' ? 0 : 1);
  expect(requests).toEqual([]);
  expect(direct).toEqual([]);
});

it('requires a fresh unchanged source after restore and leaves the comment for the user to review', async () => {
  const { requests, direct, settle } = await busyQuote();
  await click(hold());
  await settle();
  await completeFiles();
  await click(returnHeld());
  await settle();
  await editQuoteComment(comment);
  await completeFiles({ messages: [userMessage(MESSAGE_ID, prompt + ' tomorrow'), ...displayed.messages.slice(1)] });
  await click(host.querySelector('.composer-send')!);
  await settle();
  expect(editor().value).toBe('Inspect @brief.pdf ');
  expect(quoted()).toHaveLength(1);
  expect(tray()).toHaveLength(1);
  expect(host.querySelector('.composer-quote-comment')?.textContent).toBe(comment);
  expect(requests).toEqual([]);
  expect(direct).toEqual([]);
});

it('prevents queueing restored quotes after the files are removed, even across a second chat switch', async () => {
  const { requests, direct, settle } = await busyQuote();
  await editQuoteComment(comment);
  await click(hold());
  await settle();
  await completeFiles();
  await click(returnHeld());
  await settle();
  await click(button('Remove brief.pdf'));
  await pick(other.id);
  await pick(first.id);
  await settle();
  await click(quotesOnly());
  await act(async () => {
    editor().focus();
    editor().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', altKey: true, bubbles: true, cancelable: true }));
  });
  expect(editor().value).toBe('Inspect ');
  expect(host.querySelector('.composer-quote-comment')?.textContent).toBe(comment);
  expect(host.querySelector('[data-queue-item]')).toBeNull();
  expect(localStorage.getItem(FOLLOWUPS_STORAGE_KEY) ?? '').not.toContain(prompt);
  expect(JSON.stringify(localStorage)).not.toContain(comment);
  expect(requests).toEqual([]);
  expect(direct).toEqual([]);
});

function compactTray() {
  const list = host.querySelector<HTMLElement>('.composer-staged')!;
  Object.defineProperties(list, {
    clientHeight: { value: 40 }, scrollHeight: { value: 220 }, currentCSSZoom: { value: 1.2 },
  });
  const bounds = Element.prototype.getBoundingClientRect;
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    if (this === list) return new DOMRect(0, 80, 320, 48);
    if (this.matches('.composer-hold button')) return new DOMRect(0, 200 - list.scrollTop * 1.2, 120, 24);
    return bounds.call(this);
  });
  return list;
}

it('reveals a file-free Hold again after adding a quote or saving a comment but preserves manual scrolling', async () => {
  const { settle, direct, requests } = await busyQuote(false);
  const list = compactTray();
  await act(async () => { editor().focus(); });
  await quote('assistant');
  await settle();
  expect(list.scrollTop).toBeCloseTo(80);
  list.scrollTop = 0;
  await editQuoteComment(comment);
  expect(document.activeElement).toBe(editor());
  expect(list.scrollTop).toBeCloseTo(80);
  list.scrollTop = 24;
  await type('New prompt');
  expect(list.scrollTop).toBe(24);
  expect(requests).toEqual([]);
  expect(direct).toEqual([]);
});

it('reveals a new mixed hold once inside the compact tray without taking editor focus', async () => {
  const { requests, direct } = await busyQuote();
  await click(button('Remove brief.pdf'));
  const list = compactTray();
  await act(async () => { editor().focus(); });
  editor().setSelectionRange(1, 4, 'backward');
  await attach();
  expect(document.activeElement).toBe(editor());
  expect([editor().selectionStart, editor().selectionEnd, editor().selectionDirection]).toEqual([1, 4, 'backward']);
  expect(list.scrollTop).toBeCloseTo(80);
  list.scrollTop = 17;
  await type('Continue editing');
  expect(list.scrollTop).toBe(17);
  expect(requests).toEqual([]);
  expect(direct).toEqual([]);
});

const keepExcerpt = () => [...host.querySelectorAll<HTMLButtonElement>('.composer-quote-review button')]
  .find(row => row.textContent === 'Keep quoted text');
const snippet = '   api.showPreview(selected);';
const annotation = 'Also check the compact view';
async function busyExcerpt(withFile: boolean) {
  displayed = { ...displayed, steer_turn_id: fileParent,
    models: [model({ input_media: { images: ['image/png'], pdf: 'native' } })], messages: [
      userMessage(MESSAGE_ID, prompt), assistantMessage(MESSAGE_ID_2, [textPart('Open [Source](src/preview.ts)')]),
      userMessage('cccc3333-3333-4333-8333-333333333333', 'Currently running'),
    ] };
  const previous = bridge.invoke;
  const reads: string[] = [];
  const direct: { prompt: string; attachments?: unknown[] }[] = [];
  const content = 'function preview() {\n' + snippet + '\n}';
  bridge.invoke = async (name, args) => {
    if (name === 'read_workspace_file') {
      const path = (args as { path: string }).path;
      reads.push(path);
      return { path, name: 'preview.ts', dir: 'src', extension: 'ts', language: null,
        size: content.length, mtime_ms: 11, binary: false, truncated: false, content };
    }
    if (name === 'workspace_file_stat') return { size: content.length, mtime_ms: 11 };
    if (name === 'send_prompt') {
      direct.push(args as typeof direct[number]);
      return { session_id: first.id, turn_id: fileChild };
    }
    return previous(name, args);
  };
  await remount(true);
  await type('What changed?');
  if (withFile) await attach('brief.pdf', pdf, 'application/pdf');
  await click(host.querySelector('.md-body .md-reply-link')!);
  await act(async () => { await vi.dynamicImportSettled(); });
  await click(host.querySelector('.file-viewer-line[data-line="2"] button')!);
  await click(host.querySelector('.file-context-bar > button')!);
  expect(quoted()[0].textContent).toBe(snippet);
  await editQuoteComment(annotation);
  expect(host.querySelector('.composer-hint')?.textContent === 'Send files when idle').toBe(withFile);
  expect(fileAction('Queue after turn')).toBeUndefined();
  expect(hold().textContent).toBe('Hold for review');
  return { reads, direct };
}

it.each(['park', 'hold', 'park with PDF', 'hold with PDF'])(
  'restores a detached file excerpt via %s, requiring Keep and a separate Send', async mode => {
    const manual = mode.startsWith('hold');
    const withFile = mode.includes('PDF');
    const { reads, direct } = await busyExcerpt(withFile);
    if (manual) {
      await click(hold());
      expect(returnHeld().disabled).toBe(true);
      expect(editor().value).toBe('');
      expect(quoted()).toHaveLength(0);
    }
    await pick(other.id);
    expect(host.textContent).not.toContain(annotation);
    await pick(first.id);
    await completeFiles();
    const action = manual ? returnHeld() : withFile ? mixed() : quotesOnly();
    expect(action).toBeTruthy();
    expect(host.textContent).not.toContain(annotation);
    expect(host.textContent).not.toContain(snippet);
    await click(action);
    expect(editor().value).toBe('What changed?');
    expect(quoted()[0].textContent).toBe(snippet);
    expect(tray()).toHaveLength(withFile ? 1 : 0);
    expect(host.querySelector('.composer-quote-comment')?.textContent).toBe(annotation);
    expect(host.querySelector('.composer-quote-reveal')).toBeNull();
    expect(keepExcerpt()).toBeTruthy();
    await click(host.querySelector('.composer-send')!);
    expect(direct).toEqual([]);
    await click(keepExcerpt()!);
    expect(keepExcerpt()).toBeUndefined();
    expect(direct).toEqual([]);
    await act(async () => {
      editor().focus();
      for (const shiftKey of [false, true]) {
        editor().dispatchEvent(new KeyboardEvent('keydown', {
          key: 'Enter', altKey: true, shiftKey, bubbles: true, cancelable: true,
        }));
      }
    });
    expect(host.querySelector('[data-queue-item]')).toBeNull();
    expect(direct).toEqual([]);
    await click(host.querySelector('.composer-send')!);
    expect(direct).toHaveLength(1);
    for (const text of [snippet, annotation, 'File · src/preview.ts:2', 'What changed?']) {
      expect(direct[0].prompt.split(text)).toHaveLength(2);
    }
    expect(direct[0].attachments).toEqual(withFile ? [{ name: 'brief.pdf', media_type: 'application/pdf', data: pdf }] : undefined);
    expect(reads).toEqual(['src/preview.ts']);
    const stored = JSON.stringify(localStorage);
    for (const value of [snippet, annotation, pdf]) expect(stored).not.toContain(value);
  });

it('expires Keep after editing a restored comment, rejects old gestures and carries no previous decision on return', async () => {
  const { reads, direct } = await busyExcerpt(false);
  await click(hold());
  await completeFiles();
  await click(returnHeld());
  const stale = keepExcerpt()!;
  await click(stale);
  await editQuoteComment('Check instead');
  await click(stale);
  expect(keepExcerpt()).toBeTruthy();
  await click(host.querySelector('.composer-send')!);
  expect(direct).toEqual([]);
  await click(keepExcerpt()!);
  await pick(other.id);
  await pick(first.id);
  await click(quotesOnly());
  expect(keepExcerpt()).toBeTruthy();
  await click(host.querySelector('.composer-send')!);
  expect(direct).toEqual([]);
  expect(reads).toEqual(['src/preview.ts']);
  expect(host.querySelector('.composer-quote-comment')?.textContent).toBe('Check instead');
});

const appendHeld = () => fileAction('Append to draft');

it('appends a busy follow-up to fresh idle text while keeping identical typed filenames unlinked', async () => {
  const requests = await busyFiles();
  await attach();
  await type('Inspect 🍐 ');
  await click(button('Mention @brief.pdf'));
  const held = editor().value;
  await click(hold());
  const current = 'Consider @brief.pdf on 🖥️  \n';
  await type(current);
  expect(appendHeld()).toBeUndefined();
  await completeFiles();
  expect(returnHeld().disabled).toBe(true);
  const prefix = current.trimEnd() + '\n\n';
  await click(appendHeld()!);
  expect(editor().value).toBe(prefix + held);
  expect(returnHeld()).toBeNull();
  expect(tray()).toHaveLength(2);
  expect(tray()[0].contains(button('Remove brief.pdf'))).toBe(true);
  expect(tray()[1].querySelector('img')?.alt).toBe(photo);
  await click(button('Remove brief.pdf'));
  expect(editor().value).toBe(prefix + 'Inspect 🍐 ');
  expect(read).toEqual(['brief.pdf', photo]);
  const stored = JSON.stringify(localStorage);
  for (const data of [photo, pdf, png, '[attachment']) expect(stored).not.toContain(data);
  expect(requests).toEqual([]);
  expect(sent()).toEqual([]);
});

it('appends a files-only hold without changing the current draft or taking a parked tray', async () => {
  const requests = await busyFiles();
  await click(hold());
  await completeFiles();
  expect(appendHeld()).toBeUndefined();
  const current = 'Review this  \n';
  await type(current);
  await attach();
  expect(appendHeld()).toBeUndefined();
  await roundTrip();
  expect(appendHeld()).toBeUndefined();
  await click(restore());
  await click(button('Remove 資料-例-café-.png'));
  expect(appendHeld()).toBeUndefined();
  await type('');
  await type(current);
  await click(appendHeld()!);
  expect(editor().value).toBe(current);
  expect(tray()).toHaveLength(1);
  expect(button('Remove brief.pdf')).toBeTruthy();
  expect(returnHeld()).toBeNull();
  expect(requests).toEqual([]);
});

it('never appends into a command, protected prompt or another window’s changed draft', async () => {
  const requests = await busyFiles();
  await type('Inspect');
  await click(hold());
  await completeFiles();
  for (const draft of [' /build', ' !echo', 'token: secret', '🕊️'.repeat(17_000), '   ']) {
    await type(draft);
    expect(appendHeld()).toBeUndefined();
    expect(returnHeld().disabled).toBe(true);
  }
  await type('');
  await type('Current');
  writeOtherDrafts({ [draftStorageKey(first.id)]: 'External' });
  await click(appendHeld()!);
  expect(editor().value).toBe('Current');
  expect(localStorage.getItem(DRAFTS_STORAGE_KEY)).toContain('External');
  expect(tray()).toHaveLength(0);
  expect(returnHeld()).toBeTruthy();
  expect(requests).toEqual([]);
});

it.each(['edit', 'other chat', 'stale proof', 'source changed'])(
  'retains both sides when a quote check during append encounters %s', async kind => {
    const { direct, requests, proof, settle } = await busyQuote();
    await click(hold());
    await settle();
    await completeFiles();
    const draft = 'Review this first';
    await type(draft);
    const answer = await proof.mock.results[0].value;
    let done!: () => void;
    proof.mockReturnValueOnce(new Promise(resolve => { done = () => resolve(kind === 'stale proof' ? null : answer); }));
    const action = appendHeld()!;
    await click(action);
    if (kind === 'edit') {
      await type('changed');
      await type(draft);
      expect(action.isConnected).toBe(false);
    } else if (kind === 'other chat') {
      await pick(other.id);
      expect(returnHeld()).toBeNull();
      await pick(first.id);
    } else if (kind === 'source changed') {
      await completeFiles({ messages: [userMessage(MESSAGE_ID, prompt + ' tomorrow'), ...displayed.messages.slice(1)] });
    }
    done();
    await settle();
    expect(editor().value).toBe(draft);
    expect(returnHeld()).toBeTruthy();
    expect(quoted()).toHaveLength(0);
    expect(tray()).toHaveLength(0);
    expect(requests).toEqual([]);
    expect(direct).toEqual([]);
  });

it.each([true, false])('requires fresh Keep and independent Send after appending an excerpt (PDF %s)', async withFile => {
  const { reads, direct } = await busyExcerpt(withFile);
  await click(hold());
  await completeFiles();
  await type('Another thought.');
  await click(appendHeld()!);
  const merged = 'Another thought.\n\nWhat changed?';
  expect(editor().value).toBe(merged);
  expect(quoted()[0].textContent).toBe(snippet);
  expect(returnHeld()).toBeNull();
  expect(host.querySelector('.composer-quote-reveal')).toBeNull();
  await click(host.querySelector('.composer-send')!);
  expect(direct).toEqual([]);
  await click(keepExcerpt()!);
  expect(direct).toEqual([]);
  await click(host.querySelector('.composer-send')!);
  expect(direct).toHaveLength(1);
  expect(direct[0].prompt).toContain(merged);
  expect(direct[0].prompt).toContain(annotation);
  expect(direct[0].attachments).toEqual(withFile ? [{ name: 'brief.pdf', media_type: 'application/pdf', data: pdf }] : undefined);
  expect(reads).toEqual(['src/preview.ts']);
});

const disclosure = () => host.querySelector<HTMLDetailsElement>('.unsent-card details')!;
const attachmentLabels = () => [...host.querySelectorAll('.unsent-attachments bdi')].map(e => e.textContent);
async function toggleDisclosure() {
  const details = disclosure();
  await click(details.querySelector('summary')!);
  await act(async () => { details.dispatchEvent(new Event('toggle')); });
}

it('lists distinct held files with the same name in composer order only on explicit review', async () => {
  const requests = await busyFiles();
  await attach('brief.pdf', pdf, 'application/pdf');
  await attach();
  await attach('brief-2.pdf', pdf, 'application/pdf');
  await click(hold());
  const before = [...read];
  expect(disclosure().querySelector('summary')?.getAttribute('aria-description')).toBe('4 attachments · 0 quotes');
  expect(host.innerHTML).not.toMatch(/brief|資料|JVBER|iVBOR/);
  await toggleDisclosure();
  expect(document.activeElement).toBe(disclosure().querySelector('summary'));
  expect(attachmentLabels()).toEqual(['@brief.pdf', '@brief-3.pdf', '@資料-例-café-.png', '@brief-2.pdf']);
  const list = disclosure().querySelector('ol')!;
  expect(list.tabIndex).toBe(0);
  const doc = 'PDF · ' + atob(pdf).length + ' B';
  expect([...list.querySelectorAll('.muted')].map(row => row.textContent)).toEqual([doc, doc, 'Image · 8 B', doc]);
  expect(list.querySelector('img, audio, video, a, iframe, button')).toBeNull();
  expect(disclosure().innerHTML).not.toMatch(/data:image|JVBER|iVBOR/);
  await toggleDisclosure();
  expect(attachmentLabels()).toEqual([]);
  expect(host.innerHTML).not.toMatch(/brief|資料|JVBER|iVBOR/);
  expect(JSON.stringify(localStorage)).not.toMatch(/brief|資料|JVBER|iVBOR/);
  expect(requests).toEqual([]);
  expect(read).toEqual(before);
});

it('keeps attachment labels bounded and inert without revealing URI-like names or paths', async () => {
  await busyFiles();
  await attach('data:private_name.pdf', pdf, 'application/pdf');
  await attach('folder/秘密/報告 12.pdf', pdf, 'application/pdf');
  await attach('あ'.repeat(110) + '.png');
  await click(hold());
  await toggleDisclosure();
  const labels = attachmentLabels();
  expect(labels.slice(0, 3)).toEqual(['@brief.pdf', 'Attachment 2', '@報告-12.pdf']);
  expect(labels).toHaveLength(4);
  expect(Array.from(labels[3]!)).toHaveLength(96);
  expect(disclosure().innerHTML).not.toMatch(/private_name|folder|秘密|data:|JVBER|iVBOR/);
});

it('closes an attachment review on row, cancellation or chat replacement and ignores the retired disclosure', async () => {
  const requests = await busyFiles();
  await click(hold());
  await attach('latest.pdf', pdf, 'application/pdf');
  await click(fileAction('Queue after turn')!);
  await toggleDisclosure();
  const scheduled = disclosure();
  expect(attachmentLabels()).toEqual(['@latest.pdf']);
  await click(fileAction('Hold instead')!);
  expect(scheduled.isConnected).toBe(false);
  expect(attachmentLabels()).toEqual([]);
  await toggleDisclosure();
  const latest = disclosure();
  expect(attachmentLabels()).toEqual(['@latest.pdf']);
  const picker = host.querySelector<HTMLSelectElement>('select[aria-label="Choose an unsent message"]')!;
  await act(async () => {
    picker.selectedIndex = 1;
    picker.dispatchEvent(new Event('change', { bubbles: true }));
  });
  expect(latest.isConnected).toBe(false);
  await act(async () => { latest.dispatchEvent(new Event('toggle')); });
  expect(attachmentLabels()).toEqual([]);
  await toggleDisclosure();
  expect(attachmentLabels()).toEqual(['@brief.pdf']);
  await pick(other.id);
  expect(disclosure()).toBeNull();
  await pick(first.id);
  expect(attachmentLabels()).toEqual([]);
  await completeFiles();
  expect(requests).toEqual([]);
});

it('reviewing queued attachments leaves the displayed draft and previously scheduled delivery unchanged', async () => {
  const requests = await busyFiles();
  await attach();
  await type('Check the files');
  await click(fileAction('Queue after turn')!);
  await type('Another thought');
  await toggleDisclosure();
  expect(attachmentLabels()).toEqual(['@brief.pdf', '@資料-例-café-.png']);
  expect(disclosure().querySelector('pre')?.textContent).toBe('Check the files');
  expect(requests).toEqual([]);
  await completeFiles();
  expect(attachmentLabels()).toEqual([]);
  expect(requests).toHaveLength(1);
  expect(requests[0].attachments).toEqual([
    { name: 'brief.pdf', media_type: 'application/pdf', data: pdf },
    { name: photo, media_type: 'image/png', data: png },
  ]);
  expect(editor().value).toBe('Another thought');
  expect(read).toEqual(['brief.pdf', photo]);
});

const editHeld = () => host.querySelector<HTMLButtonElement>('.held-edit-open')!;
const heldText = () => host.querySelector<HTMLTextAreaElement>('.held-edit textarea')!;
const saveHeld = () => host.querySelector<HTMLButtonElement>('.held-edit .button-primary')!;
const cancelEdit = () => host.querySelector<HTMLButtonElement>('.held-edit .button-quiet')!;
async function changeHeld(value: string) {
  await act(async () => {
    const area = heldText();
    area.focus();
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(area, value);
    area.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

it('edits only a manual hold, keeping comments, quoted sources, ordered files and linked offsets through explicit send', async () => {
  const { requests, direct, settle } = await busyQuote();
  await editQuoteComment(comment);
  await attach();
  await click(hold());
  await settle();
  await toggleDisclosure();
  await click(editHeld());
  await settle();
  expect(document.activeElement).toBe(heldText());
  expect(heldText().value).toBe('Inspect @brief.pdf ');
  expect(disclosure().textContent).toContain(comment);
  expect(returnHeld().disabled).toBe(true);
  expect(discardHeld().disabled).toBe(true);
  await changeHeld('Inspect @brief.pdf @brief.pdf ');
  expect(saveHeld().disabled).toBe(true);
  expect(heldText().getAttribute('aria-invalid')).toBe('true');
  await changeHeld('Inspect @brief.pdf ');
  const revised = '🦋 Please inspect @brief.pdf ';
  await changeHeld(revised);
  expect(saveHeld().disabled).toBe(false);
  await click(saveHeld());
  await settle();
  expect(document.activeElement).toBe(editHeld());
  expect(heldText()).toBeNull();
  expect(disclosure().textContent).toContain(revised);
  expect(editor().value).toBe('');
  expect(tray()).toEqual([]);
  expect(quoted()).toEqual([]);
  expect(JSON.stringify(localStorage)).not.toContain(revised);
  await completeFiles();
  expect(direct).toEqual([]);
  expect(requests).toEqual([]);
  await click(returnHeld());
  await settle();
  expect(editor().value).toBe(revised);
  expect(quoted()).toHaveLength(1);
  expect(tray()).toHaveLength(2);
  expect(direct).toEqual([]);
  await click(host.querySelector('.composer-send')!);
  await settle();
  expect(direct).toHaveLength(1);
  for (const piece of ['🦋 Please inspect', prompt, comment, '[attachment 1 of 2, PDF]']) {
    expect(direct[0].prompt.split(piece)).toHaveLength(2);
  }
  expect(direct[0].attachments).toEqual([
    { name: 'brief.pdf', media_type: 'application/pdf', data: pdf },
    { name: photo, media_type: 'image/png', data: png },
  ]);
  expect(read).toEqual(['brief.pdf', photo]);
  expect(requests).toEqual([]);
});

it('keeps files-only edits private through disclosure and chat changes, with a separate cancel and no command path', async () => {
  const requests = await busyFiles();
  await click(fileAction('Queue after turn')!);
  await toggleDisclosure();
  expect(editHeld()).toBeNull();
  await click(fileAction('Hold instead')!);
  await toggleDisclosure();
  await click(editHeld());
  expect(heldText().value).toBe('');
  await changeHeld('   /compact');
  expect(saveHeld().disabled).toBe(true);
  await changeHeld('My private note');
  await type('Keep this composer draft');
  await toggleDisclosure();
  expect(host.textContent).not.toContain('My private note');
  expect(heldText()).toBeNull();
  expect(discardHeld().disabled).toBe(true);
  await pick(other.id);
  expect(disclosure()).toBeNull();
  await pick(first.id);
  await completeFiles();
  expect(disclosure().open).toBe(false);
  await toggleDisclosure();
  expect(heldText().value).toBe('My private note');
  expect(appendHeld()).toBeUndefined();
  expect(editor().value).toBe('Keep this composer draft');
  expect(JSON.stringify(localStorage)).not.toContain('My private note');
  await act(async () => {
    heldText().focus();
    for (const key of [{ key: 'Enter', ctrlKey: true }, { key: 'Escape', isComposing: true }]) {
      heldText().dispatchEvent(new KeyboardEvent('keydown', { ...key, bubbles: true, cancelable: true }));
    }
  });
  expect(heldText().value).toBe('My private note');
  await act(async () => {
    heldText().dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  });
  expect(heldText()).toBeNull();
  expect(document.activeElement).toBe(editHeld());
  // Returning from another chat does not authorize appending into a restored draft.
  expect(editor().value).toBe('Keep this composer draft');
  expect(appendHeld()).toBeUndefined();
  await type('');
  await type('Keep this composer draft');
  await click(appendHeld()!);
  expect(editor().value).toBe('Keep this composer draft');
  expect(tray()).toHaveLength(1);
  expect(requests).toEqual([]);
  expect(sent()).toEqual([]);
});

it.each(['edited', 'cancelled', 'other chat', 'storage', 'source changed', 'blur', 'proof unavailable'])(
  'refuses a late held text save after %s without replacing the original or touching the composer', async kind => {
    const { requests, direct, proof, settle } = await busyQuote();
    await click(hold());
    await settle();
    await toggleDisclosure();
    await click(editHeld());
    await settle();
    const revised = 'Review @brief.pdf ';
    await changeHeld(revised);
    const answer = await proof.mock.results[0].value;
    let done!: () => void;
    proof.mockReturnValueOnce(new Promise(resolve => { done = () => resolve(kind === 'proof unavailable' ? null : answer); }));
    await click(saveHeld());
    expect(done).toBeTypeOf('function');
    if (kind === 'edited') {
      await changeHeld('Newer ' + revised);
      await changeHeld(revised);
    } else if (kind === 'cancelled') {
      await click(cancelEdit());
    } else if (kind === 'other chat') {
      await pick(other.id);
      await pick(first.id);
      await toggleDisclosure();
    } else if (kind === 'storage') {
      writeOtherDrafts({ [draftStorageKey(first.id)]: 'From another window' });
    } else if (kind === 'source changed') {
      await completeFiles({ messages: [userMessage(MESSAGE_ID, prompt + ' tomorrow'), ...displayed.messages.slice(1)] });
    } else if (kind === 'blur') {
      await act(async () => { window.dispatchEvent(new Event('blur')); });
    }
    done();
    await settle();
    if (kind !== 'cancelled') {
      expect(heldText().value).toBe(revised);
      await click(cancelEdit());
    }
    expect(heldText()).toBeNull();
    expect(disclosure().textContent).toContain('Inspect @brief.pdf');
    expect(editor().value).toBe('');
    expect(quoted()).toEqual([]);
    expect(tray()).toEqual([]);
    if (kind === 'storage') expect(localStorage.getItem(DRAFTS_STORAGE_KEY)).toContain('From another window');
    expect(requests).toEqual([]);
    expect(direct).toEqual([]);
  });

it('still requires Restore, Keep and direct Send for a saved edit around a detached excerpt', async () => {
  const { reads, direct } = await busyExcerpt(true);
  await click(hold());
  await toggleDisclosure();
  await click(editHeld());
  await changeHeld('Check the selection');
  await click(saveHeld());
  await completeFiles();
  await click(returnHeld());
  expect(editor().value).toBe('Check the selection');
  expect(quoted()[0].textContent).toBe(snippet);
  await click(host.querySelector('.composer-send')!);
  expect(direct).toEqual([]);
  await click(keepExcerpt()!);
  expect(direct).toEqual([]);
  await click(host.querySelector('.composer-send')!);
  expect(direct).toHaveLength(1);
  expect(direct[0].prompt).toContain('Check the selection');
  expect(direct[0].prompt).toContain(annotation);
  expect(reads).toEqual(['src/preview.ts']);
});

const undoHeld = () => button('Undo discarding held follow-up');

it('undoes a discarded manual follow-up with comments, files and marks but leaves the composer and sending alone', async () => {
  const { requests, proof, direct, settle } = await busyQuote();
  await editQuoteComment(comment);
  await click(hold());
  await settle();
  const checks = proof.mock.calls.length;
  await click(discardHeld());
  expect(returnHeld()).toBeNull();
  expect(document.activeElement).toBe(undoHeld());
  const notice = undoHeld().closest('.toast')!;
  for (const piece of [prompt, comment, 'Inspect', 'brief.pdf', pdf]) expect(notice.textContent).not.toContain(piece);
  await type('Keep my new draft');
  await act(async () => {
    window.dispatchEvent(new StorageEvent('storage', { key: DRAFTS_STORAGE_KEY }));
    window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY,
      newValue: JSON.stringify({ version: 1, hidden: [other.id] }) }));
  });
  const action = undoHeld();
  const persisted = JSON.stringify(localStorage);
  await click(action);
  expect(undoHeld()).toBeNull();
  expect(document.activeElement).toBe(disclosure().querySelector('summary'));
  expect(returnHeld().disabled).toBe(true);
  expect(disclosure().open).toBe(false);
  expect(editor().value).toBe('Keep my new draft');
  expect(tray()).toEqual([]);
  expect(quoted()).toEqual([]);
  expect(proof.mock.calls.length).toBe(checks);
  expect(JSON.stringify(localStorage)).toBe(persisted);
  await click(action);
  expect(host.querySelector('.unsent-picker select')).toBeNull();
  await completeFiles();
  expect(requests).toEqual([]);
  expect(direct).toEqual([]);
  await type('');
  await click(returnHeld());
  await settle();
  expect(editor().value).toBe('Inspect @brief.pdf ');
  expect(host.querySelector('.composer-quote-comment')?.textContent).toBe(comment);
  expect(tray()).toHaveLength(1);
  expect(read).toEqual(['brief.pdf']);
  expect(direct).toEqual([]);
  await click(host.querySelector('.composer-send')!);
  await settle();
  expect(direct).toHaveLength(1);
  for (const piece of [prompt, comment, '[attachment 1 of 1, PDF]']) expect(direct[0].prompt.split(piece)).toHaveLength(2);
  expect(direct[0].attachments).toEqual([{ name: 'brief.pdf', media_type: 'application/pdf', data: pdf }]);
  expect(requests).toEqual([]);
});

it.each(['switch', 'replace', 'blur', 'hidden', 'tray', 'archive', 'external', 'dismiss', 'expiry', 'new hold', 'reload'])(
  'retires a discarded held follow-up on %s and refuses stale controls', async kind => {
    const requests = await busyFiles();
    await click(hold());
    await click(discardHeld());
    const previous = undoHeld();
    expect(previous).toBeTruthy();
    if (kind === 'switch') {
      await pick(other.id);
      expect(undoHeld()).toBeNull();
      await pick(first.id);
    } else if (kind === 'replace') {
      await finishHeld(true);
    } else if (kind === 'blur' || kind === 'hidden') {
      await act(async () => {
        if (kind === 'blur') window.dispatchEvent(new Event('blur'));
        else document.dispatchEvent(new Event('visibilitychange'));
      });
    } else if (kind === 'tray') {
      await act(async () => { window.dispatchEvent(new Event('truongcode-tray-visibility')); });
    } else if (kind === 'archive') {
      await act(async () => {
        window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY,
          newValue: JSON.stringify({ version: 1, hidden: [first.id] }) }));
      });
    } else if (kind === 'external') {
      await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: null })); });
    } else if (kind === 'dismiss') {
      await click(previous.closest('.toast')!.querySelector('.toast-close')!);
    } else if (kind === 'expiry') {
      vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 8_001);
      await click(previous);
    } else if (kind === 'new hold') {
      await attach();
      await type('Another note');
      await click(hold());
    } else {
      await remount(false);
    }
    expect(undoHeld()).toBeNull();
    await click(previous);
    if (kind === 'new hold') {
      expect(host.querySelector('.unsent-picker select')).toBeNull();
      await toggleDisclosure();
      expect(disclosure().textContent).toContain('Another note');
      expect(disclosure().textContent).not.toContain('@brief.pdf');
    } else expect(returnHeld()).toBeNull();
    expect(editor().value).toBe('');
    expect(tray()).toEqual([]);
    expect(requests).toEqual([]);
    expect(sent()).toEqual([]);
  });

it('undoes only the last discard of a matching manual row and never restores automatic authority', async () => {
  const requests = await busyFiles();
  await type('Same text');
  await click(hold());
  await attach();
  await type('Same text');
  await click(fileAction('Queue after turn')!);
  expect(discardHeld()).toBeNull();
  expect(undoHeld()).toBeNull();
  await click(fileAction('Hold instead')!);
  await click(discardHeld());
  const retired = undoHeld();
  await click(discardHeld());
  expect(host.querySelectorAll('[data-held-undo]')).toHaveLength(1);
  expect(retired.isConnected).toBe(false);
  await click(retired);
  expect(returnHeld()).toBeNull();
  await click(undoHeld());
  expect(host.querySelector('.unsent-picker select')).toBeNull();
  await toggleDisclosure();
  expect(attachmentLabels()).toEqual(['@brief.pdf']);
  await completeFiles();
  expect(returnHeld().disabled).toBe(false);
  expect(editor().value).toBe('');
  expect(requests).toEqual([]);
  expect(sent()).toEqual([]);
});

it('never reopens a stale restore callback across a held discard and Undo', async () => {
  const { requests, proof, settle, direct } = await busyQuote();
  await click(hold());
  await settle();
  await completeFiles();
  const answer = await proof.mock.results[0].value;
  let release!: () => void;
  proof.mockReturnValueOnce(new Promise(resolve => { release = () => resolve(answer); }));
  await click(returnHeld());
  await click(discardHeld());
  await click(undoHeld());
  release();
  await settle();
  expect(returnHeld()).toBeTruthy();
  expect(editor().value).toBe('');
  expect(tray()).toEqual([]);
  expect(quoted()).toEqual([]);
  expect(requests).toEqual([]);
  expect(direct).toEqual([]);
});

it('requires a separate Restore and Keep after undoing a discarded excerpt without reading it again', async () => {
  const { reads, direct } = await busyExcerpt(false);
  await click(hold());
  await click(discardHeld());
  await click(undoHeld());
  await completeFiles();
  await click(returnHeld());
  expect(quoted()[0].textContent).toBe(snippet);
  await click(host.querySelector('.composer-send')!);
  expect(direct).toEqual([]);
  await click(keepExcerpt()!);
  expect(direct).toEqual([]);
  expect(reads).toEqual(['src/preview.ts']);
});

// The Windows tray lifecycle can be the only signal. Keep the document
// visible and focused and send no blur, even during the pending refresh.
async function withTray(check: (hideAndShow: () => void) => Promise<void>) {
  let visible = true;
  const signals = new Map<boolean, () => void>();
  const stop = observeTrayVisibility(async (hidden, notify) => {
    signals.set(hidden, notify);
    return () => signals.delete(hidden);
  }, async () => visible);
  try {
    await act(async () => {});
    await check(() => {
      visible = false;
      signals.get(true)!();
      expect(document.hidden).toBe(false);
      expect(document.hasFocus()).toBe(true);
      expect(windowVisible()).toBe(false);
      visible = true;
      signals.get(false)!();
    });
    expect(windowVisible()).toBe(true);
  } finally {
    act(stop);
  }
}

it.each(['admission', 'waiting', 'turn finish', 'refresh'])(
  'keeps files for review across a native hide during %s without needing blur or a hidden document', async phase => {
    const requests = await busyFiles();
    await type('Read ');
    await click(button('Mention @brief.pdf'));
    await withTray(async trip => {
      const queue = fileAction('Queue after turn')!;
      if (phase === 'admission') {
        await act(async () => {
          queue.focus();
          queue.click();
          trip();
        });
      } else {
        await click(queue);
        expect(fileAction('Hold instead')).toBeTruthy();
      }
      await type('Newer draft');
      if (phase === 'waiting') {
        expect(host.querySelector('.unsent-card')?.textContent).toContain('leaving this window keeps these files for review');
        await act(async () => trip());
      } else if (phase === 'turn finish') {
        displayed = { ...displayed, busy: false, running_session_id: null, running_session_ids: [], steer_turn_id: null };
        await act(async () => {
          bridge.event!({ payload: { type: 'turn_finished', session_id: first.id, reason: 'completed', steps: 1 } });
          trip();
        });
      } else if (phase === 'refresh') {
        const previous = bridge.invoke;
        let release!: () => void;
        bridge.invoke = async (name, args) => {
          if (name === 'bootstrap') {
            bridge.invoke = previous;
            await new Promise<void>(resolve => { release = resolve; });
          }
          return previous(name, args);
        };
        await completeFiles();
        expect(release).toBeTypeOf('function');
        await act(async () => { trip(); release(); });
      }
      expect(fileAction('Hold instead')).toBeUndefined();
      expect(returnHeld()).toBeTruthy();
      await completeFiles();
      await completeFiles();
      expect(requests).toEqual([]);
      expect(editor().value).toBe('Newer draft');
      expect(tray()).toEqual([]);
      await type('');
      await click(returnHeld());
      expect(editor().value).toBe('Read @brief.pdf ');
      expect(tray()).toHaveLength(1);
      expect(read).toEqual(['brief.pdf']);
      expect(requests).toEqual([]);
    });
  });

it('requires a fresh gesture after the tray hides and shows while an attachment button is pressed', async () => {
  const requests = await busyFiles();
  await withTray(async trip => {
    for (const label of ['Hold for review', 'Queue after turn']) {
      const old = fileAction(label)!;
      await act(async () => {
        old.dispatchEvent(new PointerEvent('pointerdown', { button: 0, isPrimary: true, bubbles: true }));
        trip();
      });
      expect(old.isConnected).toBe(false);
      await act(async () => {
        old.click();
        fileAction(label)!.dispatchEvent(new MouseEvent('click', { detail: 1, bubbles: true }));
      });
      expect(returnHeld()).toBeNull();
      expect(tray()).toHaveLength(1);
      expect(fileAction('Hold instead')).toBeUndefined();
    }
    await click(fileAction('Queue after turn')!);
    await completeFiles();
    expect(requests).toHaveLength(1);
  });
});

it('leaves a delayed quote hold in the original composer if the tray interrupts its review', async () => {
  const { requests, direct, proof, settle } = await busyQuote();
  const answer = await proof.mock.results[0].value;
  let release!: () => void;
  proof.mockReturnValueOnce(new Promise(resolve => { release = () => resolve(answer); }));
  await withTray(async trip => {
    await click(hold());
    await act(async () => { trip(); release(); });
    await settle();
    expect(returnHeld()).toBeNull();
    expect(editor().value).toBe('Inspect @brief.pdf ');
    expect(quoted()).toHaveLength(1);
    expect(tray()).toHaveLength(1);
    expect(direct).toEqual([]);
    expect(requests).toEqual([]);
  });
});

it('keeps the receipt of an already submitted follow-up through a tray hide without sending twice', async () => {
  let release!: () => void;
  const result = new Promise(resolve => { release = () => resolve({ session_id: first.id, turn_id: fileChild }); });
  const requests = await busyFiles(() => result);
  await withTray(async trip => {
    await click(fileAction('Queue after turn')!);
    await completeFiles();
    await act(async () => trip());
    expect(requests).toHaveLength(1);
    expect(host.textContent).toContain('Sending queued files');
    await act(async () => release());
    expect(host.querySelector('.unsent-card')).toBeNull();
    expect(requests).toHaveLength(1);
  });
});

it.each([false, true])('keeps a background text queue independent of foreground files (tray hide %s)', async hide => {
  const target = { kind: 'chat' as const, workspace: displayed.workspace_path, sessionId: other.id, createdAt: other.created_at };
  const text = 'For the other chat';
  expect(saveQueueStore(enqueuePrompt(loadQueueStore(), other.id, text, { target }).store)).toBe(true);
  const background: unknown[] = [];
  let concurrent = true;
  const previous = bridge.invoke;
  bridge.invoke = async (name, args) => {
    if (name === 'send_prompt_to_session') {
      background.push(args);
      return { session_id: other.id, turn_id: fileChild };
    }
    if (name === 'bootstrap' && concurrent) return { ...displayed, running_session_ids: [first.id, other.id] };
    return previous(name, args);
  };
  const requests = await busyFiles();
  await withTray(async trip => {
    await click(fileAction('Queue after turn')!);
    expect(fileAction('Hold instead')).toBeTruthy();
    concurrent = false;
    await act(async () => {
      if (hide) trip();
      bridge.event!({ payload: { type: 'turn_finished', session_id: other.id, reason: 'completed', steps: 2 } });
    });
    expect(background).toEqual([expect.objectContaining({ sessionId: other.id, prompt: text, queueTarget: target })]);
    expect(queueForSession(loadQueueStore(), other.id)).toEqual([]);
    expect(requests).toEqual([]);
    await completeFiles();
    expect(requests).toHaveLength(hide ? 0 : 1);
    expect(!!returnHeld()).toBe(hide);
    expect(background).toHaveLength(1);
  });
});

it.each(['restore', 'append', 'send'])(
  'retires a quote check during %s on native hide, accepting only a fresh decision after showing', async step => {
    const { requests, direct, proof, settle } = await busyQuote();
    await click(hold());
    await settle();
    await completeFiles();
    const draft = step === 'append' ? 'Existing draft' : '';
    if (step === 'send') {
      await click(returnHeld());
      await settle();
    } else if (draft) await type(draft);
    const decide = () => click(step === 'send' ? host.querySelector('.composer-send')!
      : step === 'append' ? appendHeld()! : returnHeld());
    const answer = await proof.mock.results[0].value;
    let release!: () => void;
    proof.mockReturnValueOnce(new Promise(resolve => { release = () => resolve(answer); }));
    await withTray(async trip => {
      await decide();
      expect(release).toBeTypeOf('function');
      await act(async () => { trip(); await Promise.resolve(); release(); });
      await settle();
      expect(direct).toEqual([]);
      expect(editor().value).toBe(step === 'send' ? 'Inspect @brief.pdf ' : draft);
      expect(quoted()).toHaveLength(step === 'send' ? 1 : 0);
      expect(tray()).toHaveLength(step === 'send' ? 1 : 0);
      expect(!!returnHeld()).toBe(step !== 'send');
      await decide();
      await settle();
      if (step === 'send') expect(direct).toHaveLength(1);
      else {
        expect(direct).toEqual([]);
        expect(editor().value).toBe((draft ? draft + '\n\n' : '') + 'Inspect @brief.pdf ');
        expect(tray()).toHaveLength(1);
        expect(quoted()).toHaveLength(1);
      }
      expect(requests).toEqual([]);
    });
  });

async function requestMove(id: string) {
  await act(async () => {
    host.querySelector('.session-row[data-session-id="' + id + '"]')!
      .dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, button: 2 }));
  });
  await click(document.querySelector<HTMLButtonElement>('[data-session-action="move"]')!);
}

it.each(['active', 'background', 'other hold'])('protects a held follow-up before Move for %s', async kind => {
  await remount(true);
  await type('Private held text');
  await attach();
  await click(hold());
  await finishHeld();
  if (kind !== 'active') await pick(other.id);
  await requestMove(kind === 'other hold' ? other.id : first.id);
  expect(calls).not.toContain('move_session_targets');
  expect(calls).not.toContain('move_session');
  expect(host.textContent).toContain('Restore and save');
  expect(host.querySelector('.toast')?.textContent).not.toContain('Private held text');
  if (kind !== 'active') await pick(first.id);
  await click(returnHeld());
  expect(editor().value).toBe('Private held text');
  expect(tray()).toHaveLength(1);
  expect(sent()).toEqual([]);
});

it('protects a failed send and the newer draft independently before Move', async () => {
  const previous = bridge.invoke;
  let reject!: () => void;
  bridge.invoke = async (name, args) => {
    if (name !== 'send_prompt') return previous(name, args);
    return new Promise((_, fail) => { reject = () => fail(Error('Synthetic failure')); });
  };
  await type('Earlier private message');
  await act(async () => {
    editor().focus();
    editor().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
  });
  await type('Keep my new draft');
  await act(async () => reject());
  await requestMove(first.id);
  expect(calls).not.toContain('move_session_targets');
  expect(calls).not.toContain('move_session');
  expect(host.textContent).toContain('Restore and save');
  expect(editor().value).toBe('Keep my new draft');
  expect(button('Discard unsent message')).toBeTruthy();
});

it('releases a proposed move when this chat still owns a held message', async () => {
  const previous = bridge.invoke;
  const discarded: unknown[] = [];
  bridge.invoke = async (name, args) => {
    if (name !== 'discard_session_move') return previous(name, args);
    discarded.push(args);
  };
  await remount(true);
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  await attach();
  await click(hold());
  displayed = { ...displayed, proposed_move: { request_id: 'suggested', session_id: first.id, destination: '/work/other' } };
  await finishHeld();
  expect(discarded).toEqual([{ reviewId: 'suggested' }]);
  expect(calls).not.toContain('move_session_targets');
  expect(returnHeld().disabled).toBe(false);
  expect(sent()).toEqual([]);
});

function recoveryProjects(original: WorkspaceSnapshot, replacement = false) {
  const previous = bridge.invoke;
  const source = original.workspace_path;
  const away = '/work/elsewhere';
  bridge.invoke = async (name, args) => {
    if (name === 'list_projects') return [source, away].map(path =>
      ({ path, name: path.split('/').at(-1), session_count: 1, updated_at: 1 }));
    if (name === 'open_workspace') {
      const changed = session({ created_at: first.created_at + 1, title: 'Replacement' });
      displayed = (args as { path: string }).path === away
        ? snapshot({ workspace_path: away, sessions: [], session: null })
        : replacement ? { ...original, sessions: [changed, other], session: changed } : original;
      return displayed;
    }
    return previous(name, args);
  };
  return async (returning: boolean) => {
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'o', code: 'KeyO', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
      }));
    });
    const path = returning ? source : away;
    await click(host.querySelector<HTMLElement>('.palette-project-row[data-path="' + path + '"]')!);
    expect(displayed.workspace_path).toBe(path);
  };
}

it.each(['return', 'replacement', 'discard', 'undo', 'limit'])(
  'keeps inactive held messages private across a project switch and %s', async mode => {
    await remount(true);
    const count = mode === 'limit' ? MAX_UNSENT_MESSAGES : 1;
    for (let i = 0; i < count; i++) {
      await type('Held before leaving ' + i);
      await attach('held-' + i + '.png');
      await click(hold());
    }
    await finishHeld();
    if (mode === 'discard' || mode === 'undo') {
      await click(discardHeld());
      if (mode === 'undo') await click(undoHeld());
    }
    const visit = recoveryProjects(displayed, mode === 'replacement');
    await visit(false);
    expect(returnHeld()).toBeNull();
    expect(host.querySelector('.unsent-card')).toBeNull();
    expect(host.innerHTML).not.toMatch(/Held before leaving|held-0\.png/);
    expect(JSON.stringify(localStorage)).not.toMatch(/Held before leaving|held-0\.png|iVBOR/);
    if (mode === 'limit') expect(host.querySelector('.unsent-limit')?.textContent).toContain('Recovery limit reached');
    await visit(true);
    expect(sent()).toEqual([]);
    expect(editor().value).toBe('');
    expect(tray()).toEqual([]);
    if (mode === 'discard' || mode === 'replacement') {
      expect(returnHeld()).toBeNull();
      expect(undoHeld()).toBeNull();
      return;
    }
    if (mode === 'limit') expect(host.querySelectorAll('.unsent-picker option')).toHaveLength(MAX_UNSENT_MESSAGES);
    await click(returnHeld());
    expect(editor().value).toBe('Held before leaving ' + (count - 1));
    expect(tray()[0].querySelector('img')?.alt).toBe('held-' + (count - 1) + '.png');
    expect(sent()).toEqual([]);
  },
);

it('restores a failed submission only in the original chat after a project round trip', async () => {
  const previous = bridge.invoke;
  let reject!: () => void;
  let attempts = 0;
  bridge.invoke = async (name, args) => {
    if (name !== 'send_prompt') return previous(name, args);
    attempts++;
    return new Promise((_, fail) => { reject = () => fail(Error('Synthetic failure')); });
  };
  await type('Original failed message');
  await act(async () => {
    editor().focus();
    editor().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
  });
  await type('Keep my other draft');
  await act(async () => reject());
  const visit = recoveryProjects(displayed);
  await visit(false);
  expect(host.querySelector('.unsent-card')).toBeNull();
  expect(host.innerHTML).not.toContain('Original failed message');
  await visit(true);
  expect(button('Discard unsent message')).toBeTruthy();
  await type('');
  await click(host.querySelector('.unsent-actions button')!);
  expect(editor().value).toBe('Original failed message');
  expect(attempts).toBe(1);
});

it.each(['return', 'discard', 'replacement', 'external edit', 'reversed edit'])(
  'restores inactive trays only to a proven original draft after %s', async mode => {
    const origin = displayed;
    const note = 'Still my own draft';
    await type(note);
    await attach();
    await pick(other.id);
    const visit = recoveryProjects(origin, mode === 'replacement');
    await visit(false);
    expect(host.querySelector('.parked-attachments')).toBeNull();
    expect(tray()).toHaveLength(0);
    expect(host.innerHTML).not.toContain(photo);
    expect(JSON.stringify(localStorage)).not.toContain(png);
    if (mode === 'external edit' || mode === 'reversed edit') {
      writeOtherDrafts({ [draftStorageKey(first.id)]: 'Edited elsewhere' });
      if (mode === 'reversed edit') {
        const newValue = localStorage.getItem(DRAFTS_STORAGE_KEY);
        writeOtherDrafts({ [draftStorageKey(first.id)]: note });
        // A delayed cross-window event still invalidates an intervening edit.
        await act(async () => {
          window.dispatchEvent(new StorageEvent('storage', { key: DRAFTS_STORAGE_KEY, newValue }));
        });
      }
    }
    await visit(true);
    expect(sent()).toEqual([]);
    expect(tray()).toHaveLength(0);
    if (mode !== 'return' && mode !== 'discard') {
      expect(restore()).toBeNull();
      return;
    }
    expect(editor().value).toBe(note);
    expect(restore()).toBeTruthy();
    expect(host.innerHTML).not.toContain(photo);
    if (mode === 'discard') {
      await click(button('Discard unsent attachments'));
      await visit(false);
      await visit(true);
      expect(restore()).toBeNull();
      expect(tray()).toHaveLength(0);
    } else {
      await click(restore());
      expect(tray()[0].querySelector('img')?.alt).toBe(photo);
    }
    expect(editor().value).toBe(note);
    expect(sent()).toEqual([]);
  },
);

it('rechecks parked quotes and files after an inactive project is reopened in another chat', async () => {
  const { settle } = await transcript();
  await quote('user');
  await attach();
  await pick(other.id);
  const visit = recoveryProjects(displayed);
  await visit(false);
  expect(host.querySelector('.parked-attachments')).toBeNull();
  await visit(true);
  expect(mixed()).toBeNull();
  await pick(first.id);
  await settle();
  expect(mixed()).toBeTruthy();
  expect(quoted()).toHaveLength(0);
  expect(tray()).toHaveLength(0);
  expect(host.innerHTML).not.toContain(photo);
  expect(JSON.stringify(localStorage)).not.toContain(prompt);
  await click(mixed());
  expect(tray()[0].querySelector('img')?.alt).toBe(photo);
  expect(quoted()[0].getAttribute('title')).toBe(prompt);
  expect(sent()).toEqual([]);
});

const leaveHere = () => button('Keep follow-ups here and review move');

async function offerUnrelatedMove() {
  await remount(true);
  await type('Private held follow-up');
  await attach();
  await click(hold());
  await finishHeld();
  await requestMove(first.id);
  expect(leaveHere()).toBeNull();
  await pick(other.id);
  const previous = bridge.invoke;
  const workflow: Array<{ name: string; args: unknown }> = [];
  const source = displayed.workspace_path;
  const destination = '/work/elsewhere';
  const visit = recoveryProjects({ ...displayed, session: first });
  const projects = bridge.invoke;
  bridge.invoke = async (name, args) => {
    if (!['move_session_targets', 'prepare_session_move', 'discard_session_move', 'move_session'].includes(name)) {
      return ['open_workspace', 'list_projects'].includes(name) ? projects(name, args) : previous(name, args);
    }
    workflow.push({ name, args });
    if (name === 'move_session_targets') return {
      session_id: other.id, workspace_path: source, warnings: [],
      groups: [source, destination].map(path => ({
        project_path: path, project_name: path.split('/').at(-1),
        is_active: path === source, is_current: path === source,
        locations: [{ path, name: path.split('/').at(-1), kind: 'root', branch: null,
          is_active: path === source, is_current: path === source }],
      })),
    };
    if (name === 'prepare_session_move') return {
      session_id: other.id, review_id: 'fresh', title: other.title, source, destination, branch: null,
      workers: 0, snapshots: 0,
    };
    if (name === 'move_session') {
      displayed = { ...displayed, workspace_path: destination, sessions: [other], session: other };
      return displayed;
    }
  };
  await requestMove(other.id);
  expect(workflow).toEqual([]);
  const action = leaveHere();
  expect(action).toBeTruthy();
  expect(action.closest('.toast')?.innerHTML).not.toMatch(/Private held|café|iVBOR/);
  return { action, workflow, visit, destination };
}

it('keeps unrelated held messages for explicit recovery after a separately reviewed move', async () => {
  const { action, workflow, visit, destination } = await offerUnrelatedMove();
  await click(action);
  expect(leaveHere()).toBeNull();
  expect(workflow).toEqual([
    { name: 'move_session_targets', args: { sessionId: other.id } },
    { name: 'prepare_session_move', args: { sessionId: other.id, workspacePath: destination } },
  ]);
  expect(host.querySelector('[data-testid=move-session-dialog]')?.innerHTML).not.toMatch(/Private held|café|iVBOR/);
  await click(host.querySelector('[data-testid=move-session-confirm]')!);
  expect(workflow[2]).toEqual({ name: 'move_session', args: {
    sessionId: other.id, workspacePath: destination, reviewId: 'fresh',
  } });
  expect(displayed.workspace_path).toBe(destination);
  expect(returnHeld()).toBeNull();
  expect(tray()).toEqual([]);
  expect(editor().value).toBe('');
  await visit(true);
  expect(tray()).toEqual([]);
  await click(returnHeld());
  expect(editor().value).toBe('Private held follow-up');
  expect(tray()[0].querySelector('img')?.alt).toBe(photo);
  expect(sent()).toEqual([]);
});

it.each(['draft', 'owner', 'blur', 'archive', 'dismiss'])(
  'refuses an unrelated hold move shortcut after %s', async change => {
    const { action, workflow } = await offerUnrelatedMove();
    if (change === 'draft') await type('Newer text');
    if (change === 'owner') { await pick(first.id); await pick(other.id); }
    if (change === 'blur') vi.mocked(document.hasFocus).mockReturnValue(false);
    if (change === 'dismiss') await click(action.closest('.toast')!.querySelector('.toast-close')!);
    if (change === 'archive') localStorage.setItem(SESSION_STATE_STORAGE_KEY,
      JSON.stringify({ version: 1, archived: [first.id] }));
    await click(action);
    expect(workflow).toEqual([]);
    expect(sent()).toEqual([]);
    expect(host.querySelector('[data-testid=move-session-dialog]')).toBeNull();
  },
);

it('rechecks a held owner before the native move even if its storage event is delayed', async () => {
  const { action, workflow } = await offerUnrelatedMove();
  await click(action);
  expect(workflow[1]?.name).toBe('prepare_session_move');
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ version: 1, hidden: [first.id] }));
  await click(host.querySelector('[data-testid=move-session-confirm]')!);
  expect(workflow.slice(2)).toEqual([{ name: 'discard_session_move', args: { reviewId: 'fresh' } }]);
  expect(host.querySelector('[data-testid=move-session-dialog]')).toBeNull();
  expect(host.textContent).toContain('Review the move again');
  expect(sent()).toEqual([]);
});
