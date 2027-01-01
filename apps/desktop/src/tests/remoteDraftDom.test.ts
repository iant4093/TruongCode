// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import markup from '../../remote-web/index.html?raw';
import script from '../../remote-web/app.js?raw';

const a = '/work/alpha';
const b = 'C:/Work/beta';
const id = '11111111-1111-4111-8111-111111111111';
const other = '22222222-2222-4222-8222-222222222222';
const prefix = 'truongcode-remote:draft:';

function view(workspace = a, chat: string | null = null, parent: string | null = null) {
  return {
    workspace_path: workspace, model_id: 'local', agent: 'critic', mode: 'plan',
    session: chat && { id: chat, title: chat === id ? 'First' : 'Second', parent_id: parent, workspace_path: workspace },
    busy: false, messages: [], sessions: [], models: [{ id: 'local', provider: 'fake' }],
  };
}
type Snapshot = ReturnType<typeof view> & { active_turn_id?: string };

let frame: HTMLIFrameElement;
afterEach(() => {
  frame.remove();
  localStorage.clear();
});

function deferred() {
  let release!: (value: Response) => void;
  const response = new Promise<Response>((resolve) => { release = resolve; });
  return { response, release };
}

async function mount(initial: Snapshot = view()) {
  frame = document.createElement('iframe');
  document.body.appendChild(frame);
  const browser = frame.contentWindow as Window & typeof globalThis;
  const doc = browser.document;
  doc.documentElement.innerHTML = markup;
  const field = () => doc.getElementById('promptInput') as HTMLTextAreaElement;
  const button = (key: string) => doc.getElementById(key) as HTMLButtonElement;
  const send = button('sendBtn');
  let snapshot = initial;
  let pendingPermissions: unknown[] = [];
  let polls = 0;
  let delayedPoll: ReturnType<typeof deferred> | null = null;
  let prompt = deferred();
  const requests: Array<{ path: string; body: unknown }> = [];
  const fetch = async (path: string, init: RequestInit) => {
    if (path === '/api/auth/status') return Response.json({ authenticated: true });
    if (path === '/api/health') return Response.json({ ok: true });
    if (path === '/api/state') {
      polls++;
      const wait = delayedPoll;
      delayedPoll = null;
      return wait?.response ?? Response.json({ snapshot, pendingPermissions });
    }
    requests.push({ path, body: JSON.parse(String(init.body)) });
    if (path === '/api/prompt') return prompt.response;
    if (['/api/cancel', '/api/mode', '/api/session/new', '/api/session/rename',
      '/api/session/open', '/api/project/open'].includes(path)) {
      prompt = deferred();
      return prompt.response;
    }
    if (path === '/api/auth/logout') return Response.json({ ok: true });
    throw new Error('Unexpected companion action');
  };
  // Transcript clicks and dialog focus checks use the iframe's own realm.
  new Function('window', 'document', 'fetch', 'Element', 'HTMLElement', script)(
    browser, doc, fetch, browser.Element, browser.HTMLElement,
  );
  const workspace = () => button('sidebarWorkspace').title;
  const banner = () => button('banners').textContent;
  await vi.waitFor(() => expect(workspace()).toBe(initial.workspace_path));
  function edit(text: string) {
    const input = field();
    input.value = text;
    input.dispatchEvent(new browser.Event('input', { bubbles: true }));
  }
  async function poll() {
    const previous = polls;
    browser.dispatchEvent(new browser.Event('online'));
    await vi.waitFor(() => expect(polls).toBeGreaterThan(previous));
  }
  return {
    get input() { return field(); },
    button, workspace, banner, edit, requests,
    get title() { return doc.getElementById('renameInput') as HTMLInputElement; },
    async permissions(next: unknown[]) {
      pendingPermissions = next;
      await poll();
    },
    async change(next: Snapshot) {
      snapshot = next;
      await poll();
    },
    async holdPoll() {
      const wait = deferred();
      delayedPoll = wait;
      await poll();
      return (next: Snapshot) => wait.release(Response.json({ snapshot: next }));
    },
    submitForm() {
      prompt = deferred();
      field().form!.dispatchEvent(new browser.Event('submit', { bubbles: true, cancelable: true }));
    },
    submit() {
      const previous = requests.length;
      prompt = deferred();
      send.click();
      send.click();
      expect(requests).toHaveLength(previous + 1);
      expect(send.disabled).toBe(true);
    },
    async finish(reply: unknown, current: Snapshot = snapshot, status = 200) {
      snapshot = current;
      const previous = polls;
      prompt.release(Response.json(reply, { status }));
      await vi.waitFor(() => expect(polls).toBeGreaterThan(previous));
    },
  };
}

it('separates two empty threads and moved chats across projects and clears all drafts on logout', async () => {
  localStorage.setItem(prefix + '__new__', 'unowned draft');
  const phone = await mount();
  expect(phone.input.value).toBe('');
  phone.edit('alpha draft');
  await phone.change(view(b));
  expect(phone.input.value).toBe('');
  phone.edit('beta draft');
  await phone.change(view(a, id));
  expect(phone.input.value).toBe('');
  phone.edit('alpha thread');
  await phone.change(view(b, id));
  expect(phone.input.value).toBe('');
  phone.edit('moved thread');
  await phone.change(view(a, id));
  expect(phone.input.value).toBe('alpha thread');
  await phone.change(view(a));
  expect(phone.input.value).toBe('alpha draft');
  await phone.change(view(b));
  expect(phone.input.value).toBe('beta draft');
  phone.button('logoutBtn').click();
  await vi.waitFor(() => expect(phone.input.value).toBe(''));
  expect(Object.keys(localStorage).filter((key) => key.startsWith(prefix))).toEqual([]);
});

it.each(['new text written during send', 'same text'])('binds a single first send and preserves concurrent edits including %s', async (edited) => {
  const phone = await mount();
  phone.edit('same text');
  phone.submit();
  expect(phone.requests).toEqual([{
    path: '/api/prompt',
    body: { prompt: 'same text', mode: 'plan', target: { workspace: a, session_id: null, agent: 'critic', model: 'local' } },
  }]);
  phone.edit('temporary');
  phone.edit(edited);
  const next = { ...view(a, id), busy: true };
  await phone.finish({ snapshot: next, promptResult: { session_id: id, created_workspace: a } }, next);
  expect(phone.input.value).toBe(edited);
  await phone.change(view());
  expect(phone.input.value).toBe('');
  await phone.change(view(a, id));
  expect(phone.input.value).toBe(edited);
});

function firstSnapshot() {
  const next = view(a, id);
  if (!next.session) throw new Error('Expected the fixture session');
  return { ...next, session: { ...next.session, created_at: 42 } };
}

it.each([true, false])('adopts only the confirmed first generation and preserves later edits (%s)', async (edited) => {
  const phone = await mount();
  phone.edit('First');
  phone.submit();
  if (edited) phone.edit('Follow-up');
  const next = firstSnapshot();
  await phone.finish({
    snapshot: next, promptResult: { session_id: id, created_workspace: a, created_session_at: 42 },
  }, next);
  expect(phone.input.value).toBe(edited ? 'Follow-up' : '');
  await phone.change(view());
  expect(phone.input.value).toBe('');
  await phone.change(next);
  expect(phone.input.value).toBe(edited ? 'Follow-up' : '');
  expect(phone.requests).toHaveLength(1);
});

it.each([
  { time: 41, row: { created_at: 42 } },
  { time: null, row: { created_at: 42 } },
  { time: '42', row: { created_at: 42 } },
  { time: -1, row: { created_at: -1 } },
  { time: 42.5, row: { created_at: 42.5 } },
  { time: 2 ** 53, row: { created_at: 2 ** 53 } },
  { time: 0, row: {} },
  { time: 42, row: { created_at: '42' } },
  { time: 42, row: { createdAt: 42, created_at: 41 } },
])('retains the draft after a conflicting generation at the same chat ID ($time)', async ({ time, row }) => {
  const phone = await mount();
  phone.edit('First');
  phone.submit();
  phone.edit('Keep in blank chat');
  const next = view(a, id);
  if (!next.session) throw new Error('Expected the fixture session');
  await phone.finish({
    snapshot: { ...next, session: { ...next.session, ...row } },
    promptResult: { session_id: id, created_workspace: a, created_session_at: time },
  });
  expect(phone.input.value).toBe('Keep in blank chat');
  expect(phone.banner()).toContain('draft is saved');
  await phone.change(firstSnapshot());
  expect(phone.input.value).toBe('');
  await phone.change(view());
  expect(phone.input.value).toBe('Keep in blank chat');
  expect(phone.requests).toHaveLength(1);
});

it('keeps an unchanged draft when the receipt claims a new generation for an existing chat', async () => {
  const next = firstSnapshot();
  const phone = await mount(next);
  phone.edit('Keep this');
  phone.submit();
  await phone.finish({ snapshot: next, promptResult: { session_id: id, created_session_at: 42 } });
  expect(phone.input.value).toBe('Keep this');
  expect(phone.banner()).toContain('draft is saved');
  expect(phone.requests).toHaveLength(1);
});

it('does not transfer an unconfirmed send or a rejected first send into another project', async () => {
  const phone = await mount();
  phone.edit('private');
  phone.submit();
  phone.edit('next private');
  await phone.finish({ snapshot: view(b, other), promptResult: { session_id: other, created_workspace: b } });
  expect(phone.input.value).toBe('next private');
  expect(phone.workspace()).toBe(a);
  expect(phone.banner()).toContain('draft is saved');
  phone.submit();
  phone.edit('final private');
  await phone.finish({ error: 'The active chat changed.' }, view(b, other), 409);
  expect(phone.input.value).toBe('');
  await phone.change(view(a));
  expect(phone.input.value).toBe('final private');
});

it.each(['pointer', ' ', 'Enter'])('keeps a held Send (%s) from posting the next chat’s restored draft', async (key) => {
  const phone = await mount(view(a, other));
  const button = phone.button('sendBtn');
  const browser = frame.contentWindow as Window & typeof globalThis;
  phone.edit('Draft for the other chat');
  await phone.change(view(a, id));
  phone.edit('Send this one');
  button.dispatchEvent(key === 'pointer' ? new browser.Event('pointerdown') : new browser.KeyboardEvent('keydown', { key }));
  await phone.change(view(a, other));
  expect(button.disabled).toBe(false);
  button.click();
  expect(phone.requests).toEqual([]);
  expect(phone.input.value).toBe('Draft for the other chat');
  await phone.change(view(a, id));
  expect(phone.input.value).toBe('Send this one');
  button.dispatchEvent(new browser.Event('pointerdown'));
  phone.submit();
  expect(phone.requests[0].body).toMatchObject({ prompt: 'Send this one', target: { session_id: id, workspace: a } });
  await phone.finish({ snapshot: view(a, id), promptResult: { session_id: id } });
  await phone.change(view(a, other));
  expect(phone.input.value).toBe('Draft for the other chat');
});

