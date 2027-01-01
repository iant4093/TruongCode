// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { session, snapshot, userMessage } from './fixtures';
import { exportOwner } from '../lib/sessionExport';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
const events = vi.hoisted(() => ({ receive: null as ((event: { payload: AgentEvent }) => void) | null }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, callback: typeof events.receive) => {
    if (name === 'agent-event') events.receive = callback;
    return () => {};
  },
}));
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
let read: () => Promise<string>;
let summary: () => Promise<string>;
let source: typeof board;
const recorded = 'Save the session as JSON to include recordings.';

beforeEach(async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  pick = async () => '/private/Transcript.md';
  read = async () => '{}';
  summary = async () => '{"sanitized":true}';
  source = board;
  invoke.mockReset().mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case 'bootstrap': return source;
      case 'get_home_overview': return { workspace_path: board.workspace_path, sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects':
      case 'list_empty_sessions':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      case 'save_session_markdown': return pick();
      case 'save_opencode_session': return pick();
      case 'save_recorded_session_json': return pick();
      case 'export_session_json': return read();
      case 'export_sanitized_session_json': return summary();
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

async function palette(label: string) {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'k', code: 'KeyK', ctrlKey: true, bubbles: true, cancelable: true,
    }));
  });
  const action = Array.from(document.querySelectorAll<HTMLElement>('.palette-row-label'))
    .find((item) => item.textContent === label);
  expect(action).toBeDefined();
  await act(async () => action!.click());
}

const openCodeButton = (choice: string) =>
  document.querySelector<HTMLButtonElement>('.session-export-dialog [data-export-choice="' + choice + '"]')!;
const desktop = async (next = board) => {
  source = next;
  act(() => root.unmount());
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  root = createRoot(container);
  await act(async () => root.render(createElement(App)));
};

const key = (target: EventTarget, name: string, flags: KeyboardEventInit = {}) => {
  const event = new KeyboardEvent('keydown', {
    key: name, code: name, bubbles: true, cancelable: true, ...flags,
  });
  target.dispatchEvent(event);
  return event.defaultPrevented;
};

async function exportCommand() {
  await act(async () => { key(window, 'k', { code: 'KeyK', ctrlKey: true, shiftKey: true }); });
  const input = document.querySelector<HTMLInputElement>('.palette-search-input')!;
  const query = 'Save OpenCode JSON';
  await act(async () => { setFieldValue(input, query, query.length); });
  expect(document.querySelector('[aria-label="Save OpenCode JSON…"]')).toBeTruthy();
  return input;
}

it('opens a keyboard review, prevents held keys and closes quietly on native cancellation', async () => {
  await desktop();
  pick = async () => null;
  const input = await exportCommand();
  await act(async () => { key(input, 'Enter', { repeat: true }); });
  expect(openCodeButton('cancel')).toBeNull();
  await act(async () => { key(input, 'Enter'); });
  expect(document.activeElement).toBe(openCodeButton('cancel'));
  expect(calls('save_opencode_session')).toHaveLength(0);
  await act(async () => { key(openCodeButton('cancel'), 'Tab'); });
  expect(document.activeElement).toBe(openCodeButton('redacted'));
  await act(async () => { key(openCodeButton('redacted'), 'Tab', { shiftKey: true }); });
  expect(document.activeElement).toBe(openCodeButton('cancel'));
  await act(async () => { key(openCodeButton('cancel'), 'Tab', { shiftKey: true }); });
  const text = openCodeButton('text');
  expect(document.activeElement).toBe(text);
  for (const held of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }]) {
    expect(key(text, 'Enter', held)).toBe(true);
  }
  await act(async () => { key(text, 'Escape'); });
  expect(openCodeButton('cancel')).toBeNull();
  expect(calls('save_opencode_session')).toHaveLength(0);
  await choose(active.id, 'opencode');
  await act(async () => openCodeButton('text').click());
  expect(openCodeButton('cancel')).toBeNull();
  expect(calls('save_opencode_session')).toHaveLength(1);
  expect(document.body.textContent).not.toContain('JSON saved');
  expect(document.body.textContent).not.toContain('Could not save');
});

