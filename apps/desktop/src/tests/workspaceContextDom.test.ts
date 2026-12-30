// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, onTestFinished, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, ReadLocalContext, WorkspaceContextPreview } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { session, snapshot, SESSION_ID, SESSION_ID_2 } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(),
  event: null as ((event: { payload: AgentEvent }) => void) | null,
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.event) => {
    if (name === 'agent-event') bridge.event = receive;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

let host: HTMLElement;
let root: Root;
const scroll = Element.prototype.scrollIntoView;
const path = 'app/src/Report Notes.rs';
const ticket = '00000001-2222-4333-8444-000000000001';
const preview = 'preview_workspace_context', attach = 'attach_workspace_context', discard = 'discard_workspace_context';
const displayTarget = { kind: 'chat', sessionId: SESSION_ID, workspace: '/work/demo', createdAt: session().created_at };
const calls = (command: string) => bridge.invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);
const field = () => host.querySelector<HTMLTextAreaElement>('textarea.composer-input')!;
const card = () => host.querySelector('[data-testid="composer-local-context"]');
const review = () => host.querySelector<HTMLButtonElement>('.composer-workspace-review button');
const dialog = () => document.querySelector<HTMLDialogElement>('dialog.workspace-context-review');
const spec = () => dialog()!.querySelector<HTMLInputElement>('input')!;
const control = (label: string) => [...dialog()!.querySelectorAll('button')].find(b => b.textContent === label)!;
const advance = (ms = 160) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const key = (key: string, init: KeyboardEventInit = {}, node: HTMLElement = field()) => act(async () => {
  node.dispatchEvent(new KeyboardEvent('keydown', { key, code: key, bubbles: true, cancelable: true, ...init }));
});
const click = (button: HTMLElement) => act(async () => button.click());
const text = (value: string, inputType = 'insertText', append = false) => act(async () => {
  const node = field();
  node.focus();
  node.setSelectionRange(append ? node.value.length : 0, node.value.length);
  const data = { inputType, bubbles: true, data: value };
  node.dispatchEvent(new InputEvent('beforeinput', data));
  const next = append ? node.value + value : value;
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(node, next);
  node.setSelectionRange(next.length, next.length);
  node.dispatchEvent(new InputEvent('input', data));
});
const draft = 'Inspect @Report#7-8';
const complete = 'Inspect @app/src/Report Notes.rs#7-8 ';
async function choose(value = draft) {
  await text(value);
  await advance();
  expect(review()).not.toBeNull();
}
const emit = (payload: AgentEvent) => act(async () => bridge.event!({ payload }));
const switchChat = () => click(host.querySelector<HTMLElement>('.session-row[data-session-id="' + SESSION_ID_2 + '"]')!);

const body = '7: <script>private text</script>\n8: example\n';
const file: ReadLocalContext = { name: 'Report Notes.rs#7-8', data: body, media_type: 'text/plain', size: body.length };
const response = { ticket, path, lines: '7-8', file };
let done: (result: WorkspaceContextPreview) => void;
let fail: (reason: string) => void;
let confirm: (result: ReadLocalContext) => void;
const resolve = (result: WorkspaceContextPreview = response) => act(async () => done(result));

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  const other = session({ id: SESSION_ID_2, title: 'Another chat' });
  const sessions = [session(), other];
  bridge.event = null;
  bridge.invoke.mockReset().mockImplementation(async (command: string) => {
    switch (command) {
      case 'bootstrap': return snapshot({ sessions });
      case 'load_session':
      case 'open_session_anywhere': return snapshot({ session: other, sessions });
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
      case 'get_composer_menu': return { files: ['Report-old.rs', 'literal#7.rs'], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      case 'send_prompt': return { session_id: SESSION_ID };
      case 'search_workspace_files': return [{ path, name: 'Report Notes.rs', dir: 'app/src' }];
      case 'cancel_workspace_file_search':
      case discard: return;
      case preview: return new Promise<WorkspaceContextPreview>((accept, deny) => { done = accept; fail = deny; });
      case attach: return new Promise<ReadLocalContext>(accept => { confirm = accept; });
      default: throw new Error('Unexpected host command');
    }
  });
  await act(async () => root.render(createElement(StrictMode, {}, createElement(App))));
  vi.stubGlobal('__TAURI_INTERNALS__', {});
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Element.prototype.scrollIntoView = scroll;
  vi.useRealTimers();
  vi.unstubAllGlobals();
  localStorage.clear();
  for (const name of ['read_workspace_file', 'read_local_context', 'pick_local_context',
    'send_prompt_to_session', 'steer_prompt']) expect(calls(name)).toEqual([]);
});

