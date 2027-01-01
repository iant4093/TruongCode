// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { FileSearchRequest, WorkspaceFileMatch } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { saveFileTabs } from '../lib/fileTabs';
import { session, snapshot, SESSION_ID, SESSION_ID_2 } from './fixtures';

const bridge = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => bridge);
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

let host: HTMLElement;
let root: Root;
const scroll = Element.prototype.scrollIntoView;
const search = 'search_workspace_files', cancel = 'cancel_workspace_file_search';
const sample = Array.from({ length: 200 }, (_, i) => 'src/' + i + '.ts');
const pending: { done: (rows: WorkspaceFileMatch[]) => void; reject: (reason: string) => void }[] = [];
const displayTarget = { kind: 'chat', sessionId: SESSION_ID, workspace: '/work/demo', createdAt: session().created_at };
const calls = (command: string) => bridge.invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);
const field = () => host.querySelector<HTMLTextAreaElement>('.composer-input')!;
const popup = () => host.querySelector<HTMLElement>('.composer-popup');
const selected = () => popup()?.querySelector<HTMLElement>('[aria-selected=true]')?.textContent;
const advance = (ms = 160) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const type = (text: string) => act(async () => {
  field().focus();
  setFieldValue(field(), text, text.length);
});
const key = (key: string, init: KeyboardEventInit = {}) => act(async () => {
  field().dispatchEvent(new KeyboardEvent('keydown', { key, code: key, bubbles: true, cancelable: true, ...init }));
});
const finish = (index: number, ...paths: string[]) => act(async () => {
  pending[index].done(paths.map(path => {
    const name = path.split('/').pop()!;
    return { path, name, dir: path.slice(0, -name.length - 1) };
  }));
});

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  pending.length = 0;
  const other = session({ id: SESSION_ID_2, title: 'Another chat' });
  const sessions = [session(), other];
  bridge.invoke.mockReset().mockImplementation(async (command: string) => {
    switch (command) {
      case 'bootstrap': return snapshot({ sessions });
      case 'load_session':
      case 'open_session_anywhere': return snapshot({ session: other, sessions });
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
      case 'get_composer_menu': return { files: sample, commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      case 'send_prompt': return { session_id: SESSION_ID };
      case search: return new Promise<WorkspaceFileMatch[]>((done, reject) => pending.push({ done, reject }));
      case cancel: return;
      default: throw new Error('Unexpected host command');
    }
  });
  await act(async () => root.render(createElement(App)));
  // Only expose the native search bridge once the editor is mounted.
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

const fileNames = () => [...(popup()?.querySelectorAll('.composer-popup-file .composer-popup-path') ?? [])]
  .map(node => node.textContent);

async function withTabs() {
  await act(async () => root.render(null));
  vi.stubGlobal('__TAURI_INTERNALS__', undefined);
  const tabs = { workspace: '/work/demo', root: SESSION_ID, active: 'views/Été light.ts',
    paths: ['src/4.ts', 'lib/Été light.ts', 'views/Été light.ts'], closed: ['closed.ts'] };
  saveFileTabs([tabs,
    { ...tabs, workspace: '/work/other', active: 'foreign.ts', paths: ['foreign.ts'] },
    { ...tabs, root: SESSION_ID_2, active: 'other.ts', paths: ['other.ts'] },
  ]);
  await act(async () => root.render(createElement(App)));
  vi.stubGlobal('__TAURI_INTERNALS__', {});
}

it('offers only this chat’s active and open files before the menu sample, without reading or reviewing', async () => {
  await withTabs();
  await type('Check @');
  await advance();
  expect(fileNames()).toEqual(['views/Été light.ts', 'src/4.ts', 'lib/Été light.ts',
    'src/0.ts', 'src/1.ts', 'src/2.ts', 'src/3.ts', 'src/5.ts', 'src/6.ts', 'src/7.ts']);
  expect(popup()?.querySelector('.composer-popup-file .composer-popup-badge')?.textContent).toBe('Active');
  expect(popup()?.textContent).not.toContain('Review file');
  expect(field().value).toBe('Check @');
  expect(popup()?.querySelector('[aria-selected=true]')?.getAttribute('data-mention-kind')).toBe('session');
  await key('ArrowDown');
  expect(selected()).toBe('views/Été light.tsActive');
  await key('Tab');
  expect(field().value).toBe('Check @views/Été light.ts ');
  await act(async () => host.querySelector<HTMLElement>('.session-row[data-session-id="' + SESSION_ID_2 + '"]')!.click());
  await type('@');
  await advance();
  expect(fileNames()[0]).toBe('other.ts');
  expect(fileNames()).not.toContain('views/Été light.ts');
  expect(calls(search)).toEqual([]);
  expect(calls('send_prompt')).toEqual([]);
});

it('ranks only current results and drops previously selected open paths missing from the fresh search', async () => {
  await withTabs();
  await type('@Été');
  await advance();
  await finish(0, 'Été.ts', 'lib/Été light.ts', 'views/Été light.ts');
  expect(fileNames()).toEqual(['views/Été light.ts', 'lib/Été light.ts', 'Été.ts']);
  await type('@ÉtéL');
  await key('ArrowDown');
  expect(selected()).toBe('lib/Été light.tsOpen');
  await advance();
  await finish(1, 'ÉtéLast.ts');
  expect(fileNames()).toEqual(['ÉtéLast.ts']);
  expect(selected()).toBeUndefined();
  await key('Enter');
  expect(field().value).toBe('@ÉtéL');
  expect(calls('send_prompt')).toEqual([]);
});

it('debounces to just the token, inserts the off-sample path and dispatches it only on the next Enter', async () => {
  await type('Inspect @Rare');
  await advance(90);
  await type('Inspect @RareNeedle');
  await advance(142);
  expect(calls(search)).toEqual([]);
  expect(popup()?.textContent).toContain('Searching workspace');
  await key('Enter');
  await key('Tab');
  await advance(18);
  expect(calls(search)).toEqual([{
    expectedWorkspace: '/work/demo', query: 'RareNeedle', limit: 50,
    request: { sequence: 1, consumer: expect.stringMatching(/^[a-f0-9-]{36}$/) },
  }]);
  expect(calls('send_prompt')).toEqual([]);
  await finish(0, 'app/src/Rare Needle.rs', 'app/src/Rare Needle.rs');
  expect(popup()?.querySelectorAll('[data-mention-kind=file]')).toHaveLength(1);
  expect(selected()).toBe('app/src/Rare Needle.rs');
  expect(field().value).toBe('Inspect @RareNeedle');
  await key('Enter', { repeat: true });
  expect(field().value).toBe('Inspect @RareNeedle');
  await key('Enter');
  expect(field().value).toBe('Inspect @app/src/Rare Needle.rs ');
  expect(calls('send_prompt')).toEqual([]);
  await key('Enter');
  expect(calls('send_prompt')).toEqual([{ displayTarget, prompt: 'Inspect @app/src/Rare Needle.rs ' }]);
  expect(calls(cancel)).toEqual([]);
});

async function delayMenu() {
  await act(async () => root.render(null));
  vi.stubGlobal('__TAURI_INTERNALS__', undefined);
  const prior = bridge.invoke.getMockImplementation()!;
  let done!: (menu: unknown) => void, fail!: (reason: string) => void;
  const menu = new Promise((resolve, reject) => { done = resolve; fail = reject; });
  bridge.invoke.mockClear().mockImplementation((name, args) => name === 'get_composer_menu' ? menu : prior(name, args));
  await act(async () => root.render(createElement(App)));
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  return (files: string[] | null = sample) => act(async () => {
    if (files) done({ files, commands: [], skills: [], mcp_prompts: [] });
    else fail('menu unavailable');
  });
}

it.each(['debouncing', 'pending', 'matched', 'empty', 'failed', 'menu failed'])(
  'keeps one scoped file lookup when the initial menu arrives (%s)', async status => {
    const deliver = await delayMenu();
    const draft = 'Inspect @RareNeedle#7-8', path = 'lib/Rare Needle.ts';
    await type(draft);
    await advance(status === 'debouncing' ? 100 : 160);
    if (status === 'matched' || status === 'menu failed') await finish(0, path);
    if (status === 'failed') await act(async () => pending[0].reject('search unavailable'));
    if (status === 'empty') await finish(0);
    const visible = popup()?.textContent;
    const files = status === 'failed' ? sample : ['RareNeedle-old.ts', ...sample.slice(1)];
    await deliver(status === 'menu failed' ? null : files);
    if (!['pending', 'debouncing'].includes(status)) expect(popup()?.textContent).toBe(visible);
    if (status === 'debouncing') await advance(60);
    expect(calls(search).map(request => request.query)).toEqual(['RareNeedle']);
    await advance();
    expect(calls(cancel)).toEqual([]);
    expect(calls(search)).toHaveLength(1);
    expect(calls('get_composer_menu')).toHaveLength(1);
    if (status === 'pending' || status === 'debouncing') await finish(0, path);
    const found = status !== 'failed' && status !== 'empty';
    if (found) expect(fileNames()).toEqual([path]);
    else expect(popup()?.textContent).toContain(status === 'failed' ? 'search unavailable' : 'Press Esc');
    await key('Enter');
    expect(field().value).toBe(found ? 'Inspect @lib/Rare Needle.ts#7-8 ' : draft);
    expect(calls('send_prompt')).toEqual([]);
  },
);

it('leaves local file suggestions available on search failure without retrying the query', async () => {
  const deliver = await delayMenu();
  await type('@RareNeedle');
  await advance();
  await act(async () => pending[0].reject('search unavailable'));
  await deliver(['RareNeedle.ts']);
  expect(popup()?.textContent).toContain('Workspace search unavailable');
  expect(fileNames()).toEqual(['RareNeedle.ts']);
  await advance();
  expect(calls(search)).toHaveLength(1);
  await key('Tab');
  expect(field().value).toBe('@RareNeedle.ts ');
});

it('cancels a pending range when a late menu proves it is a literal path', async () => {
  const deliver = await delayMenu();
  await type('Inspect @literal#7');
  await advance();
  expect(calls(search).map(request => request.query)).toEqual(['literal']);
  await deliver(['literal#7.rs']);
  expect(calls(cancel)).toEqual([{ request: calls(search)[0].request }]);
  await finish(0, 'stale/literal.rs');
  await advance();
  expect(calls(search)).toHaveLength(1);
  expect(fileNames()).toEqual(['literal#7.rs']);
  await key('Enter');
  expect(field().value).toBe('Inspect @literal#7.rs ');
  expect(calls('send_prompt')).toEqual([]);
});

it('checks the live selection before a debounced lookup can leave the editor', async () => {
  await type('Inspect @RareNeedle');
  field().setSelectionRange(0, 7);
  await advance();
  expect(calls(search)).toEqual([]);
  expect(field().value).toBe('Inspect @RareNeedle');
});

it.each(['Enter', 'Tab'])('keeps AltGraph+%s from inserting a selected workspace range', async action => {
  await type('Inspect @RareNeedle#7-8');
  await advance();
  await finish(0, 'app/Rare Needle.rs');
  const event = new KeyboardEvent('keydown', {
    key: action, code: action, ctrlKey: true, altKey: true, bubbles: true, cancelable: true,
  });
  Object.defineProperty(event, 'getModifierState', { value: (name: string) => name === 'AltGraph' });
  await act(async () => { field().dispatchEvent(event); });
  expect(event.defaultPrevented).toBe(true);
  expect(field().value).toBe('Inspect @RareNeedle#7-8');
  expect(document.activeElement).toBe(field());
  expect(selected()).toBe('app/Rare Needle.rs');
  expect(calls('preview_workspace_context')).toEqual([]);
  await key(action);
  expect(field().value).toBe('Inspect @app/Rare Needle.rs#7-8 ');
  expect(calls('send_prompt')).toEqual([]);
  expect(calls(search)).toHaveLength(1);
});

it('rejects old replies after editing away and back, then cancels only this popup on Escape', async () => {
  for (const token of ['Rare', 'Other', 'Rare']) {
    await type('@' + token);
    await advance();
  }
  const ids = calls(search).map(row => row.request as FileSearchRequest);
  expect(ids.map(id => id.sequence)).toEqual([1, 2, 3]);
  expect(new Set(ids.map(id => id.consumer)).size).toBe(1);
  expect(calls(cancel)).toEqual([{ request: ids[0] }, { request: ids[1] }]);
  await finish(2, 'Rare.ts');
  await finish(0, 'Rare-stale.ts');
  await act(async () => pending[1].reject('unsafe stale host error'));
  expect(selected()).toBe('Rare.ts');
  expect(host.textContent).not.toMatch(/unsafe|Rare-stale/);
  await type('@Next');
  await advance();
  await key('Escape');
  expect(calls(cancel).at(-1)).toEqual({ request: calls(search)[3].request });
  await finish(3, 'Next.ts');
  expect(popup()).toBeNull();
  expect(field().value).toBe('@Next');
  expect(calls('send_prompt')).toEqual([]);
});

it('keeps a selected sample through ranking and does not fall back to a removed row', async () => {
  await type('@src');
  await key('ArrowDown');
  const original = selected()!;
  expect(original).toBe('src/1.ts');
  await advance();
  await finish(0, original, 'src/100.ts');
  expect(selected()).toBe(original);
  await type('@src/');
  await key('ArrowDown');
  await advance();
  await finish(1, 'src/new.ts');
  expect(selected()).toBeUndefined();
  expect(popup()?.textContent).toMatch(/Suggestions changed/);
  await key('Enter');
  expect(field().value).toBe('@src/');
  await key('ArrowDown');
  await key('Tab');
  expect(field().value).toBe('@src/new.ts ');
  expect(calls('send_prompt')).toEqual([]);
});

it('retires a scrolled file review and accepts only a fresh visible path on a new filter', async () => {
  await type('Look @Report');
  await advance();
  await finish(0, 'Report-one.md', 'Report-two.md');
  expect(selected()).toBe('Report-one.md');
  const list = popup()!;
  const button = () => host.querySelector<HTMLButtonElement>('.composer-workspace-review button');
  expect(button()?.disabled).toBe(false);
  const first = list.querySelector<HTMLElement>('[aria-selected="true"]')!;
  vi.spyOn(first, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, -10, 80, 10));
  await key('F4');
  expect(button()?.disabled).toBe(true);
  expect(selected()).toBeUndefined();
  await key('Tab');
  await key('Enter');
  expect(calls('preview_workspace_context')).toEqual([]);
  expect(calls('attach_workspace_context')).toEqual([]);
  expect(field().value).toBe('Look @Report');
  await type('Look @Report-t');
  await advance();
  await finish(1, 'Report-two.md');
  expect(selected()).toBe('Report-two.md');
  await key('Tab');
  expect(field().value).toBe('Look @Report-two.md ');
  expect(calls('send_prompt')).toEqual([]);
});

