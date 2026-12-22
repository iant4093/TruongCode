// Wire-level tests for the update wrappers in `contract.ts`. Tauri's JS modules
// are mocked, so this stays deterministic and offline; the pure state/format
// logic is covered separately in `update.test.ts`.
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: vi.fn() }));

import { getVersion } from '@tauri-apps/api/app';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import {
  UPDATE_PROGRESS_EVENT_NAME,
  checkUpdateFeed,
  getAppVersion,
  installNativeUpdate,
  listenUpdateProgress,
  type UpdateProgress,
} from '../contract';

type ProgressHandler = (event: { payload: unknown }) => void;

beforeEach(() => {
  vi.clearAllMocks();
});

describe('checkUpdateFeed', () => {
  it('invokes check_update_feed with no arguments and normalises the feed', async () => {
    vi.mocked(invoke).mockResolvedValue({
      available: true,
      version: ' 0.2.0 ',
      notes: '  Release notes  ',
    });
    const feed = await checkUpdateFeed();
    expect(invoke).toHaveBeenCalledWith('check_update_feed');
    expect(feed).toEqual({ available: true, version: '0.2.0', notes: 'Release notes' });
  });

  it('coerces null or partial payloads into a safe status', async () => {
    vi.mocked(invoke).mockResolvedValue(null);
    expect(await checkUpdateFeed()).toEqual({ available: false, version: null, notes: null });
    vi.mocked(invoke).mockResolvedValue({ available: false, notes: 'feed offline' });
    expect(await checkUpdateFeed()).toEqual({
      available: false,
      version: null,
      notes: 'feed offline',
    });
  });

  it('propagates a host rejection string for the UI to present', async () => {
    vi.mocked(invoke).mockRejectedValue('release feed offline');
    await expect(checkUpdateFeed()).rejects.toBe('release feed offline');
  });
});

describe('installNativeUpdate', () => {
  it('invokes install_native_update and resolves when the restart hand-off begins', async () => {
    vi.mocked(invoke).mockResolvedValue(undefined);
    await expect(installNativeUpdate('0.2.0')).resolves.toBeUndefined();
    expect(invoke).toHaveBeenCalledWith('install_native_update', { expectedVersion: '0.2.0' });
  });

  it('propagates a rejection string so the dialog can re-enable retry', async () => {
    vi.mocked(invoke).mockRejectedValue('signature verification failed');
    await expect(installNativeUpdate('0.2.0')).rejects.toBe('signature verification failed');
  });
});

describe('listenUpdateProgress', () => {
  it('subscribes to desktop-update-progress and forwards normalised payloads', async () => {
    const unlisten = vi.fn();
    vi.mocked(listen).mockResolvedValue(unlisten);
    const received: UpdateProgress[] = [];
    const stop = await listenUpdateProgress((progress) => received.push(progress));

    expect(UPDATE_PROGRESS_EVENT_NAME).toBe('desktop-update-progress');
    expect(listen).toHaveBeenCalledWith(UPDATE_PROGRESS_EVENT_NAME, expect.any(Function));

    const handler = vi.mocked(listen).mock.calls[0]?.[1] as unknown as ProgressHandler | undefined;
    expect(handler).toBeTypeOf('function');

    handler?.({ payload: { downloaded: 512, total: 2048, finished: false } });
    handler?.({ payload: { downloaded: 1024, total: null, finished: true } });
    // Malformed events are dropped instead of reaching the dialog as NaN.
    handler?.({ payload: { downloaded: 'oops', total: 2048, finished: false } });
    handler?.({ payload: null });

    expect(received).toEqual([
      { downloaded: 512, total: 2048, finished: false },
      { downloaded: 1024, total: null, finished: true },
    ]);
    expect(stop).toBe(unlisten);
  });
});

describe('getAppVersion', () => {
  it('returns the trimmed version reported by the Tauri app plugin', async () => {
    vi.mocked(getVersion).mockResolvedValue(' 0.1.0 ');
    await expect(getAppVersion()).resolves.toBe('0.1.0');
    expect(getVersion).toHaveBeenCalledTimes(1);
  });

  it('rejects when the app plugin is unavailable so callers can degrade', async () => {
    vi.mocked(getVersion).mockRejectedValue(new Error('__TAURI_INTERNALS__ is undefined'));
    await expect(getAppVersion()).rejects.toThrow('__TAURI_INTERNALS__ is undefined');
  });

  it('normalises an unexpected non-string version to an empty label', async () => {
    vi.mocked(getVersion).mockResolvedValue(undefined as unknown as string);
    await expect(getAppVersion()).resolves.toBe('');
  });
});
