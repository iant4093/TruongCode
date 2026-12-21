import { expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { closeAllTerminals, openTerminal } from '../contract';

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