it('cancels on a different chat even when the next query is identical', async () => {
  await type('@Missing');
  await advance();
  await act(async () => host.querySelector<HTMLElement>('.session-row[data-session-id="' + SESSION_ID_2 + '"]')!.click());
  expect(host.querySelector<HTMLElement>('.session-row.is-active')?.dataset.sessionId).toBe(SESSION_ID_2);
  await type('@Missing');
  await advance();
  await finish(0, 'Missing-from-prior-chat.rs');
  expect(popup()?.textContent).not.toContain('prior');
  expect(calls(cancel)).toEqual([{ request: calls(search)[0].request }]);
  await finish(1, 'Missing-from-current-chat.rs');
  expect(selected()).toBe('Missing-from-current-chat.rs');
  expect(field().value).toBe('@Missing');
});

it('keeps an empty scoped search in the editor until Escape, during and after the read', async () => {
  const draft = 'Check @file9999#7-12';
  await type(draft);
  await advance();
  const stroke = async (key: string, modifiers: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent('keydown', { key, code: key, bubbles: true, cancelable: true, ...modifiers });
    await act(async () => { field().dispatchEvent(event); });
    return event.defaultPrevented;
  };
  expect(await stroke('Enter')).toBe(true);
  expect(await stroke('Tab')).toBe(true);
  expect(calls('send_prompt')).toEqual([]);
  await finish(0);
  expect(popup()?.textContent).toContain('No matching files');
  expect(selected()).toBeUndefined();
  for (const name of ['Tab', 'Enter']) {
    expect(await stroke(name)).toBe(true);
    expect(await stroke(name, { repeat: true })).toBe(true);
  }
  expect(await stroke('Enter', { isComposing: true })).toBe(false);
  expect(await stroke('Enter', { shiftKey: true })).toBe(false);
  expect(await stroke('Tab', { shiftKey: true })).toBe(false);
  expect(calls('send_prompt')).toEqual([]);
  expect([field().value, field().selectionStart, field().selectionEnd]).toEqual([draft, draft.length, draft.length]);
  const empty = popup()!.querySelector('.composer-popup-empty')!;
  expect(empty.textContent).toContain('Press Esc to keep this as text.');
  expect(field().getAttribute('aria-describedby')?.split(' ')).toContain(empty.id);
  expect(await stroke('Escape')).toBe(true);
  expect(popup()).toBeNull();
  expect(field().value).toBe(draft);
  // Closing an empty list never submits a prompt on an overlapping Enter.
  // Release both keys, then exercise a fresh press with the retained text.
  expect(await stroke('Enter')).toBe(true);
  expect(calls('send_prompt')).toEqual([]);
  expect(field().value).toBe(draft);
  await act(async () => {
    field().dispatchEvent(new KeyboardEvent('keyup', { key: 'Enter', code: 'Enter', bubbles: true }));
    field().dispatchEvent(new KeyboardEvent('keyup', { key: 'Escape', code: 'Escape', bubbles: true }));
  });
  await key('Enter');
  expect(calls('send_prompt')).toEqual([{ displayTarget, prompt: draft }]);
  expect(calls(search)).toHaveLength(1);
});

