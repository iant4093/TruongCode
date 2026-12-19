// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, ComposerCommand, SessionDto, WorkspaceSnapshot } from '../contract';
import { draftStorageKey, saveDrafts } from '../lib/drafts';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { model } from './fixtures';
import { enqueuePrompt, loadQueueStore, queueForSession, saveQueueStore } from '../lib/followups';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(),
  title: vi.fn(),
  cd: vi.fn(),
  commands: [] as ComposerCommand[],
  agentEvent: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
// Avoid starting xterm's canvas probes in jsdom.
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.agentEvent) => {
    if (name === 'agent-event') bridge.agentEvent = receive;
    return () => {};
  },
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const owner: SessionDto = {
  id: '10000000-1000-4000-8000-100000000001', parent_id: null,
  title: 'Main conversation', mode: 'build', model_id: 'test', created_at: 1, updated_at: 2,
};
const worker: SessionDto = {
  ...owner, id: '10000000-1000-4000-8000-100000000002', parent_id: owner.id, title: 'Inspect files',
};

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
  bridge.agentEvent = null;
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
      case 'get_composer_menu': return {
        files: ['source files/example.rs', 'src/lib.rs'], commands: bridge.commands, skills: [], mcp_prompts: [],
      };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request ' + command);
    }
  });
  saveDrafts({ [draftStorageKey(owner.id)]: 'My parent draft' });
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

describe('Chat directory', () => {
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

  it('allows an existing custom command to shadow /cd', async () => {
    bridge.commands = [{ name: 'cd', template: 'Explain $ARGUMENTS', builtin: false, description: 'Docs', hint: null }];
    await mount(false, false, 'build');
    await typeDraft('/cd terms');
    bridge.invoke.mockResolvedValueOnce({ session_id: owner.id });
    await enterDraft();
    expect(bridge.invoke).toHaveBeenCalledWith('send_prompt', { prompt: 'Explain terms' });
    expect(bridge.cd).not.toHaveBeenCalled();
  });
});

describe('Generate title', () => {
  const target = { session_id: owner.id, workspace: '/work/demo', title: owner.title };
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
    expect(container.querySelector('.rename-dialog [role=alert]')?.textContent).toContain('Could not generate');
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
    expect(bridge.invoke).toHaveBeenCalledWith('load_session', { sessionId: owner.id });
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
    bridge.invoke.mockResolvedValueOnce([entry]);
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'p', code: 'KeyP', ctrlKey: true, bubbles: true, cancelable: true,
      }));
    });
    // Flush the empty-query search (setTimeout 0).
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
    const option = container.querySelector<HTMLElement>('[role="option"]');
    expect(option).not.toBeNull();
    bridge.invoke.mockResolvedValueOnce({
      ...entry, language: 'Rust', extension: 'rs', truncated: false, binary: false,
      size: 32, content: 'before\n  let x = 2;\nafter',
    });
    await act(async () => option?.click());
    expect(bridge.invoke).toHaveBeenCalledWith('read_workspace_file', { path: entry.path });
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
      prompt: 'Quoted context:\n> [File · src/main.rs:2]   let x = 2;\n\nMy parent draft',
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
    expectNoSubmissions();
  });

  it('shows passive source in a worker transcript', async () => {
    await mount(false);
    await openCode();
    expect(container.querySelector('.file-viewer-text')?.textContent).toBe('before');
    expect(container.querySelector('.file-context-bar')).toBeNull();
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
    expect(container.querySelector('#settings-panel-providers')).not.toBeNull();
    await shortcut('[');
    expect(container.querySelector('.composer-input')).not.toBeNull();
    expect(forward().disabled).toBe(false);
    await shortcut(']');
    expect(container.querySelector('#settings-panel-providers')).not.toBeNull();
    expect(calls()).toEqual([]);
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
    expect(input()?.getAttribute('aria-label')).toBe('Search projects, sessions and files');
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

  it('retains an archive after unsuccessful open and restores it only on successful navigation', async () => {
    await mount(false, false, 'build');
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
    bridge.invoke.mockRejectedValueOnce('workspace unavailable');
    await act(async () => container.querySelector<HTMLElement>('.palette-session-row')!.click());
    expect(allCalls('set_session_archived')).toHaveLength(1);
    await openArchives();
    bridge.invoke.mockResolvedValueOnce(snapshot(owner, false));
    await act(async () => container.querySelector<HTMLElement>('.palette-session-row')!.click());
    expect(bridge.invoke).toHaveBeenCalledWith('set_session_archived', { sessionId: owner.id, archived: false });
    expect(allCalls('open_session_anywhere')).toHaveLength(2);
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