const inspectCommand = {
  name: 'inspectdocs', description: 'Inspect', builtin: false, hint: null,
  template: 'Inspect $ARGUMENTS', model: 'claude-sonnet-4-5',
};

async function menuWith(rows = [inspectCommand]) {
  const prior = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name, args) => name === 'get_composer_menu'
    ? { files: [], commands: rows, skills: [], mcp_prompts: [] } : prior(name, args));
  const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 1600);
  onTestFinished(() => clock.mockRestore());
}

it.each(['Enter', 'Tab'])('completes a custom command with %s and sends only its approved range with the selected model', async gesture => {
  await menuWith();
  await text('/inspectd');
  await key(gesture);
  expect(field().value).toBe('/inspectdocs ');
  expect(calls('send_prompt')).toEqual([]);
  await text('@Report#7-8', 'insertText', true);
  await advance();
  expect(calls(preview)).toEqual([]);
  await click(review()!);
  await resolve();
  expect(calls(attach)).toEqual([]);
  await click(control('Attach'));
  await act(async () => confirm(file));
  expect(field().value).toBe('/inspectdocs @app/src/Report Notes.rs#7-8 ');
  expect(calls('send_prompt')).toEqual([]);
  await key('Enter');
  expect(calls('send_prompt')).toEqual([{
    displayTarget,
    prompt: 'Inspect @app/src/Report Notes.rs#7-8\n\nAttachment references\n@app/src/Report Notes.rs#7-8 [local context 1 of 1, file]',
    overrides: { model: inspectCommand.model, agent: null, subtask: false },
    attachments: [{ media_type: file.media_type, name: file.name, data: file.data }],
  }]);
  expect(calls(preview)).toHaveLength(1);
  expect(calls(attach)).toEqual([{ ticket }]);
});

it.each(['custom', 'prompt', 'prompt with style', 'edited'])(
  'uses a reviewed range as a single positional value through Undo and Redo (%s)', async route => {
    const custom = route === 'custom';
    const command = custom ? '/inspectdocs' : '/demo:report';
    const prompt = {
      command: 'demo:report', name: 'report', server: 'demo', connection: 'current',
      hint: '<topic> [style]', description: 'Report', title: null,
      arguments: [
        { name: 'topic', required: true, description: null },
        { name: 'style', required: false, description: null },
      ],
    };
    const prior = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name === 'get_composer_menu') return {
        files: [], skills: [], mcp_prompts: [prompt],
        commands: [{ ...inspectCommand, template: 'Path=<$1> Style=<$2> Raw=<$ARGUMENTS>' }],
      };
      if (name === 'invoke_mcp_prompt') return { server: prompt.server, name: prompt.name, text: 'Generated report' };
      return prior(name, args);
    });
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 1600);
    onTestFinished(() => clock.mockRestore());
    await text(command.slice(0, -1));
    await key('Tab');
    expect(field().value).toBe(command + ' ');
    const token = '@' + path + '#7-8';
    await text('@Report#7-8', 'insertText', true);
    await advance();
    await key('F4');
    await resolve();
    expect(calls(attach)).toEqual([]);
    await click(control('Attach'));
    await act(async () => confirm(file));
    expect(field().value).toBe(command + ' ' + token + ' ');
    await key('z', { ctrlKey: true });
    expect(card()).toBeNull();
    expect(field().value).toBe(command + ' @Report#7-8');
    await key('y', { ctrlKey: true });
    expect(card()).not.toBeNull();
    expect(field().value).toBe(command + ' ' + token + ' ');
    if (route === 'edited') await text(field().value.replace('Report', 'Changed'));
    if (route !== 'prompt') await text('concise', 'insertText', true);
    expect(calls('invoke_mcp_prompt')).toEqual([]);
    expect(calls('send_prompt')).toEqual([]);
    if (route === 'edited') {
      expect(host.querySelector('.composer-mcp-hint-error')?.textContent).toContain('Too many arguments');
      await key('Enter');
      expect(calls('invoke_mcp_prompt')).toEqual([]);
      expect(calls('send_prompt')).toEqual([]);
      expect(card()).not.toBeNull();
      expect(field().value).toContain('Changed Notes.rs#7-8 concise');
    } else {
      expect(host.querySelector('.composer-mcp-hint-error')).toBeNull();
      await key('Enter');
      expect(calls('invoke_mcp_prompt')).toEqual(custom ? [] : [{
        expectedWorkspace: '/work/demo', expected: prompt,
        arguments: route === 'prompt' ? { topic: token } : { topic: token, style: 'concise' },
      }]);
      const generated = custom ? 'Path=<' + token + '> Style=<concise> Raw=<' + token + ' concise>' : 'Generated report';
      expect(calls('send_prompt')).toEqual([{
        displayTarget,
        prompt: generated + '\n\nAttachment references\n' + token + ' [local context 1 of 1, file]',
        ...(custom ? { overrides: { model: inspectCommand.model, agent: null, subtask: false } } : {}),
        attachments: [{ media_type: file.media_type, name: file.name, data: file.data }],
      }]);
    }
    expect(calls(preview)).toHaveLength(1);
    expect(calls(attach)).toEqual([{ ticket }]);
  },
);

