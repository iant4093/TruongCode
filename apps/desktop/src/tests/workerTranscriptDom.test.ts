// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, ComposerCommand, ComposerMcpPrompt, McpCatalogChangedEvent, SessionDto, SettingsOverview, WorkspaceSnapshot } from '../contract';
import { draftStorageKey, loadDrafts, loadPromptHistory, saveDrafts, savePromptHistory } from '../lib/drafts';
import { MAX_UNSENT_MESSAGES } from '../lib/sendRecovery';
import { loadAccessModes, saveAccessModes, type AccessMode } from '../lib/accessMode';
import { draftAt, loadWorkspaceDrafts, projectPending, saveWorkspaceDrafts, withoutPending } from '../lib/workspaceDrafts';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { REVIEW_COMMENTS_STORAGE_KEY } from '../lib/reviewComments';
import { FILE_TABS_KEY } from '../lib/fileTabs';
import { loadSourceComments, saveSourceComments, sourceFingerprint, SOURCE_COMMENTS_KEY } from '../lib/sourceComments';
import { model } from './fixtures';
import { allSessionPrompts, enqueuePrompt, FOLLOWUPS_STORAGE_KEY, loadQueueStore, MAX_QUEUE_ITEMS, queueForSession, saveQueueStore } from '../lib/followups';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(),
  title: vi.fn(),
  cd: vi.fn(),
  commands: [] as ComposerCommand[],
  prompts: [] as ComposerMcpPrompt[],
  catalog: null as null | ((event: { payload: McpCatalogChangedEvent }) => void),
  fileChange: null as null | ((event: { payload: unknown }) => void),
  agentEvent: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
// Avoid starting xterm's canvas probes in jsdom.
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.agentEvent) => {
    if (name === 'workspace-files-changed') bridge.fileChange = receive as typeof bridge.fileChange;
    if (name === 'agent-event') bridge.agentEvent = receive;
    if (name === 'mcp-catalog-changed') bridge.catalog = receive as unknown as typeof bridge.catalog;
    return () => {};
  },
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// A new-thread grant belongs only to the explicit fixture workspace.
function seedDraftAccess(modes: Record<string, AccessMode>) {
  saveAccessModes(withoutPending(modes));
  saveWorkspaceDrafts({ entries: [{ workspace: '/work/demo', access: modes.new }] });
}

function readDraftAccess() {
  return projectPending(loadAccessModes(), draftAt(loadWorkspaceDrafts(), '/work/demo')?.access);
}

const owner: SessionDto = {
  id: '10000000-1000-4000-8000-100000000001', parent_id: null,
  title: 'Main conversation', mode: 'build', model_id: 'test', created_at: 1, updated_at: 2,
};
const displayTarget = { kind: 'chat', workspace: '/work/demo', sessionId: owner.id, createdAt: owner.created_at };
const worker: SessionDto = {
  ...owner, id: '10000000-1000-4000-8000-100000000002', parent_id: owner.id, title: 'Inspect files',
};

const loadOwner = {
  sessionId: owner.id, target: { workspace: '/work/demo', created_at: owner.created_at, parent_id: null },
};
function identity({ id, created_at, parent_id }: SessionDto) {
  return { id, created_at, parent_id };
}

async function refreshListing(elapsed = 2_000) {
  const before = bridge.invoke.mock.calls.filter(([name]) => name === 'bootstrap').length;
  const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + elapsed);
  try {
    await act(async () => { window.dispatchEvent(new Event('focus')); });
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'bootstrap').length).toBeGreaterThan(before);
  } finally {
    clock.mockRestore();
  }
}

function snapshot(session: SessionDto, busy: boolean): WorkspaceSnapshot {
  return {
    session,
    sessions: [worker, owner],
    workspace_path: '/work/demo',
    model_id: 'test', mode: 'build', busy,
    running_session_id: busy ? session.id : null,
    running_session_ids: busy ? [session.id] : [],
    models: [], reasoning_effort: null, reasoning_variants: [], warnings: [],
    messages: [{
      id: 'message', session_id: session.id, role: 'user', created_at: 2,
      parts: [{ type: 'text', text: session === worker ? 'Inspect the parser' : 'Review the results' }],
    }],
  };
}

let root: Root;
let container: HTMLDivElement;
beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({
    matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn(),
  }));
  bridge.invoke.mockReset();
  bridge.title.mockReset();
  bridge.cd.mockReset();
  bridge.commands = [];
  bridge.prompts = [];
  bridge.fileChange = null;
  bridge.agentEvent = null;
  bridge.catalog = null;
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
  localStorage.clear();
});

async function mount(
  busy: boolean, emptyPlan = false, primaryMode?: SessionDto['mode'], draft = false,
  models: WorkspaceSnapshot['models'] = [],
  restored = 'My parent draft',
  loadMenu?: () => Promise<unknown>,
) {
  let displayed: WorkspaceSnapshot = snapshot(worker, busy);
  if (primaryMode) {
    const primary = { ...owner, mode: primaryMode };
    displayed = { ...snapshot(primary, busy), mode: primaryMode, sessions: [worker, primary] };
    if (draft) displayed = { ...displayed, session: null, messages: [] };
  } else if (emptyPlan) {
    displayed = { ...displayed, session: { ...worker, mode: 'plan' }, mode: 'plan', messages: [] };
  }
  if (models.length) {
    displayed.models = models;
    displayed.reasoning_variants = models[0]!.reasoning_variants;
    displayed.reasoning_effort = 'high';
  }
  bridge.invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case 'get_session_archives': return {};
      case 'bootstrap': return displayed;
      case 'generate_title': return bridge.title();
      case 'change_session_directory': return bridge.cd();
      case 'rename_session': return displayed;
      case 'load_session':
        displayed = snapshot(owner, false);
        if (busy) {
          displayed.running_session_id = worker.id;
          displayed.running_session_ids = [worker.id];
        }
        return displayed;
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
      case 'list_mcp_prompts': return bridge.prompts;
      case 'get_composer_menu': return loadMenu ? loadMenu() : {
        files: ['source files/example.rs', 'src/lib.rs'], commands: bridge.commands, skills: [], mcp_prompts: bridge.prompts,
      };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request ' + command);
    }
  });
  saveDrafts({ [draftStorageKey(owner.id)]: restored });
  saveQueueStore(enqueuePrompt(loadQueueStore(), worker.id, 'Earlier queued worker prompt').store);
  await act(async () => root.render(createElement(App)));
  return () => {
    displayed = snapshot(displayed.session ?? worker, false);
    bridge.agentEvent?.({
      payload: { type: 'turn_finished', session_id: worker.id, reason: 'completed', steps: 1 },
    });
  };
}

function expectNoSubmissions() {
  for (const name of ['send_prompt', 'send_prompt_to_session', 'steer_prompt']) {
    expect(bridge.invoke.mock.calls.some(([command]) => command === name)).toBe(false);
  }
  expect(queueForSession(loadQueueStore(), worker.id).map((entry) => entry.text))
    .toEqual(['Earlier queued worker prompt']);
}

async function closingFrame(close: () => Promise<void>) {
  const frames: FrameRequestCallback[] = [];
  const frame = vi.spyOn(window, 'requestAnimationFrame').mockImplementation(callback => frames.push(callback));
  try {
    await close();
    await act(async () => { for (const callback of frames.splice(0)) callback(performance.now()); });
  } finally {
    frame.mockRestore();
  }
}

async function typeDraft(text: string) {
  const input = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(input, text);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  return input;
}

async function enterDraft(altKey = false) {
  await act(async () => {
    container.querySelector('.composer-input')!.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Enter', bubbles: true, cancelable: true, altKey,
    }));
  });
}

async function reloadCommand(term = 'config.reload') {
  const previous = Element.prototype.scrollIntoView;
  Element.prototype.scrollIntoView = vi.fn();
  try {
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'k', code: 'KeyK', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
      }));
    });
    const field = container.querySelector<HTMLInputElement>('.palette-search-input')!;
    expect(field.getAttribute('aria-label')).toBe('Search commands');
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, term);
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    const row = container.querySelector<HTMLElement>('.palette-command-row[aria-label="Reload workspace settings"]')!;
    expect(row).not.toBeNull();
    const enter = (options: KeyboardEventInit = {}) => act(async () => {
      field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...options }));
    });
    return { field, row, enter };
  } finally {
    Element.prototype.scrollIntoView = previous;
  }
}

describe('printable keyboard layout text', () => {
  async function press(target: HTMLElement, key: string, code: string,
    { graph, ...init }: KeyboardEventInit & { graph?: boolean } = {}) {
    const event = new KeyboardEvent('keydown', {
      key, code, ctrlKey: true, altKey: true, bubbles: true, cancelable: true, ...init,
    });
    if (graph) Object.defineProperty(event, 'getModifierState', { value: (name: string) => name === 'AltGraph' });
    await act(async () => {
      target.focus();
      target.dispatchEvent(event);
    });
    return event.defaultPrevented;
  }

  it.each([true, false])('leaves layout input in the draft with active bindings (%s)', async bound => {
    if (!bound) localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      keymapOverrides: { closeSessionTab: [], toggleBrowser: [], newTerminal: [] },
    }));
    await mount(false, false, 'build');
    const input = await typeDraft('Keep the draft');
    expect(await press(input, 'w', 'KeyW', { graph: true })).toBe(false);
    expect(await press(input, 'w', 'KeyW', { isComposing: true })).toBe(false);
    expect(await press(input, 'w', 'KeyW', { keyCode: 229 })).toBe(false);
    expect(await press(input, 'Dead', 'KeyW')).toBe(false);
    expect(await press(input, '|', 'KeyW')).toBe(false);
    expect(await press(input, '{', 'KeyB')).toBe(false);
    expect(await press(input, '[', 'KeyT')).toBe(false);
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe('Keep the draft');
    expect(bridge.invoke.mock.calls.some(([cmd]) => ['terminal_open', 'browser_tabs_open', 'load_session'].includes(cmd)))
      .toBe(false);
    expectNoSubmissions();
  });

  it.each(['base key', 'button', 'read-only field'])('keeps an intentional remap on %s', async origin => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: { commandPalette: ['Mod+Alt+2'] } }));
    await mount(false, false, 'build');
    const input = await typeDraft('Keep this');
    const search = container.appendChild(document.createElement('input'));
    search.type = 'search';
    const scroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = vi.fn();
    try {
      expect(await press(search, '@', 'Digit2')).toBe(false);
      expect(await press(input, '@', 'Digit2')).toBe(false);
      expect(container.querySelector('.palette-search-input')).toBeNull();
      const target = origin === 'button' ? container.appendChild(document.createElement('button'))
        : origin === 'base key' ? input : search;
      search.readOnly = true;
      expect(await press(target, origin === 'base key' ? '2' : '@', 'Digit2')).toBe(true);
      expect(container.querySelector('.palette-search-input')).not.toBeNull();
      expectNoSubmissions();
    } finally {
      Element.prototype.scrollIntoView = scroll;
    }
  });
});

it.each(['send', 'steer', 'queue'])('holds %s shortcuts on a visible empty workspace lookup', async action => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    keymapOverrides: { composerSend: ['F2'], composerQueue: ['F3'] },
  }));
  await mount(action !== 'send', false, 'build', false, [], '');
  const host = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name, args) => {
    if (name === 'search_workspace_files') return [];
    if (name === 'send_prompt' || name === 'steer_prompt') return { session_id: owner.id, message_id: 'accepted' };
    return host(name, args);
  });
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  try {
    vi.stubGlobal('__TAURI_INTERNALS__', {});
    const draft = 'Check @file9999';
    const input = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    await act(async () => input.focus());
    await typeDraft(draft);
    await act(async () => { await vi.advanceTimersByTimeAsync(160); });
    expect(container.querySelector('.composer-popup')?.textContent).toContain('No matching files');
    const key = async (key: string) => act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key, code: key, bubbles: true, cancelable: true }));
    });
    const shortcut = action === 'queue' ? 'F3' : 'F2';
    await key(shortcut);
    await enterDraft(action === 'queue');
    expectNoSubmissions();
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    expect(input.value).toBe(draft);
    await key('Escape');
    await key(shortcut);
    if (action === 'queue') {
      expect(queueForSession(loadQueueStore(), owner.id).map(row => row.text)).toEqual([draft]);
      expectNoSubmissions();
    } else {
      expect(bridge.invoke).toHaveBeenCalledWith(action === 'send' ? 'send_prompt' : 'steer_prompt',
        expect.objectContaining({ prompt: draft }));
    }
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'search_workspace_files')).toHaveLength(1);
  } finally {
    vi.useRealTimers();
  }
});

it.each(['send', 'steer', 'queue'])('holds %s after an interrupted skill lookup until explicit dismissal', async action => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    keymapOverrides: { composerSend: ['F2'], composerQueue: ['F3'] },
  }));
  await mount(action !== 'send', false, 'build', false, [], '');
  const host = bridge.invoke.getMockImplementation()!;
  let finish!: () => void;
  bridge.invoke.mockImplementation(async (name, args) => {
    if (name === 'list_mcp_skill_mentions') return new Promise(resolve => {
      finish = () => resolve({
        workspace_path: '/work/demo', revision: '10000000-1000-4000-8000-000000000001',
        items: [{ server: 'docs', id: 'docs:release' }],
      });
    });
    if (name === 'send_prompt' || name === 'steer_prompt') return { session_id: owner.id, message_id: 'accepted' };
    return host(name, args);
  });
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  const input = await typeDraft('Check ');
  await act(async () => input.focus());
  const draft = 'Check @docs:rel';
  await typeDraft('Check @docs:');
  await typeDraft(draft);
  const popup = () => container.querySelector('.composer-popup')?.textContent;
  expect(popup()).toContain('Checking available skills');
  await act(async () => input.blur());
  await act(async () => input.focus());
  expect(popup()).toContain('Skill search paused');
  await act(async () => finish());
  expect(popup()).toContain('Skill search paused');
  const press = async (key: string) => act(async () => {
    for (const event of ['keydown', 'keyup']) {
      input.dispatchEvent(new KeyboardEvent(event, { key, code: key, bubbles: true, cancelable: true }));
    }
  });
  const shortcut = action === 'queue' ? 'F3' : 'F2';
  await press(shortcut);
  await enterDraft(action === 'queue');
  expectNoSubmissions();
  expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
  expect(input.value).toBe(draft);
  expect(bridge.invoke.mock.calls.filter(([name]) => name === 'list_mcp_skill_mentions'))
    .toEqual([['list_mcp_skill_mentions', { expectedWorkspace: '/work/demo' }]]);
  await press('Escape');
  await press(shortcut);
  if (action === 'queue') {
    expect(queueForSession(loadQueueStore(), owner.id).map(entry => entry.text)).toEqual([draft]);
    expectNoSubmissions();
  } else {
    expect(bridge.invoke).toHaveBeenCalledWith(action === 'send' ? 'send_prompt' : 'steer_prompt',
      expect.objectContaining({ prompt: draft }));
  }
});

describe('workspace commands while loading or refreshing the menu', () => {
  const command: ComposerCommand = {
    name: 'inspect', description: 'Inspect', hint: null, template: 'Check $ARGUMENTS',
    builtin: false, agent: 'explore', subtask: true,
  };
  const menu = { commands: [command], files: [], skills: [], mcp_prompts: [] };
  const overrides = { agent: 'explore', model: null, subtask: true, title: 'Inspect' };
  const raw = '/inspect this change';
  const queued = () => queueForSession(loadQueueStore(), owner.id);
  const sent = () => bridge.invoke.mock.calls.filter(([name]) =>
    ['send_prompt', 'send_prompt_to_session', 'steer_prompt'].includes(name));
  async function delayed(busy = false) {
    const reads: { resolve(value: unknown): void; reject(reason: unknown): void }[] = [];
    await mount(busy, false, 'build', false, [], '', () => new Promise((resolve, reject) => {
      reads.push({ resolve, reject });
    }));
    const invoke = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name === 'send_prompt' || name === 'steer_prompt') return { session_id: owner.id, message_id: 'accepted' };
      if (name === 'begin_new_thread') return { ...snapshot(owner, false), session: null, messages: [] };
      return invoke(name, args);
    });
    expect(reads).toHaveLength(1);
    return reads;
  }

  it.each(['send', 'queue', 'steer'])('keeps the %s draft until a fresh submit routes the subtask', async (action) => {
    const reads = await delayed(action !== 'send');
    const input = await typeDraft(raw);
    await enterDraft(action === 'queue');
    await enterDraft(action === 'queue');
    expectNoSubmissions();
    expect(queued()).toEqual([]);
    expect(input.value).toBe(raw);
    expect(container.textContent).toContain('Wait for workspace commands');
    expect(reads).toHaveLength(1);
    await act(async () => reads[0]!.resolve(menu));
    expectNoSubmissions();
    expect(queued()).toEqual([]);
    expect(input.value).toBe(raw);
    await enterDraft(action === 'queue');
    if (action === 'send') {
      expect(sent()).toEqual([['send_prompt', expect.objectContaining({ prompt: 'Check this change', overrides })]]);
      expect(queued()).toEqual([]);
    } else {
      expect(sent()).toEqual([]);
      expect(queued()).toEqual([expect.objectContaining({ text: 'Check this change', overrides })]);
    }
  });

  async function refreshing(busy = false, listed = true, draft = '/insp') {
    const reads = await delayed(busy);
    const old = { ...command, template: 'Old $ARGUMENTS', model: 'previous-model' };
    await act(async () => reads[0]!.resolve({ ...menu, commands: listed ? [old] : [] }));
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 2000);
    try {
      await typeDraft(draft);
    } finally {
      clock.mockRestore();
    }
    expect(reads).toHaveLength(2);
    return reads;
  }

  it.each([
    ['send', true], ['send', false], ['queue', true], ['queue', false], ['steer', true], ['steer', false],
  ] as const)('holds %s during a refresh (previously listed %s)', async (action, listed) => {
    const reads = await refreshing(action !== 'send', listed);
    const input = await typeDraft(raw);
    await enterDraft(action === 'queue');
    expect(input.value).toBe(raw);
    expectNoSubmissions();
    expect(queued()).toEqual([]);
    expect(reads).toHaveLength(2);
    await act(async () => reads[1]!.resolve(menu));
    expectNoSubmissions();
    expect(queued()).toEqual([]);
    expect(input.value).toBe(raw);
    await enterDraft(action === 'queue');
    if (action === 'send') {
      expect(sent()).toEqual([['send_prompt', expect.objectContaining({ prompt: 'Check this change', overrides })]]);
    } else {
      expect(sent()).toEqual([]);
      expect(queued()).toEqual([expect.objectContaining({ text: 'Check this change', overrides })]);
    }
  });

  it('refreshes a complete pasted command without reopening the popup on argument edits', async () => {
    const reads = await refreshing(false, true, raw);
    const input = await typeDraft(raw + ' again');
    await enterDraft();
    expect(input.value).toBe(raw + ' again');
    expectNoSubmissions();
    expect(reads).toHaveLength(2);
    await act(async () => reads[1]!.resolve(menu));
    expectNoSubmissions();
    await enterDraft();
    expect(sent()).toEqual([['send_prompt', expect.objectContaining({ prompt: 'Check this change again', overrides })]]);
  });

  it.each(['failed', 'malformed'])('requires a current menu after a %s refresh, even for a cached selection', async failure => {
    const reads = await refreshing();
    const input = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    await enterDraft();
    expect(input.value).toBe('/insp');
    await act(async () => {
      if (failure === 'failed') reads[1]!.reject(Error('unavailable'));
      else reads[1]!.resolve({ ...menu, commands: [{ ...command, template: null }] });
    });
    await typeDraft(raw);
    await enterDraft();
    expect(input.value).toBe(raw);
    expectNoSubmissions();
    expect(reads).toHaveLength(3);
    await act(async () => reads[2]!.resolve(menu));
    expectNoSubmissions();
    await enterDraft();
    expect(sent()).toEqual([['send_prompt', expect.objectContaining({ prompt: 'Check this change', overrides })]]);
  });

  it('retries failed and incomplete reads on demand without dispatching or restoring older text', async () => {
    const reads = await delayed();
    const input = await typeDraft(raw);
    await act(async () => reads[0]!.reject(new Error('unavailable')));
    await enterDraft();
    expectNoSubmissions();
    expect(reads).toHaveLength(2);
    await act(async () => reads[1]!.resolve({ ...menu, commands: undefined }));
    await enterDraft();
    expectNoSubmissions();
    expect(reads).toHaveLength(3);
    await act(async () => reads[2]!.resolve({ ...menu, commands: [{ ...command, template: null }] }));
    await enterDraft();
    expectNoSubmissions();
    expect(reads).toHaveLength(4);
    const changed = '/unlisted ordinary words';
    await typeDraft(changed);
    await act(async () => reads[3]!.resolve(menu));
    expectNoSubmissions();
    expect(input.value).toBe(changed);
    await enterDraft();
    expect(sent()).toEqual([['send_prompt', expect.objectContaining({ prompt: changed })]]);
  });

  it('keeps composition local even as commands arrive', async () => {
    const reads = await delayed();
    const input = await typeDraft(raw);
    await act(async () => {
      input.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      reads[0]!.resolve(menu);
    });
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true }));
      input.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
    });
    expect(input.value).toBe(raw);
    expectNoSubmissions();
  });

  it.each(['ordinary prose', '/tmp/src/lib.rs is the path'])('sends %s without waiting for commands', async (text) => {
    const reads = await delayed();
    await typeDraft(text);
    await enterDraft();
    expect(sent()).toEqual([['send_prompt', expect.objectContaining({ prompt: text })]]);
    await act(async () => reads[0]!.resolve(menu));
    expect(sent()).toHaveLength(1);
  });

  it('still opens an explicit local setup action before workspace commands arrive', async () => {
    const reads = await delayed();
    const invoke = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name, args) => name === 'list_env_secrets' ? {
      workspace_path: '/work/demo', workspace_name: 'demo', global: [], project: [], max_per_scope: 100,
    } : invoke(name, args));
    await typeDraft('/secret EXAMPLE');
    await enterDraft();
    expect(container.querySelector<HTMLInputElement>('#secret-name')?.value).toBe('EXAMPLE');
    expect(reads).toHaveLength(1);
    await act(async () => reads[0]!.resolve(menu));
    expect(container.querySelector<HTMLInputElement>('#secret-name')?.value).toBe('EXAMPLE');
    expectNoSubmissions();
  });

  it.each(['range', 'caret', 'changed'])('resumes only the current draft after rejected project switch (%s)', async change => {
    await mount(false, false, 'build');
    const editor = await typeDraft('Edit this part');
    const end = change === 'caret' ? 5 : 9;
    editor.setSelectionRange(5, end, 'forward');
    editor.scrollTop = 72;
    const invoke = bridge.invoke.getMockImplementation()!;
    let fail!: () => void;
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name === 'list_projects') return [{ path: '/work/alpha', name: 'Alpha', session_count: 2, updated_at: 33 }];
      if (name === 'open_workspace') return new Promise((_resolve, reject) => { fail = () => reject(Error('offline')); });
      return invoke(name, args);
    });
    const previous = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = vi.fn();
    try {
      await act(async () => {
        window.dispatchEvent(new KeyboardEvent('keydown', {
          key: 'o', code: 'KeyO', ctrlKey: true, bubbles: true, cancelable: true,
        }));
      });
      const project = container.querySelector<HTMLElement>('.palette-project-row[data-path="/work/alpha"]')!;
      await act(async () => project.click());
      expect(bridge.invoke).toHaveBeenCalledWith('open_workspace', { path: '/work/alpha' });
      if (change === 'changed') await typeDraft('A different draft');
      await closingFrame(async () => { await act(async () => fail()); });
    } finally {
      Element.prototype.scrollIntoView = previous;
    }
    if (change === 'changed') {
      expect(editor.value).toBe('A different draft');
      expect(document.activeElement).not.toBe(editor);
    } else {
      expect(document.activeElement).toBe(editor);
      expect([editor.selectionStart, editor.selectionEnd, editor.selectionDirection, editor.scrollTop])
        .toEqual([5, end, 'forward', 72]);
    }
    expectNoSubmissions();
  });

  it('never uses a menu returned by the previous project for a new workspace draft', async () => {
    const reads = await delayed();
    const invoke = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name === 'list_projects') return [{ path: '/work/alpha', name: 'Alpha', session_count: 2, updated_at: 33 }];
      if (name === 'open_workspace') {
        return { ...snapshot(owner, false), workspace_path: '/work/alpha', sessions: [], session: null, messages: [] };
      }
      return invoke(name, args);
    });
    const previous = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = vi.fn();
    try {
      await act(async () => {
        window.dispatchEvent(new KeyboardEvent('keydown', {
          key: 'o', code: 'KeyO', ctrlKey: true, bubbles: true, cancelable: true,
        }));
      });
      const project = container.querySelector<HTMLElement>('.palette-project-row[data-path="/work/alpha"]')!;
      await act(async () => project.click());
    } finally {
      Element.prototype.scrollIntoView = previous;
    }
    expect(bridge.invoke).toHaveBeenCalledWith('open_workspace', { path: '/work/alpha' });
    expect(reads).toHaveLength(2);
    const input = await typeDraft(raw);
    await enterDraft();
    expectNoSubmissions();
    await act(async () => reads[1]!.resolve(menu));
    await act(async () => reads[0]!.resolve({ ...menu, commands: [] }));
    expectNoSubmissions();
    expect(input.value).toBe(raw);
    await enterDraft();
    expect(sent()).toEqual([['send_prompt', expect.objectContaining({ prompt: 'Check this change', overrides })]]);
  });

  it('ignores a previous chat read without blocking the new owner', async () => {
    const reads = await delayed();
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: 't', code: 'KeyT', ctrlKey: true, bubbles: true, cancelable: true,
      }));
    });
    expect(bridge.invoke).toHaveBeenCalledWith('begin_new_thread');
    const input = await typeDraft(raw);
    await enterDraft();
    expectNoSubmissions();
    expect(reads).toHaveLength(2);
    await act(async () => reads[0]!.resolve({ ...menu, commands: [] }));
    await enterDraft();
    expectNoSubmissions();
    expect(input.value).toBe(raw);
    expect(reads).toHaveLength(2);
    await act(async () => reads[1]!.resolve(menu));
    expectNoSubmissions();
    await enterDraft();
    expect(sent()).toEqual([['send_prompt', expect.objectContaining({ prompt: 'Check this change', overrides })]]);
  });

  it('does not continue a pending command after unmount', async () => {
    const reads = await delayed();
    await typeDraft(raw);
    await enterDraft();
    expectNoSubmissions();
    act(() => root.unmount());
    root = createRoot(container);
    await act(async () => root.render(createElement(App)));
    expect(reads).toHaveLength(2);
    await typeDraft(raw);
    await act(async () => reads[0]!.resolve({ ...menu, commands: [] }));
    await enterDraft();
    expectNoSubmissions();
    await act(async () => reads[1]!.resolve(menu));
    expectNoSubmissions();
    await enterDraft();
    expect(sent()).toEqual([['send_prompt', expect.objectContaining({ prompt: 'Check this change', overrides })]]);
  });
});

describe('MCP prompt delivery identity', () => {
  const initial: ComposerMcpPrompt = {
    connection: 'first-client', name: 'review', server: 'peer.one', command: 'peer_one:review',
    title: null, hint: null, description: 'Review',
    arguments: [{ name: 'topic', required: true, description: null }],
  };
  async function change(prompts: ComposerMcpPrompt[]) {
    bridge.prompts = prompts;
    vi.useFakeTimers();
    try {
      bridge.catalog!({ payload: { change: 'prompts', server: 'peer.one', generation: 2 } });
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
    } finally {
      vi.useRealTimers();
    }
  }

  it.each(['send', 'queue', 'steer'])('retains an incomplete quoted MCP %s until it is corrected', async (delivery) => {
    const prompt = {
      ...initial,
      arguments: [...initial.arguments, { name: 'style', required: false, description: null }],
    };
    bridge.prompts = [prompt];
    await mount(delivery !== 'send', false, 'build');
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name: string, ...args: unknown[]) => {
      if (name === 'invoke_mcp_prompt') return { server: prompt.server, name: prompt.name, text: 'Expanded review' };
      if (name === 'send_prompt' || name === 'steer_prompt') return { session_id: owner.id, message_id: 'accepted' };
      return host(name, ...args);
    });
    const unfinished = "/peer_one:review don't 'unfinished";
    const input = await typeDraft(unfinished);
    await enterDraft(delivery === 'queue');
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'invoke_mcp_prompt')).toEqual([]);
    expectNoSubmissions();
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    expect(input.value).toBe(unfinished);
    expect(container.querySelector('.composer-mcp-hint-error')?.textContent)
      .toBe('Close each quoted argument and leave a space between values.');

    await typeDraft(`/peer_one:review don't "Ada's notes"`);
    expect(container.querySelector('.composer-mcp-hint-error')).toBeNull();
    await enterDraft(delivery === 'queue');
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'invoke_mcp_prompt'))
      .toEqual([['invoke_mcp_prompt', {
        expectedWorkspace: '/work/demo', expected: prompt, arguments: { topic: "don't", style: "Ada's notes" },
      }]]);
    const sent = bridge.invoke.mock.calls.filter(([name]) => ['send_prompt', 'send_prompt_to_session', 'steer_prompt'].includes(name));
    expect(sent.map(([name, { prompt }]) => [name, prompt])).toEqual(
      delivery === 'queue' ? [] : [[delivery === 'send' ? 'send_prompt' : 'steer_prompt', 'Expanded review']],
    );
    expect(queueForSession(loadQueueStore(), owner.id).map((row) => row.text))
      .toEqual(delivery === 'queue' ? ['Expanded review'] : []);
  });

  it('never forwards a restored command to a freshly connected server without reselection', async () => {
    bridge.prompts = [initial];
    await mount(false, false, 'build', false, [], '/peer_one:review private');
    const input = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    expect(input.value).toBe('/peer_one:review private');
    await enterDraft();
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'invoke_mcp_prompt')).toBe(false);
    expect(input.value).toBe('/peer_one:review private');
    expectNoSubmissions();
    await typeDraft('/peer_one:');
    await typeDraft('/peer_one:review reviewed');
    await enterDraft();
    expect(bridge.invoke).toHaveBeenCalledWith('invoke_mcp_prompt', {
      expectedWorkspace: '/work/demo', expected: initial, arguments: { topic: 'reviewed' },
    });
  });

  it.each(['changed client', 'wrong server', 'incomplete', 'empty'])('does not enqueue a %s MCP result', async (cause) => {
    bridge.prompts = [initial];
    await mount(false, false, 'build');
    const input = await typeDraft('/peer_one:review topic');
    let finish!: () => void;
    const pending = new Promise<void>((resolve) => { finish = resolve; });
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name: string, ...args: unknown[]) => {
      if (name !== 'invoke_mcp_prompt') return host(name, ...args);
      await pending;
      return {
        server: cause === 'wrong server' ? 'peer/one' : initial.server, name: initial.name,
        text: cause === 'empty' ? '  ' : 'do not enqueue this', truncated: cause === 'incomplete',
      };
    });
    await enterDraft(true);
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'invoke_mcp_prompt')).toBe(true);
    if (cause === 'changed client') await change([{ ...initial, connection: 'second-client' }]);
    await act(async () => { finish(); });
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    expect(input.value).toBe('/peer_one:review topic');
    expectNoSubmissions();
  });

  it.each(['send', 'queue', 'steer'])('keeps a removed prompt out of %s and preserves the draft', async (action) => {
    bridge.prompts = [initial];
    await mount(action === 'steer', false, 'build');
    const draft = await typeDraft('/peer_one:review private');
    await change([]);
    await enterDraft(action === 'queue');
    expect(draft.value).toBe('/peer_one:review private');
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'invoke_mcp_prompt')).toBe(false);
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    expectNoSubmissions();
  });

  it.each([
    { ...initial, server: 'peer/one', connection: 'second-client' },
    { ...initial, connection: 'second-client' },
    { ...initial, name: 'review-renamed' },
    { ...initial, arguments: [{ name: 'other', required: true, description: null }] },
  ])('requires a fresh selection when the same alias changes its target or schema ($server, $name)', async (next) => {
    bridge.prompts = [initial];
    await mount(false, false, 'build');
    await typeDraft('/peer_one:review private');
    await change([next]);
    const draft = await typeDraft('/peer_one:review private2');
    await enterDraft();
    expect(draft.value).toBe('/peer_one:review private2');
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'invoke_mcp_prompt')).toBe(false);
    expectNoSubmissions();
    expect(JSON.stringify(localStorage)).not.toContain('first-client');
    await typeDraft('ordinary prompt');
    await typeDraft('/peer_one:review updated');
    await enterDraft();
    expect(bridge.invoke).toHaveBeenCalledWith('invoke_mcp_prompt', {
      expectedWorkspace: '/work/demo', expected: next, arguments: { [next.arguments[0]!.name]: 'updated' },
    });
    expect(draft.value).toBe('/peer_one:review updated');
    expectNoSubmissions();
  });
});

describe('command choices parked while browsing ordinary prompts', () => {
  const recent = ['Most recent request', 'Earlier request'];
  const prompt: ComposerMcpPrompt = {
    server: 'demo', connection: 'first-client', command: 'demo:report', name: 'report',
    description: 'Report', title: null, hint: null, arguments: [{ name: 'topic', required: true, description: null }],
  };
  const command: ComposerCommand = {
    name: 'auditworker', template: 'Inspect $1', agent: 'explore', subtask: true,
    builtin: false, description: 'Audit', hint: null,
  };
  const editor = () => container.querySelector<HTMLTextAreaElement>('.composer-input')!;
  const navigate = (key: 'ArrowUp' | 'ArrowDown') => act(async () => {
    editor().focus();
    editor().setSelectionRange(0, 0);
    editor().dispatchEvent(new KeyboardEvent('keydown', { key, code: key, bubbles: true, cancelable: true }));
  });
  const tab = (id: string) => act(async () => {
    container.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="' + id + '"]')!.click();
  });
  const calls = (type: string) => bridge.invoke.mock.calls.filter(([name]) => name === type);

  async function browse(kind: string) {
    bridge.commands = [command];
    bridge.prompts = [prompt];
    savePromptHistory(recent);
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'first', sessionId: owner.id }, { id: 'copy', sessionId: owner.id },
        { id: 'child', sessionId: worker.id }], activeTabId: 'first',
    }));
    await mount(false, false, 'build', false, [], '');
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name === 'load_session') return snapshot(args.sessionId === owner.id ? owner : worker, false);
      if (name === 'invoke_mcp_prompt') return { server: prompt.server, name: prompt.name, text: 'Expanded topic' };
      if (name === 'send_prompt') return { session_id: owner.id };
      return host(name, args);
    });
    const token = '/' + (kind === 'worker' ? command.name : prompt.command);
    await typeDraft(token.slice(0, -1));
    await enterDraft();
    expect(editor().value).toBe(token + ' ');
    const draft = token + ' example';
    await typeDraft(draft);
    await navigate('ArrowUp');
    expect(editor().value).toBe(recent[0]);
    await navigate('ArrowUp');
    expect(editor().value).toBe(recent[1]);
    await navigate('ArrowDown');
    expect(editor().value).toBe(recent[0]);
    expect(loadDrafts()[draftStorageKey(owner.id)]).toBe(draft);
    return draft;
  }

  it.each([
    ['worker', 'Down'], ['worker', 'duplicate'], ['worker', 'child'], ['worker', 'cancel'],
    ['prompt', 'Down'], ['prompt', 'duplicate'], ['prompt', 'child'], ['prompt', 'cancel'],
  ])('blocks a replaced %s after leaving recall via %s until a fresh pick', async (kind, exit) => {
    const draft = await browse(kind);
    const replacement = { ...prompt, connection: 'replacement-client' };
    bridge.commands = [{ ...command, agent: undefined, subtask: false }];
    bridge.prompts = [replacement];
    vi.useFakeTimers();
    try {
      bridge.catalog!({ payload: { change: 'prompts', server: 'demo', generation: 2 } });
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
    } finally {
      vi.useRealTimers();
    }
    if (exit === 'Down') await navigate('ArrowDown');
    else if (exit === 'cancel') {
      const prior = bridge.invoke.getMockImplementation()!;
      bridge.invoke.mockImplementation(async (name, args) => {
        if (name === 'load_session' && args.sessionId === worker.id) throw new Error('Session unavailable');
        return prior(name, args);
      });
      await tab('child');
      expect(calls('load_session')).toContainEqual(['load_session', {
        sessionId: worker.id, target: { workspace: '/work/demo', created_at: worker.created_at, parent_id: owner.id },
      }]);
    } else {
      await tab(exit === 'child' ? 'child' : 'copy');
      if (exit === 'child') {
        expect(editor()).toBeNull();
        await tab('first');
      }
    }
    expect(editor().value).toBe(draft);
    expect(editor().dataset.historyRecall).toBeUndefined();
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 2000);
    try {
      await typeDraft(draft + ' @fi');
      await typeDraft(draft + '2');
    } finally {
      clock.mockRestore();
    }
    await enterDraft();
    expect(calls('invoke_mcp_prompt')).toEqual([]);
    expectNoSubmissions();
    expect(editor().value).toBe(draft + '2');
    expect(loadPromptHistory()).toEqual(recent);
    expect(JSON.stringify(localStorage)).not.toMatch(/first-client|replacement-client|Inspect \$1/);
    await typeDraft(kind === 'worker' ? '/auditw' : '/demo:rep');
    await enterDraft();
    expect(editor().value).toBe(draft.replace('example', ''));
    await typeDraft(draft);
    await enterDraft();
    expect(calls('send_prompt')).toHaveLength(1);
    if (kind === 'worker') {
      expect(calls('send_prompt')[0]![1]).toEqual({ displayTarget, prompt: 'Inspect example' });
    } else {
      expect(calls('invoke_mcp_prompt')).toEqual([['invoke_mcp_prompt', {
        expectedWorkspace: '/work/demo', expected: replacement, arguments: { topic: 'example' },
      }]]);
    }
  });

  it.each(['worker', 'prompt'])('retains the unchanged %s after recall and an argument edit', async kind => {
    const draft = await browse(kind);
    await navigate('ArrowDown');
    expect(editor().value).toBe(draft);
    await typeDraft(draft + '2');
    await enterDraft();
    expect(calls('send_prompt')).toHaveLength(1);
    if (kind === 'worker') {
      expect(calls('send_prompt')[0]![1]).toMatchObject({
        prompt: 'Inspect example2', overrides: { agent: 'explore', subtask: true },
      });
    } else {
      expect(calls('invoke_mcp_prompt')).toEqual([['invoke_mcp_prompt', {
        expectedWorkspace: '/work/demo', expected: prompt, arguments: { topic: 'example2' },
      }]]);
    }
  });

  it.each(['worker', 'prompt'])('retires the parked %s when the same ID is replaced during recall', async kind => {
    await browse(kind);
    const prior = bridge.invoke.getMockImplementation()!;
    const replaced = { ...owner, created_at: owner.created_at + 1 };
    bridge.invoke.mockImplementation(async (name, args) => name === 'bootstrap'
      ? { ...snapshot(replaced, false), sessions: [worker, replaced] } : prior(name, args));
    await act(async () => { bridge.agentEvent!({ payload: {
      type: 'turn_finished', session_id: owner.id, reason: 'completed', steps: 1,
    } }); });
    expect(editor().value).toBe('');
    await navigate('ArrowDown');
    expect(editor().value).toBe('');
    expect(calls('invoke_mcp_prompt')).toEqual([]);
    expectNoSubmissions();
  });

  it.each(['worker', 'prompt'])('drops the parked %s when a recalled message becomes the draft', async kind => {
    await browse(kind);
    await typeDraft('Edited earlier request');
    await navigate('ArrowDown');
    expect(editor().value).toBe('Edited earlier request');
    await enterDraft();
    expect(calls('invoke_mcp_prompt')).toEqual([]);
    expect(calls('send_prompt')).toEqual([['send_prompt', { displayTarget, prompt: 'Edited earlier request' }]]);
  });
});

