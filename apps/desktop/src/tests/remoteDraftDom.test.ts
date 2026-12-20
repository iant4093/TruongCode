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
      return wait?.response ?? Response.json({ snapshot, pendingPermissions: [] });
    }
    requests.push({ path, body: JSON.parse(String(init.body)) });
    if (path === '/api/prompt') return prompt.response;
    if (path === '/api/cancel' || path === '/api/mode') {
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