it.each(['explicit send', 'text after the token', 'new query'])('allows %s after an empty file result', async intent => {
  const draft = 'Check @absent';
  await type(draft);
  await advance();
  await finish(0);
  if (intent === 'new query') {
    await type('Check @found');
    await advance();
    await finish(1, 'src/found.ts');
    await key('Enter');
    expect(field().value).toBe('Check @src/found.ts ');
    expect(calls('send_prompt')).toEqual([]);
    return;
  }
  if (intent === 'explicit send') {
    await act(async () => host.querySelector<HTMLButtonElement>('.composer-send')!.click());
  } else {
    await type(draft + ' literally');
    await key('Enter');
  }
  expect(calls('send_prompt')).toEqual([{ displayTarget, prompt: intent === 'explicit send' ? draft : draft + ' literally' }]);
  expect(calls(search)).toHaveLength(1);
});

it('shows only safe errors, never retries unbound and keeps the draft intact', async () => {
  await type('@privatepath');
  await advance();
  await act(async () => pending[0].reject('private error content'));
  await advance();
  expect(calls(search)).toHaveLength(1);
  expect(popup()?.textContent).toContain('Workspace search unavailable');
  expect(host.textContent).not.toContain('private error content');
  await key('Enter');
  expect(calls('send_prompt')).toEqual([]);
  expect(field().value).toBe('@privatepath');
});

