// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import markup from '../../remote-web/index.html?raw';
import app from '../../remote-web/app.js?raw';

const target = '33333333-3333-4333-8333-333333333333';
const rename = {
  id: 'change', action: 'subagent', target: 'session://rename/' + target,
  description: 'Workspace /workspace\nRename chat ' + target +
    '\nCurrent title: "Previous name"\nNew title: "<b>Next name</b>"',
};
const ordinary = { id: 'ordinary', action: 'edit', target: 'file.txt', description: 'Edit file.txt' };
let frame: HTMLIFrameElement;
afterEach(() => {
  frame.remove();
  localStorage.clear();
});

// Exercise the shipped companion page with its own listeners and mock all
// transport. No pairing, server or credentials are involved.
async function mount(initial: typeof rename[]) {
  frame = document.createElement('iframe');
  document.body.appendChild(frame);
  const browser = frame.contentWindow as Window & typeof globalThis;
  const doc = browser.document;
  doc.documentElement.innerHTML = markup;
  const byId = (id: string) => doc.getElementById(id)!;
  const allow = byId('permAllowBtn') as HTMLButtonElement;
  const always = byId('permAlwaysBtn') as HTMLButtonElement;
  const deny = byId('permDenyBtn') as HTMLButtonElement;
  const dialog = doc.querySelector<HTMLElement>('[role="alertdialog"]')!;
  const replies: unknown[] = [];
  let pending = initial;
  const request = async (path: string, init: RequestInit) => {
    if (path === '/api/auth/status') return Response.json({ authenticated: true });
    if (path === '/api/health') return Response.json({ ok: true });
    if (path === '/api/permission') {
      replies.push(JSON.parse(String(init.body)));
      pending = pending.slice(1);
    } else if (path !== '/api/state') throw new Error('Unexpected request');
    return Response.json({ snapshot: {}, pendingPermissions: pending });
  };
  const run = new Function('window', 'document', 'fetch', app);
  run(browser, doc, request);
  await vi.waitFor(() => expect(byId('permissionOverlay').hidden).toBe(false));
  const replace = (next: typeof rename) => {
    pending = [next];
    browser.dispatchEvent(new browser.Event('online'));
  };
  return { doc, byId, dialog, allow, always, deny, replies, replace };
}

it.each(['allow', 'deny'])('shows the full chat rename and sends one explicit remote decision (%s)', async (decision) => {
  const { doc, byId, dialog, allow, always, deny, replies } = await mount([rename, ordinary]);
  expect(doc.activeElement).toBe(dialog);
  expect(dialog.getAttribute('aria-describedby')).toBe('permissionDesc permissionDetail');
  expect(byId('permissionTitle').textContent).toBe('Review chat rename');
  expect(byId('permissionAction').textContent).toBe('Chat rename');
  expect(byId('permissionDesc').textContent).toContain('only this title change');
  expect(byId('permissionTarget').textContent).toBe(rename.target);
  expect(byId('permissionDetail').textContent).toBe(rename.description);
  expect(byId('permissionDetail').querySelector('b')).toBeNull();
  expect(always.hidden).toBe(true);
  always.click();
  for (const key of ['y', 'a', 'C', 'Enter', ' ', 'Escape']) {
    dialog.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
  }
  allow.focus();
  const held = new KeyboardEvent('keydown', { key: 'Enter', repeat: true, bubbles: true, cancelable: true });
  allow.dispatchEvent(held);
  expect(held.defaultPrevented).toBe(true);
  expect(replies).toEqual([]);
  const button = decision === 'allow' ? allow : deny;
  button.click();
  button.click();
  await vi.waitFor(() => expect(byId('permissionDetail').textContent).toBe(ordinary.description));
  expect(replies).toEqual([{ requestId: rename.id, decision }]);
  expect(always.hidden).toBe(false);
  expect(byId('permissionTitle').textContent).toBe('Permission required');
  expect(byId('permissionDesc').textContent).not.toContain('title change');
  expect(dialog.getAttribute('aria-describedby')).toBe('permissionDesc');
});

it('does not carry a focused button or a press from the previous request into a rename', async () => {
  const { doc, dialog, allow, byId, replies, replace } = await mount([ordinary]);
  allow.focus();
  allow.dispatchEvent(new Event('pointerdown', { bubbles: true }));
  dialog.scrollTop = 100;
  replace(rename);
  await vi.waitFor(() => expect(byId('permissionDetail').textContent).toBe(rename.description));
  expect(doc.activeElement).toBe(dialog);
  expect(dialog.scrollTop).toBe(0);
  allow.dispatchEvent(new MouseEvent('click', { detail: 1, bubbles: true }));
  allow.dispatchEvent(new MouseEvent('click', { detail: 2, bubbles: true }));
  expect(replies).toEqual([]);
});

it('keeps missing rename details deny-only, including at the remote submission boundary', async () => {
  const { byId, allow, deny, replies } = await mount([{ ...rename, description: '' }]);
  expect(byId('permissionDesc').textContent).toContain('Rename details are missing');
  expect(allow.disabled).toBe(true);
  allow.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  deny.click();
  await vi.waitFor(() => expect(byId('permissionOverlay').hidden).toBe(true));
  expect(replies).toEqual([{ requestId: rename.id, decision: 'deny' }]);
});