describe('Draft permission ownership', () => {
  const fresh = '10000000-1000-4000-8000-100000000003';
  const unrelated = '10000000-1000-4000-8000-100000000004';
  const created = (session_id: string, parent_id: string | null = null): AgentEvent => ({
    type: 'session_created', session_id, parent_id, title: 'Created', mode: 'build', model_id: 'test',
    workspace_path: '/work/demo', created_at: 10,
  });
  const emit = async (payload: AgentEvent) => act(async () => bridge.agentEvent?.({ payload }));
  const ask = (session_id: string, id = 'approve', action: 'shell' | 'edit' = 'shell') =>
    emit({ type: 'permission_requested', request: { id, action, session_id, target: 'requested to ' + action } });
  const replies = () => bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'reply_permission');
  const modal = () => container.querySelector('.permission-dialog');
  const activeMode = () => container.querySelector<HTMLElement>('.composer-access-trigger')?.dataset.accessMode;
  function deferSend() {
    let resolve!: (value: { session_id: string; created_workspace?: string }) => void;
    const pending = new Promise<{ session_id: string; created_workspace?: string }>((done) => { resolve = done; });
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (cmd: string, ...args: unknown[]) => {
      if (cmd === 'send_prompt') return pending;
      if (cmd === 'reply_permission') return true;
      if (cmd === 'begin_new_thread') return { ...snapshot(owner, false), session: null, messages: [] };
      return host(cmd, ...args);
    });
    return (id = fresh, workspace: string | null = '/work/demo') =>
      act(async () => resolve({ session_id: id, ...(workspace === null ? {} : { created_workspace: workspace }) }));
  }

  it.each([owner.id, worker.id, unrelated])('never lends a draft setting to a hidden request from %s', async (id) => {
    seedDraftAccess({ new: 'acceptAll' });
    await mount(true, false, 'build', true);
    await emit(created(owner.id));
    await emit(created(unrelated));
    await ask(id);
    expect(replies()).toEqual([]);
    expect(modal()?.textContent).toContain('requested to shell');
    expect(readDraftAccess()).toEqual({ new: 'acceptAll' });
    expect(activeMode()).toBe('acceptAll');
  });

  it('honors the hidden parent setting, even when the draft chooses a different one', async () => {
    seedDraftAccess({ new: 'ask', [owner.id]: 'acceptEdits' });
    await mount(true, false, 'build', true);
    deferSend();
    await ask(worker.id, 'owned-edit', 'edit');
    expect(replies()).toEqual([['reply_permission', { requestId: 'owned-edit', decision: 'allow', automatic: true }]]);
    await ask(worker.id, 'owned-shell');
    expect(modal()?.querySelector('[data-testid="permission-chat-access"]')?.textContent).toBe('Accept edits');
    expect(readDraftAccess()).toEqual({ new: 'ask', [owner.id]: 'acceptEdits' });
  });

  it('prompts on unknown owners even with global auto-accept and denies persistent choices', async () => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ autoAcceptPermissions: true }));
    seedDraftAccess({ new: 'acceptAll', [unrelated]: 'acceptAll' });
    await mount(false, false, 'build', true);
    await ask(unrelated);
    expect(replies()).toEqual([]);
    expect(modal()).not.toBeNull();
    expect(modal()?.querySelector('[data-decision="accept-all"],[data-decision="allow_always"]')).toBeNull();
  });

  it.each([false, true])('transfers only to the native-created chat after competing announcements (queue %s)', async (queued) => {
    seedDraftAccess({ new: 'acceptEdits' });
    await mount(false, false, 'build', true);
    const finish = deferSend();
    await typeDraft('Make a new chat');
    await enterDraft(queued);
    await emit(created(unrelated));
    await emit(created(fresh));
    await ask(fresh, 'early', 'edit');
    expect(replies()).toEqual([]);
    expect(modal()).not.toBeNull();
    expect(readDraftAccess()).toEqual({ new: 'acceptEdits' });
    await finish();
    expect(readDraftAccess()).toEqual({ [fresh]: 'acceptEdits' });
    await ask(fresh, 'early', 'edit');
    expect(replies()).toEqual([]);
    await emit({ type: 'permission_resolved', request_id: 'early', decision: 'deny' });
    await emit(created(unrelated, fresh));
    await ask(unrelated, 'verified-child', 'edit');
    expect(replies()).toEqual([['reply_permission', { requestId: 'verified-child', decision: 'allow', automatic: true }]]);
    await emit(created(owner.id));
    expect(readDraftAccess()).toEqual({ [fresh]: 'acceptEdits' });
  });

  it('removes the consumed draft key when the confirmed root already has its own mode', async () => {
    seedDraftAccess({ new: 'acceptAll', [fresh]: 'ask' });
    await mount(false, false, 'build', true);
    const finish = deferSend();
    await typeDraft('Start');
    await enterDraft();
    await finish();
    await emit(created(fresh));
    expect(readDraftAccess()).toEqual({ [fresh]: 'ask' });
    await ask(fresh);
    expect(replies()).toEqual([]);
    expect(modal()).not.toBeNull();
  });

  it('preserves a later draft and its own choice after a cross-tab first-send reply', async () => {
    seedDraftAccess({ new: 'acceptEdits' });
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'parent-tab', sessionId: owner.id }],
    }));
    await mount(false, false, 'build', true);
    const finish = deferSend();
    await typeDraft('First thread');
    await enterDraft();
    const shortcut = async (key: string, code: string) => act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key, code, ctrlKey: true, bubbles: true, cancelable: true,
      }));
    });
    await shortcut('1', 'Digit1');
    expect(bridge.invoke).toHaveBeenCalledWith('load_session', loadOwner);
    expect(activeMode()).toBe('ask');
    await emit(created(unrelated));
    expect(readDraftAccess()).toEqual({ new: 'acceptEdits' });
    await shortcut('t', 'KeyT');
    expect(bridge.invoke).toHaveBeenCalledWith('begin_new_thread');
    expect(activeMode()).toBe('ask');
    const input = await typeDraft('Second thread');
    await act(async () => container.querySelector<HTMLButtonElement>('.composer-access-trigger')!.click());
    await act(async () => container.querySelector<HTMLButtonElement>('[data-access-option="acceptAll"]')!.click());
    await finish();
    expect(readDraftAccess()).toEqual({ [fresh]: 'acceptEdits', new: 'acceptAll' });
    expect(input.value).toBe('Second thread');
    expect(activeMode()).toBe('acceptAll');
    await ask(owner.id);
    expect(replies()).toEqual([]);
    expect(modal()).not.toBeNull();
  });

  it('does not persist an access upgrade when the permission already expired', async () => {
    await mount(false, false, 'build');
    await ask(owner.id);
    bridge.invoke.mockResolvedValueOnce(false);
    await act(async () => modal()!.querySelector<HTMLButtonElement>('[data-decision="accept-all"]')!.click());
    expect(replies()).toEqual([['reply_permission', { requestId: 'approve', decision: 'allow' }]]);
    expect(readDraftAccess()).toEqual({});
    expect(activeMode()).toBe('ask');
  });

  it.each([
    [fresh, null], [fresh, '/another'], [owner.id, '/work/demo'], [worker.id, '/work/demo'],
  ])('rejects unverified transfer to %s in %s', async (id, workspace) => {
    seedDraftAccess({ new: 'acceptAll' });
    await mount(false, false, 'build', true);
    const finish = deferSend();
    await typeDraft('Start');
    await enterDraft();
    await emit(created(id!));
    await finish(id!, workspace);
    expect(readDraftAccess()).toEqual({ new: 'acceptAll' });
    await ask(id!);
    expect(replies()).toEqual([]);
    expect(modal()).not.toBeNull();
  });
});

describe('Chat directory', () => {
  function author(value: string, inputType: string, data: string | null = value, isComposing = false) {
    const input = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    const init = { bubbles: true, inputType, data, isComposing };
    input.dispatchEvent(new InputEvent('beforeinput', { ...init, cancelable: true }));
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(input, value);
    input.dispatchEvent(new InputEvent('input', init));
  }

  it.each(['insertFromPaste', 'insertFromDrop', 'historyUndo', 'historyRedo', 'restored'])(
    'keeps the exact %s directory draft without navigating, sending or queueing',
    async (source) => {
      const line = '/cd source files';
      await mount(false, false, 'build', false, [], source === 'restored' ? line : '');
      const field = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
      if (source !== 'restored') await act(async () => author(line, source, null));
      expect(field.value).toBe(line);
      bridge.cd.mockResolvedValue('/work/demo/source files');
      await enterDraft();
      await enterDraft(true);
      expect(bridge.cd).not.toHaveBeenCalled();
      expect(field.value).toBe(line);
      expect(queueForSession(loadQueueStore(), owner.id)).toHaveLength(0);
      expectNoSubmissions();
    },
  );

  it.each(['source files', 'C:\\work\\demo\\新建'])(
    'accepts a literal %s paste after typing just the prefix, including native composition',
    async (path) => {
      await mount(false, false, 'build', false, [], '');
      const field = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
      for (const char of '/CD ') {
        await act(async () => author(field.value + char, 'insertText', char));
      }
      await act(async () => author(field.value + path, 'insertFromPaste', null));
      await act(async () => { field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
      await act(async () => author(field.value + '語', 'insertCompositionText', '語', true));
      await enterDraft();
      expect(bridge.cd).not.toHaveBeenCalled();
      await act(async () => { field.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
      bridge.cd.mockResolvedValueOnce('/work/demo/result');
      await enterDraft();
      expect(bridge.invoke).toHaveBeenCalledWith('change_session_directory', { ...target, path: path + '語' });
      expect(field.value).toBe('');
      expectNoSubmissions();
    },
  );

  it.each(['paste', 'drop'])('does not trust an identical %s even if WebKit next reports insertText', async source => {
    await mount(false, false, 'build', false, [], '');
    const field = await typeDraft('/cd src');
    field.select();
    const event = new Event(source, { bubbles: true, cancelable: true });
    const data = { files: [], types: ['text/plain'], getData: () => field.value };
    Object.defineProperty(event, source === 'paste' ? 'clipboardData' : 'dataTransfer', { value: data });
    await act(async () => {
      field.dispatchEvent(event);
      author('/cd src', 'insertText', null);
    });
    expect(event.defaultPrevented).toBe(false);
    await enterDraft();
    expect(bridge.cd).not.toHaveBeenCalled();
    expect(field.value).toBe('/cd src');
    expect(container.textContent).toContain('Type /cd directly');
    expectNoSubmissions();
    field.setSelectionRange(field.value.length, field.value.length);
    await enterDraft();
    expect(bridge.cd).not.toHaveBeenCalled();
    expect(field.value).toBe('/cd src');
    expect(queueForSession(loadQueueStore(), owner.id)).toHaveLength(0);
    expectNoSubmissions();
  });

  it('preserves a selected typed directory until the selection is collapsed and Enter is pressed again', async () => {
    await mount(false, false, 'build', false, [], '');
    const field = await typeDraft('/cd src');
    act(() => { field.focus(); field.setSelectionRange(1, 6, 'backward'); });
    await enterDraft();
    await enterDraft(true);
    expect(bridge.cd).not.toHaveBeenCalled();
    expect(field.value).toBe('/cd src');
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([1, 6, 'backward']);
    expect(container.textContent).toContain('Clear the text selection before using /cd.');
    expect(queueForSession(loadQueueStore(), owner.id)).toHaveLength(0);
    expectNoSubmissions();
    field.setSelectionRange(field.value.length, field.value.length);
    bridge.cd.mockResolvedValueOnce('/work/demo/src');
    await enterDraft();
    expect(bridge.invoke).toHaveBeenCalledWith('change_session_directory', { ...target, path: 'src' });
    expect(field.value).toBe('');
    expectNoSubmissions();
  });

  it('requires retyping the prefix when only part of it was inserted from the clipboard', async () => {
    await mount(false, false, 'build', false, [], '');
    await act(async () => author('/c', 'insertFromPaste', null));
    await act(async () => author('/cd src', 'insertText', 'd src'));
    const field = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    await enterDraft();
    expect(bridge.cd).not.toHaveBeenCalled();
    expect(field.value).toBe('/cd src');
    field.setSelectionRange(0, 3);
    await act(async () => author('/CD src', 'insertText', '/CD'));
    bridge.cd.mockResolvedValueOnce('/work/demo/src');
    await enterDraft();
    expect(bridge.invoke).toHaveBeenCalledWith('change_session_directory', { ...target, path: 'src' });
    expectNoSubmissions();
  });

  it('never accepts repeats or clears a matching replacement while the original request is pending', async () => {
    await mount(false, false, 'build', false, [], '');
    const field = await typeDraft('/cd src');
    let resolve!: (directory: string) => void;
    bridge.cd.mockReturnValueOnce(new Promise<string>((done) => { resolve = done; }));
    await act(async () => {
      field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', repeat: true, bubbles: true, cancelable: true }));
    });
    expect(bridge.cd).not.toHaveBeenCalled();
    await enterDraft();
    expect(bridge.cd).toHaveBeenCalledTimes(1);
    await typeDraft('a different draft');
    field.select();
    await act(async () => author('/cd src', 'insertFromPaste', null));
    await act(async () => resolve('/work/demo/src'));
    expect(field.value).toBe('/cd src');
    await enterDraft();
    expect(bridge.cd).toHaveBeenCalledTimes(1);
    expectNoSubmissions();
  });

  it('keeps an edited directory choice inert but allows a deliberate new Tab selection', async () => {
    await mount(false, false, 'build', false, [], '/cd sour');
    const field = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    const tab = async () => act(async () => {
      field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    });
    await tab();
    expect(field.value).toBe('/cd /work/demo/source files');
    await act(async () => author(field.value + '/src', 'insertText', '/src'));
    await enterDraft();
    expect(bridge.cd).not.toHaveBeenCalled();
    expect(field.value).toBe('/cd /work/demo/source files/src');
    await typeDraft('/cd sour');
    await tab();
    bridge.cd.mockResolvedValueOnce('/work/demo/source files');
    await enterDraft();
    expect(bridge.invoke).toHaveBeenCalledWith('change_session_directory', { ...target, path: '/work/demo/source files' });
    expectNoSubmissions();
  });

  it.each([false, true])('retains only a typed /cd prefix for a custom worker alias (pasted %s)', async pasted => {
    bridge.commands = [{
      name: 'cd', template: 'Explain $ARGUMENTS', builtin: false, description: 'Docs', hint: null, subtask: true,
    }];
    await mount(false, false, 'build', false, [], '');
    await act(async () => author('/cd', pasted ? 'insertFromPaste' : 'insertText'));
    await enterDraft();
    expectNoSubmissions();
    const field = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    expect(field.value).toBe(pasted ? '/cd' : '/cd ');
    if (!pasted) {
      await act(async () => author('/cd example', 'insertText', 'example'));
      bridge.invoke.mockResolvedValueOnce({ session_id: owner.id });
      await enterDraft();
      expect(bridge.invoke).toHaveBeenCalledWith('send_prompt', {
        displayTarget, prompt: 'Explain example',
        overrides: { agent: null, model: null, subtask: true, title: 'Docs' },
      });
    }
    expect(bridge.cd).not.toHaveBeenCalled();
  });

  it('prevents a pasted slash action from dispatching a shadowing custom command', async () => {
    bridge.commands = [{ name: 'cd', template: 'Explain $ARGUMENTS', builtin: false, description: 'Docs', hint: null }];
    await mount(false, false, 'build', false, [], '');
    await act(async () => author('/cd terms', 'insertFromPaste', null));
    await enterDraft();
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')!.value).toBe('/cd terms');
    expect(bridge.cd).not.toHaveBeenCalled();
    expectNoSubmissions();
  });

  it('recognizes the edit menu paste fallback and allows a deliberate retyped prefix', async () => {
    await mount(false, false, 'build', false, [], '');
    const field = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    const { pasteIntoField } = await import('../lib/fieldEdit');
    await act(async () => {
      expect(await pasteIntoField(field, { start: 0, end: 0 }, '/cd src')).toBe('ok');
    });
    await enterDraft();
    expect(field.value).toBe('/cd src');
    expect(bridge.cd).not.toHaveBeenCalled();
    field.select();
    await act(async () => author('/cd ', 'insertText', '/cd '));
    await act(async () => {
      expect(await pasteIntoField(field, { start: 4, end: 4 }, 'source files')).toBe('ok');
    });
    bridge.cd.mockResolvedValueOnce('/work/demo/source files');
    await enterDraft();
    expect(bridge.invoke).toHaveBeenCalledWith('change_session_directory', { ...target, path: 'source files' });
    expectNoSubmissions();
  });

  it('waits for explicit submission before running a selected custom command as a worker', async () => {
    bridge.commands = [{
      name: 'helper', builtin: false, template: 'Examine $1', description: 'Worker review',
      hint: null, agent: 'explore', subtask: true,
    }];
    await mount(false, false, 'build', false, [], '');
    const field = await typeDraft('/helpe');
    await enterDraft();
    expect(field.value).toBe('/helper ');
    expectNoSubmissions();
    await typeDraft('/helper example');
    bridge.invoke.mockResolvedValueOnce({ session_id: owner.id });
    await enterDraft();
    const requests = bridge.invoke.mock.calls.filter(([name]) => name === 'send_prompt');
    expect(requests).toEqual([['send_prompt', {
      displayTarget, prompt: 'Examine example',
      overrides: { agent: 'explore', model: null, subtask: true, title: 'Worker review' },
    }]]);
  });

  it('leaves untrusted slash text from a workspace command template editable', async () => {
    bridge.commands = [{ name: 'where', template: '/cd --reset', builtin: false, description: 'Location', hint: null }];
    await mount(false, false, 'build', false, [], '');
    const field = await typeDraft('/where');
    await enterDraft();
    expect(field.value).toBe('/cd --reset');
    await enterDraft();
    expect(field.value).toBe('/cd --reset');
    expect(bridge.cd).not.toHaveBeenCalled();
    expectNoSubmissions();
  });
  const target = { sessionId: owner.id, workspace: '/work/demo' };
  it('completes an indexed workspace folder on Tab without fetching files or changing directory', async () => {
    await mount(false, false, 'build');
    bridge.invoke.mockClear();
    const input = await typeDraft('/cd sour');
    expect(container.querySelector('[aria-label="Workspace directories"] .composer-popup-path')?.textContent)
      .toBe('source files');
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    });
    expect(input.value).toBe('/cd /work/demo/source files');
    expect(container.querySelector('[aria-label="Workspace directories"]')).toBeNull();
    expect(bridge.invoke).not.toHaveBeenCalled();
    bridge.cd.mockResolvedValueOnce('/work/demo/source files');
    await enterDraft();
    expect(bridge.invoke).toHaveBeenCalledWith('change_session_directory', {
      ...target, path: '/work/demo/source files',
    });
    expectNoSubmissions();
  });

  it('prefills via the slash palette, changes a literal path and resets without queueing', async () => {
    await mount(false, false, 'build');
    const input = await typeDraft('/cd');
    expect(container.querySelector('.composer-popup-name')?.textContent).toBe('/cd');
    await enterDraft();
    expect(input.value).toBe('/cd ');
    expect(bridge.cd).not.toHaveBeenCalled();
    bridge.cd.mockResolvedValueOnce('/work/demo/source files');
    await typeDraft('/cd source files');
    await enterDraft();
    expect(bridge.invoke).toHaveBeenCalledWith('change_session_directory', { ...target, path: 'source files' });
    expect(container.textContent).toContain('Chat directory set to /work/demo/source files');
    expect(input.value).toBe('');
    bridge.cd.mockResolvedValueOnce('/work/demo');
    await typeDraft('/cd --reset');
    await enterDraft(true);
    expect(bridge.invoke).toHaveBeenCalledWith('change_session_directory', { ...target, path: null });
    expect(queueForSession(loadQueueStore(), owner.id)).toHaveLength(0);
    expectNoSubmissions();
  });

  it('retains the draft on refusal and protects newer edits while approval is pending', async () => {
    await mount(false, false, 'build');
    bridge.cd.mockRejectedValueOnce('Outside workspace');
    const input = await typeDraft('/cd ../private');
    await enterDraft();
    expect(input.value).toBe('/cd ../private');
    expect(container.textContent).toContain('Outside workspace');
    let resolve!: (directory: string) => void;
    bridge.cd.mockReturnValueOnce(new Promise<string>((done) => { resolve = done; }));
    await typeDraft('/cd src');
    await enterDraft();
    await enterDraft();
    expect(bridge.cd).toHaveBeenCalledTimes(2);
    await typeDraft('Follow up here');
    await act(async () => resolve('/work/demo/src'));
    expect(input.value).toBe('Follow up here');
    expectNoSubmissions();
  });

  it('never steers or queues /cd into a running turn', async () => {
    await mount(true, false, 'build');
    const input = await typeDraft('/cd src');
    await enterDraft();
    await enterDraft(true);
    expect(input.value).toBe('/cd src');
    expect(bridge.cd).not.toHaveBeenCalled();
    expect(queueForSession(loadQueueStore(), owner.id)).toHaveLength(0);
    expectNoSubmissions();
  });

  it('uses the regular read permission dialog without starting a turn', async () => {
    await mount(false, false, 'build');
    let resolve!: (directory: string) => void;
    bridge.cd.mockReturnValueOnce(new Promise<string>((done) => { resolve = done; }));
    const input = await typeDraft('/cd src');
    await enterDraft();
    const request = { id: 'read-dir', session_id: owner.id, action: 'read' as const, target: '/work/demo/src' };
    await act(async () => bridge.agentEvent?.({ payload: { type: 'permission_requested', request } }));
    expect(container.querySelector('[role=alertdialog] .permission-target')?.textContent).toBe(request.target);
    bridge.invoke.mockResolvedValueOnce(true);
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'y', bubbles: true, cancelable: true }));
    });
    expect(bridge.invoke).toHaveBeenCalledWith('reply_permission', { requestId: request.id, decision: 'allow' });
    await act(async () => {
      bridge.agentEvent?.({ payload: { type: 'permission_resolved', request_id: request.id, decision: 'allow' } });
      resolve(request.target);
    });
    expect(container.querySelector('[role=alertdialog]')).toBeNull();
    expect(input.value).toBe('');
    expectNoSubmissions();
  });

  it('holds a raw directory command restored from an old queue', async () => {
    saveQueueStore(enqueuePrompt({}, owner.id, '/cd private').store);
    await mount(false, false, 'build');
    await act(async () => container.querySelector<HTMLButtonElement>('.followup-queue-send-next')!.click());
    expect(queueForSession(loadQueueStore(), owner.id)[0]?.text).toBe('/cd private');
    expect(bridge.cd).not.toHaveBeenCalled();
    expectNoSubmissions();
  });

  it.each([true, false])('waits for a reviewed command list before routing an authored /cd (shadow %s)', async shadow => {
    let deliver!: (menu: unknown) => void;
    await mount(false, false, 'build', false, [], '', () => new Promise(resolve => { deliver = resolve; }));
    const field = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    await act(async () => author('/cd terms', 'insertText'));
    await enterDraft();
    expect(field.value).toBe('/cd terms');
    expect(bridge.cd).not.toHaveBeenCalled();
    expectNoSubmissions();
    const command = { name: 'cd', template: 'Explain $ARGUMENTS', builtin: false, description: 'Docs', hint: null };
    await act(async () => deliver({ commands: shadow ? [command] : [], files: [], skills: [], mcp_prompts: [] }));
    expect(bridge.cd).not.toHaveBeenCalled();
    expectNoSubmissions();
    if (shadow) bridge.invoke.mockResolvedValueOnce({ session_id: owner.id });
    else bridge.cd.mockResolvedValueOnce('/work/demo/terms');
    await enterDraft();
    if (shadow) {
      expect(bridge.invoke).toHaveBeenCalledWith('send_prompt', { prompt: 'Explain terms', displayTarget });
      expect(bridge.cd).not.toHaveBeenCalled();
    } else {
      expect(bridge.cd).toHaveBeenCalledOnce();
      expectNoSubmissions();
    }
  });

  it('allows an existing custom command to shadow /cd', async () => {
    bridge.commands = [{ name: 'cd', template: 'Explain $ARGUMENTS', builtin: false, description: 'Docs', hint: null }];
    await mount(false, false, 'build');
    await typeDraft('/cd terms');
    bridge.invoke.mockResolvedValueOnce({ session_id: owner.id });
    await enterDraft();
    expect(bridge.invoke).toHaveBeenCalledWith('send_prompt', { prompt: 'Explain terms', displayTarget });
    expect(bridge.cd).not.toHaveBeenCalled();
  });
});

describe('Owner-checked desktop slash actions', () => {
  const expected = { session_id: owner.id, created_at: owner.created_at, workspace: '/work/demo', title: owner.title };
  const input = () => container.querySelector<HTMLInputElement>('#rename-title-input');
  const requests = (name: string) => bridge.invoke.mock.calls.filter(([cmd]) => cmd === name);
  const rename = async () => {
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'r', code: 'KeyR', ctrlKey: true, bubbles: true, cancelable: true,
      }));
    });
    expect(input()?.value).toBe(owner.title);
  };
  const save = async () => act(async () =>
    container.querySelector<HTMLButtonElement>('.rename-dialog [type=submit]')!.click());

  it.each(['cancel', 'save', 'composition', 'reader', 'caret'])('resumes the editor after an interrupted rename (%s)', async change => {
    await mount(false, false, 'build');
    const editor = await typeDraft('Edit this part');
    editor.setSelectionRange(5, 9, 'backward');
    editor.scrollTop = 78;
    await rename();
    const reader = container.querySelector<HTMLElement>('.workbench-scroll')!;
    await closingFrame(async () => {
      if (change === 'save') {
        await act(async () => {
          Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input(), 'Updated');
          input()!.dispatchEvent(new Event('input', { bubbles: true }));
        });
        bridge.invoke.mockResolvedValueOnce(snapshot({ ...owner, title: 'Updated' }, false));
        await save();
      } else {
        await act(async () => {
          window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
        });
      }
      if (change === 'composition') await act(async () => {
        editor.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      });
      if (change === 'caret') await act(async () => {
        editor.focus();
        editor.setSelectionRange(2, 2, 'forward');
      });
      if (change === 'reader') await act(async () => reader.focus());
    });
    expect(input()).toBeNull();
    if (change === 'reader') expect(document.activeElement).toBe(reader);
    else if (change === 'composition') expect(document.activeElement).not.toBe(editor);
    else expect(document.activeElement).toBe(editor);
    expect([editor.selectionStart, editor.selectionEnd, editor.selectionDirection, editor.scrollTop])
      .toEqual(change === 'caret' ? [2, 2, 'forward', 78] : [5, 9, 'backward', 78]);
    expect(requests('rename_session')).toHaveLength(change === 'save' ? 1 : 0);
    expectNoSubmissions();
  });

  it('sends a manual rename with the original title and no suggestion request', async () => {
    await mount(false, false, 'build');
    await rename();
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input(), 'Updated');
      input()!.dispatchEvent(new Event('input', { bubbles: true }));
    });
    bridge.invoke.mockResolvedValueOnce(snapshot({ ...owner, title: 'Updated' }, false));
    await save();
    expect(requests('rename_session')).toEqual([['rename_session', { title: 'Updated', expected }]]);
    expect(requests('generate_title')).toHaveLength(0);
    expect(input()).toBeNull();
    expect(container.textContent).toContain('Updated');
    expectNoSubmissions();
  });

  it('dismisses a plain rename when the same session title changes during editing', async () => {
    await mount(false, false, 'build');
    await rename();
    const oldForm = input()!.form!;
    await act(async () => bridge.agentEvent?.({ payload: {
      type: 'session_updated', session_id: owner.id, title: 'Changed elsewhere', updated_at: 3,
    } }));
    expect(input()).toBeNull();
    await act(async () => { oldForm.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); });
    expect(requests('rename_session')).toHaveLength(0);
    expect(container.textContent).toContain('Changed elsewhere');
    expectNoSubmissions();
  });

  it('leaves the original draft on an unrelated response and applies only the verified inline title', async () => {
    await mount(false, false, 'build');
    const draft = await typeDraft('/rename   A better title  ');
    bridge.invoke.mockResolvedValueOnce(snapshot(worker, false));
    await enterDraft();
    expect(draft.value).toBe('/rename   A better title  ');
    expect(container.textContent).toContain('Review the results');
    const revised = snapshot({ ...owner, title: 'A better title' }, false);
    bridge.invoke.mockResolvedValueOnce({ ...revised, messages: [] });
    await enterDraft(true);
    expect(requests('rename_session')).toEqual([
      ['rename_session', { title: 'A better title', expected }],
      ['rename_session', { title: 'A better title', expected }],
    ]);
    expect(requests('generate_title')).toHaveLength(0);
    expect(draft.value).toBe('');
    expect(container.textContent).toContain('A better title');
    expect(container.textContent).toContain('Review the results');
    expectNoSubmissions();
  });

  it.each(['changed creation', 'older revision', 'invalid revision', 'newer unchanged title'])(
    'retains the inline rename draft after a response with %s', async reason => {
      await mount(false, false, 'build');
      const draft = await typeDraft('/rename Unverified');
      let finish!: (value: WorkspaceSnapshot) => void;
      bridge.invoke.mockImplementationOnce(() => new Promise((done) => { finish = done; }));
      await enterDraft();
      if (reason === 'newer unchanged title') {
        await act(async () => bridge.agentEvent?.({ payload: {
          type: 'session_updated', session_id: owner.id, title: owner.title, updated_at: 10,
        } }));
      }
      const row = { ...owner, title: 'Unverified', updated_at: 3 };
      if (reason === 'changed creation') row.created_at += 1;
      if (reason === 'older revision') row.updated_at = 1;
      if (reason === 'invalid revision') row.updated_at = NaN;
      await act(async () => finish(snapshot(row, false)));
      expect(draft.value).toBe('/rename Unverified');
      expect(requests('rename_session')).toHaveLength(1);
      expect(container.textContent).toContain(owner.title);
      expectNoSubmissions();
    });

  it('ignores a delayed inline response after another rename and preserves a later edit', async () => {
    await mount(false, false, 'build');
    const draft = await typeDraft('/rename First request');
    let finish!: (value: WorkspaceSnapshot) => void;
    bridge.invoke.mockImplementationOnce(() => new Promise((done) => { finish = done; }));
    await enterDraft();
    await typeDraft('Continue working');
    await act(async () => bridge.agentEvent?.({ payload: {
      type: 'session_updated', session_id: owner.id, title: 'New title', updated_at: 10,
    } }));
    await act(async () => finish(snapshot({ ...owner, title: 'First request' }, false)));
    expect(draft.value).toBe('Continue working');
    expect(container.textContent).toContain('New title');
    expect(container.textContent).not.toContain('First request');
    expectNoSubmissions();
  });

  it('keeps existing /agent and /rename templates ahead of desktop built-ins', async () => {
    bridge.commands = ['agent', 'rename'].map((name) => ({
      name, template: 'Explain $ARGUMENTS', builtin: false, description: 'Docs', hint: null,
    }));
    await mount(false, false, 'build');
    await typeDraft('/agent');
    await enterDraft();
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')!.value).toBe('Explain $ARGUMENTS');
    await typeDraft('/rename terms');
    bridge.invoke.mockResolvedValueOnce({ session_id: owner.id });
    await enterDraft();
    expect(requests('send_prompt')).toEqual([['send_prompt', { prompt: 'Explain terms', displayTarget }]]);
    expect(requests('rename_session')).toEqual([]);
    expect(requests('set_agent')).toEqual([]);
  });

  it('holds old /agent text in a queue and does not invoke its local action', async () => {
    saveQueueStore(enqueuePrompt({}, owner.id, '/agent').store);
    await mount(false, false, 'build');
    await act(async () => container.querySelector<HTMLButtonElement>('.followup-queue-send-next')!.click());
    expect(queueForSession(loadQueueStore(), owner.id)[0]?.text).toBe('/agent');
    expect(requests('set_agent')).toEqual([]);
    expectNoSubmissions();
  });
});

describe('Generate title', () => {
  const target = { session_id: owner.id, created_at: owner.created_at, workspace: '/work/demo', title: owner.title };
  const input = () => container.querySelector<HTMLInputElement>('#rename-title-input')!;
  const generate = () => container.querySelector<HTMLButtonElement>('.rename-generate');
  const save = () => container.querySelector<HTMLButtonElement>('.rename-dialog [type=submit]')!;
  const requests = (name: string) => bridge.invoke.mock.calls.filter(([cmd]) => cmd === name);
  const rename = async () => act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'r', code: 'KeyR', ctrlKey: true, bubbles: true, cancelable: true,
    }));
  });
  const originalScroll = Element.prototype.scrollIntoView;
  beforeEach(() => { Element.prototype.scrollIntoView = vi.fn(); });
  afterEach(() => { Element.prototype.scrollIntoView = originalScroll; });

  async function chooseTitle() {
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'k', code: 'KeyK', ctrlKey: true, bubbles: true, cancelable: true,
      }));
    });
    const command = container.querySelector<HTMLElement>('[aria-label="Generate title…"]')!;
    await act(async () => command.click());
    return command;
  }

  it.each(['creation', 'model', 'mode', 'agent'])('retires an open title review on a same-name %s change', async field => {
    await mount(false, false, 'build');
    await rename();
    const form = input().form!;
    const suggest = generate()!;
    const revised = {
      ...owner,
      ...(field === 'creation' && { created_at: owner.created_at + 1 }),
      ...(field === 'model' && { model_id: 'replacement' }),
      ...(field === 'mode' && { mode: 'plan' as const }),
    };
    const after = { ...snapshot(revised, false), mode: revised.mode, model_id: revised.model_id,
      sessions: [worker, revised], ...(field === 'agent' && { agent: 'designer' }) };
    const calls = requests('bootstrap').length;
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name: string, ...args: unknown[]) =>
      name === 'bootstrap' ? after : host(name, ...args));
    await act(async () => bridge.agentEvent?.({
      payload: { type: 'turn_finished', session_id: owner.id, reason: 'completed', steps: 1 },
    }));
    expect(requests('bootstrap').length).toBeGreaterThan(calls);
    expect(input()).toBeNull();
    await act(async () => {
      suggest.click();
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
    expect(requests('generate_title')).toEqual([]);
    expect(requests('rename_session')).toEqual([]);
  });

  it('cycles Rename controls and returns Escape from the edit menu to the unsaved title', async () => {
    await mount(false, false, 'build');
    await rename();
    const key = async (key: string, options: KeyboardEventInit = {}, type = 'keydown') => {
      const event = new KeyboardEvent(type, { key, bubbles: true, cancelable: true, ...options });
      await act(async () => { document.activeElement!.dispatchEvent(event); });
      return event.defaultPrevented;
    };
    const draft = 'An unsaved change';
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input(), draft);
      input().dispatchEvent(new Event('input', { bubbles: true }));
    });
    input().setSelectionRange(2, 8, 'backward');
    const cancel = container.querySelector('.rename-dialog .confirm-actions button')!;
    for (const options of [{ ctrlKey: true }, { altKey: true }, { metaKey: true }, { isComposing: true }, { keyCode: 229 }]) {
      expect(await key('Tab', options)).toBe(false);
      expect(document.activeElement).toBe(input());
    }
    for (const shiftKey of [false, true]) {
      const actions = [generate(), cancel, save()];
      if (shiftKey) actions.reverse();
      for (const target of [...actions, input()]) {
        expect(await key('Tab', { shiftKey })).toBe(true);
        expect(document.activeElement).toBe(target);
      }
    }
    for (const name of ['Tab', 'Escape']) {
      await key('F10', { shiftKey: true });
      expect(document.activeElement?.closest('#edit-context-menu')).toBeTruthy();
      expect(await key(name)).toBe(true);
      expect(document.querySelector('#edit-context-menu')).toBeNull();
      expect(document.activeElement).toBe(input());
      expect(input().value).toBe(draft);
      expect([input().selectionStart, input().selectionEnd, input().selectionDirection]).toEqual([2, 8, 'backward']);
    }
    expect(await key('Escape', { repeat: true })).toBe(true);
    expect(await key('Enter')).toBe(true);
    await key('Escape', {}, 'keyup');
    expect(document.activeElement).toBe(input());
    expect(await key('Escape')).toBe(true);
    expect(input()).toBeNull();
    expect(requests('generate_title')).toEqual([]);
    expect(requests('rename_session')).toEqual([]);
    expectNoSubmissions();
  });

  it('leaves manual text untouched through a suggestion, failed retry and explicit adoption before Save', async () => {
    await mount(false, false, 'build');
    await rename();
    expect(generate()?.textContent).toBe('Generate title');
    expect(container.querySelector('#rename-model-note')?.textContent).toContain('first prompt');
    expect(requests('generate_title')).toEqual([]);
    const draft = 'My private draft';
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input(), draft);
      input().dispatchEvent(new Event('input', { bubbles: true }));
    });
    bridge.title.mockResolvedValueOnce('A suggestion').mockRejectedValueOnce(new Error('private detail'));
    await act(async () => generate()!.click());
    expect(input().value).toBe(draft);
    expect(generate()?.textContent).toBe('Regenerate title');
    expect(container.querySelector('#rename-suggestion')?.textContent).toBe('A suggestion');
    await act(async () => generate()!.click());
    expect(input().value).toBe(draft);
    expect(container.querySelector('#rename-suggestion')?.textContent).toBe('A suggestion');
    expect(container.querySelector('.rename-dialog [role=alert]')?.textContent).toContain('Try again');
    expect(container.textContent).not.toContain('private detail');
    expect(requests('generate_title')).toEqual([['generate_title', { target }], ['generate_title', { target }]]);
    await act(async () => container.querySelector<HTMLButtonElement>('[aria-describedby=rename-suggestion]')!.click());
    expect(input().value).toBe('A suggestion');
    expect(document.activeElement).toBe(input());
    expect(input().selectionEnd).toBe(input().value.length);
    expect(container.querySelector('.rename-dialog [role=alert]')).toBeNull();
    expect(requests('rename_session')).toEqual([]);
    bridge.invoke.mockResolvedValueOnce(snapshot({ ...owner, title: 'A suggestion' }, false));
    await act(async () => save().click());
    expect(requests('rename_session')).toEqual([['rename_session', { title: 'A suggestion', expected: target }]]);
    expectNoSubmissions();
  });

  it('holds repeated clicks and a reopened dialog until the original call settles without reusing its title', async () => {
    await mount(false, false, 'build');
    let finish!: (value: string) => void;
    bridge.title.mockReturnValueOnce(new Promise<string>(resolve => { finish = resolve; }));
    await rename();
    const button = generate()!;
    await act(async () => { button.click(); button.click(); });
    expect(bridge.title).toHaveBeenCalledTimes(1);
    expect(save().disabled).toBe(true);
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true }));
    });
    await rename();
    expect(input().value).toBe(owner.title);
    expect(generate()?.disabled).toBe(true);
    await act(async () => { generate()!.click(); finish('Discarded title'); });
    expect(bridge.title).toHaveBeenCalledTimes(1);
    expect(input().value).toBe(owner.title);
    expect(container.textContent).not.toContain('Discarded title');
    expect(generate()?.disabled).toBe(false);
    bridge.title.mockResolvedValueOnce('New choice');
    await act(async () => generate()!.click());
    expect(input().value).toBe('New choice');
    expect(requests('rename_session')).toEqual([]);
    expectNoSubmissions();
  });

  it('retires a pending suggestion after the reviewed title changes and changes back', async () => {
    await mount(false, false, 'build');
    let finish!: (value: string) => void;
    bridge.title.mockReturnValueOnce(new Promise<string>(resolve => { finish = resolve; }));
    await rename();
    await act(async () => generate()!.click());
    for (const [index, title] of ['Other title', owner.title].entries()) {
      await act(async () => bridge.agentEvent?.({ payload: {
        type: 'session_updated', session_id: owner.id, title, updated_at: index + 4,
      } }));
    }
    expect(input()).toBeNull();
    await act(async () => finish('Old title'));
    await rename();
    expect(input().value).toBe(owner.title);
    expect(container.textContent).not.toContain('Old title');
    expect(bridge.title).toHaveBeenCalledTimes(1);
    expect(requests('rename_session')).toEqual([]);
    expectNoSubmissions();
  });

  it('previews in Rename and only saves after confirmation with the original target', async () => {
    await mount(false, false, 'build');
    bridge.title.mockResolvedValueOnce('New suggestion');
    await chooseTitle();
    expect(bridge.invoke).toHaveBeenCalledWith('generate_title', { target });
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'rename_session')).toBe(false);
    expect(container.querySelector<HTMLInputElement>('#rename-title-input')?.value).toBe('New suggestion');
    await act(async () => container.querySelector<HTMLButtonElement>('.rename-dialog [type=submit]')!.click());
    expect(bridge.invoke).toHaveBeenCalledWith('rename_session', {
      title: 'New suggestion', expected: target,
    });
  });

  it('ignores a cancelled preview and retains the original title on failure', async () => {
    await mount(false, false, 'build');
    let resolve!: (value: string) => void;
    bridge.title.mockReturnValueOnce(new Promise<string>((done) => { resolve = done; }));
    await chooseTitle();
    expect(container.querySelector<HTMLButtonElement>('.rename-dialog [type=submit]')?.disabled).toBe(true);
    await act(async () => container.querySelector<HTMLButtonElement>('.rename-dialog [type=button]')!.click());
    bridge.title.mockRejectedValueOnce(new Error('failed'));
    await chooseTitle();
    await act(async () => resolve('Late answer'));
    expect(bridge.title).toHaveBeenCalledTimes(1);
    expect(container.querySelector('.rename-dialog [role=alert]')?.textContent).toContain('Could not generate');
    await act(async () => generate()!.click());
    expect(bridge.title).toHaveBeenCalledTimes(2);
    expect(container.querySelector('.rename-dialog [role=alert]')?.textContent).toContain('Try again');
    expect(container.querySelector<HTMLInputElement>('#rename-title-input')?.value).toBe(owner.title);
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'rename_session')).toBe(false);
  });

  it('keeps generation unavailable in a worker transcript', async () => {
    await mount(false);
    expect((await chooseTitle()).getAttribute('aria-disabled')).toBe('true');
    expect(bridge.title).not.toHaveBeenCalled();
  });
});