it('offers only redacted placeholders for recordings and never loads their payload', async () => {
  await desktop({ ...board, messages: [{
    ...userMessage('recording-id', ''), parts: [{
      type: 'recording', media_type: 'video/mp4', name: 'private-recording.mp4', sha256: 'e'.repeat(64), size: 300,
    }],
  }] });
  await choose(active.id, 'opencode');
  const dialog = document.querySelector('.session-export-dialog')!;
  expect(dialog.textContent).toContain('recording');
  expect(dialog.textContent).toContain('placeholders');
  expect(dialog.textContent).not.toContain('private-recording.mp4');
  expect(openCodeButton('text')).toBeNull();
  expect(calls('save_opencode_session')).toHaveLength(0);
  await act(async () => { key(openCodeButton('cancel'), 'Tab'); });
  expect(document.activeElement).toBe(openCodeButton('redacted'));
  await act(async () => openCodeButton('redacted').click());
  expect(calls('save_opencode_session')).toEqual([['save_opencode_session', {
    sessionId: active.id, workspace: board.workspace_path, createdAt: active.created_at, sanitize: true,
  }]]);
  expect(calls('save_recorded_session_json')).toEqual([]);
  expect(calls('read_chat_recording')).toEqual([]);
  expect(calls('export_session_json')).toEqual([]);
  expect(document.body.textContent).toContain('Redacted OpenCode JSON saved.');
});

it('never exposes a native failure or changes the export choice without a new click', async () => {
  await desktop();
  pick = async () => { throw new Error(recorded + ' /private/Confidential.json'); };
  await choose(active.id, 'opencode');
  await act(async () => openCodeButton('text').click());
  expect(document.querySelector('.session-export-dialog [role=alert]')?.textContent).toContain('Could not save');
  expect(document.body.textContent).not.toContain('/private');
  expect(document.body.textContent).not.toContain(recorded);
  expect(calls('save_opencode_session').map(call => call[1].sanitize)).toEqual([false]);
  expect(calls('save_recorded_session_json')).toEqual([]);
  expect(document.activeElement).toBe(openCodeButton('cancel'));
  pick = async () => '/private/Redacted.json';
  await act(async () => openCodeButton('redacted').click());
  expect(calls('save_opencode_session').map(call => call[1].sanitize)).toEqual([false, true]);
  expect(document.body.textContent).not.toContain('Redacted.json');
  expect(document.body.textContent).toContain('Redacted OpenCode JSON saved.');
});

it.each(['review', 'saving'] as const)('retires a stale OpenCode %s without exposing the result', async phase => {
  await desktop();
  let resolve!: (path: string) => void;
  pick = () => new Promise(done => { resolve = done; });
  await choose(active.id, 'opencode');
  const text = openCodeButton('text');
  if (phase === 'saving') {
    await act(async () => { text.click(); text.click(); openCodeButton('redacted').click(); });
    expect(calls('save_opencode_session')).toHaveLength(1);
    expect(openCodeButton('redacted').disabled).toBe(true);
  }
  await act(async () => events.receive!({ payload: {
    type: 'session_updated', session_id: active.id, updated_at: active.updated_at + 1, title: 'Changed elsewhere',
  } }));
  expect(openCodeButton('cancel')).toBeNull();
  await act(async () => text.click());
  if (phase === 'saving') await act(async () => resolve('/private/Do-not-show.json'));
  expect(calls('save_opencode_session')).toHaveLength(phase === 'saving' ? 1 : 0);
  expect(document.body.textContent).not.toContain('JSON saved');
  expect(document.body.textContent).not.toContain('Do-not-show');
  expect(document.body.textContent).not.toContain('/private');
});

it('keeps OpenCode out of other chats’ menus and disables the command during a live turn', async () => {
  await desktop({ ...board, busy: true, running_session_id: active.id, running_session_ids: [active.id] });
  await act(async () => {
    document.querySelector<HTMLButtonElement>('.session-row-wrap[data-session-id="' + other.id + '"] .session-row-actions')!.click();
  });
  expect(document.querySelector('[data-session-action="save-opencode"]')).toBeNull();
  await act(async () => { key(document.activeElement!, 'Escape'); });
  const input = await exportCommand();
  expect(document.querySelector('[aria-label="Save OpenCode JSON…"]')?.getAttribute('aria-disabled')).toBe('true');
  await act(async () => { key(input, 'Enter'); });
  expect(openCodeButton('cancel')).toBeNull();
  expect(calls('save_opencode_session')).toHaveLength(0);
  expect(calls('open_session')).toHaveLength(0);
});

