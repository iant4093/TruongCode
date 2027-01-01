import { expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { attachTerminal, closeAllTerminals, openTerminal } from '../contract';
import { terminalChat, terminalLabel } from '../lib/terminal';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: vi.fn() }));

it('sends the original workspace with a new PTY and only closes prior IDs on a switch', async () => {
  vi.mocked(invoke).mockResolvedValue(true);
  await openTerminal(80, 24, null, 'sh', '/my project');
  expect(invoke).toHaveBeenCalledWith('terminal_open', {
    cols: 80, rows: 24, cwd: null, shell: 'sh', expectedWorkspace: '/my project',
  });
  expect(await closeAllTerminals([])).toBe(0);
  expect(await closeAllTerminals(['old-a', 'old-b'])).toBe(2);
  expect(vi.mocked(invoke).mock.calls.slice(1)).toEqual([
    ['terminal_close', { id: 'old-a' }], ['terminal_close', { id: 'old-b' }],
  ]);
});

it('asks for an explicit output barrier and releases only the named PTY for this workspace', async () => {
  vi.mocked(invoke).mockClear().mockResolvedValue(undefined);
  await openTerminal(90, 32, null, 'sh', '/proj', true);
  await attachTerminal('new-id', '/proj');
  expect(vi.mocked(invoke).mock.calls).toEqual([
    ['terminal_open', { cols: 90, rows: 32, cwd: null, shell: 'sh', expectedWorkspace: '/proj', deferOutput: true }],
    ['terminal_attach', { id: 'new-id', expectedWorkspace: '/proj' }],
  ]);
});

it('sends only the chat identity at open and attach, with no private title or path', async () => {
  vi.mocked(invoke).mockClear().mockResolvedValue(undefined);
  const owner = terminalChat({ id: 'session', created_at: 12, parent_id: null, title: 'Local name',
    model_id: 'private', mode: 'build', updated_at: 17 });
  const expected = { sessionId: 'session', createdAt: 12, parentId: null };
  expect(owner).toEqual(expected);
  await openTerminal(46, 14, owner, 'pwsh', 'C:/work', true);
  await attachTerminal('term', 'C:/work', owner!);
  expect(vi.mocked(invoke).mock.calls).toEqual([
    ['terminal_open', { cols: 46, rows: 14, cwd: expected, shell: 'pwsh', expectedWorkspace: 'C:/work', deferOutput: true }],
    ['terminal_attach', { id: 'term', expectedWorkspace: 'C:/work', cwd: expected }],
  ]);
});

it('allows short Unicode labels and reset while blocking controls, bidi spoofing and long input', () => {
  expect(terminalLabel('  Local 👋  ')).toBe('Local 👋');
  expect(terminalLabel('   ')).toBe('');
  expect(terminalLabel('😃'.repeat(64))).toBe('😃'.repeat(64));
  for (const label of ['private\u0000', '\nline', '\u001b[32m', 'hide\u202e', '\u0085', 'x'.repeat(65), ' '.repeat(129) + 'title']) {
    expect(terminalLabel(label)).toBeNull();
  }
});

it('sends mark switches without guessing which shell the reviewed default will use', async () => {
  vi.mocked(invoke).mockClear().mockResolvedValue(undefined);
  const shell = { id: 'default', marks: { cmd: true, powershell: false, pwsh: true } } as const;
  await openTerminal(80, 24, null, shell, '/project', true);
  expect(vi.mocked(invoke).mock.calls).toEqual([
    ['terminal_open', { cols: 80, rows: 24, cwd: null, shell, expectedWorkspace: '/project', deferOutput: true }],
  ]);
});