it.each(['removed', 'renamed recipient', 'duplicate'])('holds a reviewed 64 KiB file after a %s command refresh', async change => {
  await menuWith();
  await text('/inspectd');
  await key('Enter');
  expect(field().value).toBe('/inspectdocs ');
  await text('@Report', 'insertText', true);
  await advance();
  await click(review()!);
  const large = { ...file, name: 'Report Notes.rs', data: 'é'.repeat(32 * 1024), size: 65536 };
  await resolve({ ...response, lines: null, file: large });
  await click(control('Attach'));
  await act(async () => confirm(large));
  const other = { ...inspectCommand, model: 'other' };
  const dismissThenSubmit = async () => {
    // Enter while Escape is still down dismisses the list without
    // submitting. Only a fresh press can exercise the command check.
    await key('Escape');
    await key('Enter');
    expect(calls('send_prompt')).toEqual([]);
    await act(async () => {
      field().dispatchEvent(new KeyboardEvent('keyup', { key: 'Enter', bubbles: true }));
      field().dispatchEvent(new KeyboardEvent('keyup', { key: 'Escape', bubbles: true }));
    });
    await key('Enter');
    await act(async () => {
      field().dispatchEvent(new KeyboardEvent('keyup', { key: 'Enter', bubbles: true }));
    });
  };
  await menuWith(change === 'removed' ? [] : change === 'duplicate' ? [inspectCommand, other] : [other]);
  await text('@more', 'insertText', true);
  await advance();
  await dismissThenSubmit();
  expect(calls('send_prompt')).toEqual([]);
  expect(field().value).toBe('/inspectdocs @app/src/Report Notes.rs @more');
  expect(card()?.textContent).toContain(large.name);
  expect(host.querySelector('.composer-media-conflict')?.textContent).toContain('command');
  expect(calls(attach)).toEqual([{ ticket }]);
  await menuWith();
  await text(' @resume', 'insertText', true);
  await advance();
  await dismissThenSubmit();
  const requests = calls('send_prompt');
  expect(requests).toHaveLength(1);
  expect(requests[0]).toMatchObject({ overrides: { model: inspectCommand.model }, attachments: [
    { media_type: large.media_type, name: large.name, data: large.data },
  ] });
  expect(calls(attach)).toEqual([{ ticket }]);
});

it('sends an explicitly approved file to a qualified command without rewriting the reasoning effort', async () => {
  const model = 'anthropic/claude-sonnet-4-5#X_HIGH';
  await menuWith([{ ...inspectCommand, model }]);
  await text('/inspectd');
  await key('Tab');
  await text('@Report#7-8', 'insertText', true);
  await advance();
  expect(calls(preview)).toEqual([]);
  await click(review()!);
  await resolve();
  expect(calls(attach)).toEqual([]);
  await click(control('Attach'));
  await act(async () => confirm(file));
  expect(calls('send_prompt')).toEqual([]);
  await key('Enter');
  expect(calls('send_prompt')).toEqual([{
    displayTarget,
    prompt: 'Inspect @app/src/Report Notes.rs#7-8\n\nAttachment references\n@app/src/Report Notes.rs#7-8 [local context 1 of 1, file]',
    overrides: { model, agent: null, subtask: false },
    attachments: [{ media_type: file.media_type, name: file.name, data: file.data }],
  }]);
  expect(calls(preview)).toHaveLength(1);
  expect(calls(attach)).toEqual([{ ticket }]);
});