describe('Stored worker transcript in the desktop app', () => {
  it('keeps history visible and opens the parent with its own saved draft', async () => {
    await mount(false);
    expect(container.querySelector('.transcript-content')?.textContent).toContain('Inspect the parser');
    const notice = container.querySelector('.worker-transcript');
    expect(notice?.textContent).toContain('View only');
    expect(container.querySelector('.composer-dock textarea')).toBeNull();
    expect(container.querySelector('.followup-queue')).toBeNull();
    const open = notice?.querySelector('button');
    expect(open?.textContent).toContain('Open parent chat');
    await act(async () => open?.click());
    expect(bridge.invoke).toHaveBeenCalledWith('load_session', {
      sessionId: owner.id, target: {
        ...loadOwner.target,
        worker: { from: [identity(worker), identity(owner)], to: [identity(owner)] },
      },
    });
    expect(container.querySelector('.worker-transcript')).toBeNull();
    expect(container.querySelector('.transcript-content')?.textContent).toContain('Review the results');
    expect(container.querySelector<HTMLTextAreaElement>('.composer-dock textarea')?.value)
      .toBe('My parent draft');
    expectNoSubmissions();
  });

  it('retains Stop for a running worker and never drains a stale queue on completion', async () => {
    const finish = await mount(true);
    const notice = container.querySelector('.worker-transcript');
    expect(notice?.textContent).toContain('Stop');
    expect(container.querySelector('.composer-dock textarea')).toBeNull();
    expect(container.querySelector('.composer-queue, .composer-steer')).toBeNull();
    expect(bridge.agentEvent).not.toBeNull();
    await act(async () => finish());
    expect(container.querySelector('.worker-transcript')?.textContent).not.toContain('Stop');
    expectNoSubmissions();
  });

  it('never auto-sends an older worker queue after returning to the parent', async () => {
    const finish = await mount(true);
    const open = container.querySelector<HTMLButtonElement>('.worker-transcript button:last-child');
    await act(async () => open?.click());
    expect(container.querySelector('.composer-dock textarea')).not.toBeNull();
    await act(async () => finish());
    expectNoSubmissions();
  });

  it('leaves an empty Plan worker intact without offering a new thread', async () => {
    await mount(false, true);
    expect(container.querySelector('.worker-transcript')).not.toBeNull();
    expect(container.querySelector('.composer-enable-editing')).toBeNull();
    expect(container.querySelector('.new-thread-stage, .composer-dock textarea')).toBeNull();
    expect(bridge.invoke.mock.calls.some(([command]) => command === 'switch_mode')).toBe(false);
    expectNoSubmissions();
  });
});

describe('Opening stored primary sessions', () => {
  const action = () => container.querySelector<HTMLButtonElement>('.composer-enable-editing');
  const switches = () => bridge.invoke.mock.calls.filter(([command]) => command === 'switch_mode');

  it('keeps Plan read-only until a deliberate edit request succeeds for that session', async () => {
    await mount(false, false, 'plan');
    expect(switches()).toEqual([]);
    expect(container.querySelector('.composer-readonly-note')?.textContent).toBe('Plan · Read-only');
    expect(action()?.textContent).toBe('Enable editing');
    expect(action()?.disabled).toBe(false);
    let resolve!: (mode: string) => void;
    bridge.invoke.mockImplementationOnce(() => new Promise<string>((done) => { resolve = done; }));
    await act(async () => action()?.click());
    expect(switches()).toEqual([['switch_mode', { mode: 'build', expectedSessionId: owner.id }]]);
    expect(action()?.disabled).toBe(true);
    expect(action()?.textContent).toBe('Enabling…');
    await act(async () => action()?.click());
    expect(switches()).toHaveLength(1);
    await act(async () => resolve('build'));
    expect(action()).toBeNull();
    expect(container.querySelector('.composer-readonly-note')).toBeNull();
    expect(container.querySelector<HTMLTextAreaElement>('.composer-dock textarea')?.value)
      .toBe('My parent draft');
    expectNoSubmissions();
  });

  it('leaves a refused edit request read-only without automatic retries', async () => {
    await mount(false, false, 'plan');
    bridge.invoke.mockRejectedValueOnce('Finish the running turn before enabling editing.');
    await act(async () => action()?.click());
    expect(switches()).toHaveLength(1);
    expect(container.querySelector('.composer-readonly-note')?.textContent).toContain('Read-only');
    expect(action()?.disabled).toBe(false);
  });

  it('disables editing while a Plan turn is running', async () => {
    await mount(true, false, 'plan');
    expect(action()?.disabled).toBe(true);
    await act(async () => action()?.click());
    expect(switches()).toEqual([]);
  });

  it.each(['plan', 'explore'] as const)('keeps %s drafts read-only until explicitly enabled', async (mode) => {
    await mount(false, false, mode, true);
    expect(switches()).toEqual([]);
    expect(container.querySelector('.composer-readonly-note')?.textContent).toContain('Read-only');
    bridge.invoke.mockResolvedValueOnce('build');
    await act(async () => action()?.click());
    expect(switches()).toEqual([['switch_mode', { mode: 'build', expectedDraftWorkspace: '/work/demo' }]]);
    expect(action()).toBeNull();
    expectNoSubmissions();
  });

  it('never offers editing in stored Explore sessions', async () => {
    await mount(false, false, 'explore');
    expect(container.querySelector('.composer-readonly-note')?.textContent).toBe('Read-only');
    expect(action()).toBeNull();
    expect(switches()).toEqual([]);
  });
});

describe('Reopening a closed worker transcript', () => {
  it.each(['side', 'top'])('closes the running worker tab in %s layout without cancelling its turn', async (interfaceLayout) => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      interfaceLayout,
      openTabs: [{ id: 'worker-tab', sessionId: worker.id }, { id: 'parent-tab', sessionId: owner.id }],
      activeTabId: 'worker-tab',
      keymapOverrides: { closeSessionTab: ['F8'] },
    }));
    await mount(true);
    const activeClose = container.querySelector('[data-tab-id="worker-tab"] button[aria-label^="Close"]')!;
    expect(activeClose.getAttribute('aria-keyshortcuts')).toBe('F8');
    expect(activeClose.getAttribute('title')).toContain('F8');
    expect(container.querySelector('[data-tab-id="parent-tab"] button[aria-keyshortcuts]')).toBeNull();
    const direct = async (key: string, init: KeyboardEventInit = {}) => {
      const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
      await act(async () => { window.dispatchEvent(event); });
      return event;
    };
    await direct('w', { ctrlKey: true, altKey: true });
    await direct('F8', { repeat: true });
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'load_session')).toBe(false);
    expect((await direct('F8')).defaultPrevented).toBe(true);
    expect(bridge.invoke).toHaveBeenCalledWith('load_session', loadOwner);
    expect(container.querySelector('[data-tab-id="worker-tab"]')).toBeNull();
    expect(container.querySelector('[data-tab-id="parent-tab"]')?.getAttribute('aria-selected')).toBe('true');
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')?.value).toBe('My parent draft');
    expect(bridge.invoke.mock.calls.some(([name]) => ['cancel_turn', 'delete_session'].includes(name))).toBe(false);
    expectNoSubmissions();
  });

  it('ignores another close during a slow switch and rolls back a failed neighbor load', async () => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'worker-tab', sessionId: worker.id }, { id: 'parent-tab', sessionId: owner.id }],
      activeTabId: 'worker-tab',
    }));
    await mount(false);
    const close = () => act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'w', code: 'KeyW', ctrlKey: true, altKey: true, bubbles: true, cancelable: true,
      }));
    });
    let reject!: (error: Error) => void;
    bridge.invoke.mockReturnValueOnce(new Promise((_done, fail) => { reject = fail; }));
    await close();
    await close();
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'load_session')).toHaveLength(1);
    await act(async () => reject(new Error('Try again')));
    expect(container.querySelector('[data-tab-id="worker-tab"]')?.getAttribute('aria-selected')).toBe('true');
    expect(container.querySelector('[data-tab-id="parent-tab"]')).not.toBeNull();
    await close();
    expect(container.querySelector('[data-tab-id="worker-tab"]')).toBeNull();
    expect(container.querySelector('[data-tab-id="parent-tab"]')?.getAttribute('aria-selected')).toBe('true');
    expectNoSubmissions();
  });

  async function closeWorker() {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'worker-tab', sessionId: worker.id }, { id: 'parent-tab', sessionId: owner.id }],
      activeTabId: 'parent-tab',
    }));
    await mount(false, false, 'build');
    const tab = container.querySelector('[data-tab-id="worker-tab"]');
    expect(tab).not.toBeNull();
    await act(async () => {
      tab?.dispatchEvent(new MouseEvent('auxclick', { bubbles: true, button: 1 }));
    });
    expect(container.querySelector('[data-tab-id="worker-tab"]')).toBeNull();
  }

  async function reopen() {
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: 't', code: 'KeyT', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
      }));
    });
  }

  it('leaves the strip intact after a failed load, then retries the original tab', async () => {
    await closeWorker();
    const before = localStorage.getItem(PREFS_STORAGE_KEY);
    bridge.invoke.mockRejectedValueOnce('workspace unavailable');
    await reopen();
    expect(bridge.invoke).toHaveBeenCalledWith('open_session_anywhere', { sessionId: worker.id });
    expect(localStorage.getItem(PREFS_STORAGE_KEY)).toEqual(before);
    expect(container.querySelector('[data-tab-id="worker-tab"]')).toBeNull();
    bridge.invoke.mockResolvedValueOnce(snapshot(worker, false));
    await reopen();
    expect(container.querySelectorAll('[data-session-id="' + worker.id + '"][role="tab"]')).toHaveLength(1);
    expect(container.querySelector('[data-tab-id="worker-tab"]')?.getAttribute('aria-selected')).toBe('true');
    expect(container.querySelector('.worker-transcript')).not.toBeNull();
    expectNoSubmissions();
  });

  it('forgets a transcript permanently deleted by another client', async () => {
    await closeWorker();
    bridge.invoke.mockRejectedValueOnce('session `' + worker.id + '` was not found');
    await reopen();
    await reopen();
    expect(bridge.invoke.mock.calls.filter(([command]) => command === 'open_session_anywhere')).toHaveLength(1);
    expect(container.querySelector('[data-tab-id="worker-tab"]')).toBeNull();
    expect(container.querySelector('[data-tab-id="parent-tab"]')?.getAttribute('aria-selected')).toBe('true');
  });
});