it('retires the original press even when a poll switches away and back before release', async () => {
  const phone = await mount(view(a, id));
  const button = phone.button('sendBtn');
  const browser = frame.contentWindow as Window & typeof globalThis;
  phone.edit('Kept text');
  for (const changed of [
    view(b, id), { ...view(a, id), mode: 'build' }, { ...view(a, id), agent: 'build' },
    { ...view(a, id), model_id: 'another' }, { ...view(a, id), models: [{ id: 'local', provider: 'another' }] },
    { ...view(a, id), busy: true }, { ...view(a, id), reasoning_effort: 'high' },
  ]) {
    button.dispatchEvent(new browser.Event('pointerdown'));
    await phone.change(changed);
    await phone.change(view(a, id));
    expect(button.disabled).toBe(false);
    button.click();
    expect(phone.requests).toEqual([]);
    expect(phone.input.value).toBe('Kept text');
  }
});

it('retires cancelled gestures and edited text but allows a deliberate retry after a metadata poll', async () => {
  const phone = await mount(view(a, id));
  const button = phone.button('sendBtn');
  const browser = frame.contentWindow as Window & typeof globalThis;
  const press = () => button.dispatchEvent(new browser.Event('pointerdown'));
  phone.edit('Review');
  press();
  phone.edit('Review now');
  phone.edit('Review');
  button.click();
  press();
  phone.input.value = 'Review ';
  button.click();
  press();
  button.dispatchEvent(new browser.Event('pointercancel'));
  button.click();
  press();
  browser.dispatchEvent(new browser.Event('blur'));
  button.click();
  expect(phone.requests).toEqual([]);
  phone.edit('Final text');
  press();
  const models = [{ id: 'local', provider: 'fake', context_window: 8192 }];
  await phone.change({ ...view(a, id), models });
  phone.submit();
  expect(phone.requests[0].body).toMatchObject({ prompt: 'Final text' });
  await phone.finish({ error: 'Temporary issue' }, view(a, id), 409);
  expect(phone.input.value).toBe('Final text');
  phone.submitForm();
  expect(phone.requests).toHaveLength(2);
  expect(phone.requests[1]).toEqual(phone.requests[0]);
  await phone.finish({ snapshot: view(a, id), promptResult: { session_id: id } });
  expect(phone.input.value).toBe('');
});

it('keeps direct Enter, composition and held Enter separate from a button gesture', async () => {
  const phone = await mount(view(a, id));
  const browser = frame.contentWindow as Window & typeof globalThis;
  phone.edit('Keyboard text');
  function enter(options: KeyboardEventInit) {
    phone.input.dispatchEvent(new browser.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, ...options }));
  }
  enter({ isComposing: true });
  enter({ shiftKey: true });
  enter({ repeat: true });
  expect(phone.requests).toEqual([]);
  enter({});
  expect(phone.requests).toHaveLength(1);
  expect(phone.requests[0].body).toMatchObject({ prompt: 'Keyboard text' });
  await phone.finish({ snapshot: view(a, id), promptResult: { session_id: id } });
});

it('ignores an older poll and clears only an accepted unchanged primary draft', async () => {
  const phone = await mount(view(a, other));
  phone.edit('identical');
  await phone.change(view(a, id));
  phone.edit('identical');
  const release = await phone.holdPoll();
  phone.submit();
  release(view(b, other));
  await Promise.resolve();
  const next = { ...view(a, id), busy: true };
  await phone.finish({ snapshot: next, promptResult: { session_id: id } }, next);
  expect(phone.requests[0].body).toMatchObject({ target: { session_id: id, workspace: a } });
  expect(phone.input.value).toBe('');
  await phone.change(view(a, other));
  expect(phone.input.value).toBe('identical');
  await phone.change(view(a, id));
  expect(phone.input.value).toBe('');
});

it('rejects stale receipts, keeps subsequent edits and prevents worker sends', async () => {
  const phone = await mount(view(a, id));
  phone.edit('message');
  phone.submit();
  await phone.finish({ snapshot: view(a, id), promptResult: { session_id: other } });
  expect(phone.input.value).toBe('message');
  phone.submit();
  phone.edit('additional note');
  await phone.finish({ snapshot: view(a, id), promptResult: { session_id: id } });
  expect(phone.input.value).toBe('additional note');
  await phone.change(view(a, other, id));
  expect(phone.input.disabled).toBe(true);
  phone.edit('injected event');
  phone.button('sendBtn').click();
  expect(phone.requests).toHaveLength(2);
  await phone.change(view(a, id));
  expect(phone.input.value).toBe('additional note');
});

const firstTurn = '01234567-abcd-4345-8678-0123456789ab';
const nextTurn = '11111111-abcd-4345-8678-0123456789ab';
const chat = { workspace: a, session_id: id, model: 'local', agent: 'critic' };

it('binds Stop and Plan to the displayed running turn and only enables editing when idle', async () => {
  const running = { ...view(a, id), mode: 'build', busy: true, active_turn_id: firstTurn };
  const phone = await mount(running);
  const plan = phone.button('modePlan');
  const build = phone.button('modeBuild');
  const stop = phone.button('stopBtn');
  expect(plan.disabled).toBe(false);
  expect(stop.disabled).toBe(false);
  plan.click();
  expect(phone.requests).toEqual([{
    path: '/api/mode', body: { mode: 'plan', target: { chat, mode: 'build', turn: firstTurn } },
  }]);
  expect(stop.disabled).toBe(true);
  const downgraded = { ...running, mode: 'plan' };
  await phone.finish({ snapshot: downgraded }, downgraded);
  expect(build.disabled).toBe(true);
  build.click();
  stop.click();
  stop.click();
  expect(phone.requests).toHaveLength(2);
  expect(phone.requests[1]).toEqual({
    path: '/api/cancel', body: { target: { chat, mode: 'plan', turn: firstTurn } },
  });
  const idle = view(a, id);
  await phone.finish({ snapshot: idle }, idle);
  expect(stop.disabled).toBe(true);
  expect(build.disabled).toBe(false);
  build.click();
  expect(phone.requests[2]).toEqual({
    path: '/api/mode', body: { mode: 'build', target: { chat, mode: 'plan', turn: null } },
  });
  await phone.finish({ snapshot: { ...idle, mode: 'build' } }, { ...idle, mode: 'build' });
});

it('does not retarget a held Stop tap or mode key after a poll and leaves rejected actions alone', async () => {
  const running = { ...view(a, id), mode: 'build', busy: true, active_turn_id: firstTurn };
  const phone = await mount(running);
  const stop = phone.button('stopBtn');
  const plan = phone.button('modePlan');
  const browser = frame.contentWindow as Window & typeof globalThis;
  stop.dispatchEvent(new browser.Event('pointerdown'));
  plan.dispatchEvent(new browser.KeyboardEvent('keydown', { key: ' ' }));
  const replacement = { ...running, active_turn_id: nextTurn };
  await phone.change(replacement);
  stop.click();
  plan.click();
  expect(phone.requests).toEqual([]);
  stop.click();
  expect(phone.requests).toEqual([{
    path: '/api/cancel', body: { target: { chat, mode: 'build', turn: nextTurn } },
  }]);
  await phone.finish({ error: 'The active chat changed.' }, view(b), 409);
  await vi.waitFor(() => expect(phone.workspace()).toBe(b));
  expect(phone.requests).toHaveLength(1);
  expect(phone.banner()).toContain('The active chat changed.');
});

it('keeps editing grants scoped to their project and disables controls for pending and worker turns', async () => {
  const phone = await mount();
  const build = phone.button('modeBuild');
  const browser = frame.contentWindow as Window & typeof globalThis;
  build.dispatchEvent(new browser.Event('pointerdown'));
  await phone.change(view(b));
  build.click();
  expect(phone.requests).toEqual([]);
  build.click();
  expect(phone.requests).toEqual([{
    path: '/api/mode',
    body: { mode: 'build', target: { chat: { ...chat, workspace: b, session_id: null }, mode: 'plan', turn: null } },
  }]);
  const pending = { ...view(b, id), busy: true };
  await phone.finish({ snapshot: pending }, pending);
  for (const snapshot of [pending, { ...view(b, other, id), busy: true, active_turn_id: nextTurn }]) {
    await phone.change(snapshot);
    for (const key of ['modeBuild', 'modePlan', 'stopBtn']) {
      expect(phone.button(key).disabled).toBe(true);
      phone.button(key).click();
    }
  }
  expect(phone.requests).toHaveLength(1);
});

function titled(title: string) {
  const next = view(a, id);
  if (!next.session) throw new Error('Expected a chat for renaming');
  next.session.title = title;
  return next;
}

it('binds each New button to its original project and ignores a late creation receipt elsewhere', async () => {
  const phone = await mount(view(a, id));
  const browser = frame.contentWindow as Window & typeof globalThis;
  const first = phone.button('newSessionIconBtn');
  first.dispatchEvent(new browser.Event('pointerdown'));
  await phone.change(view(b, other));
  first.click();
  expect(phone.requests).toEqual([]);
  for (const name of ['newSessionIconBtn', 'newSessionTopBtn', 'newSessionBtn']) {
    await phone.change(view(a, id));
    const before = phone.requests.length;
    phone.button(name).click();
    phone.button(name).click();
    expect(phone.requests).toHaveLength(before + 1);
    expect(phone.requests[before]).toEqual({
      path: '/api/session/new', body: { target: { chat, mode: 'plan', turn: null } },
    });
    const created = view(a, other);
    await phone.finish({ snapshot: created, createdSessionId: other }, created);
  }
  phone.button('homeBtn').click();
  phone.button('newSessionBtn').click();
  const switched = view(b, id);
  await phone.finish({ snapshot: switched, createdSessionId: other }, switched);
  expect(phone.workspace()).toBe(b);
  expect(phone.button('homeBtn').getAttribute('aria-current')).toBe('page');
});