it('does not redirect a selected worker command to a primary turn after a refresh', async () => {
  const worker = { ...inspectCommand, subtask: true };
  await menuWith([worker]);
  await text('/inspectd');
  await key('Tab');
  expect(field().value).toBe('/inspectdocs ');
  await menuWith();
  await text('@focus', 'insertText', true);
  await advance();
  await key('Escape');
  await key('Enter');
  expect(field().value).toBe('/inspectdocs @focus');
  expect(host.querySelector('.composer-media-conflict')?.textContent).toContain('command changed');
  expect(calls('send_prompt')).toEqual([]);
  expect(calls(preview)).toEqual([]);
  expect(calls(attach)).toEqual([]);
});

it('leaves an ambiguous custom command unselected and does not send it as ordinary text', async () => {
  await menuWith([inspectCommand, { ...inspectCommand, model: 'other' }]);
  await text('/inspectd');
  await key('Enter');
  expect(field().value).toBe('/inspectd');
  await text('/inspectdocs argument');
  await key('Enter');
  expect(host.querySelector('.composer-media-conflict')?.textContent).toContain('Multiple');
  expect(calls('send_prompt')).toEqual([]);
});

it('never reads unconfirmed content and keeps ordinary range insertion literal', async () => {
  await text(draft);
  expect(review()).toBeNull();
  await key('F4');
  await advance();
  expect(calls('search_workspace_files')).toMatchObject([{ query: 'Report', expectedWorkspace: '/work/demo' }]);
  expect(review()?.textContent).toContain('Review lines');
  await key('F4', { repeat: true });
  await key('F4', { isComposing: true });
  await key('F4', { altKey: true });
  await key('Enter');
  expect(field().value).toBe(complete);
  expect(calls(preview)).toEqual([]);
  expect(card()).toBeNull();
  expect(calls('send_prompt')).toEqual([]);
  await key('Enter');
  expect(calls('send_prompt')).toEqual([{ displayTarget, prompt: complete }]);
});

it('requires a live typed @ and exact collapsed caret, not a pasted or restored prefix', async () => {
  for (const type of ['insertFromPaste', 'insertFromDrop', 'historyUndo']) {
    await text('@Report' + type, type);
    await text('x', 'insertText', true);
    await advance();
    expect(review()).toBeNull();
    await key('F4');
  }
  await act(async () => setFieldValue(field(), '@Report', 7));
  await click(field());
  await advance();
  expect(review()).toBeNull();
  await choose();
  field().setSelectionRange(draft.length - 1, draft.length);
  await key('F4');
  expect(calls(preview)).toEqual([]);
  expect(field().value).toBe(draft);
});

it('keeps a literal hash filename and guards malformed ranges until dismissed', async () => {
  await text('@literal#7');
  await advance();
  expect(review()).toBeNull();
  await key('Tab');
  expect(field().value).toBe('@literal#7.rs ');
  await text('@Report#7-2');
  await advance();
  expect(host.querySelector('.composer-popup')?.textContent).toContain('#7-12');
  await key('Tab');
  await key('Enter');
  expect(field().value).toBe('@Report#7-2');
  expect(calls('send_prompt')).toEqual([]);
  expect(calls(preview)).toEqual([]);
  await key('Escape');
  await key('Enter');
  expect(field().value).toBe('@Report#7-2');
  expect(calls('send_prompt')).toEqual([]);
  expect(calls(preview)).toEqual([]);
  await act(async () => {
    field().dispatchEvent(new KeyboardEvent('keyup', { key: 'Enter', bubbles: true }));
    field().dispatchEvent(new KeyboardEvent('keyup', { key: 'Escape', bubbles: true }));
  });
  await key('Enter');
  expect(calls('send_prompt')).toEqual([{ displayTarget, prompt: '@Report#7-2' }]);
});