describe('Selecting source in the active chat', () => {
  async function openCode() {
    const entry = { path: 'src/main.rs', name: 'main.rs', dir: 'src' };
    // Other workbench requests may settle between opening the picker and its
    // debounced search. Only the file commands should consume these fixtures.
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name: string, ...args: unknown[]) => {
      if (name === 'search_workspace_files') return [entry];
      if (name === 'read_workspace_file') return {
        ...entry, language: 'Rust', extension: 'rs', truncated: false, binary: false,
        size: 32, content: 'before\n  let x = 2;\nafter',
      };
      return host(name, ...args);
    });
    try {
      // Flush Quick Open's zero-delay empty-query search on the same clock.
      vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
      try {
        await act(async () => {
          window.dispatchEvent(new KeyboardEvent('keydown', {
            key: 'p', code: 'KeyP', ctrlKey: true, bubbles: true, cancelable: true,
          }));
        });
        await act(async () => vi.advanceTimersByTimeAsync(0));
      } finally {
        vi.useRealTimers();
      }
      expect(bridge.invoke).toHaveBeenCalledWith('search_workspace_files', {
        query: '', limit: 50, expectedWorkspace: '/work/demo', request: { consumer: expect.any(String), sequence: 1 },
      });
      const option = container.querySelector<HTMLElement>('[role="option"]');
      expect(option).not.toBeNull();
      await act(async () => option?.click());
      expect(bridge.invoke).toHaveBeenCalledWith('read_workspace_file', { path: entry.path, viewerWorkspace: '/work/demo' });
      await act(async () => { await vi.dynamicImportSettled(); });
    } finally {
      bridge.invoke.mockImplementation(host);
    }
  }

  it('adds a range via Ctrl+Shift+L without submitting or losing the existing draft', async () => {
    await mount(false, false, 'build');
    await openCode();
    act(() => container.querySelector<HTMLButtonElement>('[aria-label="Select line 2"]')?.click());
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'L', code: 'KeyL', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
      }));
    });
    expect(container.querySelector('.file-viewer-panel')).toBeNull();
    const card = container.querySelector('.composer-quote[data-quote-role="file"]');
    expect(card?.textContent).toContain('src/main.rs:2');
    expect(card?.textContent).toContain('let x = 2;');
    const draft = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    expect(draft.value).toBe('My parent draft');
    expectNoSubmissions();
    bridge.invoke.mockResolvedValueOnce({ session_id: owner.id });
    await act(async () => {
      draft.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    expect(bridge.invoke).toHaveBeenCalledWith('send_prompt', {
      displayTarget, prompt: 'Quoted context:\n> [File · src/main.rs:2]   let x = 2;\n\nMy parent draft',
    });
  });

  it('keeps staged documents and quotes when changing directory', async () => {
    await mount(false, false, 'build');
    await openCode();
    act(() => container.querySelector<HTMLButtonElement>('[aria-label="Select line 2"]')!.click());
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'L', code: 'KeyL', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
      }));
    });
    const pdf = container.querySelector<HTMLInputElement>('[data-testid=composer-pdf-input]')!;
    const file = new File(['%PDF-1.7\n%%EOF'], 'review.pdf', { type: 'application/pdf' });
    Object.defineProperty(pdf, 'files', { value: [file] });
    const read = vi.spyOn(FileReader.prototype, 'readAsDataURL');
    try {
      await act(async () => {
        pdf.dispatchEvent(new Event('change', { bubbles: true }));
        const reader = read.mock.contexts[0] as FileReader;
        await new Promise((done) => reader.addEventListener('loadend', done, { once: true }));
      });
    } finally {
      read.mockRestore();
    }
    expect(container.querySelector('.composer-attachment-document')?.textContent).toContain('review.pdf');
    bridge.cd.mockResolvedValueOnce('/work/demo/src');
    const input = await typeDraft('/cd src');
    await enterDraft();
    expect(input.value).toBe('');
    expect(bridge.cd).toHaveBeenCalledTimes(1);
    expect(container.querySelector('.composer-quote')?.textContent).toContain('src/main.rs:2');
    expect(container.querySelector('.composer-attachment-document')?.textContent).toContain('review.pdf');
    await typeDraft('/new');
    await act(async () => container.querySelector<HTMLElement>('.composer-popup-row.is-active')!.click());
    await typeDraft('/fork');
    await act(async () => container.querySelector<HTMLElement>('[aria-label="Send prompt"]')!.click());
    expect(bridge.invoke.mock.calls.filter(([cmd]) => ['begin_new_thread', 'fork_session'].includes(cmd))).toEqual([]);
    expect(container.querySelector('.composer-quote')?.textContent).toContain('src/main.rs:2');
    expect(container.querySelector('.composer-attachment-document')?.textContent).toContain('review.pdf');
    expectNoSubmissions();
  });

  const recovery = () => container.querySelector('.composer-recovery');
  const restore = () => container.querySelector<HTMLButtonElement>('.composer-recovery .button')!;
  const editor = () => container.querySelector<HTMLTextAreaElement>('.composer-input')!;
  const staged = () => container.querySelector('.composer-attachment-document');
  const sent = () => bridge.invoke.mock.calls.filter(([name]) => name === 'send_prompt');

  async function quoteSource() {
    await openCode();
    act(() => container.querySelector<HTMLButtonElement>('[aria-label="Select line 2"]')!.click());
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'L', code: 'KeyL', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
      }));
    });
    expect(container.querySelector('.composer-quote')?.textContent).toContain('let x = 2;');
  }

  async function beginPdf(name: string) {
    const input = container.querySelector<HTMLInputElement>('[data-testid=composer-pdf-input]')!;
    const file = new File(['%PDF-1.7\n%%EOF'], name, { type: 'application/pdf' });
    Object.defineProperty(input, 'files', { value: [file], configurable: true });
    const read = vi.spyOn(FileReader.prototype, 'readAsDataURL').mockImplementation(() => {});
    let reader: FileReader;
    try {
      await act(async () => { input.dispatchEvent(new Event('change', { bubbles: true })); });
      expect(read).toHaveBeenCalledOnce();
      reader = read.mock.contexts[0] as FileReader;
    } finally {
      read.mockRestore();
    }
    return () => act(async () => {
      Object.defineProperty(reader, 'result', { value: 'data:application/pdf;base64,' + btoa('%PDF-1.7\n%%EOF') });
      reader.dispatchEvent(new Event('load'));
    });
  }

  it('keeps staged attachments and the action lock through a passive refresh', async () => {
    await mount(false, false, 'build');
    await (await beginPdf('staged.pdf'))();
    const field = await typeDraft('Review this');
    const invoke = bridge.invoke.getMockImplementation()!;
    let finish!: () => void;
    bridge.invoke.mockImplementation(async (name, ...args) => {
      if (name === 'bootstrap') return new Promise(resolve => { finish = () => resolve(snapshot(owner, false)); });
      return invoke(name, ...args);
    });
    const afterLaunch = Date.now() + 2_000;
    const clock = vi.spyOn(Date, 'now').mockReturnValue(afterLaunch);
    try {
      await act(async () => {
        field.focus();
        window.dispatchEvent(new Event('focus'));
      });
      expect(field.readOnly).toBe(true);
      await enterDraft();
      expectNoSubmissions();
      await act(async () => finish());
    } finally {
      clock.mockRestore();
    }
    expect(field.readOnly).toBe(false);
    expect(field.value).toBe('Review this');
    expect(staged()?.textContent).toContain('staged.pdf');
    expectNoSubmissions();
  });

  function rejectLater(command = 'send_prompt') {
    const host = bridge.invoke.getMockImplementation()!;
    let reject!: (error: Error) => void;
    const pending = new Promise<never>((_, fail) => { reject = fail; });
    let first = true;
    bridge.invoke.mockImplementation(async (name: string, ...args: unknown[]) => {
      if (name === command && first) {
        first = false;
        return pending;
      }
      if (name === 'send_prompt') return { session_id: owner.id };
      if (name === 'begin_new_thread') return { ...snapshot(owner, false), session: null, messages: [] };
      return host(name, ...args);
    });
    return () => act(async () => reject(new Error('no turn is running')));
  }

  const shortcut = (key: string, code: string) => act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key, code, ctrlKey: true, bubbles: true, cancelable: true }));
  });


  const quoteNote = () => container.querySelector<HTMLTextAreaElement>('.quote-comment-editor textarea')!;
  const savedNote = () => container.querySelector('.composer-quote-comment')?.textContent;
  const noteButton = () => container.querySelector<HTMLButtonElement>('.composer-quote-action')!;
  async function openNote() {
    await act(async () => noteButton().click());
    expect(document.activeElement).toBe(quoteNote());
  }
  async function typeNote(text: string, field = quoteNote()) {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, text);
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
  }
  async function noteKey(key: string, init: KeyboardEventInit = {}) {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
    await act(async () => { quoteNote().dispatchEvent(event); });
    return event;
  }

  it('leaves a quoted file and PDF on the primary while its read-only worker is open', async () => {
    await mount(false, false, 'build');
    await quoteSource();
    await (await beginPdf('unsent.pdf'))();
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name, ...args) => {
      if (name === 'load_session') return snapshot(args[0].sessionId === worker.id ? worker : owner, false);
      return host(name, ...args);
    });
    const reads = () => bridge.invoke.mock.calls.filter(([name]) => name === 'read_workspace_file').length;
    const before = reads();
    await act(async () => container.querySelector<HTMLElement>('.session-row[data-session-id="' + worker.id + '"]')!.click());
    expect(container.querySelector('.worker-transcript')).toBeTruthy();
    expect(container.querySelector('.composer-input, .composer-attachment, .composer-quote, .parked-attachments')).toBeNull();
    expect(container.textContent).not.toContain('unsent.pdf');
    await act(async () => container.querySelector<HTMLButtonElement>('.worker-transcript button:last-child')!.click());
    expect(editor().value).toBe('My parent draft');
    expect(staged()).toBeNull();
    const notice = container.querySelector('.parked-attachments');
    expect(notice?.textContent).toContain('1 unsent attachment · 1 unsent quote');
    expect(notice?.innerHTML).not.toMatch(/unsent\.pdf|let x/);
    await act(async () => {
      const restore = notice!.querySelector<HTMLButtonElement>('button')!;
      restore.focus();
      restore.click();
    });
    expect(staged()?.textContent).toContain('unsent.pdf');
    expect(container.querySelector('.composer-quote')?.textContent).toContain('let x = 2;');
    expect(container.querySelector('.composer-quote-reveal')).toBeNull();
    expect(editor().value).toBe('My parent draft');
    expect(reads()).toBe(before);
    expect(JSON.stringify(localStorage)).not.toMatch(/unsent\.pdf|let x = 2/);
    expectNoSubmissions();
  });

  it.each([false, true])('remembers just the typed question after a quoted file comment is sent (queued %s)', async queued => {
    await mount(false, false, 'build', false, [], '');
    await quoteSource();
    await openNote();
    await typeNote('Review the private source comment');
    await noteKey('Enter');
    await typeDraft('Explain that edit');
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation((name: string, ...args: unknown[]) =>
      name === 'send_prompt' ? Promise.resolve({ session_id: owner.id }) : host(name, ...args));
    await enterDraft(queued);
    expect(sent()).toHaveLength(1);
    const payload = sent()[0]![1].prompt;
    expect(payload).toContain('let x = 2;');
    expect(payload).toContain('Review the private source comment');
    expect(payload).toContain('Explain that edit');
    expect(loadPromptHistory()).toEqual(['Explain that edit']);
  });

  it.each(['typed', 'queued', 'subtask', 'mcp', 'media', 'foreign', 'sensitive', 'restored'])(
    'keeps the %s payload out of history without changing delivery', async kind => {
      const command = ['typed', 'queued', 'subtask'].includes(kind);
      bridge.commands = [{ name: 'inspect', template: 'expanded $ARGUMENTS', hint: null,
        description: 'Inspect', subtask: kind === 'subtask', builtin: false }];
      bridge.prompts = [{ connection: 'client', server: 'demo', name: 'review', command: 'demo:review',
        title: null, description: 'Review', hint: null, arguments: [{ name: 'topic', required: true, description: null }] }];
      await mount(false, false, 'build', false, [], kind === 'restored' ? 'Previously generated' : '');
      const text = command ? '/inspect sample' : kind === 'mcp' ? '/demo:review topic' :
        kind === 'sensitive' ? 'test API_KEY=fixture' : kind === 'restored' ? 'Previously generated' : 'Project note';
      if (kind === 'media') await (await beginPdf('example.pdf'))();
      if (kind !== 'restored') await typeDraft(text);
      const host = bridge.invoke.getMockImplementation()!;
      bridge.invoke.mockImplementation(async (name: string, ...args: unknown[]) => {
        if (name === 'invoke_mcp_prompt') return { server: 'demo', name: 'review', text: 'Generated explanation' };
        if (name === 'send_prompt') return { session_id: kind === 'foreign' ? worker.id : owner.id };
        return host(name, ...args);
      });
      await enterDraft(kind === 'queued');
      expect(sent()).toHaveLength(1);
      expect(sent()[0]![1].prompt).toBe(command ? 'expanded sample' : kind === 'mcp' ? 'Generated explanation' : text);
      if (kind === 'media') expect(sent()[0]![1].attachments).toHaveLength(1);
      expect(loadPromptHistory()).toEqual([]);
    });

  it('reloads through Commands without sending or dropping the source comment, file or existing selection', async () => {
    await mount(false, false, 'build');
    await quoteSource();
    await openNote();
    await typeNote('Look at both branches');
    await noteKey('Enter');
    const file = await beginPdf('Keep me.pdf');
    await file();
    const attachment = staged()?.textContent;
    expect(attachment).toContain('Keep-me.pdf');
    const input = await typeDraft('Draft including 🔑 stays put');
    act(() => { input.focus(); input.setSelectionRange(1, 6, 'backward'); });
    bridge.invoke.mockClear();
    let finish!: (result: WorkspaceSnapshot) => void;
    const pending = new Promise<WorkspaceSnapshot>(resolve => { finish = resolve; });
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation((name: string, ...args: unknown[]) =>
      name === 'reload_workspace' ? pending : host(name, ...args));
    const { row, enter } = await reloadCommand();
    expect(row.getAttribute('aria-disabled')).not.toBe('true');
    for (const init of [{ repeat: true }, { isComposing: true }, { shiftKey: true }, { keyCode: 229 }]) {
      await enter(init);
    }
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'reload_workspace')).toBe(false);
    await enter();
    await enter();
    await act(async () => row.click());
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'reload_workspace')).toEqual([
      ['reload_workspace', { target: { workspace: '/work/demo', session_id: owner.id, model: 'test', agent: 'build' } }],
    ]);
    const frames: FrameRequestCallback[] = [];
    const frame = vi.spyOn(window, 'requestAnimationFrame').mockImplementation(callback => frames.push(callback));
    try {
      await act(async () => finish(snapshot(owner, false)));
      await act(async () => { for (const callback of frames.splice(0)) callback(0); });
    } finally {
      frame.mockRestore();
    }
    expect(container.textContent).toContain('Workspace settings reloaded.');
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe('Draft including 🔑 stays put');
    expect([input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual([1, 6, 'backward']);
    expect(savedNote()).toBe('Look at both branches');
    expect(staged()?.textContent).toBe(attachment);
    expect(container.querySelector('.composer-quote')?.textContent).toContain('let x = 2;');
    expect(bridge.invoke.mock.calls.filter(([cmd]) => ['load_session', 'search_workspace_files', 'read_workspace_file'].includes(cmd))).toEqual([]);
    expectNoSubmissions();
  });

  it('edits, cancels and clears an annotation without changing the source quote, prompt or send rule', async () => {
    await mount(false, false, 'build');
    await quoteSource();
    await typeDraft('');
    await openNote();
    expect((await noteKey('Enter', { shiftKey: true })).defaultPrevented).toBe(false);
    await typeNote('  Check this <tag>\nwhy?  ');
    await noteKey('Enter', { ctrlKey: true });
    expect(quoteNote()).not.toBeNull();
    await noteKey('Enter');
    expect(document.activeElement).toBe(editor());
    expect(savedNote()).toBe('Check this <tag>\nwhy?');
    expect(container.querySelector('.composer-quote-comment tag')).toBeNull();
    expect(container.querySelector<HTMLButtonElement>('.composer-send')!.disabled).toBe(true);
    await enterDraft();
    expectNoSubmissions();
    expect(noteButton().textContent).toBe('Edit comment');
    await openNote();
    expect(quoteNote().value).toBe('Check this <tag>\nwhy?');
    await typeNote('Discard');
    await noteKey('Escape');
    expect(savedNote()).toBe('Check this <tag>\nwhy?');
    await openNote();
    await typeNote('');
    const remove = container.querySelector<HTMLButtonElement>('.quote-comment-actions .button-primary')!;
    expect(remove.textContent).toBe('Remove comment');
    await act(async () => remove.click());
    expect(savedNote()).toBeUndefined();
    expect(noteButton().textContent).toBe('Add comment');
    expect(container.querySelector('.composer-quote-text')?.textContent).toBe('  let x = 2;');
    expect(editor().value).toBe('');
    expectNoSubmissions();
  });

  it('does not steal focus from a new quote editor on the frame after closing the viewer', async () => {
    await mount(false, false, 'build');
    const frames: FrameRequestCallback[] = [];
    const frame = vi.spyOn(window, 'requestAnimationFrame').mockImplementation((callback) => frames.push(callback));
    try {
      await quoteSource();
      expect(document.activeElement).toBe(editor());
      await openNote();
      await typeNote('Keep editing here');
      await act(async () => { for (const callback of frames.splice(0)) callback(performance.now()); });
      expect(document.activeElement).toBe(quoteNote());
      expect(quoteNote().value).toBe('Keep editing here');
      await shortcut('w', 'KeyW');
      await act(async () => {
        window.dispatchEvent(new KeyboardEvent('keydown', {
          key: 'w', code: 'KeyW', ctrlKey: true, altKey: true, bubbles: true, cancelable: true,
        }));
      });
      expect(quoteNote().value).toBe('Keep editing here');
      expectNoSubmissions();
    } finally {
      frame.mockRestore();
    }
  });

  it('keeps composition, file paste, large edits and shortcuts inside the editor during a run', async () => {
    await mount(true, false, 'build');
    await quoteSource();
    await openNote();
    await typeNote('First');
    act(() => { quoteNote().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
    await noteKey('Enter');
    await noteKey('Escape');
    expect(quoteNote().value).toBe('First');
    act(() => { quoteNote().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
    await noteKey('Enter', { isComposing: true });
    await noteKey('t', { ctrlKey: true });
    expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'begin_new_thread')).toBe(false);
    const fakePaste = new Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(fakePaste, 'clipboardData', { value: {
      files: [new File(['%PDF-1.7\n%%EOF'], 'ignored.pdf', { type: 'application/pdf' })],
    } });
    await act(async () => { quoteNote().dispatchEvent(fakePaste); });
    expect(fakePaste.defaultPrevented).toBe(false);
    expect(staged()).toBeNull();
    await typeNote('X'.repeat(100_000));
    expect(quoteNote().value).toBe('First');
    expect(container.querySelector('.quote-comment-actions [role=alert]')?.textContent).toContain('1200');
    await noteKey('Enter');
    expect(quoteNote()).not.toBeNull();
    await typeNote('Second');
    await enterDraft();
    await enterDraft(true);
    expect(container.querySelector<HTMLButtonElement>('.composer-steer')!.disabled).toBe(true);
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    expectNoSubmissions();
    await noteKey('Escape');
    expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'cancel_turn')).toBe(false);
    expect(editor().value).toBe('My parent draft');
    expect(savedNote()).toBeUndefined();
  });

  it('holds the draft while approval owns focus and cannot submit or answer from the editor', async () => {
    await mount(true, false, 'build');
    await quoteSource();
    await openNote();
    await typeNote('Keep my note');
    const request = { id: 'guarded', action: 'shell' as const, session_id: owner.id, target: 'build' };
    await act(async () => bridge.agentEvent?.({ payload: { type: 'permission_requested', request } }));
    expect(container.querySelector('.permission-dialog')).not.toBeNull();
    expect(quoteNote().disabled).toBe(true);
    expect(document.activeElement).not.toBe(quoteNote());
    await typeNote('Late update');
    await noteKey('Enter');
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'reply_permission')).toBe(false);
    expectNoSubmissions();
    await act(async () => bridge.agentEvent?.({
      payload: { type: 'permission_resolved', request_id: request.id, decision: 'deny' },
    }));
    expect(quoteNote().disabled).toBe(false);
    expect(quoteNote().value).toBe('Keep my note');
    await noteKey('Enter');
    expect(savedNote()).toBe('Keep my note');
  });

  it('restores a rejected note with exactly its own quoted block, then retries once', async () => {
    await mount(false, false, 'build');
    await quoteSource();
    await openNote();
    await typeNote('Keep this private until sent');
    const submit = new Event('submit', { bubbles: true, cancelable: true });
    await act(async () => { container.querySelector('.composer-card')!.dispatchEvent(submit); });
    expectNoSubmissions();
    await noteKey('Enter');
    const reject = rejectLater();
    await enterDraft();
    expect(sent()[0][1].prompt).toBe(
      'Quoted context:\n> [File · src/main.rs:2]   let x = 2;\n\nKeep this private until sent\n\nMy parent draft',
    );
    await reject();
    expect(savedNote()).toBe('Keep this private until sent');
    expect(quoteNote()).toBeNull();
    expect(JSON.stringify(localStorage)).not.toContain('Keep this private until sent');
    await enterDraft();
    expect(sent()).toHaveLength(2);
    expect(sent()[1]).toEqual(sent()[0]);
  });

  it('retires an unfinished annotation on a display change, even on return to the same chat', async () => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'owner-tab', sessionId: owner.id }],
    }));
    await mount(false, false, 'build');
    rejectLater();
    await quoteSource();
    await openNote();
    const old = quoteNote();
    await typeNote('Local annotation');
    await shortcut('t', 'KeyT');
    expect(bridge.invoke).toHaveBeenCalledWith('begin_new_thread');
    expect(old.isConnected).toBe(false);
    expect(container.querySelector('.composer-quote')).toBeNull();
    await shortcut('1', 'Digit1');
    expect(bridge.invoke).toHaveBeenCalledWith('load_session', loadOwner);
    await quoteSource();
    await openNote();
    await typeNote('Late text', old);
    expect(quoteNote().value).toBe('');
    expect(JSON.stringify(localStorage)).not.toMatch(/Local annotation|Late text/);
    expectNoSubmissions();
  });

  it.each(['send', 'queue', 'steer'])('rejects stale %s expansion after a quote edit', async (delivery) => {
    bridge.prompts = [{
      name: 'review', server: 'demo', connection: 'first-client', command: 'demo:review', title: null, hint: null,
      description: 'Review', arguments: [{ name: 'topic', required: true, description: null }],
    }];
    await mount(delivery === 'steer', false, 'build');
    await quoteSource();
    await typeDraft('/demo:review topic');
    let finish!: (value: { text: string }) => void;
    const pending = new Promise<{ text: string }>((resolve) => { finish = resolve; });
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name: string, ...args: unknown[]) =>
      name === 'invoke_mcp_prompt' ? pending : host(name, ...args));
    await enterDraft(delivery === 'queue');
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'invoke_mcp_prompt')).toHaveLength(1);
    await openNote();
    await typeNote('New annotation');
    await noteKey('Enter');
    await act(async () => finish({ text: 'expanded prompt' }));
    expectNoSubmissions();
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    expect(editor().value).toBe('/demo:review topic');
    expect(savedNote()).toBe('New annotation');
  });

  it('keeps a newer editor intact after a late steer rejection and never queues the stale payload', async () => {
    await mount(true, false, 'build');
    await quoteSource();
    await openNote();
    await typeNote('Earlier');
    await noteKey('Enter');
    const reject = rejectLater('steer_prompt');
    await enterDraft();
    const steered = bridge.invoke.mock.calls.filter(([name]) => name === 'steer_prompt');
    expect(steered).toHaveLength(1);
    expect(steered[0][1].prompt).toContain('\n\nEarlier\n\nMy parent draft');
    await openNote();
    await typeNote('Newer');
    await reject();
    expect(quoteNote().value).toBe('Newer');
    expect(editor().value).toBe('My parent draft');
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
  });

  it('does not erase a changed comment after a successful steer was admitted with older text', async () => {
    await mount(true, false, 'build');
    await quoteSource();
    const host = bridge.invoke.getMockImplementation()!;
    let resolve!: (value: { session_id: string; message_id: string }) => void;
    const pending = new Promise<{ session_id: string; message_id: string }>((done) => { resolve = done; });
    bridge.invoke.mockImplementation(async (name: string, ...args: unknown[]) =>
      name === 'steer_prompt' ? pending : host(name, ...args));
    await enterDraft();
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'steer_prompt')).toHaveLength(1);
    await openNote();
    await typeNote('Still composing');
    await act(async () => resolve({ session_id: owner.id, message_id: 'steered' }));
    expect(quoteNote().value).toBe('Still composing');
    expect(editor().value).toBe('My parent draft');
    expect(JSON.stringify(localStorage)).not.toContain('Still composing');
    await noteKey('Enter');
    expect(savedNote()).toBe('Still composing');
  });

  it('queues the annotated passage once and keeps all context if its combined prompt is too long', async () => {
    await mount(true, false, 'build');
    await quoteSource();
    await openNote();
    await typeNote('What about the second line?');
    await noteKey('Enter');
    const tooLarge = 'x'.repeat(49_950);
    await typeDraft(tooLarge);
    await enterDraft(true);
    expect(editor().value).toBe(tooLarge);
    expect(savedNote()).toBe('What about the second line?');
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    await typeDraft('Review');
    await enterDraft(true);
    expect(queueForSession(loadQueueStore(), owner.id).map((entry) => entry.text)).toEqual([
      'Quoted context:\n> [File · src/main.rs:2]   let x = 2;\n\nWhat about the second line?\n\nReview',
    ]);
    expect(container.querySelector('.composer-quote')).toBeNull();
    expectNoSubmissions();
  });

  it('restores untouched text, PDF and source quote together and retries the same prompt exactly once', async () => {
    await mount(false, false, 'build');
    await quoteSource();
    await (await beginPdf('private.pdf'))();
    expect(staged()?.textContent).toContain('private.pdf');
    const reject = rejectLater();
    await enterDraft();
    expect(sent()).toHaveLength(1);
    expect(editor().value).toBe('');
    expect(staged()).toBeNull();
    await reject();
    expect(recovery()).toBeNull();
    expect(editor().value).toBe('My parent draft');
    expect(staged()?.textContent).toContain('private.pdf');
    expect(container.querySelectorAll('.composer-quote')).toHaveLength(1);
    expect(JSON.stringify(localStorage)).not.toMatch(/private\.pdf|JVBERi|let x = 2/);
    await enterDraft();
    expect(sent()).toHaveLength(2);
    expect(sent()[1]).toEqual(sent()[0]);
    expect(sent()[1]![1].prompt.match(/let x = 2/g)).toHaveLength(1);
  });

  it.each([
    ['direct', 'unchanged'], ['manual', 'unchanged'], ['direct', 'reconnected'],
    ['manual', 'reconnected'], ['direct', 'removed'], ['manual', 'new schema'],
  ])('retains the reviewed MCP recipient on %s recovery after a rejected send (%s)', async (recoveryMode, change) => {
    const prompt: ComposerMcpPrompt = {
      server: 'demo', connection: 'reviewed-client', name: 'notes', command: 'demo:notes',
      title: null, hint: '<topic>', description: 'Read notes',
      arguments: [{ name: 'topic', required: true, description: null }],
    };
    const draft = '/demo:notes "release notes"';
    const manual = recoveryMode === 'manual';
    const calls = () => bridge.invoke.mock.calls.filter(([name]) => name === 'invoke_mcp_prompt');
    bridge.prompts = [prompt];
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ openTabs: [{ id: 'owner-tab', sessionId: owner.id }] }));
    await mount(false, false, 'build', false, [], '');
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name: string, ...args: unknown[]) =>
      name === 'invoke_mcp_prompt' ? { server: prompt.server, name: prompt.name, text: 'Expanded notes' } : host(name, ...args));
    await typeDraft('/demo:no');
    await enterDraft();
    expect(editor().value).toBe('/demo:notes ');
    await typeDraft(draft);
    await (await beginPdf('review.pdf'))();
    const reject = rejectLater();
    await enterDraft();
    expect(calls()).toEqual([['invoke_mcp_prompt', {
      expectedWorkspace: '/work/demo', expected: prompt, arguments: { topic: 'release notes' },
    }]]);
    expect(sent()).toHaveLength(1);
    expect(editor().value).toBe('');
    if (manual) await typeDraft('Still working');
    const current = change === 'new schema'
      ? { ...prompt, arguments: [{ name: 'path', required: true, description: null }] }
      : { ...prompt, connection: change === 'reconnected' ? 'replacement-client' : prompt.connection };
    async function publish(prompts: ComposerMcpPrompt[], generation: number) {
      bridge.prompts = prompts;
      vi.useFakeTimers();
      try {
        bridge.catalog!({ payload: { change: 'prompts', server: 'demo', generation } });
        await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      } finally {
        vi.useRealTimers();
      }
    }
    await publish(change === 'removed' ? [] : [current], 2);
    await reject();
    if (manual) {
      expect(editor().value).toBe('Still working');
      expect(restore().disabled).toBe(true);
      await typeDraft('');
      const previous = restore();
      await shortcut('t', 'KeyT');
      expect(recovery()).toBeNull();
      await act(async () => previous.click());
      expect(editor().value).toBe('');
      expect(staged()).toBeNull();
      await shortcut('1', 'Digit1');
      expect(restore().disabled).toBe(false);
      await act(async () => restore().click());
    }
    expect(recovery()).toBeNull();
    expect(editor().value).toBe(draft);
    expect(staged()?.textContent).toContain('review.pdf');
    expect(JSON.stringify(localStorage)).not.toMatch(/reviewed-client|replacement-client|Expanded notes|review\.pdf/);
    await enterDraft();
    if (change === 'unchanged') {
      expect(calls()).toHaveLength(2);
      expect(calls()[1]).toEqual(calls()[0]);
      expect(sent()).toHaveLength(2);
      expect(sent()[1]).toEqual(sent()[0]);
      return;
    }
    expect(calls()).toHaveLength(1);
    expect(sent()).toHaveLength(1);
    expect(editor().value).toBe(draft);
    expect(staged()?.textContent).toContain('review.pdf');
    if (change === 'removed') {
      // Re-advertising a row after an unavailable restoration does not
      // turn the earlier choice into permission to invoke the alias.
      await publish([prompt], 3);
      await enterDraft();
      expect(calls()).toHaveLength(1);
      expect(sent()).toHaveLength(1);
      expect(editor().value).toBe(draft);
    }
    await typeDraft('/demo:no');
    await enterDraft();
    expect(editor().value).toBe('/demo:notes ');
    await typeDraft(draft);
    await enterDraft();
    expect(calls()).toHaveLength(2);
    expect(calls()[1]).toEqual(['invoke_mcp_prompt', {
      expectedWorkspace: '/work/demo', expected: current, arguments: { [current.arguments[0]!.name]: 'release notes' },
    }]);
    expect(sent()).toHaveLength(2);
  });

  it('keeps a selected worker on a rejected draft after a newer edit and manual restore', async () => {
    bridge.commands = [{
      name: 'auditworker', template: 'Check $ARGUMENTS', hint: null, description: 'Audit worker', subtask: true, builtin: false,
    }];
    await mount(false, false, 'build', false, [], '');
    await typeDraft('/auditw');
    await enterDraft();
    expect(editor().value).toBe('/auditworker ');
    await typeDraft('/auditworker focus');
    const reject = rejectLater();
    await enterDraft();
    expect(sent()[0]![1].overrides.subtask).toBe(true);
    await typeDraft('new text');
    await reject();
    expect(editor().value).toBe('new text');
    bridge.commands = [{ ...bridge.commands[0]!, subtask: false }];
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 2000);
    try {
      await typeDraft('/auditw');
      await typeDraft('');
      await act(async () => restore().click());
      expect(editor().value).toBe('/auditworker focus');
      expect(container.querySelector('.composer-media-conflict')?.textContent).toContain('command changed');
      await enterDraft();
      expect(sent()).toHaveLength(1);
    } finally {
      clock.mockRestore();
    }
  });

  it('keeps a reviewed quote on a selected agent command and expands its arguments just once', async () => {
    bridge.commands = [{
      name: 'auditfile', template: 'Audit $ARGUMENTS', hint: null, description: 'Audit', agent: 'plan', builtin: false,
    }];
    await mount(false, false, 'build', false, [], '');
    await quoteSource();
    await typeDraft('/auditf');
    await enterDraft();
    expect(editor().value).toBe('/auditfile ');
    expect(container.querySelectorAll('.composer-quote')).toHaveLength(1);
    expectNoSubmissions();
    await typeDraft('/auditfile $1 as text');
    bridge.invoke.mockResolvedValueOnce({ session_id: owner.id });
    await enterDraft();
    expect(sent()).toEqual([['send_prompt', {
      displayTarget, prompt: 'Quoted context:\n> [File · src/main.rs:2]   let x = 2;\n\nAudit $1 as text',
      overrides: { agent: 'plan', model: null, subtask: false },
    }]]);
  });

  it.each([false, true])('keeps rejected context away from newer text (subtask %s)', async (subtask) => {
    bridge.commands = [{ name: 'inspect', template: 'expanded $ARGUMENTS', hint: null,
      description: 'Inspect', subtask, builtin: false }];
    await mount(false, false, 'build');
    await quoteSource();
    if (!subtask) await (await beginPdf('first.pdf'))();
    const original = subtask ? '/inspect secret' : 'original';
    await typeDraft(original);
    const reject = rejectLater();
    await enterDraft();
    expect(sent()).toHaveLength(1);
    await typeDraft('replacement');
    await reject();
    expect(editor().value).toBe('replacement');
    expect(staged()).toBeNull();
    expect(container.querySelector('.composer-quote')).toBeNull();
    expect(restore().disabled).toBe(true);
    expect(JSON.stringify(localStorage)).not.toMatch(/first\.pdf|JVBERi|let x = 2|expanded secret/);
    await typeDraft('');
    expect(restore().disabled).toBe(false);
    await act(async () => restore().click());
    expect(editor().value).toBe(original);
    expect(Boolean(staged())).toBe(!subtask);
    expect(container.querySelector('.composer-quote')?.textContent).toContain('let x = 2;');
    expect(recovery()).toBeNull();
    expect(sent()).toHaveLength(1);
  });

  const chooseRecovery = () => container.querySelector<HTMLSelectElement>('[aria-label="Choose an unsent message"]');
  const discardRecovery = () => container.querySelector<HTMLButtonElement>('[aria-label="Discard unsent message"]')!;
  const failWhileEditing = async (replacement: string) => {
    const reject = rejectLater();
    await enterDraft();
    expect(editor().value).toBe('');
    await typeDraft(replacement);
    await reject();
    expect(editor().value).toBe(replacement);
  };

  it('recovers one of two identical failed requests with its own file and quotes, without sending either', async () => {
    await mount(false, false, 'build');
    await quoteSource();
    await (await beginPdf('first-private.pdf'))();
    await failWhileEditing('My parent draft');
    const stale = discardRecovery();
    await (await beginPdf('second-private.pdf'))();
    await failWhileEditing('Keep editing');
    const list = chooseRecovery()!;
    expect(list.options).toHaveLength(2);
    expect(recovery()?.textContent).not.toMatch(/My parent draft|private\.pdf|let x = 2/);
    expect(JSON.stringify(localStorage)).not.toMatch(/private\.pdf|JVBERi|let x = 2|My parent draft/);
    expect(restore().disabled).toBe(true);
    await act(async () => stale.click());
    expect(list.options).toHaveLength(2);
    await act(async () => {
      list.selectedIndex = 1;
      list.dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(editor().value).toBe('Keep editing');
    await typeDraft('');
    expect(restore().disabled).toBe(false);
    await act(async () => restore().click());
    expect(editor().value).toBe('My parent draft');
    expect(staged()?.textContent).toContain('first-private.pdf');
    expect(container.querySelector('.composer-quote')?.textContent).toContain('let x = 2;');
    expect(chooseRecovery()).toBeNull();
    expect(restore().disabled).toBe(true);
    await act(async () => discardRecovery().click());
    expect(recovery()).toBeNull();
    expect(staged()?.textContent).toContain('first-private.pdf');
    expect(editor().value).toBe('My parent draft');
    expect(sent()).toHaveLength(2);
  });

  it('removes only the chosen request and retires the previous action even when its text repeats', async () => {
    await mount(false, false, 'build');
    await failWhileEditing('Second');
    await failWhileEditing('Third');
    await failWhileEditing('Still typing');
    const list = chooseRecovery()!;
    expect(list.options).toHaveLength(3);
    const newestAction = discardRecovery();
    await act(async () => {
      list.selectedIndex = 1;
      list.dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(newestAction.isConnected).toBe(false);
    await act(async () => {
      discardRecovery().focus();
      discardRecovery().click();
    });
    expect(document.activeElement).toBe(list);
    expect(list.options).toHaveLength(2);
    expect(editor().value).toBe('Still typing');
    await typeDraft('');
    await act(async () => restore().click());
    expect(editor().value).toBe('Third');
    await typeDraft('');
    await act(async () => restore().click());
    expect(editor().value).toBe('My parent draft');
    expect(recovery()).toBeNull();
    expect(sent()).toHaveLength(3);
  });

  it('never overlaps child admissions while a replacement is being typed and keeps the raw command on rejection', async () => {
    bridge.commands = [{ name: 'inspect', template: 'expanded $ARGUMENTS', hint: null,
      description: 'Inspect', subtask: true, builtin: false }];
    await mount(false, false, 'build');
    await typeDraft('/inspect alpha');
    const reject = rejectLater();
    await enterDraft();
    expect(sent()).toHaveLength(1);
    await typeDraft('/inspect beta');
    await enterDraft();
    expect(sent()).toHaveLength(1);
    await reject();
    expect(editor().value).toBe('/inspect beta');
    await failWhileEditing('Keep this');
    expect(chooseRecovery()?.options).toHaveLength(2);
    expect(JSON.stringify(localStorage)).not.toMatch(/inspect alpha|inspect beta|expanded/);
    await typeDraft('');
    await act(async () => restore().click());
    expect(editor().value).toBe('/inspect beta');
    await typeDraft('');
    await act(async () => restore().click());
    expect(editor().value).toBe('/inspect alpha');
    expect(sent()).toHaveLength(2);
  });

  it('drops failed messages after observing a replacement session with the same ID, even on returning', async () => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'owner-tab', sessionId: owner.id }],
    }));
    await mount(false, false, 'build');
    await failWhileEditing('Second request');
    await failWhileEditing('Current text');
    expect(chooseRecovery()?.options).toHaveLength(2);
    const host = bridge.invoke.getMockImplementation()!;
    const newOwner = { ...owner, created_at: owner.created_at + 1 };
    let blank: WorkspaceSnapshot = { ...snapshot(owner, false), session: null, messages: [] };
    let incoming: SessionDto;
    bridge.invoke.mockImplementation(async (name: string, ...args: unknown[]) => {
      if (name === 'load_session') return snapshot(incoming, false);
      if (name === 'begin_new_thread' || name === 'bootstrap') return blank;
      return host(name, ...args);
    });
    for (const [i, selection] of [newOwner, owner].entries()) {
      incoming = selection;
      await shortcut('t', 'KeyT');
      expect(recovery()).toBeNull();
      await shortcut('1', 'Digit1');
      const loads = () => bridge.invoke.mock.calls.filter(([name]) => name === 'load_session');
      expect(loads().at(-1)).toEqual(['load_session', {
        sessionId: owner.id, target: { ...loadOwner.target, created_at: i ? newOwner.created_at : owner.created_at },
      }]);
      expect(recovery()).toBeNull();
      expect(container.querySelector('.session-row.is-active')).toBeNull();
      // A rejected receipt cannot authorize a different chat. Confirm its
      // generation through the listing, then explicitly choose the new row.
      blank = { ...snapshot(selection, false), sessions: [worker, selection], session: null, messages: [] };
      await refreshListing((i + 1) * 2_000);
      await shortcut('1', 'Digit1');
      expect(loads().at(-1)).toEqual(['load_session', {
        sessionId: owner.id, target: { ...loadOwner.target, created_at: selection.created_at },
      }]);
      expect(container.querySelector('.session-row.is-active')?.getAttribute('data-session-id')).toBe(owner.id);
      expect(recovery()).toBeNull();
    }
    expect(sent()).toHaveLength(2);
  });

  it('reserves the final recovery slot once and retains later input and files through rejection and acceptance', async () => {
    await mount(false, false, 'build');
    for (let n = 1; n < MAX_UNSENT_MESSAGES; n++) await failWhileEditing('Draft ' + n);
    const last = rejectLater();
    await enterDraft();
    await enterDraft();
    expect(sent()).toHaveLength(MAX_UNSENT_MESSAGES);
    await typeDraft('Keep until accepted');
    await last();
    expect(chooseRecovery()?.options).toHaveLength(MAX_UNSENT_MESSAGES);
    expect(container.querySelector('.unsent-limit')?.textContent).toContain('8 messages or 40 MiB');
    await (await beginPdf('last.pdf'))();
    const reject = rejectLater();
    await enterDraft();
    expect(editor().readOnly).toBe(true);
    expect(editor().value).toBe('Keep until accepted');
    expect(loadDrafts()[draftStorageKey(owner.id)]).toBe('Keep until accepted');
    expect(staged()?.textContent).toContain('last.pdf');
    expect(chooseRecovery()?.disabled).toBe(true);
    await shortcut('t', 'KeyT');
    expect(bridge.invoke).not.toHaveBeenCalledWith('begin_new_thread');
    expect(editor().value).toBe('Keep until accepted');
    await enterDraft();
    expect(sent()).toHaveLength(MAX_UNSENT_MESSAGES + 1);
    await reject();
    expect(editor().readOnly).toBe(false);
    expect(editor().value).toBe('Keep until accepted');
    expect(staged()?.textContent).toContain('last.pdf');
    expect(chooseRecovery()?.options).toHaveLength(MAX_UNSENT_MESSAGES);
    await enterDraft();
    expect(sent()).toHaveLength(MAX_UNSENT_MESSAGES + 2);
    expect(sent().at(-1)).toEqual(sent().at(-2));
    expect(editor().value).toBe('');
    expect(staged()).toBeNull();
    expect(loadDrafts()[draftStorageKey(owner.id)]).toBeUndefined();
    expect(chooseRecovery()?.options).toHaveLength(MAX_UNSENT_MESSAGES);
    expect(JSON.stringify(localStorage)).not.toMatch(/last\.pdf|JVBERi/);
  });

  it('does not treat an edited then cleared draft as untouched and supports discarding the old one', async () => {
    await mount(false, false, 'build');
    const reject = rejectLater();
    await enterDraft();
    await typeDraft('later');
    await typeDraft('');
    await reject();
    expect(editor().value).toBe('');
    expect(restore().disabled).toBe(false);
    await act(async () => container.querySelector<HTMLButtonElement>('[aria-label="Discard unsent message"]')!.click());
    expect(recovery()).toBeNull();
    expect(editor().value).toBe('');
    expect(sent()).toHaveLength(1);
  });

  it('protects a pending PDF read from rollback before a staged card even exists', async () => {
    await mount(false, false, 'build');
    const reject = rejectLater();
    await enterDraft();
    const finish = await beginPdf('new.pdf');
    await reject();
    expect(editor().value).toBe('');
    expect(restore().disabled).toBe(true);
    await finish();
    expect(staged()?.textContent).toContain('new.pdf');
    expect(editor().value).toBe('');
    expect(restore().disabled).toBe(true);
    await act(async () => container.querySelector<HTMLButtonElement>('.composer-attachment-remove')!.click());
    await act(async () => restore().click());
    expect(editor().value).toBe('My parent draft');
    expect(staged()).toBeNull();
    expect(sent()).toHaveLength(1);
  });

  it('holds a background failure for the original root without copying it to a new draft', async () => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'owner-tab', sessionId: owner.id }],
    }));
    await mount(false, false, 'build');
    await (await beginPdf('original.pdf'))();
    const reject = rejectLater();
    await enterDraft();
    await shortcut('t', 'KeyT');
    expect(bridge.invoke).toHaveBeenCalledWith('begin_new_thread');
    await typeDraft('next draft');
    await reject();
    expect(editor().value).toBe('next draft');
    expect(recovery()).toBeNull();
    expect(staged()).toBeNull();
    await shortcut('1', 'Digit1');
    expect(bridge.invoke).toHaveBeenCalledWith('load_session', loadOwner);
    expect(editor().value).toBe('');
    expect(restore().disabled).toBe(false);
    await act(async () => restore().click());
    expect(editor().value).toBe('My parent draft');
    expect(staged()?.textContent).toContain('original.pdf');
    expect(sent()).toHaveLength(1);
  });

  it('retires a pending read even after switching away and back to its original chat', async () => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'owner-tab', sessionId: owner.id }],
    }));
    await mount(false, false, 'build');
    rejectLater();
    const finish = await beginPdf('stale.pdf');
    await enterDraft();
    expect(sent()).toHaveLength(0);
    await shortcut('t', 'KeyT');
    await shortcut('1', 'Digit1');
    expect(bridge.invoke).toHaveBeenCalledWith('load_session', loadOwner);
    await finish();
    expect(staged()).toBeNull();
    expect(editor().value).toBe('My parent draft');
  });

  it('pauses a rejected queued prompt in its original chat after switching', async () => {
    await mount(false, false, 'build');
    const reject = rejectLater();
    await enterDraft(true);
    expect(sent()).toHaveLength(1);
    await shortcut('t', 'KeyT');
    await typeDraft('next draft');
    await reject();
    expect(editor().value).toBe('next draft');
    expect(recovery()).toBeNull();
    expect(queueForSession(loadQueueStore(), owner.id).map((entry) => entry.text)).toEqual(['My parent draft']);
    expect(queueForSession(loadQueueStore(), null)).toEqual([]);
    expect(draftAt(loadWorkspaceDrafts(), '/work/demo')?.queue ?? []).toEqual([]);
    expect(sent()).toHaveLength(1);
  });

  it.each(['send', 'queue', 'steer'])('rejects stale %s expansion when a PDF read starts', async (delivery) => {
    bridge.prompts = [{
      name: 'review', server: 'demo', connection: 'first-client', command: 'demo:review', title: null, hint: null,
      description: 'Review', arguments: [{ name: 'topic', required: true, description: null }],
    }];
    await mount(delivery === 'steer', false, 'build');
    await typeDraft('/demo:review topic');
    let finish!: (value: { text: string }) => void;
    const pending = new Promise<{ text: string }>((resolve) => { finish = resolve; });
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name: string, ...args: unknown[]) =>
      name === 'invoke_mcp_prompt' ? pending : host(name, ...args));
    await enterDraft(delivery === 'queue');
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'invoke_mcp_prompt')).toHaveLength(1);
    const finishPdf = await beginPdf('new.pdf');
    await act(async () => finish({ text: 'expanded prompt' }));
    await finishPdf();
    expectNoSubmissions();
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    expect(editor().value).toBe('/demo:review topic');
    expect(staged()?.textContent).toContain('new.pdf');
  });

  const priorityKeys = () => localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    keymapOverrides: { composerQueueFirst: ['F2'], composerInPlace: ['F3'] },
  }));
  const pressPriority = (key = 'F2') => act(async () => {
    editor().dispatchEvent(new KeyboardEvent('keydown', { key, code: key, bubbles: true, cancelable: true }));
  });

  it('keeps staged files intact and never queues them ahead of the running turn', async () => {
    priorityKeys();
    await mount(true, false, 'build');
    await (await beginPdf('priority.pdf'))();
    await pressPriority();
    expect(staged()?.textContent).toContain('priority.pdf');
    expect(editor().value).toBe('My parent draft');
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    expectNoSubmissions();
  });

  it('leaves the priority draft untouched when its target turn ends during MCP expansion', async () => {
    priorityKeys();
    bridge.prompts = [{
      name: 'review', server: 'demo', connection: 'first-client', command: 'demo:review', title: null, hint: null,
      description: 'Review', arguments: [{ name: 'topic', required: true, description: null }],
    }];
    await mount(true, false, 'build');
    await typeDraft('/demo:review notes');
    let finish!: (value: { text: string }) => void;
    const pending = new Promise<{ text: string }>((resolve) => { finish = resolve; });
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name: string, ...args: unknown[]) => {
      if (name === 'invoke_mcp_prompt') return pending;
      if (name === 'bootstrap') return snapshot(owner, false);
      return host(name, ...args);
    });
    await pressPriority();
    expect(bridge.invoke.mock.calls.filter(([command]) => command === 'invoke_mcp_prompt')).toHaveLength(1);
    await act(async () => bridge.agentEvent?.({
      payload: { type: 'turn_finished', session_id: owner.id, reason: 'completed', steps: 1 },
    }));
    await act(async () => finish({ text: 'expanded prompt' }));
    expect(editor().value).toBe('/demo:review notes');
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    expectNoSubmissions();
  });

  it('keeps a newer draft out of an in-place steer rejected after the user edited', async () => {
    priorityKeys();
    await mount(true, false, 'build');
    const reject = rejectLater('steer_prompt');
    await pressPriority('F3');
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'steer_prompt')).toHaveLength(1);
    await typeDraft('Keep the replacement');
    await reject();
    expect(editor().value).toBe('Keep the replacement');
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    expect(sent()).toHaveLength(0);
  });

  it.each([false, true])('moves a queued prompt once without dispatching or changing the draft (busy %s)', async busy => {
    let initial = loadQueueStore();
    for (const text of ['First', 'Second', 'Third']) initial = enqueuePrompt(initial, owner.id, text).store;
    saveQueueStore(initial);
    await mount(busy, false, 'build');
    const order = () => queueForSession(loadQueueStore(), owner.id).map(row => row.text);
    const handle = container.querySelectorAll<HTMLButtonElement>('[data-queue-handle]')[2];
    const press = async (key: string) => act(async () => {
      handle.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
    });
    act(() => handle.focus());
    await press('Enter');
    await press('Home');
    expect(order()).toEqual(['First', 'Second', 'Third']);
    await press(' ');
    expect(order()).toEqual(['Third', 'First', 'Second']);
    expect(document.activeElement).toBe(handle);
    expect(editor().value).toBe('My parent draft');
    expectNoSubmissions();
  });

  it('invalidates a lifted queue action even if an interrupting permission resolves before drop', async () => {
    saveQueueStore(enqueuePrompt(enqueuePrompt({}, owner.id, 'First').store, owner.id, 'Second').store);
    await mount(true, false, 'build');
    const handle = container.querySelector<HTMLButtonElement>('[data-queue-handle]')!;
    const press = async (key: string) => act(async () => {
      handle.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
    });
    act(() => handle.focus());
    await press(' ');
    await press('End');
    expect(container.querySelector('[data-queue-lifted]')).not.toBeNull();
    const request = { id: 'interruption', session_id: owner.id, action: 'read' as const, target: 'file' };
    await act(async () => bridge.agentEvent?.({ payload: { type: 'permission_requested', request } }));
    expect(container.querySelector('[data-queue-lifted]')).toBeNull();
    await act(async () => bridge.agentEvent?.({
      payload: { type: 'permission_resolved', request_id: request.id, decision: 'deny' },
    }));
    await press('Enter');
    expect(queueForSession(loadQueueStore(), owner.id).map(row => row.text)).toEqual(['First', 'Second']);
    expectNoSubmissions();
  });

  it('reserves the removed queue head during admission so a failed send never evicts the tail', async () => {
    priorityKeys();
    let initial = loadQueueStore();
    const waiting: string[] = [];
    for (let n = 0; n < MAX_QUEUE_ITEMS - 1; n++) {
      const text = 'Saved item ' + n;
      waiting.push(text);
      initial = enqueuePrompt(initial, owner.id, text).store;
    }
    saveQueueStore(initial);
    await mount(false, false, 'build');
    const reject = rejectLater();
    await enterDraft(true);
    expect(sent()).toHaveLength(1);
    await typeDraft('My priority request');
    await pressPriority();
    expect(editor().value).toBe('My priority request');
    expect(queueForSession(loadQueueStore(), owner.id).map((entry) => entry.text)).toEqual(waiting);
    const durable = allSessionPrompts(loadQueueStore(), owner.id);
    expect(durable.map(entry => entry.text)).toEqual([...waiting, 'My parent draft']);
    expect(durable.at(-1)?.delivery?.attempt).toMatch(/^[0-9a-f]{32}$/);
    await reject();
    expect(editor().value).toBe('My priority request');
    expect(queueForSession(loadQueueStore(), owner.id).map((entry) => entry.text)).toEqual([
      'My parent draft', ...waiting,
    ]);
    expect(sent()).toHaveLength(1);
  });

  it('never queues a replacement draft when a deferred steer fails', async () => {
    await mount(true, false, 'build');
    const reject = rejectLater('steer_prompt');
    await enterDraft();
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'steer_prompt')).toHaveLength(1);
    await typeDraft('do not submit');
    await reject();
    expect(editor().value).toBe('do not submit');
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    expect(sent()).toHaveLength(0);
  });

  it('shows passive source in a worker transcript', async () => {
    await mount(false);
    await openCode();
    expect(container.querySelector('.file-viewer-text')?.textContent).toBe('before');
    expect(container.querySelector('.file-context-bar')).toBeNull();
    expectNoSubmissions();
  });
});

describe('automatic delivery during inline queue edits', () => {
  const target = { kind: 'chat', workspace: '/work/demo', sessionId: owner.id, createdAt: owner.created_at } as const;
  const field = () => container.querySelector<HTMLTextAreaElement>('.followup-queue-edit-input');
  const saved = () => queueForSession(loadQueueStore(), owner.id).map(item => item.text);
  const sendHere = '[aria-label="Send the reviewed queued message to the current chat"]';
  const button = (selector: string) => container.querySelector<HTMLButtonElement>(selector)!;
  const click = async (selector: string) => act(async () => button(selector).click());
  const next = '.followup-queue-send-next';
  const finish = (session = owner.id) => act(async () => bridge.agentEvent?.({
    payload: { type: 'turn_finished', session_id: session, reason: 'completed', steps: 1 },
  }));
  const start = async (index = 0, text = 'Updated in the queue') => {
    await act(async () => container.querySelectorAll<HTMLButtonElement>('.followup-queue-edit')[index].click());
    const input = field()!;
    expect(document.activeElement).toBe(input);
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(input, text);
      input.dispatchEvent(new Event('input', { bubbles: true }));
      input.setSelectionRange(1, 6, 'backward');
      input.dispatchEvent(new Event('select', { bubbles: true }));
    });
    expect(JSON.stringify(localStorage)).not.toContain(text);
    return input;
  };

  async function setup(busy = true, legacy = false) {
    const first = enqueuePrompt({}, owner.id, 'Original', { target: legacy ? undefined : target }).store;
    saveQueueStore(enqueuePrompt(first, owner.id, 'Second', { target }).store);
    await mount(busy, false, 'build');
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name === 'bootstrap') return snapshot(owner, false);
      if (name === 'send_prompt' || name === 'send_prompt_to_session') return { session_id: owner.id };
      return host(name, args);
    });
  }

  const allRows = () => allSessionPrompts(loadQueueStore(), owner.id);
  const recovery = '[aria-label="Full unconfirmed message"]';
  const confirmRecovery = '.followup-queue-row.is-reviewing .button-primary';
  const sends = () => bridge.invoke.mock.calls.filter(([name]) =>
    name === 'send_prompt' || name === 'send_prompt_to_session');
  const deferSend = () => {
    let complete!: (result: { session_id: string }) => void;
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name, args) =>
      name === 'send_prompt' || name === 'send_prompt_to_session'
        ? new Promise(resolve => { complete = resolve; }) : host(name, args));
    return (id: string = owner.id) => act(async () => complete({ session_id: id }));
  };

  it('holds a restored delivery across completion until the full reviewed text is explicitly resent', async () => {
    await setup(false);
    const accept = deferSend();
    await click(next);
    const attempt = allRows()[0].delivery?.attempt;
    expect(attempt).toBeTruthy();
    expect(saved()).toEqual(['Second']);
    expect(sends()).toHaveLength(1);
    act(() => root.unmount());
    root = createRoot(container);
    await mount(false, false, 'build');
    const acceptAgain = deferSend();
    await accept();
    await finish();
    expect(sends()).toHaveLength(1);
    expect(allRows()[0].delivery?.attempt).toBe(attempt);
    expect(button(next).textContent).toContain('Review');
    await click(next);
    expect(button(recovery).textContent).toBe('Original');
    expect(document.activeElement).toBe(button(recovery));
    const held = new KeyboardEvent('keydown', { key: 'Enter', repeat: true, bubbles: true, cancelable: true });
    act(() => { button(confirmRecovery).dispatchEvent(held); });
    expect(held.defaultPrevented).toBe(true);
    act(() => { button(recovery).dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
    expect(button(recovery)).toBeNull();
    expect(document.activeElement).toBe(button(next));
    await click(next);
    const stale = button(confirmRecovery);
    act(() => { window.dispatchEvent(new StorageEvent('storage', { key: FOLLOWUPS_STORAGE_KEY })); });
    expect(stale.isConnected).toBe(false);
    await act(async () => stale.click());
    expect(sends()).toHaveLength(1);
    await click(next);
    const resend = button(confirmRecovery);
    await act(async () => { resend.click(); resend.click(); });
    expect(sends()).toEqual(Array(2).fill(['send_prompt', { prompt: 'Original', queueTarget: target }]));
    expect(allRows()[0].delivery?.attempt).not.toBe(attempt);
    await acceptAgain();
    expect(allRows().map(row => row.text)).toEqual(['Second']);
  });

  it.each([false, true])('reopens current history after a hidden finish and rejected delivery (replaced %s)', async replaced => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'parent-tab', sessionId: owner.id }, { id: 'worker-tab', sessionId: worker.id }],
      activeTabId: 'parent-tab',
    }));
    await setup(true);
    const host = bridge.invoke.getMockImplementation()!;
    const fresh = snapshot(owner, false);
    fresh.messages.push({
      id: replaced ? 'replacement' : 'response', session_id: owner.id, role: 'assistant', created_at: 10,
      parts: [{ type: 'text', text: 'Saved response' }],
    });
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name === 'load_session') return args.sessionId === owner.id ? fresh :
        { ...snapshot(worker, false), running_session_ids: [owner.id], running_session_id: owner.id };
      if (name === 'bootstrap') return snapshot(worker, false);
      if (name === 'send_prompt_to_session') throw new Error('queue declined');
      return host(name, args);
    });
    const row = '[role="tab"][data-tab-id="parent-tab"]';
    await typeDraft('Unsent revision');
    await click('[role="tab"][data-tab-id="worker-tab"]');
    await act(async () => {
      bridge.agentEvent?.({ payload: {
        type: 'text_delta', message_id: 'response', session_id: owner.id, delta: 'Private live response',
      } });
      bridge.agentEvent?.({ payload: {
        type: 'turn_finished', session_id: owner.id, steps: 1, reason: 'max_steps',
      } });
    });
    expect(sends()).toHaveLength(1);
    expect(saved()).toEqual(['Original', 'Second']);
    await click(row);
    expect(container.querySelector('.turns')?.textContent).toContain('Saved response');
    expect(container.textContent).not.toContain('Private live response');
    expect(container.querySelector('.turns')?.textContent?.includes('step limit')).toBe(!replaced);
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')?.value).toBe('Unsent revision');
    expect(container.querySelector('.followup-queue-count')?.textContent).toContain('Paused');
    expect(sends()).toHaveLength(1);
  });

  it('persists a hidden reservation before sending and releases only the exact acknowledgement', async () => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'parent-tab', sessionId: owner.id }, { id: 'worker-tab', sessionId: worker.id }],
      activeTabId: 'parent-tab',
    }));
    await setup(true);
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name === 'load_session') return { ...snapshot(worker, false), running_session_ids: [owner.id], running_session_id: owner.id };
      if (name === 'bootstrap') return snapshot(worker, false);
      return host(name, args);
    });
    const accept = deferSend();
    await click('[role="tab"][data-tab-id="worker-tab"]');
    await finish();
    expect(sends()[0][0]).toBe('send_prompt_to_session');
    expect(sends()[0][1]).toMatchObject({ sessionId: owner.id, prompt: 'Original', queueTarget: target });
    expect(allRows()[0]?.delivery?.destination).toEqual(target);
    expect(allRows()[0]?.target).toBeUndefined();
    expect(container.textContent).not.toContain('Original');
    await finish();
    expect(sends()).toHaveLength(1);
    await accept();
    expect(allRows().map(row => row.text)).toEqual(['Second']);
  });

  it('consumes a late finish after the host already listed the chat as idle without draining its queue', async () => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'parent-tab', sessionId: owner.id }, { id: 'worker-tab', sessionId: worker.id }],
      activeTabId: 'parent-tab',
    }));
    await setup(true);
    const host = bridge.invoke.getMockImplementation()!;
    let shown = snapshot(worker, false);
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name === 'load_session') return shown = snapshot(args.sessionId === owner.id ? owner : worker, false);
      if (name === 'bootstrap') return shown;
      return host(name, args);
    });
    const tab = (id: string) => click('[role="tab"][data-tab-id="' + id + '-tab"]');
    await tab('worker');
    await act(async () => bridge.agentEvent?.({ payload: {
      type: 'turn_finished', session_id: owner.id, reason: 'max_steps', steps: 5,
    } }));
    expect(sends()).toHaveLength(0);
    expect(saved()).toEqual(['Original', 'Second']);
    await tab('parent');
    expect(container.querySelector('.turns')?.textContent).toContain('step limit after 5 steps');
    await tab('worker');
    await tab('parent');
    expect(container.querySelector('.turns')?.textContent).not.toContain('step limit');
    expect(sends()).toHaveLength(0);
  });

  it.each(['before', 'during', 'denied', 'wrong session'])('keeps delivery conservative with a conflict %s', async when => {
    await setup(false);
    const accept = deferSend();
    const replace = () => saveQueueStore(enqueuePrompt({}, owner.id, 'Elsewhere', { target }).store);
    const original = Storage.prototype.setItem;
    const writer = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, key, value) {
      if (when === 'denied' && key === FOLLOWUPS_STORAGE_KEY) throw Error('private failure');
      original.call(this, key, value);
    });
    try {
      if (when === 'before') replace();
      await click(next);
      if (when === 'during') replace();
      const admitted = when === 'during' || when === 'wrong session';
      expect(sends()).toHaveLength(admitted ? 1 : 0);
      if (admitted) await accept(when === 'wrong session' ? worker.id : owner.id);
      if (when === 'wrong session') {
        expect(allRows()[0]?.delivery?.destination).toEqual(target);
        await finish();
        expect(sends()).toHaveLength(1);
      } else expect(saved()).toEqual(when === 'denied' ? ['Original', 'Second'] : ['Elsewhere']);
      expect(container.textContent).not.toContain('private failure');
      expect(container.textContent).not.toContain('Elsewhere');
    } finally {
      writer.mockRestore();
    }
  });

  it.each([
    ['save', 0, 'Updated in the queue', 'Second'],
    ['cancel', 0, 'Original', 'Second'],
    ['save', 1, 'Original', 'Updated in the queue'],
  ] as const)('holds the whole queue after a missed turn, including after %s on row %i', async (action, index, head, tail) => {
    await setup();
    const draft = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    const input = await start(index);
    await finish();
    expectNoSubmissions();
    expect(saved()).toEqual(['Original', 'Second']);
    expect(field()).toBe(input);
    expect(input.value).toBe('Updated in the queue');
    expect(button(next).disabled).toBe(true);
    expect(container.querySelector('.followup-queue-note')?.textContent).toContain('Send next');
    await click('.followup-queue-edit-' + action);
    expect(field()).toBeNull();
    expect(input.isConnected).toBe(false);
    expect(container.querySelector('.composer-input')).toBe(draft);
    expect(saved()).toEqual([head, tail]);
    // A second natural completion, and Alt+Enter in a different input, must
    // not implicitly send the old or new version of an interrupted edit.
    await finish();
    await enterDraft(true);
    expectNoSubmissions();
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')!.value).toBe('My parent draft');
    await click(next);
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'send_prompt'))
      .toEqual([['send_prompt', { prompt: head, queueTarget: target }]]);
    expect(saved()).toEqual([tail]);
  });

  it.each([false, true])('keeps an edit through a worker tab switch and a hidden completion (new owner %s)', async replaced => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'parent-tab', sessionId: owner.id }, { id: 'worker-tab', sessionId: worker.id }],
      activeTabId: 'parent-tab',
    }));
    await setup();
    const host = bridge.invoke.getMockImplementation()!;
    const incoming = replaced ? { ...owner, created_at: 16 } : owner;
    let shown = snapshot(owner, true);
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name === 'load_session') {
        shown = args.sessionId === worker.id
          ? { ...snapshot(worker, false), running_session_ids: [owner.id], running_session_id: owner.id }
          : { ...snapshot(incoming, false), sessions: [worker, incoming] };
        return shown;
      }
      if (name === 'bootstrap') return shown;
      return host(name, args);
    });
    const initial = await start();
    await click('[role="tab"][data-tab-id="worker-tab"]');
    expect(initial.isConnected).toBe(false);
    expect(field()).toBeNull();
    shown = snapshot(worker, false);
    await finish();
    expectNoSubmissions();
    expect(saved()).toEqual(['Original', 'Second']);
    await click('[role="tab"][data-tab-id="parent-tab"]');
    const loads = () => bridge.invoke.mock.calls.filter(([name]) => name === 'load_session');
    expect(loads().at(-1)).toEqual(['load_session', loadOwner]);
    if (replaced) {
      expect(container.querySelector('.worker-transcript')).not.toBeNull();
      expect(field()).toBeNull();
      expect(saved()).toEqual(['Original', 'Second']);
      expectNoSubmissions();
      shown = { ...snapshot(worker, false), sessions: [worker, incoming] };
      await refreshListing();
      await click('[role="tab"][data-tab-id="parent-tab"]');
      expect(loads().at(-1)).toEqual(['load_session', {
        sessionId: owner.id, target: { ...loadOwner.target, created_at: incoming.created_at },
      }]);
    }
    const resumed = field();
    if (replaced) {
      expect(resumed).toBeNull();
      expect(container.textContent).not.toContain('Updated in the queue');
      await click(next);
      expect(button(sendHere)).toBeTruthy();
    } else {
      expect(resumed?.value).toBe('Updated in the queue');
      expect([resumed?.selectionStart, resumed?.selectionEnd]).toEqual([1, 6]);
      await click('.followup-queue-edit-save');
      expect(saved()).toEqual(['Updated in the queue', 'Second']);
    }
    expectNoSubmissions();
    expect(container.querySelector('.followup-queue-count')?.textContent).toContain('Paused');
  });

  it('lets a new version saved before completion drain once under the original owner', async () => {
    await setup();
    await start();
    await click('.followup-queue-edit-save');
    expectNoSubmissions();
    await finish();
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'send_prompt'))
      .toEqual([['send_prompt', { prompt: 'Updated in the queue', queueTarget: target }]]);
    expect(saved()).toEqual(['Second']);
  });

  it('invalidates an old transfer confirmation at edit start, even after Cancel', async () => {
    await setup(false, true);
    for (const cancel of [false, true]) {
      await click(next);
      await start();
      if (cancel) await click('.followup-queue-edit-cancel');
      await click(sendHere);
      expectNoSubmissions();
      if (!cancel) await click('.followup-queue-edit-cancel');
      expect(saved()).toEqual(['Original', 'Second']);
    }
    await click(next);
    await click(sendHere);
    expect(saved()).toEqual(['Second']);
  });

  it.each(['remove', 'clear'])('undoes %s into a paused queue with keyboard focus and no automatic send', async action => {
    await setup();
    const control = button('.followup-queue-' + action);
    act(() => control.focus());
    await click('.followup-queue-' + action);
    expect(saved()).toEqual(action === 'remove' ? ['Second'] : []);
    const undo = button('[data-queue-undo]');
    expect(document.activeElement).toBe(undo);
    expect(undo.getAttribute('aria-label')).toContain('pause');
    expect(undo.closest('.toast')?.textContent).not.toMatch(/Original|Second/);
    const repeat = new KeyboardEvent('keydown', { key: 'Enter', repeat: true, bubbles: true, cancelable: true });
    act(() => { undo.dispatchEvent(repeat); });
    expect(repeat.defaultPrevented).toBe(true);
    await act(async () => {
      undo.click();
      undo.click();
    });
    expect(container.querySelector('[data-queue-undo]')).toBeNull();
    expect(saved()).toEqual(['Original', 'Second']);
    expect(document.activeElement).toBe(button('.followup-queue-edit'));
    expect(container.querySelector('.followup-queue-count')?.textContent).toContain('Paused');
    await finish();
    expectNoSubmissions();
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')?.value).toBe('My parent draft');
    await click(next);
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'send_prompt'))
      .toEqual([['send_prompt', { prompt: 'Original', queueTarget: target }]]);
    expect(saved()).toEqual(['Second']);
  });

  it('retires the old undo on a new removal and never replaces a newer saved queue', async () => {
    await setup();
    await click('.followup-queue-remove');
    const first = button('[data-queue-undo]');
    await click('.followup-queue-clear');
    const current = button('[data-queue-undo]');
    expect(first.isConnected).toBe(false);
    expect(current).not.toBe(first);
    await act(async () => first.click());
    expect(saved()).toEqual([]);
    await click('[data-queue-undo]');
    expect(saved()).toEqual(['Second']);
    await click('.followup-queue-clear');
    saveQueueStore(enqueuePrompt(loadQueueStore(), owner.id, 'From another window', { target }).store);
    await click('[data-queue-undo]');
    expect(saved()).toEqual(['From another window']);
    expect(container.textContent).toContain('Could not restore');
    expect(container.textContent).not.toContain('From another window');
    expectNoSubmissions();
  });

  it('expires the keyboard action even without timer delivery and releases it on Escape', async () => {
    await setup(false);
    const trigger = button('.followup-queue-remove');
    act(() => trigger.focus());
    await click('.followup-queue-remove');
    const first = button('[data-queue-undo]');
    const escape = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
    await act(async () => { first.dispatchEvent(escape); });
    expect(escape.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(button('.followup-queue-edit'));
    expect(first.isConnected).toBe(false);
    await click('.followup-queue-clear');
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 9_000);
    try { await click('[data-queue-undo]'); }
    finally { clock.mockRestore(); }
    expect(saved()).toEqual([]);
    expectNoSubmissions();
  });

  it('retires a queue undo on an external write even when the same stored value returns', async () => {
    await setup();
    await click('.followup-queue-remove');
    const undo = button('[data-queue-undo]');
    act(() => {
      window.dispatchEvent(new StorageEvent('storage', { key: 'unrelated' }));
    });
    expect(undo.isConnected).toBe(true);
    act(() => {
      window.dispatchEvent(new StorageEvent('storage', { key: FOLLOWUPS_STORAGE_KEY }));
      undo.click();
    });
    expect(undo.isConnected).toBe(false);
    expect(saved()).toEqual(['Second']);
    expectNoSubmissions();
  });

  it('retires a pending undo when editing and allows ordinary delivery of the saved row', async () => {
    await setup();
    await click('.followup-queue-remove');
    await click('.followup-queue-edit');
    expect(container.querySelector('[data-queue-undo]')).toBeNull();
    await click('.followup-queue-edit-cancel');
    await finish();
    expect(saved()).toEqual([]);
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'send_prompt'))
      .toEqual([['send_prompt', { prompt: 'Second', queueTarget: target }]]);
  });

  it('keeps the same editor through a permission and retains unsaved changes on failed validation', async () => {
    await setup();
    const input = await start(0, '/cd ./private');
    await click('.followup-queue-edit-save');
    expect(container.querySelector('.followup-queue-error')?.textContent).toContain('/cd');
    const request = { id: 'pause', session_id: owner.id, action: 'read' as const, target: 'file' };
    await act(async () => bridge.agentEvent?.({ payload: { type: 'permission_requested', request } }));
    expect(input.readOnly).toBe(true);
    expect(button('.followup-queue-edit-cancel').disabled).toBe(true);
    await act(async () => bridge.agentEvent?.({
      payload: { type: 'permission_resolved', request_id: request.id, decision: 'deny' },
    }));
    expect(input.readOnly).toBe(false);
    await finish();
    expectNoSubmissions();
    expect(field()).toBe(input);
    expect(input.value).toBe('/cd ./private');
    expect(JSON.stringify(localStorage)).not.toContain('./private');
  });
});