it.each(['pending', 'empty', 'failed', 'found'])('keeps a %s lookup guarded across keyboard refocus', async state => {
  const draft = 'Check @file9999#7-12';
  await type(draft);
  await advance();
  if (state === 'empty') await finish(0);
  if (state === 'failed') await act(async () => pending[0].reject('private error'));
  if (state === 'found') {
    await finish(0, 'src/file9999.ts');
    expect(selected()).toBe('src/file9999.ts');
    await key('Tab', { shiftKey: true });
    expect(document.activeElement).toBe(host.querySelector('.composer-workspace-review button'));
  }
  await act(async () => (document.activeElement as HTMLElement).blur());
  if (state === 'pending') {
    expect(calls(cancel)).toEqual([{ request: calls(search)[0].request }]);
    await finish(0, 'src/file9999-stale.ts');
  }
  await act(async () => field().focus());
  await advance();
  expect(calls(search)).toHaveLength(1);
  const hint = popup()!.querySelector('.composer-popup-empty')!;
  expect(hint.textContent).toContain('File search paused');
  expect(hint.textContent).toContain('Press Esc');
  expect(field().getAttribute('aria-describedby')?.split(' ')).toContain(hint.id);
  expect(popup()?.textContent).not.toMatch(/src\/|private error/);
  expect(selected()).toBeUndefined();
  for (const name of ['Tab', 'Enter', 'F4']) await key(name);
  await key('Enter', { altKey: true });
  await key('Enter', { ctrlKey: true, shiftKey: true });
  expect(calls('send_prompt')).toEqual([]);
  expect(calls('preview_workspace_context')).toEqual([]);
  expect(field().value).toBe(draft);
  await key('Escape');
  await key('Enter');
  expect(calls('send_prompt')).toEqual([]);
  expect(popup()).toBeNull();
  await act(async () => {
    for (const key of ['Enter', 'Escape']) field().dispatchEvent(new KeyboardEvent('keyup', { key, bubbles: true }));
  });
  await key('Enter');
  expect(calls('send_prompt')).toEqual([{ displayTarget, prompt: draft }]);
  expect(calls(search)).toHaveLength(1);
});