it.each(['preview', 'mention'])('keeps file names but retires a %s press across a command refresh', async action => {
  const prior = bridge.invoke.getMockImplementation()!;
  let done!: (value: unknown) => void;
  const menu = new Promise(resolve => { done = resolve; });
  bridge.invoke.mockImplementation((name, args) => name === 'get_composer_menu' ? menu : prior(name, args));
  const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 1600);
  onTestFinished(() => clock.mockRestore());
  const menus = calls('get_composer_menu').length;
  await choose();
  expect(calls('get_composer_menu')).toHaveLength(menus + 1);
  const target = () => action === 'preview' ? review()! : host.querySelector<HTMLElement>('[data-mention-kind=file]')!;
  const point = (type: string) => act(async () => {
    target().dispatchEvent(new MouseEvent(type, { bubbles: true, button: 0, detail: 1 }));
  });
  await point('pointerdown');
  await act(async () => done({ files: [], commands: [inspectCommand], skills: [], mcp_prompts: [] }));
  expect(review()).not.toBeNull();
  await point('click');
  await advance();
  expect(calls('search_workspace_files')).toHaveLength(1);
  expect(calls(preview)).toEqual([]);
  expect(field().value).toBe(draft);
  await point('pointerdown');
  await point('click');
  if (action === 'preview') expect(calls(preview)).toHaveLength(1);
  else expect(field().value).toBe(complete);
  expect(calls('send_prompt')).toEqual([]);
});

it('does not revive a pointer press from an older result, even on the same path', async () => {
  await choose();
  await act(async () => {
    review()!.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0 }));
  });
  await text('Inspect @Report#7');
  await advance();
  await act(async () => {
    review()!.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }));
  });
  expect(calls(preview)).toEqual([]);
  expect(field().value).toBe('Inspect @Report#7');
});

it('undoes the file and mention together and drops Redo on another chat', async () => {
  await choose();
  await key('F4');
  await resolve();
  await click(control('Attach'));
  await act(async () => confirm(file));
  expect(card()).not.toBeNull();
  await key('z', { ctrlKey: true });
  expect(card()).toBeNull();
  expect(field().value).toBe(draft);
  expect(field().selectionStart).toBe(draft.length);
  await key('y', { ctrlKey: true });
  expect(card()).not.toBeNull();
  expect(field().value).toBe(complete);
  await key('z', { ctrlKey: true });
  await switchChat();
  await act(async () => field().focus());
  await key('y', { ctrlKey: true });
  expect(card()).toBeNull();
  expect(field().value).toBe('');
  expect(calls(attach)).toHaveLength(1);
});