describe('Session file tabs', () => {
  const originalScroll = Element.prototype.scrollIntoView;
  const observeFingerprints = () => vi.spyOn(crypto.subtle, 'digest');
  let fingerprints: ReturnType<typeof observeFingerprints>;
  beforeEach(() => {
    fingerprints = observeFingerprints();
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    Element.prototype.scrollIntoView = vi.fn();
  });
  afterEach(() => {
    fingerprints.mockRestore();
    vi.useRealTimers();
    Element.prototype.scrollIntoView = originalScroll;
  });

  const entry = (path: string) => ({ path, name: path.split('/').pop()!, dir: 'src' });
  const text = (path: string, content = 'first\nprivate text\nlast') => ({
    ...entry(path), content, extension: path.split('.').pop(), language: null,
    truncated: false, binary: false, size: content.length, mtime_ms: 1,
  });
  const read = vi.fn();
  let indexPath = '';
  async function mountReader(asWorker = false, draft = false, busy = false) {
    await mount(busy, false, asWorker ? undefined : 'build', draft);
    read.mockReset();
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation((command, options) => {
      if (command === 'search_workspace_files') return Promise.resolve([entry(indexPath)]);
      if (command === 'read_workspace_file') return read(options.path);
      return host(command, options);
    });
  }
  const tabs = () => Array.from(container.querySelectorAll('.file-tabs [role=tab]'),
    (node) => node.getAttribute('aria-label'));
  const active = () => container.querySelector<HTMLButtonElement>('.file-tabs [aria-selected=true]')!;
  const click = async (selector: string) => {
    const element = container.querySelector<HTMLElement>(selector);
    expect(element, selector).not.toBeNull();
    await act(async () => element!.click());
  };
  async function key(key: string, init: KeyboardEventInit = {}, target: EventTarget = window) {
    const event = new KeyboardEvent('keydown', { key, ctrlKey: true, bubbles: true, cancelable: true, ...init });
    await act(async () => { target.dispatchEvent(event); });
    return event;
  }
  const esc = () => key('Escape', { ctrlKey: false });
  async function picker(path: string) {
    indexPath = path;
    const nested = !!active();
    await key(nested ? 't' : 'p');
    await act(async () => vi.advanceTimersByTimeAsync(1));
    expect(container.querySelector('.quick-open-input')).toBe(document.activeElement);
    expect(container.querySelector('.quick-open-row[data-path="' + path + '"]')).toBeTruthy();
  }
  async function open(path: string, suffix = '') {
    await picker(path);
    if (suffix) {
      const input = container.querySelector<HTMLInputElement>('.quick-open-input')!;
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, path + suffix);
        input.dispatchEvent(new Event('input', { bubbles: true }));
      });
      await act(async () => vi.advanceTimersByTimeAsync(120));
      expect(bridge.invoke).toHaveBeenCalledWith('search_workspace_files', {
        query: path, limit: 50, expectedWorkspace: '/work/demo', request: { consumer: expect.any(String), sequence: 2 },
      });
    }
    read.mockResolvedValueOnce(text(path));
    await click('.quick-open-row[data-path="' + path + '"]');
    expect(bridge.invoke).toHaveBeenCalledWith('read_workspace_file', { path, viewerWorkspace: '/work/demo' });
    await act(async () => { await vi.dynamicImportSettled(); });
  }

  const notes = () => Array.from(container.querySelectorAll<HTMLElement>('.source-comment'));
  const commentEditor = () => container.querySelector<HTMLTextAreaElement>('.source-comment-input');
  const commentAction = async (label: string, scope: ParentNode = container) => {
    const button = Array.from(scope.querySelectorAll('button')).find((item) => item.textContent?.trim() === label)!;
    expect(button, label).toBeTruthy();
    expect(button.disabled, label).toBe(false);
    await act(async () => button.click());
  };
  async function commentsReady() {
    // Await the real digests. Animation frames can be paused by the fake clock.
    await act(async () => { await Promise.all(fingerprints.mock.results.map((result) => result.value)); });
    expect(container.querySelector('[data-source-ready=true]')).not.toBeNull();
  }
  async function writeComment(body: string) {
    const field = commentEditor()!;
    expect(field).toBe(document.activeElement);
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, body);
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
  }
  async function comment(body: string, first = 2, last = first) {
    await commentsReady();
    await click('[aria-label="Select line ' + first + '"]');
    if (last !== first) {
      await act(async () => {
        container.querySelector('[aria-label="Select line ' + last + '"]')!.dispatchEvent(
          new MouseEvent('click', { bubbles: true, shiftKey: true }));
      });
    }
    await commentAction('Comment');
    await writeComment(body);
    await key('Enter', { ctrlKey: false }, commentEditor()!);
    expect(commentEditor()).toBeNull();
  }

  it.each(['success', 'edit', 'timeout'])('reveals only a current staged Review card in the full shell (%s)', async mode => {
    await mountReader();
    const host = bridge.invoke.getMockImplementation()!;
    const response = {
      session_id: owner.id, source: 'session', baseline: { snapshot_id: 'snap', created_at: 2, snapshots: 1 },
      ignore_whitespace: false, review_ticket: '00000000-0000-4000-8000-000000000005',
      files: [{ path: 'src/a.ts', status: 'added', additions: 1, deletions: 0, binary: false, truncated: false,
        diff: '--- /dev/null\n+++ b/src/a.ts\n@@ -0,0 +1 @@\n+export const result = 123;\n' }],
      totals: { files: 1, additions: 1, deletions: 0, truncated: false },
    };
    let calls = 0;
    let finish!: () => void;
    bridge.invoke.mockImplementation((command, options) => {
      if (command !== 'review_changes') return host(command, options);
      if (++calls === 1) return Promise.resolve(response);
      return new Promise(resolve => { finish = () => resolve(response); });
    });
    const trigger = '[data-dock-trigger="review"]';
    const input = await typeDraft('Unsent context');
    await click(trigger);
    await act(async () => { await vi.dynamicImportSettled(); });
    await click('[data-review-comment-button="new:1"]');
    const field = container.querySelector<HTMLTextAreaElement>('[data-review-comment-input]')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, 'Staged comment');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click('[data-review-comment-action="save-comment"]');
    const id = container.querySelector<HTMLElement>('[data-review-comment-id]')!.dataset.reviewCommentId;
    await click('[data-review-comment-action="quote"]');
    await click(trigger);
    await act(async () => vi.advanceTimersByTimeAsync(10));
    const button = container.querySelector<HTMLButtonElement>('.composer-quote-reveal')!;
    expect(button.getAttribute('aria-label')).toBe('Show in Review');
    act(() => button.focus());
    await click('.composer-quote-reveal');
    expect(calls).toBe(2);
    expect(container.querySelector(trigger)?.getAttribute('aria-pressed')).toBe('false');
    if (mode === 'edit') await typeDraft('A later draft');
    if (mode === 'timeout') await act(async () => vi.advanceTimersByTimeAsync(5100));
    await act(async () => finish());
    await act(async () => vi.advanceTimersByTimeAsync(10));
    expect(calls).toBe(2);
    if (mode === 'success') {
      expect(container.querySelector(trigger)?.getAttribute('aria-pressed')).toBe('true');
      expect(document.activeElement?.getAttribute('data-review-comment-id')).toBe(id);
    } else {
      expect(container.querySelector(trigger)?.getAttribute('aria-pressed')).toBe('false');
      expect(document.activeElement).toBe(button);
    }
    expect(input.value).toBe(mode === 'edit' ? 'A later draft' : 'Unsent context');
    expect(container.querySelector('.composer-quote-text')?.textContent).toContain('Staged comment');
    expectNoSubmissions();
  });

  it('guards unfinished source comments and restores file tabs and text when reopening the last chat', async () => {
    const path = 'src/edited.ts';
    await mountReader();
    await typeDraft('Keep this draft');
    await open(path);
    await commentsReady();
    await click('[aria-label="Select line 2"]');
    await commentAction('Comment');
    await writeComment('Keep my edit');
    for (const altKey of [false, true]) {
      const event = await key('w', { altKey }, commentEditor()!);
      expect(event.defaultPrevented).toBe(true);
      expect(tabs()).toEqual([path]);
      expect(commentEditor()?.value).toBe('Keep my edit');
    }
    await click('[aria-label="Close file src/edited.ts"]');
    await click('.file-viewer-close');
    expect(commentEditor()?.value).toBe('Keep my edit');
    await commentAction('Save comment');
    expect(commentEditor()).toBeNull();
    await key('w', { altKey: true });
    expect(container.querySelector('.file-viewer-layer')).toBeNull();
    expect(container.querySelector('.composer-input')).toBeNull();
    expect(localStorage.getItem(FILE_TABS_KEY)).toContain(path);
    await key('t', { shiftKey: true });
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')?.value).toBe('Keep this draft');
    await open(path);
    await commentsReady();
    expect(tabs()).toEqual([path]);
    await commentAction('Comments (1)');
    expect(notes()[0]?.textContent).toContain('Keep my edit');
    expectNoSubmissions();
  });

  it('leaves file and chat tabs alone under Quick Open and a pending permission', async () => {
    await mountReader();
    await open('src/safe.ts');
    await picker('src/other.ts');
    for (const altKey of [false, true]) await key('w', { altKey });
    expect(tabs()).toEqual(['src/safe.ts']);
    expect(container.querySelector('.quick-open-panel')).not.toBeNull();
    await esc();
    const request = { id: 'guarded', action: 'shell' as const, session_id: owner.id, target: 'build' };
    await act(async () => bridge.agentEvent?.({ payload: { type: 'permission_requested', request } }));
    expect(container.querySelector('.permission-dialog')).not.toBeNull();
    for (const altKey of [false, true]) await key('w', { altKey });
    expect(tabs()).toEqual(['src/safe.ts']);
    expect(container.querySelector('.permission-dialog')).not.toBeNull();
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'reply_permission')).toBe(false);
    await act(async () => bridge.agentEvent?.({
      payload: { type: 'permission_resolved', request_id: request.id, decision: 'deny' },
    }));
    await key('w');
    expect(tabs()).toHaveLength(0);
    // A rapid second file-close must not fall through to closing the chat.
    await key('w');
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')?.value).toBe('My parent draft');
    expectNoSubmissions();
  });

  it('keeps files open on a draft with no active session and follows rebound close shortcuts', async () => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'parent-tab', sessionId: owner.id }],
      keymapOverrides: { closeTab: ['F7'], closeSessionTab: ['F8'] },
    }));
    await mountReader(false, true);
    await typeDraft('Draft without a chat');
    await open('src/pending.ts');
    expect((await key('w', { altKey: true })).defaultPrevented).toBe(true);
    expect((await key('w')).defaultPrevented).toBe(true);
    await key('F8', { ctrlKey: false });
    expect(tabs()).toEqual(['src/pending.ts']);
    await key('F7', { ctrlKey: false });
    expect(tabs()).toHaveLength(0);
    expect(container.querySelector('[data-tab-id="parent-tab"]')).not.toBeNull();
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')?.value).toBe('Draft without a chat');
    expectNoSubmissions();
  });

  it('keeps multiple line and range comments local and attaches only the chosen one on explicit send', async () => {
    const path = 'src/a.ts';
    await mountReader();
    await open(path);
    await comment('First note', 1);
    await comment('Range <script>reference</script>', 3, 2);
    expect(notes()).toHaveLength(2);
    expect(container.querySelector('.source-comment script')).toBeNull();
    expect(loadSourceComments().map(({ first, last }) => [first, last])).toEqual([[1, 1], [2, 3]]);
    expect(localStorage.getItem(SOURCE_COMMENTS_KEY)).not.toContain('private text');
    expect(container.querySelectorAll('[data-source-comments]')).toHaveLength(2);
    await commentAction('Edit', notes()[1]);
    await writeComment('What changed?');
    await commentAction('Save comment');
    await commentAction('Lines 2–3', notes()[1]);
    expect(document.activeElement?.getAttribute('aria-label')).toBe('Select line 2');
    expect(container.querySelectorAll('.file-viewer-line[data-selected]')).toHaveLength(2);
    expect(container.querySelector('.composer-quote')).toBeNull();
    expectNoSubmissions();
    await commentAction('Add to chat', notes()[1]);
    expect(container.querySelector('.file-viewer-layer')).toBeNull();
    expect(container.querySelector('.composer-quote')?.textContent).toContain('File comment · src/a.ts:2-3');
    expect(container.querySelector('.composer-quote')?.textContent).not.toContain('First note');
    expect(document.activeElement).toBe(container.querySelector('.composer-input'));
    expectNoSubmissions();
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name, args) => name === 'send_prompt' ? { session_id: owner.id } : host(name, args));
    await typeDraft('Explain');
    await enterDraft();
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'send_prompt')).toEqual([['send_prompt', {
      displayTarget, prompt: 'Quoted context:\n> [File comment · src/a.ts:2-3] private text\n> last\n> Comment: What changed?\n\nExplain',
    }]]);
    expect(container.querySelector('.composer-quote')).toBeNull();
    expect(loadSourceComments().map(({ body }) => body)).toEqual(['First note', 'What changed?']);
  });

  const review = () => container.querySelector<HTMLElement>('.composer-quote-review');

  const reviewAction = (name: string) => click('[data-review-comment-action="' + name + '"]');
  const reviewTrigger = '[data-dock-trigger="review"]';
  async function saveReviewBody(body: string) {
    const field = container.querySelector<HTMLTextAreaElement>('[data-review-comment-input]')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, body);
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await reviewAction('save-comment');
  }

  async function stageReview(busy = false, reply = false) {
    await mountReader(false, false, busy);
    const host = bridge.invoke.getMockImplementation()!;
    const response = {
      session_id: owner.id, source: 'session', baseline: { snapshot_id: 'snap', created_at: 2, snapshots: 1 },
      is_git: true, ignore_whitespace: false, review_ticket: '00000000-0000-4000-8000-000000000005',
      files: [{ path: 'src/a.ts', status: 'added', additions: 1, deletions: 0, binary: false, truncated: false,
        diff: '--- /dev/null\n+++ b/src/a.ts\n@@ -0,0 +1 @@\n+const result = 1;\n' }],
      totals: { files: 1, additions: 1, deletions: 0, truncated: false },
    };
    bridge.invoke.mockImplementation(async (command, options) => command === 'review_changes'
      ? structuredClone(response) : host(command, options));
    const input = await typeDraft('Independent prompt');
    await click(reviewTrigger);
    await act(async () => { await vi.dynamicImportSettled(); });
    await click('[data-review-comment-button="new:1"]');
    await saveReviewBody('Original review');
    if (reply) {
      await reviewAction('reply');
      await saveReviewBody('Original reply');
    }
    const actions = container.querySelectorAll<HTMLButtonElement>('[data-review-comment-action="quote"]');
    expect(actions).toHaveLength(reply ? 2 : 1);
    await act(async () => actions[actions.length - 1].click());
    expect(review()).toBeNull();
    return { input, response };
  }

  it.each(['edit', 'delete', 'edit-parent'])('requires a decision after Review %s without losing independent text', async action => {
    const { input } = await stageReview(false, action === 'edit-parent');
    if (action === 'delete') {
      await reviewAction('delete');
      await reviewAction('confirm-delete');
    } else {
      await reviewAction('edit');
      await saveReviewBody('Updated private note');
    }
    await click(reviewTrigger);
    expect(review()?.textContent).toContain(action === 'delete' ? 'deleted' : 'changed');
    const old = container.querySelector('.composer-quote-text')!.textContent;
    expect(old).toContain('Original review');
    if (action === 'edit-parent') expect(old).toContain('Original reply');
    expect(old).not.toContain('Updated private note');
    await enterDraft();
    expectNoSubmissions();
    expect(input.value).toBe('Independent prompt');
    expect(review()?.querySelector('[role="status"]')?.textContent).not.toMatch(/private|Original review/);
    await commentAction('Keep quoted text');
    await enterDraft();
    const sends = () => bridge.invoke.mock.calls.filter(([command]) => command === 'send_prompt');
    expect(sends()).toHaveLength(1);
    expect(sends()[0][1].prompt).toContain('Original review');
    expect(sends()[0][1].prompt).not.toContain('Updated private note');
    expect(review()?.textContent).toContain('Keep quoted text');
    await enterDraft();
    expect(sends()).toHaveLength(1);
    await click('.composer-quote-remove');
    expect(input.value).toBe('Independent prompt');
    expect(read).not.toHaveBeenCalled();
  });

  it.each(['send', 'queue', 'steer'])('rechecks kept Review quotes after deferred %s expansion', async method => {
    const prompt = {
      connection: 'first-client', name: 'review', server: 'peer.one', command: 'peer_one:review',
      title: null, hint: null, description: 'Review',
      arguments: [{ name: 'topic', required: true, description: null }],
    };
    bridge.prompts = [prompt];
    const { input } = await stageReview(method !== 'send');
    await reviewAction('edit');
    await saveReviewBody('Updated comment');
    await click(reviewTrigger);
    await typeDraft('/peer_one:review topic');
    const host = bridge.invoke.getMockImplementation()!;
    let finish!: () => void;
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name !== 'invoke_mcp_prompt') return host(name, args);
      await new Promise<void>(resolve => { finish = resolve; });
      return { server: prompt.server, name: prompt.name, text: 'Expansion', truncated: false };
    });
    await enterDraft(method === 'queue');
    expect(finish).toBeUndefined();
    await commentAction('Keep quoted text');
    await enterDraft(method === 'queue');
    expect(finish).toBeTypeOf('function');
    // Storage changed before its event reached this window.
    localStorage.removeItem(REVIEW_COMMENTS_STORAGE_KEY);
    await act(async () => finish());
    expect(review()?.textContent).toContain('could not be verified');
    expect(review()?.textContent).toContain('Keep quoted text');
    expect(input.value).toBe('/peer_one:review topic');
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'review_changes')).toHaveLength(1);
    expect(read).not.toHaveBeenCalled();
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    expectNoSubmissions();
  });

  const refreshReview = () => click('[aria-label="Refresh changes"]');
  it.each(['baseline', 'diff', 'renamed', 'missing', 'truncated', 'whitespace', 'ambiguous'])(
    'protects a staged reply after a Review refresh changes the %s', async change => {
      const { input, response } = await stageReview(false, true);
      const file = response.files[0];
      if (change === 'baseline') response.baseline.snapshot_id = 'later';
      if (change === 'diff') file.diff = file.diff.replace('result = 1', 'result = 99');
      if (change === 'renamed') file.path = 'src/new.ts';
      if (change === 'missing') response.files = [];
      if (change === 'truncated') file.truncated = true;
      if (change === 'whitespace') response.ignore_whitespace = true;
      if (change === 'ambiguous') response.files.push({ ...file, path: file.path.toUpperCase() });
      await refreshReview();
      expect(review()).toBeTruthy();
      await click(reviewTrigger);
      await enterDraft();
      expectNoSubmissions();
      expect(input.value).toBe('Independent prompt');
      const staged = container.querySelector('.composer-quote-text')!;
      expect(staged.textContent).toContain('const result = 1');
      expect(staged.textContent).toContain('Original reply');
      expect(staged.textContent).not.toContain('result = 99');
      expect(review()?.textContent).toContain('Keep quoted text');
      await commentAction('Keep quoted text');
      expect(review()?.textContent).toContain('Quoted text kept');
      await watcher('src/a.ts');
      expect(review()?.textContent).toContain('Keep quoted text');
      expect(read).not.toHaveBeenCalled();
      expect(bridge.invoke.mock.calls.filter(([name]) => name === 'review_changes')).toHaveLength(2);
    },
  );

  it('checks a watch event before staging a Review note and clears only with a fresh matching read', async () => {
    const { input } = await stageReview();
    await click('.composer-quote-remove');
    await watcher('src/a.ts');
    await reviewAction('quote');
    expect(review()?.textContent).toContain('file may have changed');
    await refreshReview();
    expect(review()).toBeNull();
    await watcher('src/b.ts');
    await watcher('src/a.ts', '/wrong');
    expect(review()).toBeNull();
    await click(reviewTrigger);
    await watcher('src/a.ts');
    expect(review()?.textContent).toContain('file may have changed');
    expect(input.value).toBe('Independent prompt');
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'review_changes')).toHaveLength(2);
    expectNoSubmissions();
  });

  it.each(['watch', 'error'])('keeps a late Review jump closed on %s, protecting the staged quote', async cause => {
    const { input, response } = await stageReview();
    await click(reviewTrigger);
    const host = bridge.invoke.getMockImplementation()!;
    let finish!: () => void;
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name !== 'review_changes') return host(name, args);
      await new Promise<void>(resolve => { finish = resolve; });
      if (cause === 'error') throw new Error('private command output');
      return response;
    });
    const button = container.querySelector<HTMLButtonElement>('.composer-quote-reveal')!;
    act(() => button.focus());
    await click('.composer-quote-reveal');
    expect(review()?.textContent).toContain('Checking');
    expect(review()?.querySelector('button')).toBeNull();
    if (cause === 'watch') await watcher('src/a.ts');
    await act(async () => finish());
    expect(container.querySelector(reviewTrigger)?.getAttribute('aria-pressed')).toBe('false');
    expect(document.activeElement).toBe(button);
    expect(input.value).toBe('Independent prompt');
    expect(review()?.textContent).toContain('Keep quoted text');
    expect(container.textContent).not.toContain('private command output');
    expectNoSubmissions();
  });

  const sourcePath = 'src/quoted.ts';
  async function stageSource(busy = false) {
    await mountReader(false, false, busy);
    await open(sourcePath);
    await comment('Original comment');
    await commentAction('Add to chat', notes()[0]);
    expect(review()).toBeNull();
    return typeDraft('Keep this draft.');
  }

  async function watcher(path = sourcePath, workspace = '/work/demo') {
    await act(async () => bridge.fileChange!({ payload: {
      workspace, paths: [{ path, kind: 'changed' }], count: 1, truncated: false, seq: 1,
    } }));
  }

  const showFile = '[aria-label="Show in File"]';
  const fileComments = '.file-comments-toggle';
  const firstComment = '.file-comment-row';
  async function mountWithFileComments() {
    const saved = {
      workspace: '/work/demo', path: sourcePath, session: owner.id, first: 2, last: 3, body: 'Saved local note',
      fingerprint: await sourceFingerprint(text(sourcePath)), id: '1'.repeat(32),
    };
    const rows = [
      saved,
      { ...saved, id: '2'.repeat(32), path: 'src/雪 notes.ts', body: 'Second file' },
      { ...saved, id: '3'.repeat(32), session: worker.id, body: 'Other session' },
      { ...saved, id: '4'.repeat(32), workspace: '/other/demo', body: 'Other workspace' },
    ];
    localStorage.setItem(SOURCE_COMMENTS_KEY, JSON.stringify({ version: 2, comments: rows }));
    await mountReader();
    expect(container.querySelector(fileComments)?.textContent).toBe('File comments (2)');
    expect(container.querySelector(firstComment)).toBeNull();
    await click(fileComments);
    expect(document.activeElement).toBe(container.querySelector('.file-comments-filter input'));
    const labels = Array.from(container.querySelectorAll('.file-comment-excerpt'), row => row.textContent);
    expect(labels).toEqual(['Saved local note', 'Second file']);
    expect(read).not.toHaveBeenCalled();
    return rows;
  }

  it('shows a saved cross-file comment only after a verified click, including a cold reader', async () => {
    const saved = await mountWithFileComments();
    const row = container.querySelectorAll<HTMLButtonElement>(firstComment)[1]!;
    const path = saved[1]!.path;
    read.mockResolvedValueOnce(text(path));
    await act(async () => row.click());
    await act(async () => { await vi.dynamicImportSettled(); });
    await commentsReady();
    expect(read).toHaveBeenCalledExactlyOnceWith(path);
    expect(bridge.invoke).toHaveBeenCalledWith('read_workspace_file', { path, viewerWorkspace: '/work/demo' });
    expect(notes()).toHaveLength(1);
    expect(document.activeElement).toBe(notes()[0].querySelector('.source-comment-location'));
    expect(container.querySelectorAll('[data-jump-range]')).toHaveLength(2);
    const frames: FrameRequestCallback[] = [];
    const frame = vi.spyOn(window, 'requestAnimationFrame').mockImplementation(callback => frames.push(callback));
    try {
      await esc();
      await act(async () => { for (const callback of frames.splice(0)) callback(performance.now()); });
      expect(document.activeElement).toBe(row);
    } finally {
      frame.mockRestore();
    }
    expect(container.querySelector('.composer-quote')).toBeNull();
    expect(loadSourceComments()).toEqual(saved);
    expectNoSubmissions();
  });

  it('navigates an owned draft note without ever storing or staging it', async () => {
    await mountReader(false, true);
    await open(sourcePath);
    await comment('Local to the draft');
    await esc();
    expect(container.querySelector(fileComments)?.textContent).toBe('Draft file comments (1)');
    await click(fileComments);
    read.mockResolvedValueOnce(text(sourcePath));
    await click(firstComment);
    await commentsReady();
    expect(notes()).toHaveLength(1);
    expect(notes()[0].textContent).toContain('Local to the draft');
    expect(JSON.stringify(localStorage)).not.toContain('Local to the draft');
    expect(container.querySelector('.composer-quote')).toBeNull();
    expectNoSubmissions();
  });

  it.each(['removed', 'corrupt', 'changed'])('does not read on a stale %s comment activation', async cause => {
    const original = await mountWithFileComments();
    if (cause === 'removed') localStorage.removeItem(SOURCE_COMMENTS_KEY);
    else localStorage.setItem(SOURCE_COMMENTS_KEY, cause === 'corrupt' ? '{' :
      JSON.stringify([{ ...original[0], body: 'Different note' }]));
    await click(firstComment);
    expect(read).not.toHaveBeenCalled();
    expect(active()).toBeNull();
    expectNoSubmissions();
  });

  it.each(['storage', 'watcher', 'source', 'permission', 'focus', 'timeout', 'rejection'])(
    'retires a pending comment list jump on %s without affecting the draft', async cause => {
      await mountWithFileComments();
      const button = container.querySelector<HTMLButtonElement>(firstComment)!;
      const input = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
      const before = input.value;
      let finish!: () => void;
      read.mockImplementationOnce(async () => {
        await new Promise<void>(resolve => { finish = resolve; });
        if (cause === 'rejection') throw new Error('PRIVATE native error');
        return cause === 'source' ? text(sourcePath, 'FIRST\nprivate text\nlast') : text(sourcePath);
      });
      await click(firstComment);
      await act(async () => { await vi.dynamicImportSettled(); });
      expect(finish).toBeTypeOf('function');
      expect(active()).toBeNull();
      if (cause === 'storage') localStorage.removeItem(SOURCE_COMMENTS_KEY);
      if (cause === 'watcher') await watcher();
      if (cause === 'permission') {
        const request = { id: 'hold', session_id: owner.id, action: 'read' as const, target: 'file' };
        await act(async () => bridge.agentEvent?.({ payload: { type: 'permission_requested', request } }));
        expect(container.querySelector(firstComment)).toBeNull();
      }
      if (cause === 'focus') await act(async () => { input.focus(); button.focus(); });
      if (cause === 'timeout') await act(async () => { await vi.advanceTimersByTimeAsync(5001); });
      await act(async () => { finish(); });
      await act(async () => { await Promise.all(fingerprints.mock.results.map(result => result.value)); });
      expect(read).toHaveBeenCalledOnce();
      expect(active()).toBeNull();
      expect(input.value).toBe(before);
      expect(container.textContent).not.toContain('PRIVATE native error');
      expect(container.querySelector('.composer-quote')).toBeNull();
      expectNoSubmissions();
    });

  it('opens the exact File quote and focuses its line control once without arming a second quote', async () => {
    await mountReader();
    const path = 'src/a.md';
    await open(path);
    await commentAction('Source');
    await comment('Other comment', 1);
    await comment('Chosen comment', 2, 3);
    await commentAction('Add to chat', notes()[1]);
    const input = await typeDraft('Protected draft');
    const snapshot = text(path);
    read.mockResolvedValueOnce(snapshot);
    expect(read).toHaveBeenCalledOnce();
    await click(showFile);
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'read_workspace_file')).toEqual([
      ['read_workspace_file', { path, viewerWorkspace: '/work/demo' }],
      ['read_workspace_file', { path, viewerWorkspace: '/work/demo' }],
    ]);
    await commentsReady();
    expect(read).toHaveBeenCalledTimes(2);
    expect(notes()).toHaveLength(2);
    const location = notes()[1].querySelector('.source-comment-location')!;
    expect(document.activeElement).toBe(location);
    expect(location.textContent).toBe('Lines 2–3');
    expect((await key('Enter', { ctrlKey: false, repeat: true }, location)).defaultPrevented).toBe(true);
    expect((await key(' ', { ctrlKey: false, repeat: true }, location)).defaultPrevented).toBe(true);
    expect(document.getElementById(location.getAttribute('aria-describedby')!)?.textContent).toBe('Chosen comment');
    expect(container.querySelector('[data-jump]')?.getAttribute('data-line')).toBe('2');
    expect(container.querySelectorAll('[data-jump-range]')).toHaveLength(2);
    expect(container.querySelectorAll('.file-viewer-line[data-selected]')).toHaveLength(0);
    expect(commentEditor()).toBeNull();
    expect(container.querySelector('[data-source-reveal]')).toBeNull();
    await commentAction('Comments (2)');
    read.mockResolvedValueOnce(snapshot);
    await click('[data-refresh-file]');
    await commentsReady();
    expect(notes()).toHaveLength(0);
    expect(document.activeElement).not.toBe(location);
    await esc();
    expect(input.value).toBe('Protected draft');
    expect(container.querySelectorAll('.composer-quote')).toHaveLength(1);
    expectNoSubmissions();
  });

  it.each(['source', 'owner', 'binary', 'failure', 'moved', 'storage', 'deleted', 'watcher', 'edit', 'focus', 'timeout'])(
    'abandons a delayed File quote jump when evidence or intent changes (%s)', async cause => {
      const input = await stageSource();
      const before = loadSourceComments()[0];
      const anchor = container.querySelector<HTMLButtonElement>(showFile)!;
      const original = text(sourcePath);
      let finish!: () => void;
      read.mockImplementationOnce(async () => {
        await new Promise<void>(resolve => { finish = resolve; });
        if (cause === 'failure') throw new Error('PRIVATE host detail');
        if (cause === 'source') return text(sourcePath, 'FIRST\nprivate text\nlast');
        if (cause === 'owner') return text('src/different.ts');
        if (cause === 'binary') return { ...original, binary: true };
        return original;
      });
      await click(showFile);
      expect(finish).toBeTypeOf('function');
      expect(active()).toBeNull();
      if (cause === 'moved' || cause === 'deleted' || cause === 'storage') {
        const record = cause === 'storage' ? '{' : JSON.stringify({
          version: 2, comments: cause === 'moved' ? [{ ...before, first: 1 }] : [],
        });
        // Recheck even without receiving a storage event.
        localStorage.setItem(SOURCE_COMMENTS_KEY, record);
      }
      if (cause === 'watcher') await watcher();
      if (cause === 'edit') {
        await typeDraft('New draft');
        await typeDraft('Keep this draft.');
      }
      if (cause === 'focus') await act(async () => { input.focus(); anchor.focus(); });
      if (cause === 'timeout') await act(async () => { await vi.advanceTimersByTimeAsync(5001); });
      await act(async () => { finish(); });
      await act(async () => { await Promise.all(fingerprints.mock.results.map(result => result.value)); });
      expect(active()).toBeNull();
      expect(read).toHaveBeenCalledTimes(2);
      expect(input.value).toBe('Keep this draft.');
      expect(container.textContent).not.toContain('PRIVATE host detail');
      expect(container.querySelector('.composer-quote-text')?.textContent).toContain('Original comment');
      if (['edit', 'focus', 'timeout'].includes(cause)) expect(review()).toBeNull();
      else expect(review()?.textContent).toContain('Keep quoted text');
      expectNoSubmissions();
    });

  it('keeps the source closed when the staged File comment was deleted before the explicit click', async () => {
    await stageSource();
    localStorage.removeItem(SOURCE_COMMENTS_KEY);
    await click(showFile);
    expect(read).toHaveBeenCalledOnce();
    expect(review()?.textContent).toContain('could not be verified');
    expect(container.querySelector(showFile)).toBeNull();
    expect(active()).toBeNull();
    expectNoSubmissions();
  });

  it('re-verifies unmodified text after a watcher event and clears only that warning', async () => {
    const input = await stageSource();
    await watcher();
    expect(review()).not.toBeNull();
    read.mockResolvedValueOnce(text(sourcePath));
    await click(showFile);
    await commentsReady();
    expect(notes()).toHaveLength(1);
    await esc();
    expect(review()).toBeNull();
    expect(input.value).toBe('Keep this draft.');
    expectNoSubmissions();
  });

  it('invalidates only the matching File quote without reading a closed file, and consumes Keep on failure', async () => {
    const input = await stageSource();
    await watcher('src/unrelated.ts');
    await watcher(sourcePath, '/work/different');
    expect(review()).toBeNull();
    await watcher();
    expect(review()?.textContent).toContain('file may have changed');
    await enterDraft();
    expectNoSubmissions();
    await commentAction('Keep quoted text');
    await watcher();
    expect(review()?.textContent).toContain('Keep quoted text');
    await enterDraft();
    expectNoSubmissions();
    await commentAction('Keep quoted text');
    expect(review()?.textContent).toContain('Quoted text kept');
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (command, args) => {
      if (command === 'send_prompt') throw new Error('Synthetic rejection');
      return host(command, args);
    });
    await enterDraft();
    const sends = () => bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'send_prompt');
    expect(sends()).toEqual([['send_prompt', {
      displayTarget, prompt: 'Quoted context:\n> [File comment · src/quoted.ts:2] private text\n> Comment: Original comment\n\nKeep this draft.',
    }]]);
    expect(input.value).toBe('Keep this draft.');
    expect(review()?.textContent).toContain('Keep quoted text');
    await enterDraft();
    expect(sends()).toHaveLength(1);
    expect(read).toHaveBeenCalledOnce();
  });

  it('restores a deleted source on exact Undo but keeps the frozen text when the original is edited', async () => {
    const input = await stageSource();
    await open(sourcePath);
    await commentsReady();
    await commentAction('Comments (1)');
    await commentAction('Delete', notes()[0]);
    expect(review()?.textContent).toContain('deleted');
    await commentAction('Undo delete');
    expect(review()).toBeNull();
    await commentAction('Edit', notes()[0]);
    await writeComment('Newer private comment');
    await commentAction('Save comment');
    await esc();
    expect(review()?.textContent).toContain('original file comment changed');
    const staged = container.querySelector('.composer-quote')!;
    expect(staged.textContent).toContain('Original comment');
    expect(staged.textContent).not.toContain('Newer private comment');
    await enterDraft(true);
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    await click('.composer-quote-remove');
    expect(review()).toBeNull();
    expect(input.value).toBe('Keep this draft.');
    expect(loadSourceComments()[0].body).toBe('Newer private comment');
    expectNoSubmissions();
  });

  it('observes already displayed source changes even without a watcher or another file read', async () => {
    const input = await stageSource();
    await open(sourcePath);
    await commentsReady();
    expect(review()).toBeNull();
    read.mockResolvedValueOnce(text(sourcePath, 'changed outside selection\nprivate text\nlast'));
    await click('[data-refresh-file]');
    await commentsReady();
    await esc();
    expect(review()?.textContent).toContain('file may have changed');
    await enterDraft();
    expect(input.value).toBe('Keep this draft.');
    expectNoSubmissions();
    expect(read).toHaveBeenCalledTimes(3);
  });

  it.each(['send', 'queue', 'steer'])('rechecks a kept File quote during %s command expansion', async method => {
    const prompt = {
      connection: 'first-client', name: 'review', server: 'peer.one', command: 'peer_one:review',
      title: null, hint: null, description: 'Review',
      arguments: [{ name: 'topic', required: true, description: null }],
    };
    bridge.prompts = [prompt];
    const input = await stageSource(method !== 'send');
    await watcher();
    await typeDraft('/peer_one:review topic');
    const host = bridge.invoke.getMockImplementation()!;
    let finish!: () => void;
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name !== 'invoke_mcp_prompt') return host(name, args);
      await new Promise<void>(resolve => { finish = resolve; });
      return { server: prompt.server, name: prompt.name, text: 'Expansion', truncated: false };
    });
    await enterDraft(method === 'queue');
    expect(finish).toBeUndefined();
    await commentAction('Keep quoted text');
    await enterDraft(method === 'queue');
    expect(finish).toBeTypeOf('function');
    const [original] = loadSourceComments();
    // No storage event has reached this window yet. Check at dispatch.
    localStorage.setItem(SOURCE_COMMENTS_KEY, JSON.stringify({ version: 2, comments: [{ ...original, first: 1 }] }));
    await act(async () => finish());
    expect(review()?.textContent).toContain('could not be verified');
    expect(review()?.textContent).toContain('Keep quoted text');
    expect(input.value).toBe('/peer_one:review topic');
    expect(read).toHaveBeenCalledOnce();
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    expectNoSubmissions();
  });

  const undoDiscard = () => Array.from(container.querySelectorAll<HTMLButtonElement>('.source-comments button'))
    .find(button => button.textContent?.trim() === 'Undo discard');

  it.each(['Cancel', 'Escape'])('recovers a discarded range comment only on request after %s', async dismissal => {
    await mountReader(false, dismissal === 'Cancel');
    await open('src/a.ts');
    await commentsReady();
    await click('[aria-label="Select line 3"]');
    await act(async () => {
      container.querySelector('[aria-label="Select line 2"]')!.dispatchEvent(
        new MouseEvent('click', { bubbles: true, shiftKey: true }));
    });
    await commentAction('Comment');
    const body = 'Check the parser 🧭\n  and this range  ';
    await writeComment(body);
    const field = commentEditor()!;
    field.setSelectionRange(3, 20, 'backward');
    if (dismissal === 'Escape') await key('Escape', { ctrlKey: false }, field);
    else await commentAction('Cancel');
    expect(commentEditor()).toBeNull();
    expect(document.activeElement).toBe(container.querySelector('[data-source-focus="new"]'));
    expect(container.textContent).not.toContain('Check the parser');
    expect(notes()).toHaveLength(0);
    await click('[aria-label="Select line 1"]');
    await commentAction('Undo discard');
    const restored = commentEditor()!;
    expect(document.activeElement).toBe(restored);
    expect(restored.value).toBe(body);
    expect([restored.selectionStart, restored.selectionEnd, restored.selectionDirection]).toEqual([3, 20, 'backward']);
    expect(container.querySelector('.source-comment-label')?.textContent).toContain('lines 2–3');
    expect(Array.from(container.querySelectorAll<HTMLElement>('.file-viewer-line[data-selected]'),
      row => row.dataset.line)).toEqual(['2', '3']);
    expect(undoDiscard()).toBeUndefined();
    expect(loadSourceComments()).toEqual([]);
    expect(container.querySelector('.composer-quote')).toBeNull();
    expect(read).toHaveBeenCalledOnce();
    await commentAction('Save comment');
    expect(notes()).toHaveLength(1);
    expect(undoDiscard()).toBeUndefined();
    expectNoSubmissions();
  });

  it('recovers a moved edit with its original id and keeps Undo delete independent', async () => {
    await mountReader();
    await open('src/a.ts');
    await comment('First', 1);
    await comment('Second', 2);
    const [first, second] = loadSourceComments();
    await commentAction('Delete', notes()[0]);
    await commentAction('Edit', notes()[0]);
    await click('[aria-label="Select line 3"]');
    await commentAction('Use line 3');
    await writeComment('Revised');
    commentEditor()!.setSelectionRange(4, 4);
    await commentAction('Cancel');
    expect(loadSourceComments()).toEqual([second]);
    expect(document.activeElement).toBe(notes()[0].querySelector('[data-source-focus]'));
    await commentAction('Undo delete');
    expect(loadSourceComments()).toEqual([first, second]);
    await commentAction('Undo discard');
    expect(commentEditor()?.value).toBe('Revised');
    expect(commentEditor()?.selectionStart).toBe(4);
    expect(container.querySelector('.source-comment-label')?.textContent).toContain('Edit comment on line 3');
    expect(loadSourceComments()).toEqual([first, second]);
    await commentAction('Save comment');
    expect(loadSourceComments()).toEqual([first, { ...second, body: 'Revised', first: 3, last: 3 }]);
    expectNoSubmissions();
  });

  it('skips blank or unchanged canceled comments and forgets discarded text across file tabs', async () => {
    await mountReader();
    await open('src/a.ts');
    await comment('Keep this');
    await commentAction('Edit', notes()[0]);
    await commentAction('Cancel');
    expect(undoDiscard()).toBeUndefined();
    await commentAction('Comment');
    await writeComment('  \n ');
    await commentAction('Cancel');
    expect(undoDiscard()).toBeUndefined();
    await commentAction('Comment');
    await writeComment('Private draft');
    await commentAction('Cancel');
    const old = undoDiscard()!;
    expect(old).toBeTruthy();
    await open('src/b.ts');
    expect(old.isConnected).toBe(false);
    await act(async () => old.click());
    await open('src/a.ts');
    await commentsReady();
    await commentAction('Comments (1)');
    expect(undoDiscard()).toBeUndefined();
    expect(commentEditor()).toBeNull();
    expect(loadSourceComments().map(note => note.body)).toEqual(['Keep this']);
    expectNoSubmissions();
  });

  it.each(['revision', 'other window'])('rejects a discarded edit after a change to its %s', async reason => {
    await mountReader();
    const path = 'src/a.ts';
    await open(path);
    await comment('Original');
    const [before] = loadSourceComments();
    await commentAction('Edit', notes()[0]);
    await writeComment('Private draft');
    await commentAction('Cancel');
    const old = undoDiscard()!;
    expect(old).toBeTruthy();
    if (reason === 'revision') {
      read.mockResolvedValueOnce(text(path, 'changed\nprivate text\nlast'));
      await click('[data-refresh-file]');
      await commentsReady();
    } else {
      const newValue = JSON.stringify({ version: 2, comments: [{ ...before, body: 'Other edit' }] });
      await act(async () => {
        localStorage.setItem(SOURCE_COMMENTS_KEY, newValue);
        window.dispatchEvent(new StorageEvent('storage', { key: SOURCE_COMMENTS_KEY, newValue }));
      });
    }
    expect(old.isConnected).toBe(false);
    await act(async () => old.click());
    expect(commentEditor()).toBeNull();
    expect(undoDiscard()).toBeUndefined();
    expect(loadSourceComments()[0].body).toBe(reason === 'revision' ? 'Original' : 'Other edit');
    expectNoSubmissions();
  });

  it('keeps the old anchor through delete and undo across refresh, then permits explicit reattachment', async () => {
    await mountReader();
    const path = 'src/a.ts';
    await open(path);
    await comment('Review this');
    const [before] = loadSourceComments();
    await commentAction('Delete', notes()[0]);
    expect(loadSourceComments()).toEqual([]);
    read.mockResolvedValueOnce(text(path, 'first\nchanged text\nlast'));
    await click('[data-refresh-file]');
    await commentsReady();
    await commentAction('Undo delete');
    expect(loadSourceComments()).toEqual([before]);
    expect(notes()[0].textContent).toContain('File changed');
    expect(notes()[0].querySelector('button')?.disabled).toBe(true);
    expect(container.querySelector('[data-source-comments]')).toBeNull();
    expect(container.querySelector('.file-viewer-line[data-selected]')).toBeNull();
    await commentAction('Edit', notes()[0]);
    const save = () => container.querySelector<HTMLButtonElement>('[data-source-editor] .button-primary')!;
    expect(save().disabled).toBe(true);
    await click('[aria-label="Select line 3"]');
    expect(save().disabled).toBe(true);
    await commentAction('Use line 3');
    await commentAction('Save comment');
    const [after] = loadSourceComments();
    expect(after).toMatchObject({ first: 3, last: 3, body: before.body, id: before.id });
    expect(after.fingerprint).not.toBe(before.fingerprint);
    await commentAction('Add to chat', notes()[0]);
    expect(container.querySelector('.composer-quote')?.textContent).toContain('src/a.ts:3');
    expect(container.querySelector('.composer-quote')?.textContent).not.toContain('changed text');
    expectNoSubmissions();
  });

  it('preserves an edit during refresh and handles IME, selection shortcuts and Escape inside the viewer', async () => {
    await mountReader();
    const path = 'src/a.ts';
    await open(path);
    await comment('Original');
    await commentAction('Edit', notes()[0]);
    await writeComment('Unsent edit');
    const field = commentEditor()!;
    for (const init of [{ isComposing: true }, { shiftKey: true }, { repeat: true }]) {
      await key('Enter', { ctrlKey: false, ...init }, field);
      expect(commentEditor()).toBe(field);
    }
    await key('L', { code: 'KeyL', shiftKey: true }, field);
    expect(container.querySelector('.composer-quote')).toBeNull();
    read.mockResolvedValueOnce(text(path, 'new text'));
    await click('[data-refresh-file]');
    await commentsReady();
    expect(field.value).toBe('Unsent edit');
    expect(container.textContent).toContain('Select the current lines');
    await key('Escape', { ctrlKey: false }, field);
    expect(commentEditor()).toBeNull();
    expect(active()).not.toBeNull();
    expect(loadSourceComments()[0].body).toBe('Original');
    await esc();
    expect(active()).toBeNull();
    expectNoSubmissions();
  });

  it('keeps a source edit pinned across simultaneous storage events, including deletion and reattachment', async () => {
    await mountReader();
    await open('src/a.ts');
    await comment('Original');
    const [before] = loadSourceComments();
    const remote = { ...before, first: 3, last: 3, body: 'Changed in the other window' };
    const other = { ...before, workspace: '/work/other', id: '1'.repeat(32), body: 'Other project' };
    const change = async (comments: typeof before[]) => {
      await act(async () => {
        const newValue = JSON.stringify({ version: 2, comments });
        localStorage.setItem(SOURCE_COMMENTS_KEY, newValue);
        window.dispatchEvent(new StorageEvent('storage', { key: SOURCE_COMMENTS_KEY, newValue }));
      });
    };
    await commentAction('Edit', notes()[0]);
    const field = commentEditor();
    await writeComment('Keep my draft');
    await change([remote, other]);
    expect(commentEditor()).toBe(field);
    await click('[aria-label="Select line 1"]');
    await commentAction('Use line 1');
    await commentAction('Save comment');
    expect(field?.value).toBe('Keep my draft');
    expect(commentEditor()).toBe(field);
    expect(container.querySelector('.source-comment-error')?.textContent).toContain('another window');
    expect(loadSourceComments()).toEqual([remote, other]);
    await commentAction('Cancel');
    expect(notes()).toHaveLength(1);
    expect(notes()[0].textContent).toContain(remote.body);
    await commentAction('Edit', notes()[0]);
    await writeComment('Keep the second draft too');
    await change([other]);
    await key('Enter', { ctrlKey: false }, commentEditor()!);
    expect(commentEditor()?.value).toBe('Keep the second draft too');
    expect(loadSourceComments()).toEqual([other]);
    await commentAction('Cancel');
    expect(notes()).toHaveLength(0);
    expectNoSubmissions();
  });

  it('checks storage again before saving, preserves unreadable data and keeps the editor after quota failures', async () => {
    await mountReader();
    await open('src/a.ts');
    await comment('First');
    const [before] = loadSourceComments();
    const elsewhere = { ...before, session: worker.id, body: 'Elsewhere', id: '2'.repeat(32) };
    await commentAction('Edit', notes()[0]);
    await writeComment('Local edit');
    const field = commentEditor();
    for (const raw of ['{', JSON.stringify({ version: 7, comments: [before] })]) {
      localStorage.setItem(SOURCE_COMMENTS_KEY, raw);
      await commentAction('Save comment');
      expect(localStorage.getItem(SOURCE_COMMENTS_KEY)).toBe(raw);
      expect(commentEditor()).toBe(field);
      expect(field?.value).toBe('Local edit');
      expect(container.querySelector('.source-comment-error')?.textContent).toContain('incompatible');
    }
    localStorage.setItem(SOURCE_COMMENTS_KEY, JSON.stringify({ version: 2, comments: [before, elsewhere] }));
    const original = Storage.prototype.setItem;
    const spy = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, name, value) {
      if (name === SOURCE_COMMENTS_KEY) throw new DOMException('full', 'QuotaExceededError');
      return original.call(this, name, value);
    });
    await commentAction('Save comment');
    expect(commentEditor()).toBe(field);
    expect(field?.value).toBe('Local edit');
    expect(container.querySelector('.source-comment-error')?.textContent).toContain('storage');
    expect(loadSourceComments()).toEqual([before, elsewhere]);
    spy.mockRestore();
    await commentAction('Save comment');
    expect(commentEditor()).toBeNull();
    expect(loadSourceComments()).toEqual([{ ...before, body: 'Local edit' }, elsewhere]);
    expect(notes()).toHaveLength(1);
    expectNoSubmissions();
  });

  it('restores only this chat and exact workspace on reload and discards stale undo controls after file changes', async () => {
    const path = 'src/a.ts';
    await mountReader();
    await open(path);
    await comment('Keep this');
    const [first] = loadSourceComments();
    await act(async () => root.render(null));
    expect(saveSourceComments([first, { ...first, id: '9'.repeat(32), workspace: '/other/demo', body: 'Other project' },
      { ...first, id: '8'.repeat(32), session: worker.id, body: 'Other chat' }])).toBe(true);
    // Remount without seeding the pending queue a second time.
    await act(async () => root.render(createElement(App)));
    await open(path);
    await commentsReady();
    await commentAction('Comments (1)');
    expect(notes()).toHaveLength(1);
    expect(notes()[0].textContent).toContain('Keep this');
    expect(container.textContent).not.toContain('Other project');
    expect(container.textContent).not.toContain('Other chat');
    await commentAction('Delete', notes()[0]);
    const old = container.querySelector<HTMLElement>('[data-source-focus="undo"]')!;
    await open('src/another.ts');
    expect(old.isConnected).toBe(false);
    await act(async () => old.click());
    expect(loadSourceComments().map((note) => note.body)).toEqual(['Other project', 'Other chat']);
    expectNoSubmissions();
  });

  it.each(['verified', 'other-workspace', 'existing', 'same-generation', 'changed-generation'])('adopts in-memory draft comments only for the verified first send (%s)', async (kind) => {
    await mountReader(false, true);
    await open('src/a.ts');
    await comment('Draft note');
    expect(localStorage.getItem(SOURCE_COMMENTS_KEY)).toBeNull();
    await esc();
    expectNoSubmissions();
    const fresh = '10000000-1000-4000-8000-100000000003';
    let finish!: (value: { session_id: string; created_workspace: string; created_session_at?: number }) => void;
    const pending = new Promise((resolve) => { finish = resolve; });
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name, args) => name === 'send_prompt' ? pending : host(name, args));
    await typeDraft('Start');
    await enterDraft();
    await act(async () => bridge.agentEvent?.({ payload: {
      type: 'session_created', session_id: fresh, parent_id: null, title: 'New', mode: 'build',
      model_id: 'test', workspace_path: '/work/demo', created_at: 10,
    } }));
    expect(localStorage.getItem(SOURCE_COMMENTS_KEY)).toBeNull();
    await act(async () => finish({
      session_id: kind === 'existing' ? owner.id : fresh,
      created_workspace: kind === 'other-workspace' ? '/other/demo' : '/work/demo',
      ...(kind === 'same-generation' ? { created_session_at: 10 } : {}),
      ...(kind === 'changed-generation' ? { created_session_at: 11 } : {}),
    }));
    if (kind === 'verified' || kind === 'same-generation') {
      expect(loadSourceComments()).toMatchObject([{ session: fresh, workspace: '/work/demo', body: 'Draft note' }]);
    } else {
      expect(localStorage.getItem(SOURCE_COMMENTS_KEY)).toBeNull();
    }
    expect(bridge.invoke.mock.calls.filter(([name]) => name === 'send_prompt')).toEqual([['send_prompt', { prompt: 'Start', displayTarget: { kind: 'draft', workspace: '/work/demo' } }]]);
  });

  async function openMarkdown(asWorker = false) {
    const path = 'src/readme.md';
    await mountReader(asWorker);
    await picker(path);
    read.mockResolvedValueOnce(text(path, '**Selected** [visible words](https://hidden.example/token) only.'));
    await click('.quick-open-row[data-path="' + path + '"]');
    const prose = container.querySelector('[data-markdown-preview] p')!;
    const range = document.createRange();
    range.selectNodeContents(prose);
    act(() => {
      const selection = document.getSelection()!;
      selection.removeAllRanges();
      selection.addRange(range);
      document.dispatchEvent(new Event('selectionchange'));
    });
  }

  it('adds rendered file prose to the current chat without submitting, replacing text or storing a hidden link', async () => {
    await openMarkdown();
    expect(container.querySelector<HTMLButtonElement>('[data-markdown-quote] button')!.disabled).toBe(false);
    await key('L', { shiftKey: true, code: 'KeyL' });
    expect(container.querySelector('.file-viewer-panel')).toBeNull();
    const card = container.querySelector('.composer-quote[data-quote-role="file"]');
    expect(card?.textContent).toContain('src/readme.md · Preview');
    expect(card?.textContent).toContain('Selected visible words only.');
    expect(card?.textContent).not.toContain('hidden.example');
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')!.value).toBe('My parent draft');
    expect(JSON.stringify(localStorage)).not.toMatch(/Selected visible words|hidden\.example/);
    expectNoSubmissions();
  });

  it('retires the preview selection during a nested file picker', async () => {
    await openMarkdown();
    await picker('src/other.md');
    await key('L', { shiftKey: true, code: 'KeyL' });
    expect(container.querySelector('.quick-open-input')).not.toBeNull();
    await esc();
    expect(container.querySelector<HTMLButtonElement>('[data-markdown-quote] button')!.disabled).toBe(true);
    await key('L', { shiftKey: true, code: 'KeyL' });
    expect(container.querySelector('.composer-quote')).toBeNull();
    expect(container.querySelector('.file-viewer-panel')).not.toBeNull();
    expectNoSubmissions();
  });

  it('keeps rendered file previews read-only in worker chats', async () => {
    await openMarkdown(true);
    expect(container.querySelector('[data-markdown-quote]')).toBeNull();
    await key('L', { shiftKey: true, code: 'KeyL' });
    expect(container.querySelector('.file-viewer-panel')).not.toBeNull();
    expect(container.querySelector('.composer-quote')).toBeNull();
    expectNoSubmissions();
  });

  it('jumps to source, preserves a nested picker and restores position while cycling, moving and reopening files', async () => {
    await mountReader();
    await open('src/README.md', ':2');
    expect(document.activeElement?.getAttribute('aria-label')).toBe('Select line 2');
    expect(container.querySelector('.file-context-bar button')?.hasAttribute('disabled')).toBe(true);
    const scroll = container.querySelector<HTMLElement>('.file-viewer-code-wrap')!;
    scroll.scrollTop = 88;
    scroll.scrollLeft = 12;
    await picker('src/second.ts');
    expect(container.querySelector('.file-viewer-layer')?.hasAttribute('inert')).toBe(true);
    await esc();
    expect(container.querySelector('.quick-open-panel')).toBeNull();
    expect(tabs()).toEqual(['src/README.md']);
    await open('src/second.ts');
    expect(active().getAttribute('aria-label')).toBe('src/second.ts');
    expect(document.activeElement).toBe(active());
    read.mockResolvedValueOnce(text('src/README.md', 'updated'));
    await key('[', { code: 'BracketLeft', shiftKey: true });
    expect(active().getAttribute('aria-label')).toBe('src/README.md');
    expect(container.querySelector('.file-viewer-text')?.textContent).toBe('updated');
    const restored = container.querySelector<HTMLElement>('.file-viewer-code-wrap')!;
    expect([restored.scrollTop, restored.scrollLeft]).toEqual([88, 12]);
    await key('ArrowRight', { ctrlKey: false, altKey: true }, active());
    expect(tabs()).toEqual(['src/second.ts', 'src/README.md']);
    read.mockResolvedValueOnce(text('src/second.ts'));
    await key('w');
    expect(tabs()).toEqual(['src/second.ts']);
    read.mockResolvedValueOnce(text('src/README.md'));
    await key('t', { shiftKey: true });
    expect(tabs()).toEqual(['src/second.ts', 'src/README.md']);
    expect(active().getAttribute('aria-label')).toBe('src/README.md');
    await esc();
    expect(tabs()).toEqual([]);
    expect(localStorage.getItem(FILE_TABS_KEY)).not.toContain('private text');
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'new_session')).toBe(false);
    expectNoSubmissions();
  });

  it('reopens the last closed file through Quick Open and refuses a stale read after switching or closing', async () => {
    await mountReader();
    await open('src/a.ts');
    await picker('src/b.ts');
    let finish!: (file: ReturnType<typeof text>) => void;
    read.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    await click('.quick-open-row[data-path="src/b.ts"]');
    expect(active().getAttribute('aria-label')).toBe('src/b.ts');
    read.mockResolvedValueOnce(text('src/a.ts', 'fresh'));
    await click('.file-tabs [aria-label="src/a.ts"]');
    await act(async () => finish(text('src/b.ts', 'late')));
    expect(container.querySelector('.file-viewer-text')?.textContent).toBe('fresh');
    await click('[aria-label="Close file src/b.ts"]');
    expect(tabs()).toEqual(['src/a.ts']);
    await key('w');
    expect(container.querySelector('.file-viewer-layer')).toBeNull();
    await picker('src/b.ts');
    read.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    await click('[data-reopen-file]');
    expect(tabs()).toEqual(['src/a.ts']);
    await esc();
    await act(async () => finish(text('src/a.ts', 'late')));
    expect(container.querySelector('.file-viewer-layer')).toBeNull();
    expectNoSubmissions();
  });

  it('does not quote a selection through the picker or turn a truncated jump into a different line', async () => {
    await mountReader();
    await open('src/a.ts');
    await click('[aria-label="Select line 2"]');
    await picker('src/b.ts');
    await key('L', { code: 'KeyL', shiftKey: true });
    expect(container.querySelector('.composer-quote')).toBeNull();
    expect(container.querySelector('.quick-open-panel')).not.toBeNull();
    await esc();
    await key('w');
    await picker('src/b.ts');
    read.mockResolvedValueOnce(text('src/a.ts'));
    await key('T', { code: 'KeyT', shiftKey: true });
    expect(active().getAttribute('aria-label')).toBe('src/a.ts');
    await esc();
    await picker('src/b.ts');
    const input = container.querySelector<HTMLInputElement>('.quick-open-input')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'b.ts#L400');
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => vi.advanceTimersByTimeAsync(120));
    read.mockResolvedValueOnce({ ...text('src/b.ts'), size: 1_000_000, truncated: true });
    await key('Enter', { ctrlKey: false });
    expect(container.querySelector('.file-viewer-body')?.textContent).toContain('Line 400 is outside this preview');
    expect(container.querySelector('[data-jump]')).toBeNull();
    expect(container.querySelector('.file-context-bar button')?.hasAttribute('disabled')).toBe(true);
    expectNoSubmissions();
  });

  it('restores only paths across reload, uses the parent’s strip from a worker and retries a denied read', async () => {
    await mountReader(true);
    await open('src/app.ts', '#L2');
    expect(document.activeElement?.getAttribute('data-line')).toBe('2');
    expect(container.querySelector('.file-context-bar')).toBeNull();
    await esc();
    await click('.worker-transcript button');
    expect(container.querySelector('.worker-transcript')).toBeNull();
    expectNoSubmissions();
    await act(async () => root.render(null));
    bridge.invoke.mockClear();
    await act(async () => root.render(createElement(App)));
    await key('o');
    const recent = container.querySelector('.palette-file-row');
    expect(recent?.getAttribute('data-path')).toBe('src/app.ts');
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'read_workspace_file')).toBe(false);
    read.mockRejectedValueOnce('outside the workspace');
    await click('.palette-file-row');
    expect(container.querySelector('.file-viewer-message')?.textContent).toContain('outside the workspace');
    expect(container.querySelector('.file-viewer-text')).toBeNull();
    read.mockResolvedValueOnce(text('src/app.ts', 'now safe'));
    await click('.file-viewer-message .button');
    expect(container.querySelector('.file-viewer-text')?.textContent).toBe('now safe');
    expectNoSubmissions();
  });
});

