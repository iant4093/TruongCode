import { beforeEach, expect, it, vi } from 'vitest';
import { saveWorkspaceCopy } from '../contract';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
const ticket = '7f47363c-ae50-42b7-90bc-9e29b1ff0f54';
beforeEach(() => { invoke.mockReset(); });

it('only sends an opaque ticket to the native save dialog', async () => {
  invoke.mockResolvedValueOnce(false).mockResolvedValueOnce(true);
  await expect(saveWorkspaceCopy(ticket)).resolves.toBe(false);
  await expect(saveWorkspaceCopy(ticket)).resolves.toBe(true);
  expect(invoke.mock.calls).toEqual(Array(2).fill(['save_workspace_copy', { ticket }]));
});

it.each(['', '/file', '00000000-0000-0000-0000-000000000000', ticket + '\n'])(
  'never dispatches malformed tickets', async (value) => {
    await expect(saveWorkspaceCopy(value)).rejects.toThrow('Reopen');
    expect(invoke).not.toHaveBeenCalled();
  },
);

it.each(['', 'true', { ok: true }, 1, null])('requires a real save result', async (response) => {
  invoke.mockResolvedValue(response);
  await expect(saveWorkspaceCopy(ticket)).rejects.toThrow('Could not confirm');
});