it('posts the exact original title, closes on title drift and rejects stale hidden submissions', async () => {
  const phone = await mount(view(a, id));
  const dialog = phone.button('renameOverlay');
  const open = phone.button('renameBtn');
  const save = phone.button('renameSaveBtn');
  open.click();
  expect(dialog.hidden).toBe(false);
  expect(phone.title.value).toBe('First');
  phone.title.value = 'My pending edit';
  await phone.change(view(a, id));
  expect(phone.title.value).toBe('My pending edit');
  await phone.change(titled('Generated'));
  expect(dialog.hidden).toBe(true);
  expect(phone.title.value).toBe('');
  phone.title.value = 'stale hidden value';
  save.click();
  expect(phone.requests).toEqual([]);
  open.click();
  expect(phone.title.value).toBe('Generated');
  phone.title.value = '  A new title  ';
  save.click();
  save.click();
  expect(phone.requests).toEqual([{
    path: '/api/session/rename',
    body: { title: 'A new title', target: { workspace: a, session_id: id, title: 'Generated' } },
  }]);
  const saved = titled('A new title');
  await phone.finish({ snapshot: saved }, saved);
  expect(dialog.hidden).toBe(true);
  expect(phone.title.value).toBe('');
  expect(phone.button('sessionTitle').textContent).toBe('A new title');
});

it('does not apply a title to a replacement project or open controls behind a permission review', async () => {
  const phone = await mount(view(a, id));
  const open = phone.button('renameBtn');
  const save = phone.button('renameSaveBtn');
  const dialog = phone.button('renameOverlay');
  open.click();
  phone.title.value = 'Private project title';
  await phone.change(view(b, id));
  expect(dialog.hidden).toBe(true);
  expect(phone.title.value).toBe('');
  save.click();
  open.click();
  expect(phone.title.value).toBe('First');
  await phone.permissions([{ id: other, session_id: id, action: 'edit', target: 'file.txt' }]);
  expect(phone.button('permissionOverlay').hidden).toBe(false);
  expect(dialog.hidden).toBe(true);
  open.click();
  save.click();
  phone.button('newSessionBtn').click();
  expect(dialog.hidden).toBe(true);
  await phone.permissions([]);
  await phone.change(view(b, other, id));
  for (const name of ['renameBtn', 'newSessionIconBtn', 'newSessionTopBtn', 'newSessionBtn']) {
    expect(phone.button(name).disabled).toBe(true);
    phone.button(name).click();
  }
  expect(phone.requests).toEqual([]);
});

it('retains rejected title edits only while the original idle primary is displayed', async () => {
  const phone = await mount(view(a, id));
  phone.button('renameBtn').click();
  phone.title.value = 'Try again';
  phone.button('renameSaveBtn').click();
  await phone.finish({ error: 'Could not save.' }, view(a, id), 409);
  expect(phone.button('renameOverlay').hidden).toBe(false);
  expect(phone.title.value).toBe('Try again');
  await phone.change({ ...view(a, id), busy: true, active_turn_id: firstTurn });
  expect(phone.button('renameOverlay').hidden).toBe(true);
  expect(phone.button('renameBtn').disabled).toBe(true);
  expect(phone.title.value).toBe('');
  expect(phone.button('newSessionBtn').disabled).toBe(false);
  expect(phone.requests).toHaveLength(1);
});

const draftKey = (chat: string | null) => prefix + 'v2:' + JSON.stringify([a, chat]);
const activeKey = draftKey(id);

function storedElsewhere(value: string | null, notify = true, key = activeKey) {
  if (value === null) localStorage.removeItem(key);
  else localStorage.setItem(key, value);
  const browser = frame.contentWindow as Window & typeof globalThis;
  if (notify) browser.dispatchEvent(new browser.StorageEvent('storage', { key, newValue: value }));
}

function denyStorage(method: 'setItem' | 'removeItem' | 'getItem') {
  const browser = frame.contentWindow as Window & typeof globalThis;
  return vi.spyOn(browser.Storage.prototype, method).mockImplementation(() => {
    throw new DOMException('synthetic denial', 'QuotaExceededError');
  });
}

it('reloads clean drafts on return and keeps an unpersisted edit scoped through repeated switches', async () => {
  const phone = await mount(view(a, id));
  phone.edit('Previous');
  await phone.change(view(a, other));
  storedElsewhere('Latest');
  expect(phone.input.value).toBe('');
  await phone.change(view(a, id));
  expect(phone.input.value).toBe('Latest');
  storedElsewhere('<img src=other>Private', false);
  phone.edit('Pending');
  expect(phone.button('draftNotice').hidden).toBe(false);
  expect(phone.button('draftStored').textContent).toBe('');
  expect(localStorage.getItem(activeKey)).toBe('<img src=other>Private');
  for (const next of [view(b, id), view(a, other), view(a, id, other)]) {
    phone.button('draftReview').click();
    expect(phone.button('draftStored').textContent).toBe('<img src=other>Private');
    expect(phone.button('draftStored').children.length).toBe(0);
    await phone.change(next);
    expect(phone.input.value).toBe('');
    expect(phone.button('draftNotice').hidden).toBe(true);
    expect(phone.button('draftStored').textContent).toBe('');
    phone.button('draftCombine').click();
    await phone.change(view(a, id));
    expect(phone.input.value).toBe('Pending');
    expect(phone.button('draftCopies').hidden).toBe(true);
  }
  expect(localStorage.getItem(activeKey)).toBe('<img src=other>Private');
  expect(phone.requests).toEqual([]);
});