describe('Desktop back and forward navigation', () => {
  const back = () => container.querySelector<HTMLButtonElement>('.session-navigation [aria-label="Go back"]')!;
  const forward = () => container.querySelector<HTMLButtonElement>('.session-navigation [aria-label="Go forward"]')!;
  const calls = () => bridge.invoke.mock.calls.filter(([command]) => command === 'open_session_anywhere');
  const storedTabs = () => JSON.parse(localStorage.getItem(PREFS_STORAGE_KEY)!).openTabs as { id: string }[];

  async function shortcut(key: string, shiftKey = false) {
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key, ctrlKey: true, shiftKey, code: key === '[' ? 'BracketLeft' : key === ']' ? 'BracketRight' : 'Semicolon',
        bubbles: true, cancelable: true,
      }));
    });
  }

  async function openParentWithFullStrip() {
    const tabs = [
      { id: 'owner', sessionId: owner.id },
      ...Array.from({ length: 7 }, (_, i) => ({ id: 'copy-' + i, sessionId: worker.id })),
    ];
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ openTabs: tabs, activeTabId: 'copy-3' }));
    await mount(false);
    expect(forward().disabled).toBe(true);
    await act(async () => container.querySelector<HTMLButtonElement>('.worker-transcript button')?.click());
    expect(back().disabled).toBe(false);
    expect(back().getAttribute('aria-keyshortcuts')).toBe('Control+[');
    expect(container.querySelector('[data-tab-id="owner"]')?.getAttribute('aria-selected')).toBe('true');
    expect(storedTabs().map((tab) => tab.id)).toEqual(tabs.map((tab) => tab.id));
  }

  it('travels only after load confirmation, preserving the exact duplicate tab, draft and full strip', async () => {
    await openParentWithFullStrip();
    const before = storedTabs().map((tab) => tab.id);
    let resolve!: (next: WorkspaceSnapshot) => void;
    bridge.invoke.mockImplementationOnce(() => new Promise<WorkspaceSnapshot>((done) => { resolve = done; }));
    await act(async () => back().click());
    expect(back().disabled).toBe(true);
    expect(forward().disabled).toBe(true);
    await shortcut('[');
    expect(calls()).toEqual([['open_session_anywhere', { sessionId: worker.id }]]);
    expect(container.querySelector('[data-tab-id="owner"]')?.getAttribute('aria-selected')).toBe('true');
    await act(async () => resolve(snapshot(worker, false)));
    expect(container.querySelector('[data-tab-id="copy-3"]')?.getAttribute('aria-selected')).toBe('true');
    expect(forward().disabled).toBe(false);
    bridge.invoke.mockResolvedValueOnce(snapshot(owner, false));
    await shortcut(']');
    expect(calls()[1]).toEqual(['open_session_anywhere', { sessionId: owner.id }]);
    expect(storedTabs().map((tab) => tab.id)).toEqual(before);
    expect(forward().disabled).toBe(true);
    expect(container.querySelector<HTMLTextAreaElement>('.composer-dock textarea')?.value).toBe('My parent draft');
    expectNoSubmissions();
  });

  it('preserves the cursor and tab recency after transient errors and forgets a deleted destination', async () => {
    await openParentWithFullStrip();
    const before = storedTabs();
    bridge.invoke.mockRejectedValueOnce('workspace unavailable');
    await shortcut('[');
    expect(storedTabs()).toEqual(before);
    expect(forward().disabled).toBe(true);
    bridge.invoke.mockRejectedValueOnce('session `' + worker.id + '` was not found');
    await shortcut('[');
    expect(calls()).toHaveLength(2);
    expect(storedTabs()).toEqual(before);
    await shortcut('[');
    expect(calls()).toHaveLength(2);
    // Home was behind the first visit. Forward returns to the current tab.
    await shortcut(']');
    expect(container.querySelector('[data-tab-id="owner"]')?.getAttribute('aria-selected')).toBe('true');
    expectNoSubmissions();
  });

  it('opens the provider page and returns to the same chat through Settings history', async () => {
    await mount(false, false, 'build');
    await shortcut(';', true);
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(container.querySelector('#settings-panel-providers')).not.toBeNull();
    await shortcut('[');
    expect(container.querySelector('.composer-input')).not.toBeNull();
    expect(forward().disabled).toBe(false);
    await shortcut(']');
    expect(container.querySelector('#settings-panel-providers')).not.toBeNull();
    expect(calls()).toEqual([]);
  });

  it('refreshes the visible MCP picker once per burst and ignores resource content notifications', async () => {
    await mount(false, false, 'build');
    const server = { name: 'Live', enabled: true, connected: true, tool_count: 2, auth: 'none' };
    bridge.invoke.mockResolvedValueOnce({ mcp_servers: [server] });
    await shortcut(';');
    const modal = container.querySelector('.mcp-picker')!;
    expect(modal.textContent).toContain('2 tools');
    const host = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockClear().mockImplementation(async (name: string, ...args: unknown[]) =>
      name === 'get_settings_overview' ? { mcp_servers: [{ ...server, tool_count: 4 }] } : host(name, ...args));
    const emit = (change: McpCatalogChangedEvent['change']) =>
      bridge.catalog!({ payload: { change, server: 'Live', generation: 1 } });
    vi.useFakeTimers();
    try {
      emit('resource_updated');
      emit('subscriptions');
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      expect(bridge.invoke).not.toHaveBeenCalled();
      emit('tools');
      emit('resources');
      emit('tools');
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      expect(bridge.invoke.mock.calls.map(([name]) => name)).toEqual(['get_settings_overview']);
      expect(modal.textContent).toContain('4 tools');
    } finally {
      vi.useRealTimers();
    }
  });

  it.each(['menu', 'prompts'])('keeps the newer prompt result when a stale %s read finishes last', async (stale) => {
    const prompt = {
      name: 'review', server: 'demo', connection: 'first-client', command: 'demo:review', title: null, hint: null,
      description: 'Review', arguments: [{ name: 'topic', required: true, description: null }],
    };
    bridge.prompts = [prompt];
    await mount(false, false, 'build');
    const host = bridge.invoke.getMockImplementation()!;
    let release!: (value: unknown) => void;
    const older = new Promise<unknown>((resolve) => { release = resolve; });
    const menu = { files: ['new-name.md'], commands: [], skills: [], mcp_prompts: [] };
    bridge.invoke.mockClear().mockImplementation(async (name: string, ...args: unknown[]) => {
      if (name === 'get_composer_menu') return stale === 'menu' ? older : menu;
      if (name === 'list_mcp_prompts') return stale === 'prompts' ? older : [];
      return host(name, ...args);
    });
    vi.useFakeTimers();
    try {
      const change = async () => {
        bridge.catalog!({ payload: { change: 'prompts', server: 'demo', generation: 42 } });
        await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      };
      vi.setSystemTime(Date.now() + 2000);
      if (stale === 'prompts') await change();
      await typeDraft('/dem');
      expect(bridge.invoke).toHaveBeenCalledWith('get_composer_menu');
      if (stale === 'menu') await change();
      expect(bridge.invoke).toHaveBeenCalledWith('list_mcp_prompts', { expectedWorkspace: '/work/demo' });
      await typeDraft('/demo:review topic');
      const title = () => container.querySelector('.composer-mcp-hint-title');
      expect(title()).toBeNull();
      await act(async () => { release(stale === 'menu' ? { ...menu, mcp_prompts: [prompt] } : [prompt]); });
      expect(title()).toBeNull();
      expectNoSubmissions();
    } finally {
      vi.useRealTimers();
    }
  });

  it('updates MCP prompt hints in place without rescanning files, sending, or losing input', async () => {
    const prompt = {
      name: 'review', server: 'demo', connection: 'first-client', command: 'demo:review', title: null, hint: null,
      description: 'Review', arguments: [{ name: 'topic', required: true, description: null }],
    };
    await mount(false, false, 'build');
    const input = await typeDraft('/demo:review topic');
    const title = () => container.querySelector('.composer-mcp-hint-title')?.textContent;
    expect(title()).toBeUndefined();
    input.setSelectionRange(3, 6);
    bridge.invoke.mockClear();
    vi.useFakeTimers();
    try {
      const burst = async () => {
        for (let generation = 0; generation < 8; generation += 1) {
          bridge.catalog!({ payload: { change: 'prompts', server: 'demo', generation } });
        }
        await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      };
      bridge.prompts = [prompt];
      await burst();
      expect(bridge.invoke.mock.calls).toEqual([['list_mcp_prompts', { expectedWorkspace: '/work/demo' }]]);
      expect(title()).toBe('demo/review');
      bridge.invoke.mockRejectedValueOnce('offline');
      await burst();
      expect(title()).toBe('demo/review');
      bridge.prompts = [];
      await burst();
      expect(title()).toBeUndefined();
      expect(bridge.invoke.mock.calls.map(([name]) => name)).toEqual(Array(3).fill('list_mcp_prompts'));
      expect(input.value).toBe('/demo:review topic');
      expect([input.selectionStart, input.selectionEnd]).toEqual([3, 6]);
      expectNoSubmissions();
    } finally {
      vi.useRealTimers();
    }
  });

  it('offers only explicit toggles with no command details and updates the live MCP menu', async () => {
    await mount(false, false, 'build');
    const server = {
      name: 'Calendar', enabled: true, connected: true, tool_count: 2, auth: 'none',
      command: 'not-for-display', url: 'https://private.invalid/token',
    };
    bridge.invoke.mockResolvedValueOnce({ mcp_servers: [server] });
    await shortcut(';');
    const modal = container.querySelector('.mcp-picker')!;
    expect(modal.textContent).toContain('Calendar');
    expect(modal.textContent).toContain('2 tools');
    expect(modal.textContent).not.toContain('not-for-display');
    expect(modal.textContent).not.toContain('private.invalid');
    const toggle = modal.querySelector<HTMLButtonElement>('[role="switch"]')!;
    expect(toggle.getAttribute('aria-checked')).toBe('true');
    bridge.invoke.mockResolvedValueOnce({ mcp_servers: [{ ...server, enabled: false, connected: false }] });
    await act(async () => toggle.click());
    expect(bridge.invoke).toHaveBeenCalledWith('set_mcp_server_enabled', { name: 'Calendar', enabled: false });
    expect(toggle.getAttribute('aria-checked')).toBe('false');
    await shortcut(';');
    expect(container.querySelector('.mcp-picker')).toBeNull();
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')?.value).toBe('My parent draft');
  });

  it('locks MCP configuration when the displayed turn is running', async () => {
    await mount(true, false, 'build');
    bridge.invoke.mockResolvedValueOnce({ mcp_servers: [{ name: 'Calendar', auth: 'none', enabled: false }] });
    await shortcut(';');
    const toggle = container.querySelector<HTMLButtonElement>('.mcp-picker [role="switch"]')!;
    expect(toggle.getAttribute('aria-disabled')).toBe('true');
    await act(async () => toggle.click());
    expect(bridge.invoke.mock.calls.some(([name]) => name === 'set_mcp_server_enabled')).toBe(false);
  });
});