it.each(['click', 'edit', 'chat'])('requires a fresh result after rearming a paused lookup by %s', async intent => {
  await type('@src/1');
  await advance();
  await finish(0, 'src/1-reviewed.ts');
  expect(selected()).toBe('src/1-reviewed.ts');
  await act(async () => field().blur());
  await act(async () => field().focus());
  await advance();
  expect(popup()?.textContent).toContain('File search paused');
  expect(popup()?.textContent).not.toContain('src/1');
  await key('Tab');
  expect(field().value).toBe('@src/1');
  if (intent === 'chat') {
    await act(async () => host.querySelector<HTMLElement>('.session-row[data-session-id="' + SESSION_ID_2 + '"]')!.click());
    expect(field().value).toBe('');
    await type('@src/1');
  } else if (intent === 'click') {
    await act(async () => field().click());
    await advance();
    expect(calls(search)).toHaveLength(2);
    expect(popup()?.textContent).toContain('Searching workspace files');
    expect(selected()).toBeUndefined();
    await key('Enter');
    await act(async () => pending[1].reject('private failure'));
    expect(popup()?.textContent).toContain('Workspace search unavailable');
    expect(selected()).toBeUndefined();
    await key('Tab');
    expect(field().value).toBe('@src/1');
    await act(async () => field().click());
  } else await type('@src/1-new');
  await advance();
  const index = intent === 'click' ? 2 : 1;
  expect(calls(search)).toHaveLength(index + 1);
  await finish(index, 'src/1-new.ts');
  expect(selected()).toBe('src/1-new.ts');
  await key('Tab');
  expect(field().value).toBe('@src/1-new.ts ');
  expect(calls('send_prompt')).toEqual([]);
});

it('does not dispatch idle, secret, session or provisional IME text, or apply a reply after blur', async () => {
  for (const token of ['@', '@session:' + SESSION_ID_2, '@.env', '@sk-example-only', '@../outside', '/btw @query']) {
    await type(token);
    await advance();
  }
  const compose = (event: string) => act(async () => { field().dispatchEvent(new CompositionEvent(event, { bubbles: true })); });
  await compose('compositionstart');
  await type('@名前');
  await advance();
  expect(calls(search)).toEqual([]);
  await compose('compositionend');
  await advance();
  expect(calls(search).map(({ query }) => query)).toEqual(['名前']);
  await act(async () => field().blur());
  expect(calls(cancel)).toEqual([{ request: calls(search)[0].request }]);
  await finish(0, '名前.ts');
  expect(popup()?.textContent ?? '').not.toContain('名前.ts');
});