it('combines only the latest reviewed copies exactly and returns focus without sending', async () => {
  const phone = await mount(view(a, id));
  const browser = frame.contentWindow as Window & typeof globalThis;
  const review = phone.button('draftReview');
  const combine = phone.button('draftCombine');
  const preview = phone.button('draftStored');
  const here = '  المحلية\n' + '中'.repeat(51000) + '  \n';
  const there = '\n  Saved ' + '🌐'.repeat(63000) + '\n  ';
  phone.edit('Original');
  storedElsewhere('Their text');
  phone.edit(here);
  review.click();
  expect(browser.document.activeElement).toBe(preview);
  preview.dispatchEvent(new browser.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  expect(browser.document.activeElement).toBe(review);
  expect(preview.textContent).toBe('');
  review.click();
  storedElsewhere('Updated');
  expect(preview.textContent).toBe('');
  combine.click();
  review.click();
  storedElsewhere(there, false);
  combine.click();
  expect(preview.textContent).toBe('');
  expect(localStorage.getItem(activeKey)).toBe(there);
  expect(phone.input.value).toBe(here);
  review.click();
  expect(preview.textContent).toBe(there);
  expect(combine.textContent).toBe('Combine drafts');
  combine.click();
  expect(phone.input.value).toBe(there + '\n\n' + here);
  expect(localStorage.getItem(activeKey)).toBe(phone.input.value);
  expect(phone.button('draftNotice').hidden).toBe(true);
  expect(browser.document.activeElement).toBe(phone.input);
  expect(phone.requests).toEqual([]);
});

it('retires held recovery actions across owner changes and hides reviewed text on logout', async () => {
  const phone = await mount(firstSnapshot());
  const browser = frame.contentWindow as Window & typeof globalThis;
  const review = phone.button('draftReview');
  const combine = phone.button('draftCombine');
  phone.edit('Old');
  storedElsewhere('Competing');
  phone.edit('Only here');
  for (const next of [view(b, id), { ...view(a, id), mode: 'build' }, view(a, id)]) {
    review.click();
    expect(phone.button('draftStored').textContent).toBe('Competing');
    combine.dispatchEvent(new browser.KeyboardEvent('keydown', { key: ' ' }));
    await phone.change(next);
    await phone.change(firstSnapshot());
    combine.click();
    expect(phone.button('draftCopies').hidden).toBe(true);
    expect(localStorage.getItem(activeKey)).toBe('Competing');
    expect(phone.input.value).toBe('Only here');
  }
  review.click();
  phone.edit('Updated');
  combine.click();
  expect(localStorage.getItem(activeKey)).toBe('Competing');
  review.click();
  phone.button('logoutBtn').click();
  await vi.waitFor(() => expect(phone.input.value).toBe(''));
  expect(phone.button('draftStored').textContent).toBe('');
  expect(localStorage.getItem(activeKey)).toBeNull();
});

it.each(['retry', 'edit'])('warns on quota failure, retains text on return and recovers on %s', async (action) => {
  const phone = await mount(view(a, id));
  phone.edit('Before');
  const denied = denyStorage('setItem');
  phone.edit('After');
  expect(phone.button('draftStatus').textContent).toContain('Keep this tab open');
  expect(phone.button('draftReview').textContent).toBe('Retry');
  expect(localStorage.getItem(activeKey)).toBe('Before');
  phone.submit();
  await phone.finish({ snapshot: view(a, id), promptResult: { session_id: other } });
  expect(phone.banner()).not.toContain('draft is saved');
  await phone.change(view(a, other));
  expect(phone.input.value).toBe('');
  await phone.change(view(a, id));
  expect(phone.input.value).toBe('After');
  denied.mockRestore();
  if (action === 'retry') phone.button('draftReview').click();
  else phone.edit('Another edit');
  expect(phone.button('draftNotice').hidden).toBe(true);
  expect(localStorage.getItem(activeKey)).toBe(action === 'retry' ? 'After' : 'Another edit');
  expect(phone.requests).toHaveLength(1);
});

it('never treats a denied initial read as an empty saved copy', async () => {
  const phone = await mount();
  storedElsewhere('Unseen');
  const denied = denyStorage('getItem');
  await phone.change(view(a, id));
  expect(phone.input.value).toBe('');
  expect(phone.button('draftStatus').textContent).toContain('Can’t read');
  phone.edit('Local edit');
  denied.mockRestore();
  phone.button('draftReview').click();
  expect(phone.button('draftReview').textContent).toBe('Review');
  expect(localStorage.getItem(activeKey)).toBe('Unseen');
  phone.button('draftReview').click();
  const quota = denyStorage('setItem');
  phone.button('draftCombine').click();
  expect(phone.button('draftStatus').textContent).toContain('Keep this tab open');
  expect(localStorage.getItem(activeKey)).toBe('Unseen');
  expect(phone.input.value).toBe('Local edit');
  quota.mockRestore();
  phone.button('draftReview').click();
  phone.button('draftReview').click();
  phone.button('draftCombine').click();
  expect(phone.input.value).toBe('Unseen\n\nLocal edit');
  expect(localStorage.getItem(activeKey)).toBe(phone.input.value);
  expect(phone.requests).toEqual([]);
});

it('keeps first-send edits at the source until a destination save is verified', async () => {
  const phone = await mount();
  phone.edit('Request');
  phone.submit();
  phone.edit('Follow-up');
  const denied = denyStorage('setItem');
  await phone.finish({ snapshot: view(a, id), promptResult: { session_id: id, created_workspace: a } }, view(a, id));
  expect(phone.input.value).toBe('Follow-up');
  expect(phone.button('draftReview').textContent).toBe('Retry');
  expect(localStorage.getItem(draftKey(null))).toBe('Follow-up');
  expect(localStorage.getItem(activeKey)).toBeNull();
  denied.mockRestore();
  storedElsewhere('Another follow-up');
  phone.button('draftReview').click();
  phone.button('draftCombine').click();
  expect(localStorage.getItem(activeKey)).toBe('Another follow-up\n\nFollow-up');
  expect(phone.requests).toHaveLength(1);
});

it('never clears a newer edit after a send or a delayed storage retry', async () => {
  const phone = await mount(view(a, id));
  phone.edit('Send');
  phone.submit();
  const denied = denyStorage('removeItem');
  await phone.finish({ snapshot: view(a, id), promptResult: { session_id: id } });
  expect(phone.input.value).toBe('');
  expect(phone.button('draftReview').textContent).toBe('Retry');
  denied.mockRestore();
  storedElsewhere('Unrelated edit', false);
  phone.button('draftReview').click();
  expect(phone.input.value).toBe('');
  phone.button('draftReview').click();
  expect(phone.button('draftCombine').textContent).toBe('Load saved');
  phone.button('draftCombine').click();
  expect(phone.input.value).toBe('Unrelated edit');
  expect(localStorage.getItem(activeKey)).toBe('Unrelated edit');
  storedElsewhere(null);
  expect(phone.input.value).toBe('Unrelated edit');
  phone.button('draftReview').click();
  expect(phone.button('draftCombine').textContent).toBe('Save again');
  phone.button('draftCombine').click();
  expect(localStorage.getItem(activeKey)).toBe('Unrelated edit');
  expect(phone.requests).toHaveLength(1);
});

it('does not combine on the second tap of Review but accepts a keyboard-opened review', async () => {
  const phone = await mount(view(a, id));
  const browser = frame.contentWindow as Window & typeof globalThis;
  phone.edit('Here');
  storedElsewhere('There');
  const tap = (name: string, detail: number) => phone.button(name).dispatchEvent(new browser.MouseEvent('click', { detail }));
  tap('draftReview', 1);
  tap('draftCombine', 2);
  expect(localStorage.getItem(activeKey)).toBe('There');
  expect(phone.input.value).toBe('Here');
  expect(phone.button('draftCopies').hidden).toBe(false);
  phone.button('draftReview').click();
  phone.button('draftReview').click();
  tap('draftCombine', 2);
  expect(phone.input.value).toBe('There\n\nHere');
  expect(phone.requests).toEqual([]);
});

it('keeps a competing first-chat copy and never replays unreviewed text on arrival', async () => {
  const phone = await mount();
  phone.edit('First');
  phone.submit();
  phone.edit('Follow-up');
  storedElsewhere('Other chat edit');
  await phone.finish({ snapshot: view(a, id), promptResult: { session_id: id, created_workspace: a } }, view(a, id));
  expect(phone.input.value).toBe('Follow-up');
  expect(phone.button('draftReview').textContent).toBe('Review');
  expect(localStorage.getItem(draftKey(null))).toBe('Follow-up');
  expect(localStorage.getItem(activeKey)).toBe('Other chat edit');
  phone.edit('Revised follow-up');
  expect(localStorage.getItem(activeKey)).toBe('Other chat edit');
  await phone.change(view());
  expect(phone.input.value).toBe('Follow-up');
  await phone.change(view(a, id));
  expect(phone.input.value).toBe('Revised follow-up');
  expect(phone.requests).toHaveLength(1);
});

it('returns focus after an initial read retry and retires stale review presses across storage changes', async () => {
  const phone = await mount();
  const browser = frame.contentWindow as Window & typeof globalThis;
  storedElsewhere('Saved');
  const denied = denyStorage('getItem');
  await phone.change(view(a, id));
  denied.mockRestore();
  const review = phone.button('draftReview');
  review.focus();
  review.click();
  expect(phone.input.value).toBe('Saved');
  expect(browser.document.activeElement).toBe(phone.input);
  storedElsewhere('Changed');
  review.dispatchEvent(new browser.Event('pointerdown'));
  storedElsewhere('Newer');
  review.click();
  expect(phone.button('draftStored').textContent).toBe('');
  review.click();
  expect(browser.document.activeElement).toBe(phone.button('draftStored'));
  storedElsewhere('Newest');
  expect(browser.document.activeElement).toBe(review);
  expect(phone.button('draftStored').textContent).toBe('');
  expect(phone.input.value).toBe('Saved');
  expect(localStorage.getItem(activeKey)).toBe('Newest');
  expect(phone.requests).toEqual([]);
});

function mobileTap() {
  const browser = frame.contentWindow as Window & typeof globalThis;
  Object.defineProperty(browser, 'innerWidth', { value: 390 });
  return (target: HTMLElement, at: number, offset = 0) => {
    const event = new browser.MouseEvent('click', {
      bubbles: true, cancelable: true, detail: 1, clientX: 312 + offset, clientY: 410,
    });
    Object.defineProperty(event, 'timeStamp', { value: at });
    return target.dispatchEvent(event);
  };
}

it.each([
  ['menuBtn', 'drawerScrim'], ['menuBtn', 'drawerCloseBtn'],
  ['renameBtn', 'renameOverlay'], ['renameBtn', 'renameCloseBtn'], ['renameBtn', 'renameCancelBtn'],
])('a second tap closing %s via %s cannot submit the draft', async (open, close) => {
  const phone = await mount(view(a, id));
  const tap = mobileTap();
  phone.edit('Keep this draft');
  phone.button(open).click();
  tap(phone.button(close), 1000);
  expect(phone.button('renameOverlay').hidden).toBe(true);
  expect(phone.button('drawerScrim').hidden).toBe(true);
  tap(phone.button('sendBtn'), 1100, 11);
  expect(phone.requests).toEqual([]);
  expect(phone.input.value).toBe('Keep this draft');
  expect(localStorage.getItem(activeKey)).toBe('Keep this draft');
  tap(phone.button('sendBtn'), 1210);
  expect(phone.requests.map(r => r.path)).toEqual(['/api/prompt']);
  await phone.finish({ snapshot: view(a, id), promptResult: { session_id: id } });
});

it.each(['immediate', 'expired', 'other point', 'new edit', 'changed owner', 'permission'])(
  'uses the original Save tap and confirmed Rename owner for a repeat (%s)', async action => {
    const phone = await mount(view(a, id));
    const tap = mobileTap();
    phone.edit('Private notes');
    phone.button('renameBtn').click();
    phone.title.value = 'Updated';
    tap(phone.button('renameSaveBtn'), 1000);
    expect(phone.button('renameOverlay').hidden).toBe(false);
    const updated = titled('Updated');
    await phone.finish({ snapshot: updated }, updated);
    expect(phone.button('renameOverlay').hidden).toBe(true);
    if (action === 'new edit') phone.edit('New draft');
    if (action === 'changed owner') {
      await phone.change(view(b, other));
      await phone.change(updated);
    }
    if (action === 'permission') {
      await phone.permissions([{ id: other, session_id: id, action: 'edit', target: 'file.txt' }]);
      expect(phone.button('permissionOverlay').hidden).toBe(false);
      tap(phone.button('permissionOverlay'), 1050);
      expect(phone.button('permissionOverlay').hidden).toBe(false);
      await phone.permissions([]);
    }
    tap(phone.button('modeBuild'), action === 'expired' ? 1540 : 1120, action === 'other point' ? 63 : 0);
    const blocked = action === 'immediate';
    expect(phone.requests.map(r => r.path)).toEqual(blocked ? ['/api/session/rename'] : ['/api/session/rename', '/api/mode']);
    expect(phone.input.value).toBe(action === 'new edit' ? 'New draft' : 'Private notes');
    if (!blocked) await phone.finish({ snapshot: updated }, updated);
  },
);

it('keeps Rename retryable and ignores the second tap only after a confirmed retry', async () => {
  const phone = await mount(view(a, id));
  const tap = mobileTap();
  phone.edit('Before');
  phone.button('renameBtn').click();
  phone.title.value = 'After';
  tap(phone.button('renameSaveBtn'), 1000);
  await phone.finish({ error: 'Try again' }, view(a, id), 409);
  expect(phone.button('renameOverlay').hidden).toBe(false);
  expect(phone.title.value).toBe('After');
  tap(phone.button('renameSaveBtn'), 1130);
  const updated = titled('After');
  await phone.finish({ snapshot: updated }, updated);
  tap(phone.button('sendBtn'), 1280);
  expect(phone.requests.map(r => r.path)).toEqual(['/api/session/rename', '/api/session/rename']);
  expect(phone.input.value).toBe('Before');
});

it('guards the chat reached from the drawer without changing either saved draft', async () => {
  localStorage.setItem(draftKey(other), 'Destination');
  const phone = await mount(view(a, id));
  const tap = mobileTap();
  phone.edit('Source');
  phone.button('menuBtn').click();
  tap(phone.button('newSessionBtn'), 1000);
  const next = view(a, other);
  await phone.finish({ snapshot: next, createdSessionId: other }, next);
  expect(phone.button('drawerScrim').hidden).toBe(true);
  expect(phone.input.value).toBe('Destination');
  const suggestion = phone.input.ownerDocument.querySelector<HTMLButtonElement>('[data-suggestion]')!;
  expect(tap(suggestion, 1160)).toBe(false);
  expect(phone.input.value).toBe('Destination');
  expect(localStorage.getItem(activeKey)).toBe('Source');
  expect(localStorage.getItem(draftKey(other))).toBe('Destination');
  expect(phone.requests.map(r => r.path)).toEqual(['/api/session/new']);
  expect(suggestion.disabled).toBe(true);
  expect(suggestion.closest('[hidden]')).not.toBeNull();
  suggestion.click();
  expect(phone.input.value).toBe('Destination');
  phone.edit('');
  expect(suggestion.disabled).toBe(false);
  expect(suggestion.closest('[hidden]')).toBeNull();
  expect(tap(suggestion, 1270)).toBe(true);
  expect(phone.input.value).toBe(suggestion.dataset.suggestion);
});

function starters() {
  const doc = frame.contentWindow!.document;
  const buttons = Array.from(doc.querySelectorAll<HTMLButtonElement>('[data-suggestion]'));
  expect(buttons).toHaveLength(3);
  return buttons;
}

it.each([null, id])('offers deliberate starter edits only on a clean empty draft (%s)', async chatId => {
  const phone = await mount(view(a, chatId));
  const browser = frame.contentWindow as Window & typeof globalThis;
  for (const button of starters()) {
    expect(button.disabled).toBe(false);
    expect(button.closest('[hidden]')).toBeNull();
    button.focus();
    for (const init of [{ repeat: true }, { isComposing: true }]) {
      expect(button.dispatchEvent(new browser.KeyboardEvent('keydown', {
        ...init, key: 'Enter', bubbles: true, cancelable: true,
      }))).toBe(false);
    }
    button.dispatchEvent(new browser.KeyboardEvent('keydown', { key: ' ', bubbles: true }));
    button.click();
    expect(phone.input.ownerDocument.activeElement).toBe(phone.input);
    expect(phone.input.value).toBe(button.dataset.suggestion);
    expect(phone.input.selectionStart).toBe(phone.input.value.length);
    expect(localStorage.getItem(draftKey(chatId))).toBe(phone.input.value);
    expect(button.closest('[hidden]')).not.toBeNull();
    phone.edit('');
  }
  expect(phone.requests).toEqual([]);
});

it.each(['  ', '\n\t', '  Notes 🦉\n العربية  '])('preserves a loaded or selected draft including whitespace (%j)', async text => {
  localStorage.setItem(activeKey, text);
  const phone = await mount(view(a, id));
  phone.input.focus();
  phone.input.setSelectionRange(0, text.length, 'backward');
  for (const button of starters()) {
    expect(button.disabled).toBe(true);
    expect(button.closest('[hidden]')).not.toBeNull();
    button.click();
  }
  expect(phone.input.value).toBe(text);
  expect(phone.input.selectionDirection).toBe('backward');
  expect(localStorage.getItem(activeKey)).toBe(text);
  expect(phone.requests).toEqual([]);
});

it.each(['replacement', 'effort', 'provider', 'edit', 'composition', 'blur', 'cancel', 'permission', 'storage'])(
  'invalidates a held starter across %s even if the original chat looks empty again', async action => {
    const initial = firstSnapshot();
    const phone = await mount(initial);
    const browser = frame.contentWindow as Window & typeof globalThis;
    const button = starters()[0];
    button.dispatchEvent(new browser.Event('pointerdown', { bubbles: true }));
    if (action === 'replacement' || action === 'effort' || action === 'provider') {
      const changed = action === 'replacement' ? { ...initial, session: { ...initial.session, created_at: 99 } }
        : action === 'provider' ? { ...initial, models: [{ id: 'local', provider: 'other' }] }
          : { ...initial, reasoning_effort: 'low' };
      await phone.change(changed);
      await phone.change(initial);
    } else if (action === 'edit') {
      phone.edit('Typed after press');
      phone.edit('');
    } else if (action === 'composition') {
      phone.input.dispatchEvent(new browser.Event('compositionstart'));
      expect(button.disabled).toBe(true);
      phone.input.dispatchEvent(new browser.Event('compositionend'));
    } else if (action === 'blur') browser.dispatchEvent(new browser.Event('blur'));
    else if (action === 'cancel') button.dispatchEvent(new browser.Event('pointercancel', { bubbles: true }));
    else if (action === 'permission') {
      await phone.permissions([{ id: other, session_id: id, action: 'edit', target: 'file.txt' }]);
      expect(button.disabled).toBe(true);
      await phone.permissions([]);
    } else {
      storedElsewhere('A newer draft');
      expect(button.disabled).toBe(true);
      storedElsewhere(null);
    }
    expect(button.disabled).toBe(false);
    button.click();
    expect(phone.input.value).toBe('');
    expect(localStorage.getItem(activeKey)).toBeNull();
    button.dispatchEvent(new browser.Event('pointerdown', { bubbles: true }));
    button.click();
    expect(phone.input.value).toBe(button.dataset.suggestion);
    expect(phone.requests).toEqual([]);
  },
);

it('checks storage again on a starter click and keeps the peer draft for review', async () => {
  const phone = await mount(view(a, id));
  const button = starters()[0];
  storedElsewhere('Peer draft', false);
  button.click();
  expect(button.disabled).toBe(true);
  expect(phone.input.value).toBe('');
  expect(phone.button('draftNotice').hidden).toBe(false);
  expect(localStorage.getItem(activeKey)).toBe('Peer draft');
  phone.button('draftReview').click();
  phone.button('draftCombine').click();
  expect(phone.input.value).toBe('Peer draft');
  expect(button.closest('[hidden]')).not.toBeNull();
  expect(phone.requests).toEqual([]);
});

it('does not fill while saving, submitting, moving, or editing a child chat', async () => {
  const phone = await mount(view(a, id));
  phone.edit('Mine');
  const denied = denyStorage('removeItem');
  phone.edit('');
  expect(starters()[0].disabled).toBe(true);
  denied.mockRestore();
  phone.button('draftReview').click();
  expect(starters()[0].disabled).toBe(false);
  phone.edit('Mine');
  phone.submit();
  phone.edit('');
  expect(starters()[0].disabled).toBe(true);
  await phone.finish({ error: 'Rejected' }, view(a, id), 409);
  const old = starters()[0];
  expect(old.disabled).toBe(false);
  phone.button('newSessionIconBtn').click();
  expect(old.disabled).toBe(true);
  const dest = view(a, other);
  await phone.finish({ snapshot: dest, createdSessionId: other }, dest);
  expect(starters()[0].disabled).toBe(false);
  old.click();
  expect(phone.input.value).toBe('');
  await phone.change(view(a, id, other));
  expect(starters()[0].disabled).toBe(true);
  expect(phone.requests.map(r => r.path)).toEqual(['/api/prompt', '/api/session/new']);
});

it.each(['repeat', 'changed text', 'separate point', 'late', 'keyboard'])(
  'protects composer focus only for a repeated starter gesture (%s)', async action => {
    const phone = await mount(view(a, id));
    const tap = mobileTap();
    const starter = starters()[0];
    const transcript = phone.button('transcriptScroll');
    if (action === 'keyboard') starter.click();
    else tap(starter, 1000);
    expect(phone.input.value).toBe(starter.dataset.suggestion);
    expect(phone.input.ownerDocument.activeElement).toBe(phone.input);
    if (action === 'changed text') phone.edit('Typed now');
    transcript.focus();
    expect(phone.input.ownerDocument.activeElement).toBe(transcript);
    const independent = action !== 'repeat';
    expect(tap(transcript, action === 'late' ? 1540 : 1080, action === 'separate point' ? 48 : 8)).toBe(independent);
    expect(phone.input.ownerDocument.activeElement).toBe(independent ? transcript : phone.input);
    expect(phone.input.value).toBe(action === 'changed text' ? 'Typed now' : starter.dataset.suggestion);
    expect(phone.requests).toEqual([]);
  },
);

it.each(['session', 'project', 'generation', 'legacy', 'blank', 'child'])(
  'retires native prompt history and ignores detached input after a %s change', async boundary => {
    const initial = firstSnapshot();
    const phone = await mount(initial);
    const browser = frame.contentWindow as Window & typeof globalThis;
    const original = phone.input;
    phone.edit('Alpha');
    original.focus();
    original.setSelectionRange(1, 4, 'backward');
    localStorage.setItem(draftKey(other), 'Beta');
    const generation = { ...initial, session: { ...initial.session, created_at: 999 } };
    const next = boundary === 'generation' ? generation : boundary === 'legacy' ? view(a, id)
      : boundary === 'project' ? view(b, id) : boundary === 'blank' ? view(a)
        : view(a, other, boundary === 'child' ? id : null);
    await phone.change(next);
    const live = phone.input;
    expect(live).not.toBe(original);
    expect(original.isConnected).toBe(false);
    expect(original.value).toBe('');
    expect(live.ownerDocument.querySelectorAll('#promptInput')).toHaveLength(1);
    expect(live.form?.id).toBe('composer');
    expect(live.form).toBe(phone.button('sendBtn').form);
    expect(live.disabled).toBe(boundary === 'child');
    const expected = boundary === 'session' ? 'Beta' : ['generation', 'legacy'].includes(boundary) ? 'Alpha' : '';
    expect(live.value).toBe(expected);
    if (boundary !== 'child') expect(live.ownerDocument.activeElement).toBe(live);
    original.value = 'Old undo result';
    original.dispatchEvent(new browser.Event('compositionstart', { bubbles: true }));
    original.dispatchEvent(new browser.InputEvent('input', { inputType: 'historyUndo', bubbles: true }));
    original.dispatchEvent(new browser.KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    expect(live.value).toBe(expected);
    expect(phone.requests).toEqual([]);
    expect(localStorage.getItem(activeKey)).toBe('Alpha');
    expect(localStorage.getItem(draftKey(other))).toBe('Beta');
    if (!expected && !live.disabled) expect(starters()[0].disabled).toBe(false);
  },
);

it.each(['accepted', 'follow-up', 'first', 'first follow-up'])(
  'starts fresh prompt history on a confirmed %s without disturbing an in-flight selection', async scenario => {
    const first = scenario.startsWith('first');
    const edited = scenario.endsWith('follow-up');
    const active = firstSnapshot();
    const phone = await mount(first ? view() : active);
    const original = phone.input;
    phone.edit('Submitted');
    phone.submit();
    expect(phone.input).toBe(original);
    if (edited) {
      phone.edit('Unsent follow-up');
      original.focus();
      original.setSelectionRange(2, 8, 'backward');
      original.scrollTop = 58;
    }
    const receipt = first ? { session_id: id, created_workspace: a, created_session_at: 42 } : { session_id: id };
    await phone.finish({ snapshot: active, promptResult: receipt }, active);
    expect(phone.input).not.toBe(original);
    expect(original.value).toBe('');
    expect(phone.input.value).toBe(edited ? 'Unsent follow-up' : '');
    expect(localStorage.getItem(activeKey)).toBe(edited ? 'Unsent follow-up' : null);
    if (edited) {
      const field = phone.input;
      expect(field.ownerDocument.activeElement).toBe(field);
      expect([field.selectionStart, field.selectionEnd, field.selectionDirection, field.scrollTop]).toEqual([2, 8, 'backward', 58]);
    }
    phone.edit('Ready to send');
    const browser = frame.contentWindow as Window & typeof globalThis;
    phone.input.dispatchEvent(new browser.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    expect(phone.requests.map(r => r.path)).toEqual(['/api/prompt', '/api/prompt']);
    expect(phone.requests[1].body).toMatchObject({ prompt: 'Ready to send', target: { session_id: id } });
    await phone.finish({ snapshot: active, promptResult: { session_id: id } }, active);
  },
);

it('keeps history, focus and selection through ordinary refresh, save retry and failed sends', async () => {
  const phone = await mount(view(a, id));
  const field = phone.input;
  const denied = denyStorage('setItem');
  phone.edit('My own draft');
  denied.mockRestore();
  phone.button('draftReview').click();
  expect(phone.input).toBe(field);
  expect(localStorage.getItem(activeKey)).toBe('My own draft');
  field.focus();
  field.setSelectionRange(2, 6, 'forward');
  const renamed = titled('Renamed');
  for (const next of [renamed, { ...renamed, busy: true }, renamed]) {
    await phone.change(next);
    expect(phone.input).toBe(field);
    expect(field.ownerDocument.activeElement).toBe(field);
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([2, 6, 'forward']);
  }
  phone.submit();
  await phone.finish({ error: 'Rejected' }, renamed, 409);
  expect(phone.input).toBe(field);
  expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([2, 6, 'forward']);
});

it('renews the field for confirmed draft replacement, starter edits and logout', async () => {
  const phone = await mount(view(a, id));
  const original = phone.input;
  starters()[0].click();
  const filled = phone.input;
  expect(filled).not.toBe(original);
  phone.edit('My draft');
  storedElsewhere('Other draft');
  phone.button('draftReview').click();
  expect(phone.input).toBe(filled);
  phone.button('draftCombine').click();
  const combined = phone.input;
  expect(combined).not.toBe(filled);
  expect(filled.value).toBe('');
  expect(combined.value).toBe('Other draft\n\nMy draft');
  phone.button('logoutBtn').click();
  await vi.waitFor(() => expect(phone.input).not.toBe(combined));
  expect(combined.value).toBe('');
  expect(phone.input.value).toBe('');
  expect(localStorage.getItem(activeKey)).toBeNull();
});

it.each(['renameCancelBtn', 'renameCloseBtn', 'Escape', 'renameOverlay', 'chat', 'save'])(
  'discards only the dismissed title editor and its native history after %s', async (action) => {
    const phone = await mount(view(a, id));
    const browser = frame.contentWindow as Window & typeof globalThis;
    const open = phone.button('renameBtn');
    const draft = phone.input;
    phone.edit('Keep this prompt');
    open.focus();
    open.click();
    const old = phone.title;
    await vi.waitFor(() => expect(browser.document.activeElement).toBe(old));
    expect([old.selectionStart, old.selectionEnd]).toEqual([0, 5]);
    old.value = 'Edited عنوان';
    if (action === 'chat') await phone.change(view(b, other));
    else if (action === 'save') {
      phone.button('renameSaveBtn').click();
      const next = titled(old.value);
      await phone.finish({ snapshot: next }, next);
    } else if (action === 'Escape') {
      old.dispatchEvent(new browser.KeyboardEvent('keydown', { key: action, bubbles: true }));
    } else phone.button(action).click();
    expect(phone.button('renameOverlay').hidden).toBe(true);
    expect(old.isConnected).toBe(false);
    expect(old.value).toBe('');
    expect(phone.title.value).toBe('');
    expect(phone.requests.map(r => r.path)).toEqual(action === 'save' ? ['/api/session/rename'] : []);
    if (action !== 'chat') {
      expect(phone.input).toBe(draft);
      expect(draft.value).toBe('Keep this prompt');
    }
    if (action !== 'chat' && action !== 'save') expect(browser.document.activeElement).toBe(open);
    open.click();
    const title = phone.title;
    await vi.waitFor(() => expect(browser.document.activeElement).toBe(title));
    expect(title).not.toBe(old);
    expect(title.form?.id).toBe('renameForm');
    expect(title.maxLength).toBe(120);
    expect(title.value).toBe(action === 'save' ? 'Edited عنوان' : action === 'chat' ? 'Second' : 'First');
    expect([title.selectionStart, title.selectionEnd]).toEqual([0, title.value.length]);
  },
);

it('keeps the title and selection through a failed rename and ignores retired field events', async () => {
  const phone = await mount(view(a, id));
  const browser = frame.contentWindow as Window & typeof globalThis;
  const open = phone.button('renameBtn');
  const save = phone.button('renameSaveBtn');
  const error = phone.button('renameError');
  open.click();
  const retired = phone.title;
  phone.button('renameCancelBtn').click();
  open.click();
  const field = phone.title;
  field.focus();
  field.value = 'Pending title';
  field.setSelectionRange(2, 6, 'backward');
  await phone.change(view(a, id));
  expect(phone.title).toBe(field);
  save.click();
  expect(field.disabled).toBe(true);
  phone.button('renameOverlay').click();
  expect(phone.title).toBe(field);
  await phone.finish({ error: 'Rejected' }, view(a, id), 409);
  expect(phone.title).toBe(field);
  expect(field.value).toBe('Pending title');
  expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([2, 6, 'backward']);
  expect(error.hidden).toBe(false);
  retired.dispatchEvent(new browser.Event('input', { bubbles: true }));
  retired.dispatchEvent(new browser.Event('compositionstart', { bubbles: true }));
  expect(error.hidden).toBe(false);
  field.value = 'Revised';
  field.dispatchEvent(new browser.Event('input', { bubbles: true }));
  expect(error.hidden).toBe(true);
  save.click();
  expect(phone.requests.map(r => r.body)).toEqual(['Pending title', 'Revised'].map(title => ({
    title, target: { workspace: a, session_id: id, title: 'First' },
  })));
  const next = titled('Revised');
  await phone.finish({ snapshot: next }, next);
  expect(phone.title).not.toBe(field);
});

it('blocks repeated Rename actions and mid-composition submission without eating spaces or a fresh save', async () => {
  const phone = await mount(view(a, id));
  const browser = frame.contentWindow as Window & typeof globalThis;
  const key = (target: HTMLElement, options: KeyboardEventInit) => target.dispatchEvent(
    new browser.KeyboardEvent('keydown', { key: 'Enter', cancelable: true, bubbles: true, ...options }),
  );
  const open = phone.button('renameBtn');
  const save = phone.button('renameSaveBtn');
  open.click();
  const field = phone.title;
  for (const target of [open, save, phone.button('renameCloseBtn'), phone.button('renameCancelBtn')]) {
    expect(key(target, { repeat: true })).toBe(false);
    expect(key(target, { key: ' ', repeat: true })).toBe(false);
  }
  expect(key(field, { key: ' ', repeat: true })).toBe(true);
  expect(key(field, { repeat: true })).toBe(false);
  expect(key(field, { isComposing: true })).toBe(false);
  expect(key(field, { keyCode: 229 })).toBe(false);
  field.dispatchEvent(new browser.Event('compositionstart', { bubbles: true }));
  field.value = 'Draft 文';
  expect(key(field, {})).toBe(false);
  save.click();
  expect(phone.requests).toEqual([]);
  field.dispatchEvent(new browser.Event('compositionend', { bubbles: true }));
  expect(key(field, {})).toBe(true);
  save.click();
  expect(phone.requests).toHaveLength(1);
  expect(phone.requests[0].body).toMatchObject({ title: 'Draft 文' });
  const next = titled(field.value);
  await phone.finish({ snapshot: next }, next);
  expect(phone.button('renameOverlay').hidden).toBe(true);
});

it('returns focus after a Rename tap to the opener or the still-live previous selection', async () => {
  const phone = await mount(view(a, id));
  const open = phone.button('renameBtn');
  const doc = open.ownerDocument;
  phone.input.blur();
  expect(doc.activeElement).toBe(doc.body);
  open.click();
  phone.title.focus();
  phone.button('renameCloseBtn').click();
  expect(doc.activeElement).toBe(open);
  phone.edit('Keep selection');
  const field = phone.input;
  field.focus();
  field.setSelectionRange(1, 8, 'backward');
  open.click();
  phone.title.focus();
  phone.button('renameCancelBtn').click();
  expect(doc.activeElement).toBe(field);
  expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([1, 8, 'backward']);
});

it.each(['historyUndo', 'historyRedo'])('keeps a Rename %s off the inert prompt and persists fresh edits', async inputType => {
  const phone = await mount(view(a, id));
  const browser = frame.contentWindow as Window & typeof globalThis;
  const history = (target: HTMLElement, type: string) => target.dispatchEvent(
    new browser.InputEvent(type, { inputType, bubbles: true, cancelable: type === 'beforeinput' }),
  );
  const saved = 'Unsent 文 and العربية';
  phone.edit(saved);
  const original = phone.input;
  original.focus();
  original.setSelectionRange(2, 7, 'backward');
  phone.button('renameBtn').click();
  const title = phone.title;
  await vi.waitFor(() => expect(browser.document.activeElement).toBe(title));
  expect(history(title, 'beforeinput')).toBe(true);
  expect(phone.input).toBe(original);
  expect(history(original, 'beforeinput')).toBe(false);
  const current = phone.input;
  expect(current).not.toBe(original);
  expect(original.isConnected).toBe(false);
  expect(original.value).toBe('');
  expect(browser.document.activeElement).toBe(title);
  expect(current.value).toBe(saved);
  expect([current.selectionStart, current.selectionEnd, current.selectionDirection]).toEqual([2, 7, 'backward']);
  history(original, 'input');
  phone.button('renameCancelBtn').click();
  expect(browser.document.activeElement).toBe(current);
  expect(localStorage.getItem(activeKey)).toBe(saved);
  expect(history(current, 'beforeinput')).toBe(true);
  current.value = 'Visible change';
  history(current, 'input');
  expect(phone.input).toBe(current);
  expect(localStorage.getItem(activeKey)).toBe('Visible change');
  expect(phone.requests).toEqual([]);
});

it('does not save an off-target native history event over either conflicted copy', async () => {
  const phone = await mount(view(a, id));
  const browser = frame.contentWindow as Window & typeof globalThis;
  phone.edit('Initial');
  storedElsewhere('Other tab', false);
  phone.edit('Keep my unsaved copy');
  expect(phone.button('draftReview').textContent).toBe('Review');
  const old = phone.input;
  phone.button('renameBtn').click();
  old.value = '';
  old.dispatchEvent(new browser.InputEvent('input', { bubbles: true, inputType: 'historyUndo' }));
  expect(phone.input).not.toBe(old);
  expect(phone.input.value).toBe('Keep my unsaved copy');
  expect(localStorage.getItem(activeKey)).toBe('Other tab');
  phone.button('renameCloseBtn').click();
  phone.button('draftReview').click();
  expect(phone.button('draftStored').textContent).toBe('Other tab');
  expect(phone.input.value).toBe('Keep my unsaved copy');
  expect(phone.requests).toEqual([]);
});

it.each(['ordinary', 'historyUndo', 'historyRedo', 'input only', 'quota'])(
  'protects the prompt and its position through Home and Resume (%s)', async action => {
    const phone = await mount(view(a, id));
    const browser = frame.contentWindow as Window & typeof globalThis;
    const denied = action === 'quota' ? denyStorage('setItem') : null;
    const text = 'Unsent 文\n'.repeat(30);
    phone.edit(text);
    denied?.mockRestore();
    const field = phone.input;
    field.focus();
    field.setSelectionRange(3, 14, 'backward');
    field.scrollTop = 73;
    phone.button('mobileBrandBtn').click();
    expect(phone.button('sessionPane').hidden).toBe(true);
    expect(browser.document.activeElement).toBe(phone.button('homePane'));
    const resume = browser.document.querySelector<HTMLButtonElement>('.home-head-actions button')!;
    expect(resume.textContent).toBe('Resume session');
    if (action === 'input only') {
      field.value = '';
      field.dispatchEvent(new browser.InputEvent('input', { inputType: 'historyRedo', bubbles: true }));
    } else if (action !== 'ordinary') {
      field.scrollTop = 0;
      const inputType = action === 'historyRedo' ? action : 'historyUndo';
      expect(field.dispatchEvent(new browser.InputEvent('beforeinput', {
        inputType, bubbles: true, cancelable: true,
      }))).toBe(false);
    }
    expect(phone.input === field).toBe(action === 'ordinary');
    expect(browser.document.activeElement).toBe(phone.button('homePane'));
    expect(phone.input.value).toBe(text);
    resume.click();
    const resumed = phone.input;
    expect([resumed.selectionStart, resumed.selectionEnd, resumed.selectionDirection, resumed.scrollTop])
      .toEqual([3, 14, 'backward', 73]);
    expect(browser.document.activeElement).toBe(phone.button('transcriptScroll'));
    expect(localStorage.getItem(activeKey)).toBe(denied ? null : text);
    expect(phone.button('draftNotice').hidden).toBe(!denied);
    resumed.focus();
    expect(resumed.dispatchEvent(new browser.InputEvent('beforeinput', {
      inputType: 'historyRedo', bubbles: true, cancelable: true,
    }))).toBe(true);
    expect(phone.input).toBe(resumed);
    expect(phone.requests).toEqual([]);
  },
);

it('drops the old Home position on a real change of prompt owner', async () => {
  const phone = await mount(view(a, id));
  const next = 'Different draft';
  localStorage.setItem(draftKey(other), next);
  phone.edit('One owner');
  phone.input.setSelectionRange(1, 5, 'backward');
  phone.input.scrollTop = 72;
  phone.button('homeBtn').click();
  await phone.change(view(a, other));
  phone.button('homePane').querySelector<HTMLButtonElement>('.home-head-actions button')!.click();
  expect(phone.input.value).toBe(next);
  expect([phone.input.selectionStart, phone.input.selectionEnd, phone.input.scrollTop]).toEqual([next.length, next.length, 0]);
  expect(localStorage.getItem(activeKey)).toBe('One owner');
  expect(phone.requests).toEqual([]);
});

it('returns a drawer tap to the opener and respects navigation focus before the opening frame', async () => {
  const phone = await mount(view(a, id));
  const browser = frame.contentWindow as Window & typeof globalThis;
  const tap = mobileTap();
  phone.input.blur();
  expect(browser.document.activeElement).toBe(browser.document.body);
  const opener = phone.button('menuBtn');
  tap(opener, 1000);
  const home = phone.button('homeBtn');
  home.focus();
  await new Promise<void>(resolve => browser.requestAnimationFrame(() => resolve()));
  expect(browser.document.activeElement).toBe(home);
  phone.button('drawerCloseBtn').click();
  expect(browser.document.activeElement).toBe(opener);
  phone.input.focus();
  opener.click();
  const close = phone.button('drawerCloseBtn');
  await vi.waitFor(() => expect(browser.document.activeElement).toBe(close));
  for (const key of ['Enter', ' ']) {
    const press = (repeat: boolean) => close.dispatchEvent(
      new browser.KeyboardEvent('keydown', { key, repeat, bubbles: true, cancelable: true }),
    );
    expect(press(true)).toBe(false);
    expect(press(false)).toBe(true);
  }
  close.click();
  expect(browser.document.activeElement).toBe(phone.input);
  expect(phone.requests).toEqual([]);
});

function homeActions() {
  return Array.from(frame.contentDocument!.querySelectorAll<HTMLButtonElement>('.home-head-actions button'));
}

it.each(['saved', 'failed save', 'competing tab', 'whitespace'])(
  'returns to the live first prompt from Home without exposing or sending it (%s)', async kind => {
    const phone = await mount();
    const tap = mobileTap();
    const text = kind === 'whitespace' ? '  \n  ' : 'Private prompt 文\n'.repeat(24);
    const denied = kind === 'failed save' ? denyStorage('setItem') : null;
    phone.edit(text);
    denied?.mockRestore();
    const field = phone.input;
    field.focus();
    field.setSelectionRange(1, 4, 'backward');
    field.scrollTop = 66;
    phone.button('mobileBrandBtn').click();
    const pane = phone.button('homePane');
    expect(pane.hidden).toBe(false);
    expect(pane.innerHTML).not.toContain('Private prompt');
    expect(homeActions().map(button => button.textContent)).toEqual(['Resume draft', 'New session']);
    if (kind === 'competing tab') {
      localStorage.setItem(draftKey(null), 'Other first prompt');
      const browser = frame.contentWindow as Window & typeof globalThis;
      browser.dispatchEvent(new browser.StorageEvent('storage', { key: draftKey(null) }));
      expect(pane.innerHTML).not.toContain('Other first prompt');
    }
    const stored = localStorage.getItem(draftKey(null));
    expect(stored).toBe(denied ? null : kind === 'competing tab' ? 'Other first prompt' : text);
    tap(homeActions()[0], 1000);
    expect(pane.hidden).toBe(true);
    expect(phone.input).toBe(field);
    expect(field.ownerDocument.activeElement).toBe(field);
    expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection, field.scrollTop])
      .toEqual([text, 1, 4, 'backward', 66]);
    expect(tap(phone.button('sendBtn'), 1100, 5)).toBe(false);
    expect(phone.requests).toEqual([]);
    expect(localStorage.getItem(draftKey(null))).toBe(stored);
    expect(phone.button('draftNotice').hidden).toBe(!denied && kind !== 'competing tab');
  },
);

it('retires a first-prompt return after a workspace handoff, even after switching back', async () => {
  const phone = await mount();
  phone.edit('Only in alpha');
  phone.button('homeBtn').click();
  const stale = homeActions()[0];
  await phone.change(view(b));
  expect(homeActions().map(button => button.textContent)).toEqual(['New session']);
  stale.click();
  expect(phone.button('homePane').hidden).toBe(false);
  expect(phone.input.value).toBe('');
  await phone.change(view(a));
  expect(stale.isConnected).toBe(false);
  stale.click();
  expect(phone.button('homePane').hidden).toBe(false);
  const fresh = homeActions()[0];
  expect(fresh.textContent).toBe('Resume draft');
  await phone.permissions([{ id: other, session_id: id, action: 'edit', target: 'example.txt' }]);
  fresh.click();
  expect(phone.button('homePane').hidden).toBe(false);
  expect(phone.button('permissionOverlay').hidden).toBe(false);
  await phone.permissions([]);
  homeActions()[0].click();
  expect(phone.button('homePane').hidden).toBe(true);
  expect(phone.input.value).toBe('Only in alpha');
  expect(phone.requests).toEqual([]);
});

it('keeps New session explicit and only offers a draft when the pending first send is rejected', async () => {
  const phone = await mount();
  phone.edit('Keep until confirmed');
  phone.submit();
  phone.button('homeBtn').click();
  expect(homeActions().map(button => button.textContent)).toEqual(['New session']);
  await phone.finish({ error: 'Rejected' }, view(), 409);
  expect(homeActions().map(button => button.textContent)).toEqual(['Resume draft', 'New session']);
  const old = homeActions()[0];
  homeActions()[1].click();
  old.click();
  expect(phone.button('homePane').hidden).toBe(false);
  expect(phone.requests[1]).toEqual({
    path: '/api/session/new', body: { target: { chat: { ...chat, session_id: null }, mode: 'plan', turn: null } },
  });
  const next = view(a, id);
  await phone.finish({ snapshot: next, createdSessionId: id }, next);
  phone.button('homeBtn').click();
  old.click();
  expect(homeActions().map(button => button.textContent)).toEqual(['Resume session']);
  expect(phone.button('homePane').hidden).toBe(false);
  expect(phone.input.value).toBe('');
  expect(localStorage.getItem(draftKey(null))).toBe('Keep until confirmed');
  expect(phone.requests).toHaveLength(2);
});

it.each(['session', 'project'])('keeps a second Home %s tap from sending the destination draft', async kind => {
  const destination = kind === 'session' ? firstSnapshot() : view();
  const phone = await mount(destination);
  const tap = mobileTap();
  phone.edit('Only send deliberately');
  const from = Object.assign(view(a, other), { sessions: [firstSnapshot().session] });
  await phone.change(from);
  phone.edit('Different chat');
  phone.button('homeBtn').click();
  const pane = phone.button('homePane');
  const row = pane.querySelector<HTMLButtonElement>(kind === 'session' ? '.home-session' : '.project-card')!;
  tap(row, 1000);
  expect(phone.requests).toEqual([kind === 'session'
    ? { path: '/api/session/open', body: { sessionId: id } }
    : { path: '/api/project/open', body: { path: a } }]);
  await phone.finish({ snapshot: destination }, destination);
  expect(pane.hidden).toBe(true);
  expect(phone.input.value).toBe('Only send deliberately');
  expect(phone.button('sendBtn').disabled).toBe(false);
  expect(tap(phone.button('sendBtn'), 1090, 4)).toBe(false);
  expect(phone.requests).toHaveLength(1);
  expect(phone.input.value).toBe('Only send deliberately');
  phone.button('sendBtn').click();
  expect(phone.requests[1]).toEqual({
    path: '/api/prompt',
    body: { prompt: 'Only send deliberately', target: { ...chat, session_id: kind === 'session' ? id : null }, mode: 'plan' },
  });
});

it.each(['new', 'resume', 'stop'])('guards the chat beneath the Home action after %s', async kind => {
  const destination = kind === 'stop' ? { ...firstSnapshot(), busy: true, active_turn_id: firstTurn } : firstSnapshot();
  const phone = await mount(kind === 'new' ? view() : destination);
  const tap = mobileTap();
  phone.button('homeBtn').click();
  const pane = phone.button('homePane');
  tap(pane.querySelector<HTMLButtonElement>('.home-head-actions button')!, 1000);
  if (kind === 'new') await phone.finish({ snapshot: destination, createdSessionId: id }, destination);
  expect(pane.hidden).toBe(true);
  const control = kind === 'stop' ? phone.button('stopBtn')
    : frame.contentDocument!.querySelector<HTMLButtonElement>('.suggestion')!;
  expect(control.disabled).toBe(false);
  expect(tap(control, 1140, -5)).toBe(false);
  expect(phone.requests.map(r => r.path)).toEqual(kind === 'new' ? ['/api/session/new'] : []);
  expect(phone.input.value).toBe('');
});

it.each(['expired', 'moved', 'scrolled', 'edited', 'keyboard', 'switched'])(
  'accepts a deliberate action after returning from Home (%s)', async kind => {
    const phone = await mount(firstSnapshot());
    const tap = mobileTap();
    phone.edit('Keep this');
    const browser = frame.contentWindow as Window & typeof globalThis;
    phone.button('homeBtn').click();
    tap(phone.button('homePane').querySelector<HTMLButtonElement>('.home-head-actions button')!, 1000);
    if (kind === 'scrolled') phone.input.dispatchEvent(new browser.Event('pointercancel', { bubbles: true }));
    if (kind === 'edited') phone.edit('Revised text');
    if (kind === 'switched') {
      await phone.change(view(a, other));
      await phone.change(firstSnapshot());
    }
    const send = phone.button('sendBtn');
    if (kind === 'keyboard') send.click();
    else tap(send, kind === 'expired' ? 1401 : 1180, kind === 'moved' ? 25 : 0);
    expect(phone.requests).toEqual([{
      path: '/api/prompt',
      body: { prompt: kind === 'edited' ? 'Revised text' : 'Keep this', target: chat, mode: 'plan' },
    }]);
  },
);

it.each(['workspace', 'model', 'provider', 'agent', 'receipt'])(
  'retires the Home New session control across a %s change, even after switching back', async field => {
    const current = { ...view(), picker: { owner: 'a'.repeat(64), catalog: 'b'.repeat(64) } };
    const phone = await mount(current);
    phone.edit('Unsent first draft');
    phone.button('homeBtn').click();
    const browser = frame.contentWindow as Window & typeof globalThis;
    const held = homeActions()[1];
    held.focus();
    held.dispatchEvent(new browser.KeyboardEvent('keydown', { key: ' ', bubbles: true }));
    const next = structuredClone(current);
    if (field === 'workspace') next.workspace_path = b;
    if (field === 'model') next.model_id = next.models[0].id = 'other-model';
    if (field === 'provider') next.models[0].provider = 'replacement';
    if (field === 'agent') next.agent = 'build';
    if (field === 'receipt') next.picker.owner = 'c'.repeat(64);
    await phone.change(next);
    expect(held.isConnected).toBe(false);
    held.click();
    await phone.change(current);
    held.click();
    expect(phone.requests).toEqual([]);
    const fresh = homeActions()[1];
    expect(fresh.textContent).toBe('New session');
    fresh.dispatchEvent(new browser.Event('pointerdown'));
    fresh.click();
    expect(phone.requests).toEqual([{
      path: '/api/session/new', body: { target: { chat: { ...chat, session_id: null }, mode: 'plan', turn: null } },
    }]);
    expect(localStorage.getItem(draftKey(null))).toBe('Unsent first draft');
  },
);

it.each(['blur', 'focus', 'cancel', 'permission', 'hidden'])(
  'cancels a held Home New gesture on %s and accepts a fresh press', async reason => {
    const phone = await mount();
    const browser = frame.contentWindow as Window & typeof globalThis;
    phone.button('homeBtn').click();
    const button = homeActions()[0];
    if (reason === 'focus') button.focus();
    button.dispatchEvent(new browser.Event('pointerdown'));
    if (reason === 'blur') browser.dispatchEvent(new browser.Event('blur'));
    if (reason === 'focus') button.blur();
    if (reason === 'cancel') button.dispatchEvent(new browser.Event('pointercancel'));
    if (reason === 'permission') {
      await phone.permissions([{ id: other, session_id: id, action: 'read', target: 'file.rs' }]);
      expect(phone.button('permissionOverlay').hidden).toBe(false);
      await phone.permissions([]);
    }
    if (reason === 'hidden') {
      Object.defineProperty(browser.document, 'hidden', { configurable: true, value: true });
      browser.document.dispatchEvent(new browser.Event('visibilitychange'));
      Object.defineProperty(browser.document, 'hidden', { configurable: true, value: false });
    }
    button.click();
    expect(phone.requests).toEqual([]);
    const fresh = homeActions()[0];
    fresh.dispatchEvent(new browser.Event('pointerdown'));
    fresh.click();
    expect(phone.requests.map(r => r.path)).toEqual(['/api/session/new']);
  },
);

it('keeps the Home New keyboard route after rejection and accepts only a fresh press', async () => {
  const phone = await mount();
  const browser = frame.contentWindow as Window & typeof globalThis;
  phone.button('homeBtn').click();
  const key = (options: KeyboardEventInit) => homeActions()[0].dispatchEvent(new browser.KeyboardEvent('keydown', {
    key: 'Enter', bubbles: true, cancelable: true, ...options,
  }));
  homeActions()[0].focus();
  expect(key({})).toBe(true);
  homeActions()[0].click();
  await phone.finish({ error: 'Rejected' }, view(), 409);
  expect(phone.button('homePane').hidden).toBe(false);
  expect(browser.document.activeElement).toBe(homeActions()[0]);
  expect(key({ repeat: true })).toBe(false);
  expect(key({ key: ' ', repeat: true })).toBe(false);
  expect(key({ isComposing: true })).toBe(false);
  expect(key({ keyCode: 229 })).toBe(false);
  expect(phone.requests).toHaveLength(1);
  expect(key({ key: ' ' })).toBe(true);
  homeActions()[0].click();
  expect(phone.requests.map(r => r.path)).toEqual(['/api/session/new', '/api/session/new']);
});

it.each(['blank', 'legacy', 'primary'])(
  'keeps both copies of an observed %s draft conflict through repeated handoffs', async owner => {
    const current = owner === 'primary' ? firstSnapshot() : view(a, owner === 'blank' ? null : id);
    const key = draftKey(owner === 'blank' ? null : id);
    const phone = await mount(current);
    const local = 'My unsent draft 文\n';
    phone.edit(local);
    storedElsewhere('Another tab', true, key);
    expect(phone.button('draftNotice').hidden).toBe(false);
    for (const next of [view(a, other), view(b, id), view(a, id, other)]) {
      phone.button('draftReview').click();
      expect(phone.button('draftStored').textContent).toBe(localStorage.getItem(key));
      await phone.change(next);
      expect(phone.input.value).toBe('');
      expect(phone.button('draftNotice').hidden).toBe(true);
      expect(phone.button('draftStored').textContent).toBe('');
      storedElsewhere('Latest stored version', true, key);
      await phone.change(current);
      expect(phone.input.value).toBe(local);
      expect(phone.button('draftNotice').hidden).toBe(false);
      expect(phone.button('draftStored').textContent).toBe('');
      expect(localStorage.getItem(key)).toBe('Latest stored version');
    }
    phone.button('draftReview').click();
    expect(phone.button('draftStored').textContent).toBe('Latest stored version');
    phone.button('draftCombine').click();
    expect(phone.input.value).toBe('Latest stored version\n\n' + local);
    expect(localStorage.getItem(key)).toBe(phone.input.value);
    await phone.change(view(b));
    storedElsewhere('Clean update while away', true, key);
    await phone.change(current);
    expect(phone.input.value).toBe('Clean update while away');
    expect(phone.button('draftNotice').hidden).toBe(true);
    expect(phone.requests).toEqual([]);
  },
);

it.each(['deleted', 'reverted', 'sent', 'cleared'])(
  'never replays an old conflict after it was %s', async outcome => {
    const current = firstSnapshot();
    const phone = await mount(current);
    phone.edit('Initial local text');
    storedElsewhere('Other copy');
    expect(phone.button('draftNotice').hidden).toBe(false);
    if (outcome === 'sent') {
      phone.submit();
      await phone.finish({ snapshot: current, promptResult: { session_id: id } }, current);
      expect(phone.input.value).toBe('');
      expect(localStorage.getItem(activeKey)).toBe('Other copy');
    }
    if (outcome === 'cleared') phone.edit('');
    await phone.change(view(a, other));
    if (outcome === 'deleted') storedElsewhere(null);
    if (outcome === 'reverted') storedElsewhere('Initial local text');
    await phone.change(current);
    expect(phone.input.value).toBe(outcome === 'sent' ? 'Other copy'
      : outcome === 'reverted' ? 'Initial local text' : '');
    expect(phone.button('draftNotice').hidden).toBe(outcome !== 'cleared');
    if (outcome === 'cleared') {
      phone.button('draftReview').click();
      expect(phone.button('draftStored').textContent).toBe('Other copy');
      expect(phone.button('draftCombine').textContent).toBe('Load saved');
    } else {
      await phone.change(view(b));
      storedElsewhere('A fresh update');
      await phone.change(current);
      expect(phone.input.value).toBe('A fresh update');
    }
    expect(phone.requests).toHaveLength(outcome === 'sent' ? 1 : 0);
  },
);

it.each(['same', 'new', 'legacy', 'new while away'])(
  'binds conflict recovery during storage denial to the same creation time (%s)', async kind => {
    const current = firstSnapshot();
    const phone = await mount(current);
    phone.edit('Visible only on the original owner');
    storedElsewhere('Stored text');
    phone.button('draftReview').click();
    const changed = { ...current, session: { ...current.session, created_at: 43 } };
    if (kind === 'same' || kind === 'new while away') await phone.change(view(b));
    const denied = denyStorage('getItem');
    await phone.change(kind === 'same' ? current : kind === 'legacy' ? view(a, id) : changed);
    denied.mockRestore();
    expect(phone.button('draftStored').textContent).toBe('');
    expect(phone.input.value).toBe(kind === 'same' ? 'Visible only on the original owner' : '');
    expect(phone.button('draftReview').textContent).toBe('Retry');
    phone.button('draftReview').click();
    if (kind === 'same') {
      expect(phone.button('draftReview').textContent).toBe('Review');
      phone.button('draftReview').click();
      expect(phone.button('draftStored').textContent).toBe('Stored text');
      expect(phone.input.value).toBe('Visible only on the original owner');
    } else {
      expect(phone.input.value).toBe('Stored text');
      expect(phone.button('draftNotice').hidden).toBe(true);
    }
    expect(localStorage.getItem(activeKey)).toBe('Stored text');
    expect(phone.requests).toEqual([]);
  },
);