describe('Numbered model presets', () => {
  const models = ['test', 'other'].map((id) => model({ id, provider: 'anthropic',
    reasoning_variants: [{ id: 'default', label: 'Default' }, { id: 'high', label: 'High' }] }));
  const preset = { slot: 6, modelId: 'other', provider: 'anthropic', effort: 'high' };
  const calls = () => bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'set_model');
  const prefs = () => JSON.parse(localStorage.getItem(PREFS_STORAGE_KEY)!);

  async function slot(n: number) {
    const event = new KeyboardEvent('keydown', {
      key: String(n), code: 'Digit' + n, altKey: true, bubbles: true, cancelable: true,
    });
    await act(async () => { window.dispatchEvent(event); });
    return event;
  }

  it('only saves on request, remembers effort, replaces a slot and clears it without switching', async () => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ modelPresets: [preset] }));
    await mount(false, false, 'build', false, models);
    await act(async () => container.querySelector<HTMLButtonElement>('[data-testid="composer-model-button"]')!.click());
    const buttons = Array.from(container.querySelectorAll<HTMLButtonElement>('.model-picker-action'));
    act(() => buttons.find((button) => button.textContent?.includes('Presets'))!.click());
    const press = (label: string) => act(() => container.querySelector<HTMLButtonElement>('[aria-label="' + label + '"]')!.click());
    expect(prefs().modelPresets).toEqual([preset]);
    press('Save preset 9');
    const saved = { slot: 9, modelId: 'test', provider: 'anthropic', effort: 'high' };
    expect(prefs().modelPresets).toEqual([preset, saved]);
    expect(prefs().favouriteModels).toContain('test');
    press('Replace preset 6');
    expect(prefs().modelPresets[0]).toEqual({ ...saved, slot: 6 });
    press('Clear preset 6');
    expect(prefs().modelPresets).toEqual([saved]);
    expect(calls()).toEqual([]);
  });

  it('submits the model, effort, provider and active chat as one guarded IPC request', async () => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ modelPresets: [preset] }));
    await mount(false, false, 'build', false, models);
    expect((await slot(3)).defaultPrevented).toBe(false);
    bridge.invoke.mockResolvedValueOnce({ ...snapshot(owner, false), models, model_id: 'other', reasoning_effort: 'high' });
    expect((await slot(6)).defaultPrevented).toBe(true);
    expect(calls()).toEqual([['set_model', {
      modelId: 'other', preset: {
        provider: 'anthropic', effort: 'high', session_id: owner.id, workspace: '/work/demo',
      },
      target: { session_id: owner.id, workspace: '/work/demo', agent: 'build', model: 'test' },
    }]]);
    expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'set_reasoning_effort')).toBe(false);
    expectNoSubmissions();
  });

  it('does not start a switch with a missing profile or a running turn', async () => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ modelPresets: [
      preset, { ...preset, slot: 7, modelId: 'missing' },
    ] }));
    await mount(true, false, 'build', false, models);
    await slot(6);
    await slot(7);
    expect(calls()).toEqual([]);
  });
});

describe('Local shell composer', () => {
  const prompt = () => container.querySelector<HTMLTextAreaElement>('[aria-label="Local shell command"]');
  const runs = () => bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'run_session_shell');
  async function toggle() {
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'X', code: 'KeyX', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
      }));
    });
  }

  const historyInput = () => document.querySelector<HTMLInputElement>('.prompt-history input');
  const press = async (key: string, options: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
    await act(async () => { document.activeElement?.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  const run = async (text: string, success = true) => {
    await typeDraft(text);
    bridge.invoke.mockResolvedValueOnce({ success, output: 'done' });
    await enterDraft();
  };

  it('does not exit the shell or replay a command when holding a history dismissal', async () => {
    await mount(false, false, 'build');
    await toggle();
    await run('pwd');
    for (const name of ['Escape', 'g']) {
      expect(await press('ArrowUp', { shiftKey: true })).toBe(true);
      expect(document.activeElement).toBe(historyInput());
      const key = name === 'g' ? { ctrlKey: true, code: 'KeyG' } : {};
      expect(await press(name, key)).toBe(true);
      expect(historyInput()).toBeNull();
      await press(name, { ...key, repeat: true });
      expect(document.activeElement).toBe(prompt());
      expect(prompt()?.value).toBe('');
    }
    expect(runs()).toHaveLength(1);
    expect(bridge.invoke.mock.calls.some(([cmd]) => ['cancel_session_shell', 'cancel_turn'].includes(cmd))).toBe(false);
    expectNoSubmissions();
  });

  it('recalls only eligible successful commands, preserves the typed draft and never runs on selection', async () => {
    await mount(false, false, 'build');
    await toggle();
    await run('GiT status');
    await run('Get-ChildItem ".\\source files"');
    await run('ls failed', false);
    await run('cat .env');
    await run(' ls hidden');
    const input = await typeDraft('unsent');
    input.focus();
    input.setSelectionRange(2, 4);
    expect(await press('ArrowUp')).toBe(false);
    input.setSelectionRange(2, 2);
    for (const options of [{ shiftKey: true }, { metaKey: true }, { altKey: true }, { isComposing: true }]) {
      await press('ArrowUp', options);
      expect(input.value).toBe('unsent');
      expect(historyInput()).toBeNull();
    }
    expect(await press('ArrowUp')).toBe(true);
    expect(input.value).toBe('Get-ChildItem ".\\source files"');
    await press('ArrowUp');
    expect(input.value).toBe('GiT status');
    await press('ArrowDown');
    await press('ArrowDown');
    expect(input.value).toBe('unsent');
    expect(input.selectionStart).toBe(2);
    await press('ArrowUp');
    await press('Escape');
    expect(input.value).toBe('unsent');
    await typeDraft('');
    expect(await press('ArrowUp', { shiftKey: true })).toBe(true);
    const filter = historyInput()!;
    expect(document.activeElement).toBe(filter);
    expect(document.querySelectorAll('.prompt-history [role="option"]')).toHaveLength(2);
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(filter, 'git');
      filter.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(document.querySelectorAll('.prompt-history [role="option"]')).toHaveLength(1);
    await press('Enter', { repeat: true });
    expect(historyInput()).toBe(filter);
    await press('Enter');
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe('GiT status');
    expect(runs()).toHaveLength(5);
    await toggle();
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')?.value).toBe('My parent draft');
    await toggle();
    await press('ArrowUp', { shiftKey: true });
    expect(historyInput()).toBeNull();
    expect(prompt()?.value).toBe('');
    expect(JSON.stringify(localStorage)).not.toMatch(/GiT status|Get-ChildItem|unsent|\.env|ls failed|ls hidden/);
    expectNoSubmissions();
  });

  it('clears recall on a local permission denial and discards a racing success', async () => {
    await mount(false, false, 'build');
    await toggle();
    await run('git status');
    expect(container.querySelector('.shell-history-trigger')).not.toBeNull();
    await typeDraft('ls src');
    let finish!: () => void;
    bridge.invoke.mockReturnValueOnce(new Promise((resolve) => {
      finish = () => resolve({ success: true, output: 'outdated result' });
    }));
    await enterDraft();
    const request = { id: 'known', session_id: owner.id, action: 'shell' as const, target: 'ls src' };
    await act(async () => bridge.agentEvent?.({ payload: { type: 'permission_requested', request } }));
    await act(async () => bridge.agentEvent?.({
      payload: { type: 'permission_resolved', request_id: request.id, decision: 'deny' },
    }));
    await act(async () => finish());
    expect(container.querySelector('.shell-history-trigger')).toBeNull();
    expect(container.querySelector('.shell-output')?.textContent).toContain('Shell permission denied.');
    expect(container.textContent).not.toContain('outdated result');
    expectNoSubmissions();
  });

  it('never adopts a delayed result or command after exiting and reopening the same shell', async () => {
    await mount(false, false, 'build');
    await toggle();
    await typeDraft('git diff');
    let finish!: () => void;
    bridge.invoke.mockReturnValueOnce(new Promise((resolve) => {
      finish = () => resolve({ success: true, output: 'outdated result' });
    }));
    await enterDraft();
    bridge.invoke.mockResolvedValueOnce(true);
    await toggle();
    await toggle();
    await typeDraft('still typing');
    await act(async () => finish());
    expect(prompt()?.value).toBe('still typing');
    expect(container.querySelector('.shell-history-trigger')).toBeNull();
    expect(container.querySelector('.shell-output')).toBeNull();
    expectNoSubmissions();
  });

  it('keeps a chat draft separate and displays command output as transient plain text', async () => {
    await mount(false, false, 'build');
    await toggle();
    expect(prompt()?.value).toBe('');
    await typeDraft('echo local-only');
    bridge.invoke.mockResolvedValueOnce({ success: true, output: '<b>plain text</b>' });
    await enterDraft();
    expect(runs()).toEqual([['run_session_shell', {
      command: 'echo local-only', sessionId: owner.id, workspace: '/work/demo', requestId: expect.any(String),
    }]]);
    expect(prompt()?.value).toBe('');
    expect(container.querySelector('.shell-output')?.textContent).toBe('<b>plain text</b>');
    expect(container.querySelector('.shell-output b')).toBeNull();
    expect(JSON.stringify(localStorage)).not.toContain('local-only');
    await toggle();
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')?.value).toBe('My parent draft');
    expect(container.querySelector('.shell-output')).toBeNull();
    expectNoSubmissions();
  });

  it('enters with typed ! only in an empty prompt and rejects multiline input', async () => {
    await mount(false, false, 'build');
    await typeDraft('!echo pasted');
    expect(prompt()).toBeNull();
    const input = await typeDraft('');
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: '!', shiftKey: true, bubbles: true, cancelable: true }));
    });
    expect(prompt()).not.toBeNull();
    await typeDraft('echo one\necho two');
    await enterDraft();
    expect(runs()).toHaveLength(0);
    expect(container.textContent).toContain('Enter a single line');
    await typeDraft('echo safe');
    bridge.invoke.mockRejectedValueOnce('sensitive command text');
    await enterDraft();
    expect(container.querySelector('.shell-output')?.textContent).toContain('Could not run');
    expect(container.textContent).not.toContain('sensitive command text');
    expectNoSubmissions();
  });

  it.each([
    [false, 'plan', false], [false, 'explore', false], [true, 'build', false],
    [false, undefined, false], [false, 'build', true],
  ] as const)('blocks unsafe shell modes (busy %s, mode %s, draft %s)', async (busy, mode, draft) => {
    await mount(busy, false, mode, draft);
    await toggle();
    expect(prompt()).toBeNull();
    expect(runs()).toHaveLength(0);
    expectNoSubmissions();
  });

  it('shows shell approval and routes Stop to this command without cancelling an agent', async () => {
    await mount(false, false, 'build');
    await toggle();
    const input = await typeDraft('echo approved');
    let reject!: (reason: string) => void;
    bridge.invoke.mockReturnValueOnce(new Promise((_, fail) => { reject = fail; }));
    await enterDraft();
    const request = { id: 'command', session_id: owner.id, action: 'shell' as const, target: 'echo approved' };
    await act(async () => bridge.agentEvent?.({ payload: { type: 'permission_requested', request } }));
    expect(container.querySelector('[role=alertdialog] .permission-target')?.textContent).toBe(request.target);
    expect(container.querySelector('[data-decision="allow_always"], [data-decision="accept-all"]')).toBeNull();
    expect(container.querySelector('.permission-stop')).toBeNull();
    await act(async () => {
      const allow = container.querySelector<HTMLButtonElement>('[data-decision="allow"]')!;
      allow.focus();
      allow.dispatchEvent(new KeyboardEvent('keydown', { key: 'g', ctrlKey: true, bubbles: true }));
    });
    expect(bridge.invoke.mock.calls.some(([cmd]) =>
      ['stop_session_turn', 'cancel_turn', 'cancel_session_shell'].includes(cmd))).toBe(false);
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', bubbles: true, cancelable: true }));
    });
    expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'reply_permission')).toBe(false);
    bridge.invoke.mockResolvedValueOnce(true);
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'y', bubbles: true, cancelable: true }));
    });
    expect(bridge.invoke).toHaveBeenCalledWith('reply_permission', { requestId: request.id, decision: 'allow' });
    await act(async () => bridge.agentEvent?.({
      payload: { type: 'permission_resolved', request_id: request.id, decision: 'allow' },
    }));
    bridge.invoke.mockResolvedValueOnce(true);
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    expect(bridge.invoke).toHaveBeenCalledWith('cancel_session_shell', { requestId: runs()[0]![1].requestId });
    expect(bridge.invoke.mock.calls.some(([command]) => command === 'cancel_turn')).toBe(false);
    await act(async () => reject('Shell command cancelled.'));
    expect(container.querySelector('.shell-output')?.textContent).toContain('Shell command cancelled.');
    expectNoSubmissions();
  });

  it('prevents duplicate runs and cancels only its shell request on exit', async () => {
    await mount(false, false, 'build');
    await toggle();
    await typeDraft('echo waiting');
    let finish!: () => void;
    bridge.invoke.mockReturnValueOnce(new Promise((resolve) => {
      finish = () => resolve({ success: true, output: 'late output' });
    }));
    await enterDraft();
    await enterDraft();
    expect(runs()).toHaveLength(1);
    const requestId = runs()[0]![1].requestId;
    bridge.invoke.mockResolvedValueOnce(true);
    await toggle();
    expect(bridge.invoke).toHaveBeenCalledWith('cancel_session_shell', { requestId });
    await act(async () => finish());
    expect(container.textContent).not.toContain('late output');
    expectNoSubmissions();
  });
});

describe('Jump to a loaded prompt', () => {
  async function show() {
    await mount(true, false, 'build');
    const scroller = container.querySelector<HTMLElement>('.workbench-scroll')!;
    await act(async () => {
      scroller.focus();
      scroller.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'J', code: 'KeyJ', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
      }));
    });
    const input = container.querySelector<HTMLInputElement>('.message-nav input')!;
    expect(document.activeElement).toBe(input);
    return input;
  }
  const emit = (payload: AgentEvent) => act(async () => bridge.agentEvent?.({ payload }));
  async function pick(input: HTMLInputElement) {
    const frames: FrameRequestCallback[] = [];
    vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => frames.push(callback));
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    expect(container.querySelector('.message-nav')).toBeNull();
    return () => act(async () => { for (const frame of frames.splice(0)) frame(performance.now()); });
  }
  const marked = () => container.querySelector('[data-prompt-turn][aria-current="true"]');

  it.each([true, false])('focuses the selected turn once without adding a tab stop, worker=%s', async (asWorker) => {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ screenReader: asWorker ? 'on' : 'off' }));
    await mount(false, false, asWorker ? undefined : 'build');
    const scroller = container.querySelector<HTMLElement>('.workbench-scroll')!;
    await act(async () => {
      window.dispatchEvent(new Event('focus'));
      scroller.focus();
      scroller.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'J', code: 'KeyJ', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
      }));
    });
    const flush = await pick(container.querySelector<HTMLInputElement>('.message-nav input')!);
    await flush();
    const target = marked()!.querySelector<HTMLElement>('[data-prompt-focus]')!;
    expect(target).toBeTruthy();
    expect(document.activeElement).toBe(target);
    expect(target.tabIndex).toBe(-1);
    expect(target.getAttribute('role')).toBe('heading');
    expect(target.getAttribute('aria-label')).toBe('Turn 1 of 1 loaded');
    expect(target.textContent).toBe('');
    expect(target.parentElement?.hasAttribute('tabindex')).toBe(false);
    expect(container.querySelectorAll('[data-prompt-focus]')).toHaveLength(1);

    scroller.scrollTo = vi.fn();
    const next = new KeyboardEvent('keydown', {
      key: ']', code: 'BracketRight', ctrlKey: true, altKey: true, bubbles: true, cancelable: true,
    });
    await act(async () => { target.dispatchEvent(next); });
    expect(next.defaultPrevented).toBe(true);
    expect(scroller.scrollTo).toHaveBeenCalledWith({ top: scroller.scrollHeight, behavior: 'smooth' });
    expect(marked()).toBeNull();
    expect(document.activeElement).toBe(scroller);
    expect(container.querySelector('[data-prompt-focus]')).toBeNull();
    expectNoSubmissions();
  });

  it('moves keyboard focus back to the transcript when manual scrolling clears the destination', async () => {
    const input = await show();
    await act(async () => { window.dispatchEvent(new Event('focus')); });
    const flush = await pick(input);
    await flush();
    const scroller = container.querySelector<HTMLElement>('.workbench-scroll')!;
    expect(document.activeElement?.matches('[data-prompt-focus]')).toBe(true);
    await act(async () => {
      scroller.scrollTop += 200;
      scroller.dispatchEvent(new Event('scroll'));
    });
    expect(marked()).toBeNull();
    expect(document.activeElement).toBe(scroller);
    expectNoSubmissions();
  });

  it('preserves the selected request during fresh steers and assistant streaming', async () => {
    const input = await show();
    await emit({ type: 'steer_injected', session_id: owner.id, message_id: 'steer', text: 'Incoming message' });
    await emit({ type: 'text_delta', session_id: owner.id, message_id: 'answer', delta: 'Thinking' });
    expect(container.querySelector('.message-nav [aria-selected="true"]')?.textContent)
      .toContain('Prompt 1 of 2 loaded');
    const flush = await pick(input);
    await flush();
    expect(marked()?.getAttribute('data-turn-id')).toBe('turn-message');
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')!.value).toBe('My parent draft');
    expectNoSubmissions();
  });

  it.each(['focus', 'prompt', 'approval'])('cancels delayed selection after a changed %s', async (change) => {
    const input = await show();
    const flush = await pick(input);
    const draft = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    if (change === 'focus') {
      await act(async () => { draft.focus(); });
    } else if (change === 'prompt') {
      await emit({ type: 'steer_injected', session_id: owner.id, message_id: 'message', text: 'Replaced request' });
    } else {
      await emit({ type: 'permission_requested', request: {
        id: 'interrupt', session_id: owner.id, action: 'read', target: 'input.rs',
      } });
      await emit({ type: 'permission_resolved', request_id: 'interrupt', decision: 'deny' });
    }
    await flush();
    expect(marked()).toBeNull();
    if (change === 'focus') expect(document.activeElement).toBe(draft);
    expect(draft.value).toBe('My parent draft');
    expectNoSubmissions();
  });
});

describe('Quick switcher and scoped actions', () => {
  const input = () => container.querySelector<HTMLInputElement>('.palette-search-input');
  const row = (label: string) => container.querySelector<HTMLElement>(`.palette-command-row[aria-label="${label}"]`);
  const allCalls = (name: string) => bridge.invoke.mock.calls.filter(([command]) => command === name);
  async function key(key: string, shiftKey = false) {
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key, ctrlKey: true, shiftKey, code: 'Key' + key.toUpperCase(), bubbles: true, cancelable: true,
      }));
    });
  }
  beforeEach(() => {
    Element.prototype.scrollIntoView = vi.fn();
  });

  async function focusedPlan() {
    await act(async () => { await import('../components/Inspector'); });
    const section = container.querySelector<HTMLElement>('.inspector-plan');
    expect(section).not.toBeNull();
    expect(document.activeElement).toBe(section);
    return section!;
  }

  it('shows a guarded running task in one control, reveals its row and keeps the prompt intact', async () => {
    await mount(true, false, 'build');
    const draft = await typeDraft('Still composing');
    const replace = (todos: Extract<AgentEvent, { type: 'todo_list_updated' }>['todos'], id = owner.id) =>
      act(async () => bridge.agentEvent?.({ payload: { type: 'todo_list_updated', session_id: id, todos } }));
    const tasks = [
      { id: 'later', content: 'Afterwards', status: 'pending' as const },
      { id: 'private-id', content: 'Verify <img src=x>', status: 'in_progress' as const },
      { id: 'more', content: 'Check', status: 'in_progress' as const },
      { id: 'done', content: 'Resolved', status: 'completed' as const },
    ];
    const control = () => container.querySelector<HTMLButtonElement>('.todo-indicator');
    await replace(tasks, worker.id);
    expect(control()).toBeNull();
    await replace(tasks);
    expect(container.querySelectorAll('.todo-indicator')).toHaveLength(1);
    const trigger = control()!;
    expect(trigger.textContent).toContain('1/4');
    expect(trigger.textContent).toContain('Verify <img src=x>');
    expect(trigger.textContent).toContain('+1');
    expect(trigger.innerHTML).not.toContain('private-id');
    expect(trigger.querySelector('img')).toBeNull();
    expect(trigger.closest('[role="status"],[aria-live]')).toBeNull();
    await act(async () => trigger.click());
    const section = await focusedPlan();
    expect(section.querySelector('[aria-current="step"] .todo-text')?.textContent).toBe('Verify <img src=x>');
    expect(draft.value).toBe('Still composing');
    await replace([tasks[0]!]);
    expect(control()?.getAttribute('aria-label')).toContain('Next task');
    expect(document.activeElement).toBe(section);
    await replace([{ ...tasks[0]!, content: 'api_key=redacted' }]);
    expect(control()?.textContent).toContain('[label hidden]');
    expect(control()?.outerHTML).not.toContain('redacted');
    await replace([tasks[3]!]);
    expect(control()).toBeNull();
    await replace(tasks);
    await replace([]);
    expect(control()).toBeNull();
    expectNoSubmissions();
  });

  it.each(['worker', 'idle', 'draft'])('keeps a %s composer free of a stale working plan', async (mode) => {
    if (mode === 'worker') await mount(true);
    else await mount(mode === 'draft', false, 'build', mode === 'draft');
    await act(async () => bridge.agentEvent?.({ payload: {
      type: 'todo_list_updated', session_id: mode === 'worker' ? worker.id : owner.id,
      todos: [{ id: 'active', content: 'Do not reuse', status: 'in_progress' }],
    } }));
    expect(container.querySelector('.todo-indicator')).toBeNull();
    expectNoSubmissions();
  });

  it.each([false, true])('opens /todos without sending, steering or stopping the turn (busy %s)', async (busy) => {
    await mount(busy, false, 'build');
    const draft = await typeDraft('/todos');
    draft.focus();
    await enterDraft();
    const plan = await focusedPlan();
    expect(plan.textContent).toContain('No tasks to show for this chat.');
    expect(draft.value).toBe('');
    if (busy) {
      await act(async () => bridge.agentEvent?.({ payload: {
        type: 'todo_list_updated', session_id: owner.id,
        todos: [{ id: 'task', content: 'Verify fixes', status: 'in_progress' }],
      } }));
      expect(plan.textContent).toContain('Verify fixes');
      expect(document.activeElement).toBe(plan);
    }
    await act(async () => {
      plan.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    expect(container.querySelector('.inspector-panel')?.hasAttribute('hidden')).toBe(true);
    expect(allCalls('cancel_turn')).toEqual([]);
    expectNoSubmissions();
  });

  it('keeps custom /todos templates and lets the palette show the plan without replacing a draft', async () => {
    bridge.commands = [{ name: 'todos', template: 'Write my report', builtin: false, description: 'Mine', hint: null }];
    await mount(false, false, 'build');
    const draft = await typeDraft('/todos');
    await enterDraft();
    expect(draft.value).toBe('Write my report');
    expect(container.querySelector('.inspector-plan')).toBeNull();
    await key('k', true);
    const action = row('Show working plan')!;
    await act(async () => action.click());
    expect(input()).toBeNull();
    await focusedPlan();
    expect(draft.value).toBe('Write my report');
    expectNoSubmissions();
  });

  it('keeps malformed /todos drafts local, including the direct queue and steer paths', async () => {
    await mount(true, false, 'build');
    for (const text of ['/todos extra', '/todos\n/new', '/todos\u202ehidden', '/todos=one']) {
      const field = await typeDraft(text);
      await enterDraft();
      await enterDraft(true);
      expect(field.value).toBe(text);
      expect(container.querySelector('.inspector-plan')).toBeNull();
    }
    expect(queueForSession(loadQueueStore(), owner.id)).toEqual([]);
    expectNoSubmissions();
  });

  it('opens a direct plan on an empty thread without creating a session', async () => {
    await mount(false, false, 'build', true);
    const field = await typeDraft(' /TODOS ');
    await enterDraft();
    await focusedPlan();
    expect(field.value).toBe('');
    expect(allCalls('create_session')).toEqual([]);
    expectNoSubmissions();
  });

  it.each(['draft', 'worker'])('does not borrow artifact access from a %s', async (kind) => {
    if (kind === 'draft') await mount(false, false, 'build', true);
    else await mount(false);
    expect(container.querySelector('button.artifact-trigger')).toBeNull();
    await key('k', true);
    const action = row('Open chat artifacts')!;
    expect(action.getAttribute('aria-disabled')).toBe('true');
    await act(async () => action.click());
    expect(input()).not.toBeNull();
    expect(container.querySelector('.artifact-library')).toBeNull();
    expect(allCalls('list_artifacts')).toEqual([]);
    expectNoSubmissions();
  });

  it('lists artifacts on demand in a primary chat and dismisses the library before approval', async () => {
    await mount(true, false, 'build');
    const host = bridge.invoke.getMockImplementation()!;
    let finish!: (list: unknown[]) => void;
    const pending = new Promise<unknown[]>((resolve) => { finish = resolve; });
    bridge.invoke.mockImplementation(async (name: string, ...args: unknown[]) => {
      if (name === 'list_artifacts') return pending;
      return host(name, ...args);
    });
    const trigger = container.querySelector<HTMLButtonElement>('button.artifact-trigger')!;
    expect(trigger.disabled).toBe(false);
    expect(allCalls('list_artifacts')).toEqual([]);
    await act(async () => trigger.click());
    expect(allCalls('list_artifacts')).toEqual([
      ['list_artifacts', { sessionId: owner.id, workspace: '/work/demo' }],
    ]);
    expect(document.activeElement?.getAttribute('aria-label')).toBe('Close artifacts');
    await key('k');
    expect(input()).toBeNull();
    expect(container.querySelector('.artifact-library')).not.toBeNull();
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    expect(container.querySelector('.artifact-library')).toBeNull();
    expect(allCalls('cancel_turn')).toHaveLength(0);
    await act(async () => trigger.click());
    expect(allCalls('list_artifacts')).toHaveLength(2);
    const request = { id: 'read-dir', session_id: owner.id, action: 'read' as const, target: '/work/demo/src' };
    await act(async () => bridge.agentEvent?.({ payload: { type: 'permission_requested', request } }));
    expect(container.querySelector('[role=alertdialog] .permission-target')?.textContent).toBe(request.target);
    expect(container.querySelector('.artifact-library')).toBeNull();
    expect(trigger.disabled).toBe(true);
    await act(async () => finish([{
      id: 'demo', title: 'Private output', version: 1, entry: 'readme.txt',
      bytes: 4, file_count: 1, created_at: 1, updated_at: 1,
    }]));
    expect(allCalls('read_artifact')).toHaveLength(0);
    expect(container.textContent).not.toContain('Private output');
    expectNoSubmissions();
  });

  it('opens artifacts via the palette and commits opt-in only on a successful settings response', async () => {
    await mount(false, false, 'build');
    const host = bridge.invoke.getMockImplementation()!;
    const overview: SettingsOverview = {
      config_path: 'config.toml', title_model: null, subagent_model: null, general_model: null,
      auto_resume: true, local_artifacts: false, custom_agents: [], custom_agent_notices: [],
      custom_agent_rows: [], custom_commands: [], custom_command_notices: [], custom_skill_rows: [],
      custom_skill_notices: [], websearch_provider: 'auto', tavily_key_set: false, exa_key_set: false,
      permissions: [], mcp_servers: [],
    };
    let reject!: (error: Error) => void;
    const save = vi.fn().mockReturnValueOnce(new Promise((_, fail) => { reject = fail; }))
      .mockResolvedValueOnce({ ...overview, local_artifacts: true }).mockResolvedValueOnce(overview);
    bridge.invoke.mockImplementation(async (name: string, ...args: unknown[]) => {
      if (name === 'list_artifacts') return [];
      if (name === 'get_settings_overview') return overview;
      if (name === 'set_local_artifacts') return save(...args);
      return host(name, ...args);
    });
    await key('k', true);
    expect(allCalls('list_artifacts')).toEqual([]);
    await act(async () => row('Open chat artifacts')!.click());
    expect(input()).toBeNull();
    expect(container.querySelector('.artifact-library')?.textContent).toContain('No artifacts in this chat');
    await act(async () => container.querySelector<HTMLButtonElement>('.artifact-placeholder button')!.click());
    expect(container.querySelector('.artifact-library')).toBeNull();
    const toggle = container.querySelector<HTMLButtonElement>('button[aria-label="Local artifacts"]')!;
    expect(toggle.getAttribute('aria-checked')).toBe('false');
    expect(save).not.toHaveBeenCalled();
    await act(async () => toggle.click());
    expect(toggle.disabled).toBe(true);
    expect(toggle.getAttribute('aria-checked')).toBe('false');
    await act(async () => reject(new Error('private path')));
    expect(container.textContent).toContain('Could not change local artifacts');
    expect(container.textContent).not.toContain('private path');
    expect(toggle.disabled).toBe(false);
    await act(async () => toggle.click());
    expect(toggle.getAttribute('aria-checked')).toBe('true');
    expect(container.textContent).not.toContain('Could not change local artifacts');
    await act(async () => toggle.click());
    expect(toggle.getAttribute('aria-checked')).toBe('false');
    expect(save.mock.calls).toEqual([[{ enabled: true }], [{ enabled: true }], [{ enabled: false }]]);
    expect(allCalls('list_artifacts')).toHaveLength(1);
    expectNoSubmissions();
  });

  it('reveals the chosen appearance control and changes rendering only after a user action', async () => {
    vi.stubGlobal('CSS', { ...globalThis.CSS, supports: (property: string) => property === 'text-rendering' });
    const overrides = { commandPalette: ['Mod+Shift+Y'] };
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      keymapOverrides: overrides, codeFont: 'courier', uiFont: 'serif', themePreset: 'graphite',
    }));
    await mount(false, false, 'build');
    const prior = localStorage.getItem(PREFS_STORAGE_KEY);
    // Bootstrap reads the overview once regardless of search.
    bridge.invoke.mockClear();
    await key('o');
    const search = input()!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(search, 'font kerning');
      search.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(container.querySelector('.palette-setting-row')?.getAttribute('aria-label')).toBe('Text rendering');
    expect(container.querySelector('#settings-panel-appearance')).toBeNull();
    expect(allCalls('get_settings_overview')).toHaveLength(0);
    // Flush precisely the frame scheduled for the settings reveal. jsdom's
    // animation interval can be idle after a preceding timer-controlled test.
    const frames = new Map<number, FrameRequestCallback>();
    let sequence = 0;
    vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => {
      frames.set(++sequence, callback);
      return sequence;
    });
    vi.stubGlobal('cancelAnimationFrame', (id: number) => frames.delete(id));
    await act(async () => {
      search.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    await act(async () => { await vi.dynamicImportSettled(); });
    await act(async () => {
      for (const [id, frame] of [...frames]) if (frames.delete(id)) frame(0);
    });
    const selected = container.querySelector<HTMLSelectElement>('select[aria-label="Text rendering"]')!;
    expect(selected.value).toBe('default');
    expect(selected.closest('.settings-search-highlight')).not.toBeNull();
    expect(document.activeElement?.id).toBe('settings-panel-appearance');
    expect(localStorage.getItem(PREFS_STORAGE_KEY)).toBe(prior);
    await key('f');
    expect(document.activeElement?.id).toBe('settings-search-input');
    expect((document.activeElement as HTMLInputElement).value).toBe('Text rendering');
    await act(async () => {
      selected.value = 'legibility';
      selected.dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(document.documentElement.dataset.textRendering).toBe('legibility');
    await key('y', true);
    await act(async () => row('Cycle text rendering')!.click());
    expect(selected.value).toBe('precision');
    expect(document.documentElement.dataset.textRendering).toBe('precision');
    expect(JSON.parse(localStorage.getItem(PREFS_STORAGE_KEY)!)).toMatchObject({
      textRendering: 'precision', codeFont: 'courier', uiFont: 'serif', themePreset: 'graphite',
      keymapOverrides: overrides,
    });
    const reset = container.querySelector<HTMLButtonElement>('[aria-label="Reset text rendering"]')!;
    await act(async () => reset.click());
    expect(reset.disabled).toBe(true);
    expect(document.documentElement.dataset.textRendering).toBe('default');
    expect(document.documentElement.dataset.themePreset).toBe('graphite');
    expectNoSubmissions();
  });

  it('indicates unsupported rendering modes and allows a saved unavailable choice to be reset', async () => {
    vi.stubGlobal('CSS', { ...globalThis.CSS, supports: () => false });
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ textRendering: 'system' }));
    await mount(false, false, 'build');
    await key('k');
    expect(row('Cycle text rendering')?.getAttribute('aria-disabled')).toBe('true');
    await act(async () => row('Cycle text rendering')!.click());
    expect(input()).not.toBeNull();
    await act(async () => row('Settings')!.click());
    await act(async () => { await vi.dynamicImportSettled(); });
    await act(async () => container.querySelector<HTMLButtonElement>('#settings-tab-appearance')!.click());
    const select = container.querySelector<HTMLSelectElement>('[aria-label="Text rendering"]')!;
    expect(select.disabled).toBe(true);
    expect(select.value).toBe('default');
    expect(container.querySelector('#text-rendering-note')?.textContent).toContain('unavailable');
    const reset = container.querySelector<HTMLButtonElement>('[aria-label="Reset text rendering"]')!;
    expect(reset.disabled).toBe(false);
    await act(async () => reset.click());
    expect(JSON.parse(localStorage.getItem(PREFS_STORAGE_KEY)!).textRendering).toBe('default');
    expectNoSubmissions();
  });

  it('switches modes in place and keeps command-only search independent of the host', async () => {
    await mount(false, false, 'build');
    bridge.invoke.mockClear();
    await key('k', true);
    expect(input()?.getAttribute('aria-label')).toBe('Search commands');
    expect(row('Search commands…')).toBeNull();
    expect(allCalls('get_home_overview')).toHaveLength(0);
    expect(allCalls('list_projects')).toHaveLength(0);
    expect(allCalls('search_workspace_files')).toHaveLength(0);
    await key('o');
    expect(input()?.getAttribute('aria-label')).toBe('Search projects, sessions, files and settings');
    expect(container.querySelector('.palette-project-row')?.textContent).toContain('/work/demo');
    expect(container.querySelector('.palette-session-row')?.textContent).toContain('Main conversation');
    expect(container.querySelector('.palette-list')?.textContent).not.toContain('Inspect files');
    expect(row('Open folder…')).not.toBeNull();
    await key('o', true);
    expect(input()?.getAttribute('aria-label')).toBe('Search project names and folders');
    expect(container.querySelector('.palette-session-row')).toBeNull();
    await key('o', true);
    expect(input()).toBeNull();
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')?.value).toBe('My parent draft');
    expectNoSubmissions();
  });

  it('opens a project in a fresh thread without submitting a prompt', async () => {
    await mount(false, false, 'build');
    const prev = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name: string) => {
      if (name === 'list_projects') return [{ path: '/work/alpha', name: 'Alpha', session_count: 2, updated_at: 33 }];
      if (name === 'open_workspace') {
        return { ...snapshot(owner, false), workspace_path: '/work/alpha', sessions: [], session: null, messages: [] };
      }
      return prev(name);
    });
    await key('o');
    const project = container.querySelector<HTMLElement>('.palette-project-row[data-path="/work/alpha"]')!;
    expect(project.textContent).toContain('Alpha');
    await act(async () => project.click());
    expect(bridge.invoke).toHaveBeenCalledWith('open_workspace', { path: '/work/alpha' });
    expect(input()).toBeNull();
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')?.value).toBe('');
    expectNoSubmissions();
  });

  it('keeps running chats alive during project search and routes Stop to the active session', async () => {
    await mount(true, false, 'build');
    await key('o');
    const project = container.querySelector<HTMLElement>('.palette-project-row')!;
    expect(project.getAttribute('aria-disabled')).toBe('true');
    await act(async () => project.click());
    expect(allCalls('open_workspace')).toHaveLength(0);
    expect(allCalls('begin_new_thread')).toHaveLength(0);
    expect(allCalls('cancel_turn')).toHaveLength(0);
    await key('k', true);
    bridge.invoke.mockResolvedValueOnce(true);
    await act(async () => row('Stop response')!.click());
    expect(allCalls('cancel_turn')).toHaveLength(1);
    expectNoSubmissions();
  });

  it('cannot restore from a missing project even when a local session is present', async () => {
    await mount(false, false, 'build');
    await key('k');
    await act(async () => row('Archive session')!.click());
    await key('k');
    await act(async () => row('Archived sessions…')!.click());
    expect(container.querySelector('.palette-session-row')).toBeNull();
    await act(async () => { input()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
    expect(allCalls('set_session_archived')).toEqual([['set_session_archived', { sessionId: owner.id, archived: true }]]);
    expect(allCalls('replay_session_archives')).toEqual([]);
    expect(allCalls('open_session_anywhere')).toEqual([]);
    expectNoSubmissions();
  });

  it('retains an archive after unsuccessful open and restores it only on successful navigation', async () => {
    await mount(false, false, 'build');
    const prior = bridge.invoke.getMockImplementation()!;
    const path = '/work/demo';
    let reject = true;
    let archived = false;
    bridge.invoke.mockImplementation(async (name: string, args: { archived?: boolean }) => {
      if (name === 'get_home_overview') return { workspace_path: path,
        sessions: [{ ...owner, workspace_path: path }],
        projects: [{ path, name: 'demo', session_count: 1, updated_at: owner.updated_at }] };
      if (name === 'set_session_archived') { archived = args.archived === true; return; }
      if (name === 'get_session_archives') return { [owner.id]: archived };
      if (name === 'replay_session_archives') { archived = false; return true; }
      if (name === 'open_session_anywhere') {
        if (reject) throw new Error('workspace unavailable');
        return snapshot(owner, false);
      }
      return prior(name);
    });
    await key('k');
    await act(async () => row('Archive session')!.click());
    expect(bridge.invoke).toHaveBeenCalledWith('set_session_archived', { sessionId: owner.id, archived: true });
    const openArchives = async () => {
      await key('k');
      expect(row('Unarchive session')).not.toBeNull();
      expect(container.querySelector('.palette-session-row')).toBeNull();
      await act(async () => row('Archived sessions…')!.click());
      expect(container.querySelector('.palette-session-row')?.textContent).toContain('Main conversation');
    };
    await openArchives();
    await act(async () => container.querySelector<HTMLElement>('.palette-session-row')!.click());
    expect(allCalls('set_session_archived')).toHaveLength(1);
    expect(allCalls('replay_session_archives')).toEqual([]);
    await openArchives();
    reject = false;
    await act(async () => container.querySelector<HTMLElement>('.palette-session-row')!.click());
    expect(allCalls('set_session_archived')).toHaveLength(1);
    expect(allCalls('replay_session_archives')).toEqual([['replay_session_archives', {
      expectedWorkspace: path, owners: [[owner.id, path, owner.created_at]], archived: false,
    }]]);
    expect(allCalls('open_session_anywhere')).toHaveLength(2);
    for (const [, receipt] of allCalls('open_session_anywhere')) {
      expect(receipt).toEqual({ sessionId: owner.id, expectedWorkspace: path,
        expectedCreatedAt: owner.created_at, expectedArchived: true });
    }
    expectNoSubmissions();
  });

  async function reviewMove(held = false) {
    await mount(false, false, 'build');
    const prior = bridge.invoke.getMockImplementation()!;
    const preview = { review_id: 'move-review', session_id: owner.id, source: '/work/demo', destination: '/work/side',
      branch: 'topic', workers: 1, snapshots: 2, title: owner.title };
    let release!: () => void;
    const receipt = new Promise<typeof preview>(resolve => { release = () => resolve(preview); });
    bridge.invoke.mockImplementation(async (name: string) => {
      if (name === 'move_session_targets') return {
        session_id: owner.id, workspace_path: preview.source,
        groups: [{ project_path: preview.source, project_name: 'demo', is_current: true, is_active: true, locations: [
          { name: 'demo', path: preview.source, branch: null, kind: 'root', is_current: true, is_active: true },
          { name: 'side', path: preview.destination, branch: 'topic', kind: 'worktree', is_current: false, is_active: false },
        ] }],
      };
      if (name === 'prepare_session_move') return held ? receipt : preview;
      if (name === 'discard_session_move') return;
      return prior(name);
    });
    const editor = await typeDraft('Review this before moving');
    editor.focus();
    editor.setSelectionRange(3, 13, 'backward');
    await key('k', true);
    await act(async () => row('Move session…')!.click());
    const cancel = container.querySelector<HTMLButtonElement>('[data-testid="move-session-cancel"]')!;
    expect(document.activeElement).toBe(container.querySelector('.move-target-row input:checked'));
    expect(container.querySelector<HTMLButtonElement>('[data-testid="move-session-confirm"]')!.disabled).toBe(held);
    expect(allCalls('prepare_session_move')).toHaveLength(1);
    return { editor, cancel, release };
  }

  it.each(['Cancel', 'Escape', 'pending'])('returns to the exact draft selection after move review %s', async action => {
    const { editor, cancel, release } = await reviewMove(action === 'pending');
    await closingFrame(async () => {
      await act(async () => {
        if (action === 'Cancel') cancel.click();
        else document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
      });
    });
    expect(document.activeElement).toBe(editor);
    if (action === 'pending') {
      expect(allCalls('discard_session_move')).toHaveLength(0);
      await act(async () => release());
    }
    expect(document.activeElement).toBe(editor);
    expect([editor.selectionStart, editor.selectionEnd, editor.selectionDirection]).toEqual([3, 13, 'backward']);
    expect(editor.value).toBe('Review this before moving');
    expect(allCalls('discard_session_move')).toEqual([['discard_session_move', { reviewId: 'move-review' }]]);
    expect(allCalls('move_session')).toEqual([]);
    expectNoSubmissions();
  });

  it.each(['selection', 'other focus', 'edit', 'blur', 'backdrop'])(
    'retires move focus ownership after %s', async change => {
      const { editor, cancel } = await reviewMove();
      const other = container.appendChild(document.createElement('button'));
      await closingFrame(async () => {
        if (change === 'selection') editor.setSelectionRange(5, 7, 'forward');
        await act(async () => {
          if (change === 'backdrop') cancel.closest('.modal-backdrop')!
            .dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
          else cancel.click();
        });
        if (change === 'edit') {
          await typeDraft('A later change');
          await typeDraft('Review this before moving');
          editor.setSelectionRange(3, 13, 'backward');
        }
        if (change === 'other focus') other.focus();
        if (change === 'blur') window.dispatchEvent(new Event('blur'));
      });
      expect(document.activeElement).not.toBe(editor);
      if (change === 'other focus') expect(document.activeElement).toBe(other);
      if (change === 'selection') expect([editor.selectionStart, editor.selectionEnd, editor.selectionDirection])
        .toEqual([5, 7, 'forward']);
      expect(allCalls('discard_session_move')).toHaveLength(1);
      expect(allCalls('move_session')).toEqual([]);
      expectNoSubmissions();
    },
  );

  async function reviewDeletion(held = false) {
    await mount(false, false, 'build');
    const prior = bridge.invoke.getMockImplementation()!;
    let release!: (id: string) => void;
    const receipt = new Promise<string>(resolve => { release = resolve; });
    bridge.invoke.mockImplementation(async (name: string) => {
      if (name === 'prepare_session_delete') return held ? receipt : 'deletion-review';
      if (name === 'discard_session_delete') return;
      return prior(name);
    });
    const editor = await typeDraft('Check this text before continuing');
    editor.focus();
    editor.setSelectionRange(3, 13, 'backward');
    await key('k', true);
    await act(async () => row('Delete session…')!.click());
    const cancel = container.querySelector<HTMLButtonElement>('.delete-dialog .button:not(.button-danger)')!;
    const confirm = container.querySelector<HTMLButtonElement>('.delete-dialog .button-danger')!;
    expect(document.activeElement).toBe(cancel);
    expect(confirm.disabled).toBe(held);
    expect(allCalls('prepare_session_delete')).toHaveLength(1);
    return { editor, cancel, confirm, release };
  }

  it.each(['Cancel', 'Escape', 'pending'])('retains the exact backward selection after delete review %s', async action => {
    const { editor, cancel, release } = await reviewDeletion(action === 'pending');
    await closingFrame(async () => {
      await act(async () => {
        if (action === 'Cancel') cancel.click();
        else cancel.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
      });
    });
    expect(document.activeElement).toBe(editor);
    if (action === 'pending') {
      expect(allCalls('discard_session_delete')).toHaveLength(0);
      await act(async () => release('deletion-review'));
    }
    expect(document.activeElement).toBe(editor);
    expect([editor.selectionStart, editor.selectionEnd, editor.selectionDirection]).toEqual([3, 13, 'backward']);
    expect(editor.value).toBe('Check this text before continuing');
    expect(allCalls('discard_session_delete')).toEqual([['discard_session_delete', { reviewId: 'deletion-review' }]]);
    expect(allCalls('delete_session')).toEqual([]);
    expectNoSubmissions();
  });

  it.each(['selection', 'other focus', 'edit', 'blur', 'backdrop'])(
    'releases delete focus ownership after %s', async change => {
      const { editor, cancel } = await reviewDeletion();
      const other = container.appendChild(document.createElement('button'));
      await closingFrame(async () => {
        if (change === 'selection') editor.setSelectionRange(2, 9, 'forward');
        await act(async () => {
          if (change === 'backdrop') cancel.closest('.modal-backdrop')!
            .dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
          else cancel.click();
        });
        if (change === 'edit') {
          await typeDraft('Temporary change');
          await typeDraft('Check this text before continuing');
          editor.setSelectionRange(3, 13, 'backward');
        }
        if (change === 'other focus') other.focus();
        if (change === 'blur') window.dispatchEvent(new Event('blur'));
      });
      expect(document.activeElement).not.toBe(editor);
      if (change === 'other focus') expect(document.activeElement).toBe(other);
      if (change === 'selection') expect([editor.selectionStart, editor.selectionEnd, editor.selectionDirection])
        .toEqual([2, 9, 'forward']);
      expect(allCalls('discard_session_delete')).toHaveLength(1);
      expect(allCalls('delete_session')).toEqual([]);
      expectNoSubmissions();
    },
  );

  it('never returns to the old edit after accepting a delete review', async () => {
    const { editor, cancel, confirm } = await reviewDeletion();
    const focus = vi.spyOn(editor, 'focus');
    await closingFrame(async () => {
      await act(async () => confirm.click());
      await act(async () => cancel.click());
    });
    expect(focus).not.toHaveBeenCalled();
    expect(allCalls('discard_session_delete')).toHaveLength(0);
    const undo = container.querySelector<HTMLButtonElement>('[aria-label="Undo delete session"]')!;
    await act(async () => undo.click());
    expect(allCalls('discard_session_delete')).toHaveLength(1);
    expect(allCalls('delete_session')).toEqual([]);
    expectNoSubmissions();
  });

  it('uses the active composer for file context and disables it in shell mode', async () => {
    await mount(false, false, 'build');
    const draft = await typeDraft('review');
    draft.setSelectionRange(6, 6);
    await key('u');
    // In the preview there is no native picker, so the existing attach action opens @.
    expect(draft.value).toBe('review @');
    await key('k', true);
    expect(row('Attach file…')?.getAttribute('aria-disabled')).toBeNull();
    await act(async () => row('Attach file…')!.click());
    expect(draft.value).toBe('review @ @');
    await key('x', true);
    await key('k', true);
    expect(row('Attach file…')?.getAttribute('aria-disabled')).toBe('true');
    expectNoSubmissions();
  });
});