it('requires fresh, exact preview and explicit confirmation, then stages the path and card together', async () => {
  await choose();
  await key('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(review());
  await click(review()!);
  expect(calls(preview)).toEqual([{ target: { workspace: '/work/demo', session_id: SESSION_ID, path, lines: '7-8' } }]);
  expect(dialog()).toBeNull();
  expect(field().value).toBe(draft);
  await resolve();
  expect(dialog()!.querySelector('pre')!.textContent).toBe(body);
  expect(dialog()!.querySelector('script')).toBeNull();
  expect(card()).toBeNull();
  await key('Enter', {}, spec());
  expect(calls(attach)).toEqual([]);
  const attachButton = control('Attach');
  await act(async () => { attachButton.click(); attachButton.click(); });
  expect(calls(attach)).toEqual([{ ticket }]);
  expect(field().value).toBe(draft);
  expect(card()).toBeNull();
  await act(async () => confirm(file));
  expect(field().value).toBe(complete);
  expect(card()?.textContent).toContain('Report Notes.rs#7-8');
  expect(JSON.stringify(localStorage)).not.toContain('private text');
  expect(calls('send_prompt')).toEqual([]);
  await key('Enter');
  expect(calls('send_prompt')).toEqual([{
    displayTarget, prompt: complete.trimEnd() + ' [local context 1 of 1, file] ',
    attachments: [{ media_type: file.media_type, name: file.name, data: file.data }],
  }]);
});

it('cancels a pending file search on permission and never revives its preview on resolution', async () => {
  const prior = bridge.invoke.getMockImplementation()!;
  let finish!: () => void;
  bridge.invoke.mockImplementation(async (name, args) => {
    if (name === 'search_workspace_files') await new Promise<void>(resolve => { finish = resolve; });
    return prior(name, args);
  });
  await text(draft);
  await advance();
  const [search] = calls('search_workspace_files');
  expect(search.query).toBe('Report');
  await emit({ type: 'permission_requested', request: { id: 'hold', action: 'read', target: path, session_id: SESSION_ID } });
  expect(calls('cancel_workspace_file_search')).toEqual([{ request: search.request }]);
  await emit({ type: 'permission_resolved', decision: 'allow', request_id: 'hold' });
  await act(async () => finish());
  await advance();
  expect(review()).toBeNull();
  await key('F4');
  expect(calls('search_workspace_files')).toHaveLength(1);
  expect(calls(preview)).toEqual([]);
  expect(field().value).toBe(draft);
});

it('does not hide the running Read permission behind the review dialog', async () => {
  await choose();
  await key('F4');
  await emit({ type: 'permission_requested', request: { id: 'proof', action: 'read', target: path, session_id: SESSION_ID } });
  expect(dialog()).toBeNull();
  expect(document.querySelector('[data-decision=allow]')).not.toBeNull();
  await resolve();
  expect(dialog()).toBeNull();
  await emit({ type: 'permission_resolved', decision: 'allow', request_id: 'proof' });
  expect(dialog()!.querySelector('pre')!.textContent).toBe(body);
  await key('Escape', {}, spec());
  expect(calls(discard)).toEqual([{ ticket }]);
  expect(field().value).toBe(draft);
  expect(card()).toBeNull();
  expect(calls(attach)).toEqual([]);
});

it('leaves a late permission answerable after cancel and discards its result', async () => {
  await choose();
  await key('F4');
  await key('Escape');
  expect(host.querySelector('.composer-image-busy')).toBeNull();
  await emit({ type: 'permission_requested', request: { id: 'late', action: 'read', target: path, session_id: SESSION_ID } });
  expect(document.querySelector('[data-decision=allow]')).not.toBeNull();
  await emit({ type: 'permission_resolved', decision: 'allow', request_id: 'late' });
  await resolve();
  expect(calls(discard)).toEqual([{ ticket }]);
  expect(calls(attach)).toEqual([]);
  expect(card()).toBeNull();
  expect(field().value).toBe(draft);
  expect(dialog()).toBeNull();
});

it('invalidates a reviewed range on any edit, masks raw errors and refuses expired tickets', async () => {
  await choose();
  await key('F4');
  await resolve();
  await act(async () => setFieldValue(spec(), '7-7', 3));
  expect(control('Preview').disabled).toBe(true);
  expect(control('Attach').disabled).toBe(true);
  expect(dialog()!.querySelector('pre')).toBeNull();
  expect(calls(discard)).toEqual([{ ticket }]);
  await act(async () => setFieldValue(spec(), '7-', 2));
  await click(control('Preview'));
  expect(calls(preview).at(-1).target.lines).toBe('7-');
  await act(async () => fail('Unsafe /private/raw'));
  expect(dialog()?.textContent).not.toContain('/private/raw');
  await act(async () => setFieldValue(spec(), '7-8', 3));
  await click(control('Preview'));
  await resolve();
  await advance(300_000);
  expect(dialog()?.textContent).toContain('expired');
  expect(control('Attach').disabled).toBe(true);
  expect(calls(discard)).toEqual([{ ticket }, { ticket }]);
  await click(control('Cancel'));
  expect(field().value).toBe(draft);
  expect(card()).toBeNull();
});

it.each(['late read', 'late attach', 'new prompt', 'cancel', 'mismatch'])(
  'never stages context after %s', async (cause) => {
    await choose();
    await key('F4');
    if (cause === 'late read' || cause === 'new prompt') {
      if (cause === 'late read') await switchChat();
      else await text('new prompt');
      await resolve();
      expect(calls(discard)).toEqual([{ ticket }]);
    } else {
      await resolve();
      await click(control('Attach'));
      if (cause === 'late attach') await switchChat();
      if (cause === 'cancel') await click(control('Cancel'));
      await act(async () => confirm(cause === 'mismatch' ? { ...file, data: body.replace('private', 'changed') } : file));
      if (cause === 'mismatch') {
        expect(dialog()!.textContent).not.toContain('changed text');
        expect(control('Attach').disabled).toBe(true);
        await click(control('Cancel'));
      }
    }
    expect(field().value).toBe(cause.startsWith('late') ? '' : cause === 'new prompt' ? 'new prompt' : draft);
    expect(card()).toBeNull();
    expect(calls('send_prompt')).toEqual([]);
    expect(dialog()).toBeNull();
  });
