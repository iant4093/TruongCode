import { expect, it, vi } from 'vitest';
import { trayPreferenceSync } from '../lib/tray';
import { setCloseToTray } from '../contract';

const invoke = vi.hoisted(() => vi.fn(async () => {}));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

it('exposes a narrow native preference with no direct WebView tray permissions', async () => {
  await setCloseToTray(true);
  await setCloseToTray(false);
  expect(invoke.mock.calls).toEqual([
    ['set_close_to_tray', { enabled: true }],
    ['set_close_to_tray', { enabled: false }],
  ]);
});

it('orders the native changes and ignores superseded failures', async () => {
  let reject!: (reason: Error) => void;
  const first = new Promise<void>((_, fail) => { reject = fail; });
  const save = vi.fn(async (_enabled: boolean) => {}).mockReturnValueOnce(first);
  const rollBack = vi.fn();
  const sync = trayPreferenceSync(save);
  const cancel = sync(true, rollBack);
  await Promise.resolve();
  expect(save.mock.calls).toEqual([[true]]);
  cancel();
  const skip = sync(true, rollBack);
  skip();
  sync(false, rollBack);
  expect(save.mock.calls).toEqual([[true]]);
  reject(new Error('tray failed'));
  await vi.waitFor(() => expect(save.mock.calls).toEqual([[true], [false]]));
  expect(rollBack).not.toHaveBeenCalled();
});

it('reverts an unavailable tray and stays usable after a failed change', async () => {
  const save = vi.fn(async (_enabled: boolean) => {}).mockRejectedValueOnce(new Error('no icon'));
  const rollback = vi.fn();
  const sync = trayPreferenceSync(save);
  sync(true, rollback);
  await vi.waitFor(() => expect(rollback).toHaveBeenCalledOnce());
  sync(false, rollback);
  await vi.waitFor(() => expect(save.mock.calls).toEqual([[true], [false]]));
  expect(rollback).toHaveBeenCalledOnce();
});