describe('Background a running shell', () => {
  const started = { type: 'tool_call_started', name: 'bash', session_id: owner.id,
    message_id: 'assistant-a', call_id: 'shell-a', arguments: { command: 'dev' } } as const;
  const progress = { type: 'tool_call_progress', session_id: owner.id,
    call_id: 'shell-a', delta: 'Running in foreground' } as const;
  const emit = (payload: AgentEvent) => act(async () => { bridge.agentEvent?.({ payload }); });
  const button = () => container.querySelector<HTMLButtonElement>('[aria-label="Move commands to background"]');
  const transfers = () => bridge.invoke.mock.calls.filter(([name]) => name === 'background_session_shells');

  it('offers Ctrl+B after launch, keeps the draft and transfers only visible live calls', async () => {
    await mount(true, false, 'build');
    const input = await typeDraft('Keep these edits');
    await emit(started);
    expect(button()).toBeNull();
    await emit(progress);
    expect(button()?.disabled).toBe(false);
    await emit({ ...started, name: 'read', call_id: 'other' });
    await emit({ ...started, call_id: 'shell-b' });
    await emit({ ...progress, call_id: 'shell-b' });
    await emit({ ...started, call_id: 'unapproved' });
    const key = new KeyboardEvent('keydown', { key: 'b', ctrlKey: true, bubbles: true, cancelable: true });
    bridge.invoke.mockResolvedValueOnce(2);
    await act(async () => { input.dispatchEvent(key); });
    expect(key.defaultPrevented).toBe(true);
    expect(transfers()).toEqual([['background_session_shells', {
      sessionId: owner.id, workspace: '/work/demo', messageId: 'assistant-a', callIds: ['shell-a', 'shell-b'],
    }]]);
    expect(input.value).toBe('Keep these edits');
    expectNoSubmissions();
    await emit({ ...started, type: 'tool_call_completed', output: 'done', is_error: false, truncated: false });
    await emit({ ...started, type: 'tool_call_completed', call_id: 'shell-b', output: 'done', is_error: false, truncated: false });
    expect(button()).toBeNull();
  });

  const shortcut = (repeat = false) => {
    const event = new KeyboardEvent('keydown', { key: 'b', ctrlKey: true, repeat, bubbles: true, cancelable: true });
    window.dispatchEvent(event);
    return event.defaultPrevented;
  };
  const completed = (call_id: string) => ({
    ...started, type: 'tool_call_completed', call_id, output: 'done', is_error: false, truncated: false,
  } as const);

  it('honors the foreground signal after a long approval and retires a pending hint on completion', async () => {
    await mount(true, false, 'build');
    vi.useFakeTimers();
    try {
      const advance = (ms: number) => act(() => { vi.advanceTimersByTime(ms); });
      const hint = () => container.querySelector<HTMLButtonElement>('.background-shell-hint');
      await emit(started);
      advance(4000);
      expect(button()).toBeNull();
      expect(hint()).toBeNull();
      await emit(progress);
      advance(999);
      expect(hint()).toBeNull();
      await emit(completed('shell-a'));
      advance(50);
      expect(hint()).toBeNull();
      await emit({ ...started, call_id: 'next' });
      await emit({ ...progress, call_id: 'next' });
      advance(900);
      await emit({ type: 'text_delta', delta: 'Live', session_id: owner.id, message_id: 'assistant-a' });
      advance(100);
      const action = hint()!;
      expect(action.getAttribute('aria-keyshortcuts')).toBe('Control+B');
      await emit({ type: 'permission_requested', request: {
        id: 'other', session_id: owner.id, action: 'shell', target: 'next command',
      } });
      expect(hint()).toBeNull();
      expect(button()).toBeNull();
      await act(async () => { action.click(); shortcut(); });
      expect(transfers()).toHaveLength(0);
      expectNoSubmissions();
    } finally {
      vi.useRealTimers();
    }
  });

  it('intersects launch sets when the host publishes new calls before the next render', async () => {
    await mount(true, false, 'build');
    await emit(started);
    await emit(progress);
    await emit({ ...started, call_id: 'shell-b' });
    await emit({ ...progress, call_id: 'shell-b' });
    bridge.invoke.mockResolvedValueOnce(1);
    await act(async () => {
      bridge.agentEvent?.({ payload: completed('shell-a') });
      bridge.agentEvent?.({ payload: { ...started, call_id: 'shell-c' } });
      bridge.agentEvent?.({ payload: { ...progress, call_id: 'shell-c' } });
      shortcut();
    });
    expect(transfers()).toEqual([['background_session_shells', {
      sessionId: owner.id, workspace: '/work/demo', messageId: 'assistant-a', callIds: ['shell-b'],
    }]]);
    bridge.invoke.mockResolvedValueOnce(1);
    await act(async () => { button()!.click(); });
    expect(transfers()[1]).toEqual(['background_session_shells', {
      sessionId: owner.id, workspace: '/work/demo', messageId: 'assistant-a', callIds: ['shell-c'],
    }]);
    expect(button()).toBeNull();
    await act(async () => { expect(shortcut()).toBe(true); });
    expect(transfers()).toHaveLength(2);
    expectNoSubmissions();
  });

  it('pins the command palette action to launches on display when the menu opened', async () => {
    Element.prototype.scrollIntoView = vi.fn();
    await mount(true, false, 'build');
    await emit(started);
    await emit(progress);
    await act(async () => { window.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'k', code: 'KeyK', shiftKey: true, ctrlKey: true, bubbles: true, cancelable: true,
    })); });
    const row = () => container.querySelector<HTMLElement>('.palette-command-row[aria-label="Move commands to background"]');
    expect(row()?.querySelector('kbd')?.textContent).toBe('Ctrl+B');
    await emit({ ...started, call_id: 'shell-b' });
    await emit({ ...progress, call_id: 'shell-b' });
    bridge.invoke.mockResolvedValueOnce(1);
    await act(async () => { row()!.click(); });
    expect(transfers()).toEqual([['background_session_shells', {
      sessionId: owner.id, workspace: '/work/demo', messageId: 'assistant-a', callIds: ['shell-a'],
    }]]);
    expect(button()?.disabled).toBe(false);
    expectNoSubmissions();
  });

  it('allows an explicit retry after partial handoff, without retrying automatically or moving new calls', async () => {
    await mount(true, false, 'build');
    await emit(started);
    await emit(progress);
    await emit({ ...started, call_id: 'shell-b' });
    await emit({ ...progress, call_id: 'shell-b' });
    bridge.invoke.mockResolvedValueOnce(1);
    await act(async () => { shortcut(); });
    expect(button()?.disabled).toBe(false);
    await emit(completed('shell-a'));
    await act(async () => { shortcut(true); });
    expect(transfers()).toHaveLength(1);
    bridge.invoke.mockResolvedValueOnce(0);
    await act(async () => { button()!.click(); });
    expect(transfers()[1]).toEqual(['background_session_shells', {
      sessionId: owner.id, workspace: '/work/demo', messageId: 'assistant-a', callIds: ['shell-b'],
    }]);
    expect(container.textContent).toContain('No command moved');
    expect(button()?.disabled).toBe(false);
    expectNoSubmissions();
  });

  it('keeps a pending click bound to one launch and never doubles the request', async () => {
    await mount(true, false, 'build');
    await emit(started);
    await emit(progress);
    let finish!: (value: number) => void;
    bridge.invoke.mockImplementationOnce(() => new Promise<number>((resolve) => { finish = resolve; }));
    await act(async () => { button()!.click(); button()!.click(); });
    expect(transfers()).toHaveLength(1);
    expect(button()?.disabled).toBe(true);
    await act(async () => { finish(1); });
    expect(container.textContent).toContain('Command moved to the background.');
    expect(button()).toBeNull();
    await act(async () => { expect(shortcut()).toBe(true); });
    expect(transfers()).toHaveLength(1);
    await emit(completed('shell-a'));
    await act(async () => { expect(shortcut(true)).toBe(true); });
    expect(container.querySelector('.composer-input')).not.toBeNull();
  });
});

describe('Configuration reload in the current chat', () => {
  const requests = (command: string) => bridge.invoke.mock.calls.filter(([cmd]) => cmd === command);
  function handleReload(callback: () => Promise<WorkspaceSnapshot>) {
    const invoke = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation((cmd: string, ...args: unknown[]) =>
      cmd === 'reload_workspace' ? callback() : invoke(cmd, ...args));
  }
  async function reload() {
    await typeDraft('/reload');
    expect(container.querySelector('.composer-popup-name')?.textContent).toBe('/reload');
    await enterDraft();
  }

  it('keeps a new thread unsaved after a failed palette reload', async () => {
    await mount(false, false, 'build', true);
    const editor = await typeDraft('Private unsent request');
    handleReload(async () => { throw new Error('Check the global settings.'); });
    const { row } = await reloadCommand('/reload');
    await act(async () => row.click());
    expect(requests('reload_workspace')).toEqual([['reload_workspace', {
      target: { workspace: '/work/demo', session_id: null, model: 'test', agent: 'build' },
    }]]);
    expect(editor.value).toBe('Private unsent request');
    expect(container.textContent).toContain('Check the global settings.');
    expect(container.textContent).not.toContain('Workspace settings reloaded.');
    expect(requests('new_session')).toEqual([]);
    expectNoSubmissions();
  });

  it.each(['busy', 'worker'])('keeps reload disabled for %s', async kind => {
    await mount(kind === 'busy', false, kind === 'busy' ? 'build' : undefined);
    const { row, enter } = await reloadCommand();
    expect(row.getAttribute('aria-disabled')).toBe('true');
    await act(async () => row.click());
    await enter();
    expect(requests('reload_workspace')).toEqual([]);
    expectNoSubmissions();
  });

  it('retires an offered reload when a new turn starts, even before React draws the disabled row', async () => {
    await mount(false, false, 'build');
    const { row, enter } = await reloadCommand();
    expect(row.getAttribute('aria-disabled')).not.toBe('true');
    await act(async () => {
      bridge.agentEvent?.({ payload: {
        type: 'external_prompt', session_id: owner.id, workspace_path: '/work/demo',
        message_id: '81230000-1111-4111-8111-222233334444', text: 'New message from this project',
      } });
      row.click();
    });
    await enter();
    expect(requests('reload_workspace')).toEqual([]);
    expect(requests('cancel_turn')).toEqual([]);
    expectNoSubmissions();
  });

  it('rejects a reused chat id, keeps the prompt and avoids the stale success notice', async () => {
    await mount(false, false, 'build');
    const editor = await typeDraft('Keep local');
    handleReload(async () => snapshot({ ...owner, created_at: 888 }, false));
    const { enter } = await reloadCommand('Reload workspace settings');
    await enter();
    expect(requests('reload_workspace')).toHaveLength(1);
    expect(container.textContent).not.toContain('Workspace settings reloaded.');
    expect(editor.value).toBe('Keep local');
    expectNoSubmissions();
  });

  it('loads the runtime on explicit request, then refreshes the menu without posting a message', async () => {
    await mount(false, false, 'build');
    expect(requests('reload_workspace')).toHaveLength(0);
    const menu = requests('get_composer_menu').length;
    handleReload(async () => snapshot(owner, false));
    await reload();
    expect(requests('reload_workspace')).toEqual([['reload_workspace', {
      target: { workspace: '/work/demo', session_id: owner.id, model: 'test', agent: 'build' },
    }]]);
    expect(requests('get_composer_menu').length).toBeGreaterThan(menu);
    expect(container.textContent).toContain('Workspace settings reloaded.');
    expectNoSubmissions();
  });

  it('keeps the chat usable after a failed reload and ignores another session in a late reply', async () => {
    await mount(false, false, 'build');
    handleReload(async () => { throw new Error('Check the global settings.'); });
    await reload();
    expect(container.textContent).toContain('Check the global settings.');
    expect(container.textContent).not.toContain('Workspace settings reloaded.');
    handleReload(async () => snapshot(worker, false));
    await reload();
    expect(requests('reload_workspace')).toHaveLength(2);
    expect(container.textContent).not.toContain('Workspace settings reloaded.');
    expect(container.textContent).toContain('Review the results');
    expect((await typeDraft('Keep editing')).value).toBe('Keep editing');
    expectNoSubmissions();
  });

  it('does not reload a running foreground turn', async () => {
    await mount(true, false, 'build');
    await reload();
    expect(requests('reload_workspace')).toHaveLength(0);
    expect(container.textContent).toContain('Wait for the running turn');
    expectNoSubmissions();
  });
});

describe('project rule ownership', () => {
  const request = { id: '30000000-1000-4000-8000-100000000001', session_id: owner.id,
    action: 'shell' as const, target: 'src\\a  *[unit]?\t\n\u202e ' };
  const calls = (command: string) => bridge.invoke.mock.calls.filter(([name]) => name === command);
  const trigger = () => container.querySelector<HTMLButtonElement>('.permission-rule-trigger');
  const emit = (payload: AgentEvent) => act(async () => { bridge.agentEvent?.({ payload }); });
  const inspect = () => act(async () => { trigger()!.click(); });
  beforeEach(() => {
    const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    return () => focus.mockRestore();
  });

  async function start(kind = 'direct') {
    await mount(kind !== 'idle', false, 'build');
    const metadata = { currentWindow: { label: 'main' }, currentWebview: { label: kind === 'detached' ? 'settings' : 'main' } };
    vi.stubGlobal('__TAURI_INTERNALS__', { metadata });
    const invoke = bridge.invoke.getMockImplementation()!;
    let finish!: (value: string) => void;
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name === 'can_deny_permission_with_feedback') return kind !== 'unverified';
      if (name === 'preview_permission_rule') return new Promise<string>(done => { finish = done; });
      return invoke(name, args);
    });
    const item = kind === 'child' ? { ...request, session_id: worker.id }
      : kind === 'history' ? { ...request, action: 'read' as const, target: 'history://earlier' }
      : kind === 'attachment' ? { ...request, action: 'read' as const, description: 'Preview the selected workspace file for a chat attachment.' }
      : kind === 'masked' ? { ...request, target: 'echo [Hidden] suffix' } : request;
    await emit({ type: 'permission_requested', request: item });
    return { metadata, resolve: (pattern: string) => act(async () => finish(pattern)) };
  }

  it('reads only on demand and discards a late result after the displayed prompt changes', async () => {
    const { resolve } = await start();
    expect(trigger()).not.toBeNull();
    expect(calls('preview_permission_rule')).toEqual([]);
    await inspect();
    expect(calls('preview_permission_rule')).toEqual([['preview_permission_rule', {
      requestId: request.id, sessionId: owner.id, action: request.action, target: request.target,
    }]]);
    const second = { ...request, id: '30000000-1000-4000-8000-100000000002', target: 'new command' };
    await emit({ type: 'permission_requested', request: second });
    expect(container.querySelector('.permission-rule')).not.toBeNull();
    await emit({ type: 'permission_resolved', request_id: request.id, decision: 'deny' });
    await resolve('"retired pattern"');
    expect(container.querySelector('.permission-target')?.textContent).toBe(second.target);
    expect(container.textContent).not.toContain('retired pattern');
    expect(JSON.stringify(localStorage)).not.toContain('retired pattern');
    expect(calls('reply_permission')).toEqual([]);
    expectNoSubmissions();
  });

  it.each(['before', 'during'])('rechecks the main window %s a read', async phase => {
    const { metadata, resolve } = await start();
    if (phase === 'before') metadata.currentWindow.label = 'settings';
    await inspect();
    if (phase === 'during') {
      metadata.currentWebview.label = 'settings';
      await resolve('"wrong view"');
    }
    expect(calls('preview_permission_rule')).toHaveLength(phase === 'before' ? 0 : 1);
    expect(container.textContent).toContain('Rule preview unavailable');
    expect(container.textContent).not.toContain('wrong view');
    expect(container.querySelector('[data-decision]')).toBeNull();
    expect(calls('reply_permission')).toEqual([]);
  });

  it.each(['idle', 'child', 'history', 'attachment', 'masked', 'unverified', 'detached'])(
    'keeps %s requests outside the project rule reader', async kind => {
      await start(kind);
      expect(container.querySelector('.permission-dialog')).not.toBeNull();
      expect(trigger()).toBeNull();
      await act(async () => { document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'p', bubbles: true })); });
      expect(calls('preview_permission_rule')).toEqual([]);
      expect(calls('reply_permission')).toEqual([]);
    },
  );
});

describe('nested worker navigation', () => {
  const originalScroll = Element.prototype.scrollIntoView;
  beforeEach(() => { Element.prototype.scrollIntoView = vi.fn(); });
  afterEach(() => { Element.prototype.scrollIntoView = originalScroll; });
  const leaf = { ...worker, id: '10000000-1000-4000-8000-000000000051', title: 'Trace parser', parent_id: worker.id };
  const sibling = { ...leaf, id: '10000000-1000-4000-8000-000000000052', title: 'Trace lexer' };
  const separate = { ...owner, id: '10000000-1000-4000-8000-000000000053', title: 'Independent chat' };
  const sessions = [owner, worker, leaf, sibling, separate];
  const calls = (cmd: string) => bridge.invoke.mock.calls.filter(([name]) => name === cmd);
  const element = <T extends HTMLElement = HTMLElement>(query: string) => {
    const el = document.querySelector<T>(query);
    if (!el) throw new Error('Missing element ' + query);
    return el;
  };
  const press = async (target: HTMLElement, key: string, options: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...options });
    await act(async () => { target.focus(); target.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  const click = (query: string) => act(async () => element(query).click());
  const row = (id: string) => '.session-row[data-session-id="' + id + '"]';
  const workerRow = (name: string) => '.palette-worker-row[aria-label="' + name + '"]';
  const command = (name: string) => '.palette-command-row[aria-label="' + name + '"]';
  const search = (term: string) => act(async () => {
    const input = element<HTMLInputElement>('.palette-panel input');
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, term);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  const openCommands = () => press(element('.session-row.is-active'), 'k', { code: 'KeyK', ctrlKey: true });
  const active = (session: SessionDto) => {
    expect(element(row(session.id)).getAttribute('aria-current')).toBe('true');
  };
  const ask = (id: string) => act(async () => bridge.agentEvent?.({ payload: {
    type: 'permission_requested', request: { id: 'permission', action: 'edit', session_id: id, target: 'readme.txt' },
  } }));
  async function start(initial: SessionDto = owner, rows = sessions, running?: SessionDto) {
    const display = (selected: SessionDto) => ({
      ...snapshot(selected, running === selected), sessions: rows,
      running_session_id: running?.id ?? null, running_session_ids: running ? [running.id] : [],
    });
    bridge.invoke.mockImplementation(async (cmd: string, args?: { sessionId: string }) => {
      switch (cmd) {
        case 'bootstrap': return display(initial);
        case 'load_session': return display(rows.find((entry) => entry.id === args?.sessionId)!);
        case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
        case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
        case 'reply_permission': return true;
        case 'pending_questions': case 'pending_secret_requests': case 'list_empty_sessions': case 'list_projects': return [];
        default: throw new Error('Unexpected native command ' + cmd);
      }
    });
    saveDrafts({ [draftStorageKey(owner.id)]: 'Do not change this draft' });
    saveQueueStore(enqueuePrompt(loadQueueStore(), worker.id, 'Earlier queued worker prompt').store);
    await act(async () => root.render(createElement(App)));
  }

  const loadWorker = (from: SessionDto[], to: SessionDto[]) => ['load_session', {
    sessionId: to[0].id, target: {
      workspace: '/work/demo', created_at: to[0].created_at, parent_id: to[0].parent_id,
      worker: { from: from.map(identity), to: to.map(identity) },
    },
  }];

  it('binds regular sidebar selection to the listed row without implying a worker action', async () => {
    await start();
    await click(row(leaf.id));
    active(leaf);
    expect(calls('load_session')).toEqual([['load_session', {
      sessionId: leaf.id, target: { workspace: '/work/demo', created_at: leaf.created_at, parent_id: worker.id },
    }]]);
    expect(calls('open_session_anywhere')).toEqual([]);
    expectNoSubmissions();
  });

  it.each(['message', 'new listing'])('ignores a late sidebar reply for a different owner (%s)', async reason => {
    await start();
    const host = bridge.invoke.getMockImplementation()!;
    let finish!: () => void;
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name !== 'load_session') return host(name, args);
      await new Promise<void>(resolve => { finish = resolve; });
      const detail = snapshot(leaf, false);
      return { ...detail, messages: [{ ...detail.messages[0],
        session_id: reason === 'message' ? sibling.id : leaf.id,
        parts: [{ type: 'text', text: 'Outdated sidebar result' }],
      }] };
    });
    await click(row(leaf.id));
    expect(calls('load_session')).toEqual([['load_session', {
      sessionId: leaf.id, target: { workspace: '/work/demo', created_at: leaf.created_at, parent_id: worker.id },
    }]]);
    if (reason === 'new listing') {
      await act(async () => bridge.agentEvent?.({ payload: {
        type: 'session_created', session_id: leaf.id, parent_id: worker.id, title: 'Confirmed replacement',
        mode: leaf.mode, model_id: leaf.model_id, workspace_path: '/work/demo', created_at: leaf.created_at + 1,
      } }));
      expect(element(row(leaf.id)).textContent).toContain('Confirmed replacement');
    }
    await act(async () => finish());
    active(owner);
    expect(element<HTMLTextAreaElement>('.composer-input').value).toBe('Do not change this draft');
    expect(container.textContent).not.toContain('Outdated sidebar result');
    expect(calls('open_session_anywhere')).toEqual([]);
    expectNoSubmissions();
  });

  it.each(['creation', 'parent', 'id', 'message', 'refusal'])(
    'retains the source draft and view after a mismatched worker selection (%s)', async reason => {
      await start();
      const host = bridge.invoke.getMockImplementation()!;
      bridge.invoke.mockImplementation(async (name, args) => {
        if (name !== 'load_session') return host(name, args);
        if (reason === 'refusal') throw new Error('Display changed.');
        const incoming = {
          ...leaf,
          ...(reason === 'creation' && { created_at: leaf.created_at + 1 }),
          ...(reason === 'parent' && { parent_id: owner.id }),
          ...(reason === 'id' && { id: sibling.id }),
        };
        const reply = snapshot(incoming, false);
        return { ...reply, messages: [{ ...reply.messages[0],
          session_id: reason === 'message' ? sibling.id : incoming.id,
          parts: [{ type: 'text', text: 'Wrong transcript' }],
        }] };
      });
      await click('.worker-picker-trigger');
      await click(workerRow(leaf.title));
      expect(calls('load_session')).toEqual([loadWorker([owner], [leaf, worker, owner])]);
      active(owner);
      expect(element<HTMLTextAreaElement>('.composer-input').value).toBe('Do not change this draft');
      expect(container.textContent).not.toContain('Wrong transcript');
      expect(calls('open_session_anywhere')).toEqual([]);
      expectNoSubmissions();
    },
  );

  it('opens a second-level worker from the scoped picker, jumps to its immediate parent and restores the root draft', async () => {
    await start();
    expect(element(row(leaf.id)).dataset.workerDepth).toBe('2');
    expect(element(row(worker.id)).dataset.workerDepth).toBe('1');
    const down = { ctrlKey: true, altKey: true, code: 'ArrowDown' };
    expect(await press(element('.composer-input'), 'ArrowDown', down)).toBe(false);
    expect(document.querySelector('.palette-panel')).toBeNull();
    expect(await press(element(row(owner.id)), 'ArrowDown', down)).toBe(true);
    expect(element('.palette-panel').getAttribute('aria-label')).toBe('Browse workers');
    expect(document.querySelector(workerRow(separate.title))).toBeNull();
    expect(element(workerRow(owner.title)).getAttribute('aria-disabled')).toBe('true');
    await search('trace parser');
    expect(document.querySelectorAll('.palette-worker-row')).toHaveLength(1);
    expect(element(workerRow(leaf.title)).getAttribute('aria-description')).toContain(worker.title);
    await press(element('.palette-panel input'), 'Enter');
    active(leaf);
    expect(element('.worker-transcript').textContent).toContain('Send follow-ups in the root chat');
    expect(document.querySelector('.composer-input, .followup-queue')).toBeNull();
    await click('.worker-transcript button:last-child');
    active(worker);
    expect(document.querySelector('.composer-input, .followup-queue')).toBeNull();
    expect(await press(element(row(worker.id)), 'ArrowUp', {
      ctrlKey: true, altKey: true, code: 'ArrowUp',
    })).toBe(true);
    active(owner);
    expect(element<HTMLTextAreaElement>('.composer-input').value).toBe('Do not change this draft');
    expect(calls('load_session').map((args) => args[1].sessionId)).toEqual([leaf.id, worker.id, owner.id]);
    expect(calls('load_session')).toEqual([
      loadWorker([owner], [leaf, worker, owner]),
      loadWorker([leaf, worker, owner], [worker, owner]),
      loadWorker([worker, owner], [owner]),
    ]);
    expect(calls('open_session_anywhere')).toEqual([]);
    expect(calls('search_workspace_files')).toEqual([]);
    expectNoSubmissions();
  });

  it('cycles within a single parent and disables mutating commands while worker copy and fork remain available', async () => {
    await start(leaf);
    expect(element<HTMLButtonElement>('button[aria-label="Undo"]').disabled).toBe(true);
    expect(element<HTMLButtonElement>('button[aria-label="Redo"]').disabled).toBe(true);
    await openCommands();
    for (const name of ['Compact context', 'Undo latest snapshot', 'Redo', 'Rename session…']) {
      expect(element(command(name)).getAttribute('aria-disabled')).toBe('true');
      await click(command(name));
    }
    expect(element(command('Fork session')).getAttribute('aria-disabled')).toBeNull();
    expect(element(command('Copy session ID')).getAttribute('aria-disabled')).toBeNull();
    await click(command('Next worker'));
    active(sibling);
    await openCommands();
    await click(command('Previous worker'));
    active(leaf);
    await openCommands();
    await click(command('Open root chat'));
    active(owner);
    expect(calls('load_session')).toEqual([
      loadWorker([leaf, worker, owner], [sibling, worker, owner]),
      loadWorker([sibling, worker, owner], [leaf, worker, owner]),
      loadWorker([leaf, worker, owner], [owner]),
    ]);
    for (const blocked of ['undo_snapshot', 'redo_snapshot', 'compact_now', 'rename_session']) {
      expect(calls(blocked)).toHaveLength(0);
    }
    expectNoSubmissions();
  });

  it('retains an active nested branch when Recent folds and shows a running sibling without cancelling', async () => {
    localStorage.setItem('truongcode.tab-sections.v1', JSON.stringify([{
      workspace: '/work/demo', id: 'first', name: 'Work', members: [owner.id, separate.id], recentFolded: true,
    }]));
    await start(leaf, sessions, sibling);
    active(leaf);
    expect(element(row(leaf.id)).dataset.sectionMember).toBe('first');
    expect(element(row(sibling.id)).dataset.running).toBe('true');
    expect(document.querySelector(row(separate.id))).toBeNull();
    await click('.worker-picker-trigger');
    expect(element(workerRow(sibling.title)).textContent).toContain('Running');
    await click(workerRow(owner.title));
    active(owner);
    expect(calls('cancel_turn')).toHaveLength(0);
    expectNoSubmissions();
  });

  it('holds the current transcript after a mismatched parent reply and never adopts the wrong draft', async () => {
    await start(leaf);
    bridge.invoke.mockResolvedValueOnce(snapshot(separate, false));
    await click('.worker-transcript button:last-child');
    active(leaf);
    expect(document.querySelector('.composer-input')).toBeNull();
    await click('.worker-transcript button:first-child');
    active(owner);
    expect(element<HTMLTextAreaElement>('.composer-input').value).toBe('Do not change this draft');
    expectNoSubmissions();
  });

  it('keeps orphaned transcripts read-only and only offers one-time decisions for unknown ancestry', async () => {
    saveAccessModes({ [owner.id]: 'acceptAll', [worker.id]: 'acceptAll', [leaf.id]: 'acceptAll' });
    await start(leaf, [owner, leaf]);
    active(leaf);
    expect(element('.worker-transcript').textContent).toContain('Parent chat unavailable');
    expect(element<HTMLButtonElement>('.worker-transcript button').disabled).toBe(true);
    expect(document.querySelector('.composer-input, .worker-picker-trigger')).toBeNull();
    await press(element(row(leaf.id)), 'ArrowUp', { ctrlKey: true, altKey: true, code: 'ArrowUp' });
    expect(calls('load_session')).toHaveLength(0);
    await ask(leaf.id);
    const modal = element('.permission-dialog');
    expect(element('#permission-origin').textContent).toBe('Chat and project unverified');
    expect(modal.textContent).not.toMatch(/Accept all in this chat|Always allow|Allow always/i);
    expect(calls('reply_permission')).toHaveLength(0);
    expectNoSubmissions();
  });

  it('gives pending permission priority over the picker and restores only the verified root mode', async () => {
    saveAccessModes({ [worker.id]: 'acceptAll', [leaf.id]: 'acceptAll' });
    await start();
    await click('.worker-picker-trigger');
    await ask(leaf.id);
    expect(document.querySelector('.palette-panel')).toBeNull();
    expect(element('.permission-dialog').textContent).toContain('Accept all in this chat');
    expect(element('#permission-origin').textContent).toBe('Current chat · Worker #1000…000051 · Current project');
    expect(calls('reply_permission')).toHaveLength(0);
    await press(element(row(owner.id)), 'ArrowDown', { ctrlKey: true, altKey: true, code: 'ArrowDown' });
    expect(document.querySelector('.palette-panel')).toBeNull();
    expect(calls('load_session')).toHaveLength(0);
    expectNoSubmissions();
  });

  it('identifies the root behind each queued check without revealing hidden titles or paths', async () => {
    const twin = { ...separate, title: owner.title };
    const agent = { ...leaf, parent_id: twin.id, title: 'Hidden child title' };
    await start(owner, [owner, twin, agent], twin);
    const request = { id: 'one', session_id: agent.id, action: 'shell' as const, target: 'echo shared' };
    const emit = (payload: AgentEvent) => act(async () => bridge.agentEvent?.({ payload }));
    await emit({ type: 'permission_requested', request });
    const first = element('[data-decision="allow"]');
    expect(document.activeElement).toBe(first);
    expect(element('#permission-origin').textContent)
      .toBe('Background chat #1000…000053 · Worker #1000…000051 · Current project');
    expect(element('.permission-dialog').textContent).not.toMatch(/Main conversation|Hidden child title|\/work\/|10000000-/);
    await emit({ type: 'permission_requested', request: { ...request, id: 'two', session_id: owner.id } });
    expect(document.activeElement).toBe(first);
    expect(element('#permission-origin').textContent).toContain('#1000…000053');
    await emit({ type: 'permission_resolved', request_id: request.id, decision: 'deny' });
    expect(first.isConnected).toBe(false);
    expect(element('#permission-origin').textContent).toBe('Current chat · Current project');
    expect(element('.permission-target').textContent).toBe(request.target);
    expect(document.activeElement).toBe(element('[data-decision="allow"]'));
    expect(calls('reply_permission')).toEqual([]);
    expectNoSubmissions();
  });
});
