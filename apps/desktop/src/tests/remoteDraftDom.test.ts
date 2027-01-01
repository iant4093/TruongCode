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
  const input = doc.getElementById('promptInput') as HTMLTextAreaElement;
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
  new Function('window', 'document', 'fetch', script)(browser, doc, fetch);
  const workspace = () => button('sidebarWorkspace').title;
  const banner = () => button('banners').textContent;
  await vi.waitFor(() => expect(workspace()).toBe(initial.workspace_path));
  function edit(text: string) {
    input.value = text;
    input.dispatchEvent(new browser.Event('input', { bubbles: true }));
  }
  async function poll() {
    const previous = polls;
    browser.dispatchEvent(new browser.Event('online'));
    await vi.waitFor(() => expect(polls).toBeGreaterThan(previous));
  }
  return {
    input, button, workspace, banner, edit, requests,
    title: doc.getElementById('renameInput') as HTMLInputElement,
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

function homeTap(target: HTMLElement, time: number, offset = 0) {
  const browser = frame.contentWindow as Window & typeof globalThis;
  const event = new browser.MouseEvent('click', {
    detail: 1, bubbles: true, cancelable: true, clientX: 280 + offset, clientY: 446,
  });
  Object.defineProperty(event, 'timeStamp', { value: time });
  return target.dispatchEvent(event);
}

it.each(['session', 'project'])('keeps a second Home %s tap from sending the destination draft', async kind => {
  const destination = kind === 'session' ? firstSnapshot() : view();
  const phone = await mount(destination);
  phone.edit('Only send deliberately');
  const from = Object.assign(view(a, other), { sessions: [firstSnapshot().session] });
  await phone.change(from);
  phone.edit('Different chat');
  phone.button('homeBtn').click();
  const pane = phone.button('homePane');
  const row = pane.querySelector<HTMLButtonElement>(kind === 'session' ? '.home-session' : '.project-card')!;
  homeTap(row, 1000);
  expect(phone.requests).toEqual([kind === 'session'
    ? { path: '/api/session/open', body: { sessionId: id } }
    : { path: '/api/project/open', body: { path: a } }]);
  await phone.finish({ snapshot: destination }, destination);
  expect(pane.hidden).toBe(true);
  expect(phone.input.value).toBe('Only send deliberately');
  expect(phone.button('sendBtn').disabled).toBe(false);
  expect(homeTap(phone.button('sendBtn'), 1090, 4)).toBe(false);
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
  phone.button('homeBtn').click();
  const pane = phone.button('homePane');
  homeTap(pane.querySelector<HTMLButtonElement>('.home-head-actions button')!, 1000);
  if (kind === 'new') await phone.finish({ snapshot: destination, createdSessionId: id }, destination);
  expect(pane.hidden).toBe(true);
  const control = kind === 'stop' ? phone.button('stopBtn')
    : frame.contentDocument!.querySelector<HTMLButtonElement>('.suggestion')!;
  expect(control.disabled).toBe(false);
  expect(homeTap(control, 1140, -5)).toBe(false);
  expect(phone.requests.map(r => r.path)).toEqual(kind === 'new' ? ['/api/session/new'] : []);
  expect(phone.input.value).toBe('');
});

it.each(['expired', 'moved', 'scrolled', 'edited', 'keyboard', 'switched'])(
  'accepts a deliberate action after returning from Home (%s)', async kind => {
    const phone = await mount(firstSnapshot());
    phone.edit('Keep this');
    const browser = frame.contentWindow as Window & typeof globalThis;
    phone.button('homeBtn').click();
    homeTap(phone.button('homePane').querySelector<HTMLButtonElement>('.home-head-actions button')!, 1000);
    if (kind === 'scrolled') phone.input.dispatchEvent(new browser.Event('touchmove', { bubbles: true }));
    if (kind === 'edited') phone.edit('Revised text');
    if (kind === 'switched') {
      await phone.change(view(a, other));
      await phone.change(firstSnapshot());
    }
    const send = phone.button('sendBtn');
    if (kind === 'keyboard') send.click();
    else homeTap(send, kind === 'expired' ? 1401 : 1180, kind === 'moved' ? 25 : 0);
    expect(phone.requests).toEqual([{
      path: '/api/prompt',
      body: { prompt: kind === 'edited' ? 'Revised text' : 'Keep this', target: chat, mode: 'plan' },
    }]);
  },
);