it('offers an explicit text-only OpenCode JSON choice from the current session menu', async () => {
  await desktop();
  await choose(active.id, 'opencode');
  const dialog = document.querySelector('.session-export-dialog')!;
  expect(dialog.textContent).toContain('Save OpenCode JSON');
  expect(dialog.textContent).toContain('tool results');
  expect(dialog.textContent).toContain('attachments');
  expect(dialog.textContent).toContain('reasoning');
  expect(dialog.textContent).toContain('rules');
  expect(document.activeElement).toBe(openCodeButton('cancel'));
  expect(calls('save_opencode_session')).toHaveLength(0);
  await act(async () => openCodeButton('text').click());
  expect(calls('save_opencode_session')).toEqual([['save_opencode_session', {
    sessionId: active.id, workspace: board.workspace_path, createdAt: active.created_at, sanitize: false,
  }]]);
  expect(calls('write_session_export')).toEqual([]);
  expect(calls('export_session_json')).toEqual([]);
  expect(calls('save_recorded_session_json')).toEqual([]);
  expect(document.body.textContent).toContain('OpenCode JSON saved.');
  expect(document.body.textContent).not.toContain('Transcript.md');
  expect(document.body.textContent).not.toContain('/private');
});

it('never loads recording bytes into clipboard or webview when the visible chat has recordings', async () => {
  source = { ...board, messages: [{
    ...userMessage('recording-id', ''), parts: [{
      type: 'recording', name: 'voice.ogg', media_type: 'audio/ogg', sha256: 'f'.repeat(64), size: 2048,
    }],
  }] };
  act(() => root.unmount());
  root = createRoot(container);
  await act(async () => root.render(createElement(App)));
  expect(container.querySelector('.turn-recording')?.textContent).toContain('voice.ogg');
  await palette('Export session JSON');
  expect(document.body.textContent).toContain(recorded);
  expect(calls('export_session_json')).toHaveLength(0);
  expect(calls('save_recorded_session_json')).toHaveLength(0);
  pick = async () => '/private/Files.json';
  await palette('Save session JSON…');
  expect(calls('save_recorded_session_json')).toEqual([['save_recorded_session_json', {
    sessionId: active.id, workspace: board.workspace_path, createdAt: active.created_at,
  }]]);
  expect(calls('export_session_json')).toHaveLength(0);
  expect(calls('write_session_export')).toHaveLength(0);
  expect(document.body.textContent).toContain('Session JSON saved to Files.json.');
  expect(document.body.textContent).not.toContain('/private/');
});

it('does not turn Copy into Save when older recordings are outside the visible history', async () => {
  read = async () => { throw recorded; };
  await palette('Export session JSON');
  expect(calls('export_session_json')).toEqual([['export_session_json', { sessionId: active.id }]]);
  expect(document.body.textContent).toContain(recorded);
  expect(calls('save_recorded_session_json')).toHaveLength(0);
  expect(calls('write_session_export')).toHaveLength(0);
});

it('uses only the exact recording guard for an inactive row and treats native cancellation as a no-op', async () => {
  read = async () => { throw recorded; };
  pick = async () => null;
  await choose(other.id, 'json');
  expect(calls('save_recorded_session_json')).toEqual([['save_recorded_session_json', {
    sessionId: other.id, workspace: board.workspace_path, createdAt: other.created_at,
  }]]);
  expect(calls('write_session_export')).toHaveLength(0);
  expect(calls('open_session')).toHaveLength(0);
  expect(document.body.textContent).not.toContain('Could not save');
  expect(document.body.textContent).not.toContain('Session JSON saved');
  read = async () => { throw recorded + ' /private/error'; };
  await choose(other.id, 'json');
  expect(calls('save_recorded_session_json')).toHaveLength(1);
  expect(document.body.textContent).not.toContain('/private');
  expect(document.body.textContent).toContain('Could not save');
});

it('drops an outstanding recording save if the user leaves the view before the guard returns', async () => {
  let finish!: () => void;
  read = () => new Promise((_resolve, reject) => { finish = () => reject(recorded); });
  await choose(other.id, 'json');
  await act(async () => container.querySelector<HTMLButtonElement>('.sidebar-brand')!.click());
  await act(async () => { finish(); });
  expect(calls('save_recorded_session_json')).toHaveLength(0);
  expect(calls('write_session_export')).toHaveLength(0);
});

it('rejects stale creation identities, duplicate sessions and workspace changes at export time', () => {
  const current = {
    activeSession: active, activeSessionId: active.id, sessions: [active, other],
    workspacePath: board.workspace_path, turns: [],
  };
  const target = { sessionId: active.id, createdAt: active.created_at, workspace: board.workspace_path };
  expect(exportOwner(current, target)).toBe(active);
  expect(exportOwner(current, { ...target, workspace: '/elsewhere' })).toBeNull();
  expect(exportOwner(current, { ...target, createdAt: 0 })).toBeNull();
  expect(exportOwner({ ...current, activeSession: { ...active, created_at: 0 } }, target)).toBeNull();
  expect(exportOwner({ ...current, sessions: [active, active] }, target)).toBeNull();
});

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

function mockClipboard() {
  const writeText = vi.fn(async (_text: string) => {});
  vi.stubGlobal('navigator', { ...navigator, clipboard: { writeText } });
  return writeText;
}

async function copyRow(id: string, action: 'id' | 'summary') {
  const trigger = document.querySelector<HTMLButtonElement>('.session-row-wrap[data-session-id="' + id + '"] .session-row-actions')!;
  await act(async () => trigger.click());
  await act(async () => document.querySelector<HTMLButtonElement>('[data-session-action="copy-' + action + '"]')!.click());
  expect(document.activeElement).toBe(trigger);
}

it('copies the inactive summary alone and reports a refused request without exposing the error', async () => {
  const writeText = mockClipboard();
  await copyRow(other.id, 'summary');
  expect(calls('export_sanitized_session_json')).toEqual([['export_sanitized_session_json', { sessionId: other.id }]]);
  expect(calls('export_session_json')).toEqual([]);
  expect(calls('load_session')).toEqual([]);
  expect(writeText).toHaveBeenCalledExactlyOnceWith('{"sanitized":true}');
  summary = async () => { throw new Error('/private/host'); };
  await copyRow(active.id, 'summary');
  expect(writeText).toHaveBeenCalledTimes(1);
  expect(document.body.textContent).toContain('Could not copy the sanitized summary.');
  expect(document.body.textContent).not.toContain('/private/host');
});

it.each(['row', 'palette', 'switch', 'copy', 'blur', 'unmount'])(
  'does not finish an earlier summary after %s', async takeover => {
    const writeText = mockClipboard();
    let finish!: (text: string) => void;
    summary = () => new Promise(resolve => { finish = resolve; });
    await copyRow(other.id, 'summary');
    expect(calls('export_sanitized_session_json')).toHaveLength(1);
    if (takeover === 'row') await copyRow(other.id, 'id');
    if (takeover === 'palette') await palette('Export session JSON');
    if (takeover === 'switch') await act(async () => container.querySelector<HTMLButtonElement>('.sidebar-brand')!.click());
    if (takeover === 'copy') document.dispatchEvent(new Event('copy', { bubbles: true }));
    if (takeover === 'blur') act(() => { window.dispatchEvent(new Event('blur')); });
    if (takeover === 'unmount') {
      act(() => root.unmount());
      root = createRoot(container);
    }
    await act(async () => finish('older summary'));
    expect(writeText.mock.calls).toEqual(takeover === 'row' ? [[other.id]] : takeover === 'palette' ? [['{}']] : []);
    expect(document.body.textContent).not.toContain('Sanitized summary copied.');
    expect(document.body.textContent).not.toContain('Could not copy');
  },
);

it.each(['menu', 'palette', 'cut', 'failure'])('retires a pending JSON copy on a later %s', async takeover => {
  const writeText = mockClipboard();
  let finish!: () => void;
  read = () => new Promise((resolve, reject) => {
    finish = () => takeover === 'failure' ? reject(recorded) : resolve('older JSON');
  });
  await palette('Export session JSON');
  expect(calls('export_session_json')).toEqual([['export_session_json', { sessionId: active.id }]]);
  if (takeover === 'menu' || takeover === 'failure') await copyRow(other.id, 'id');
  if (takeover === 'palette') await palette('Copy session ID');
  if (takeover === 'cut') document.dispatchEvent(new Event('cut', { bubbles: true }));
  await act(async () => finish());
  expect(writeText.mock.calls).toEqual(takeover === 'cut' ? [] : [[takeover === 'palette' ? active.id : other.id]]);
  expect(document.body.textContent).not.toContain('JSON copied.');
  expect(document.body.textContent).not.toContain(recorded);
  expect(calls('save_recorded_session_json')).toEqual([]);
});
