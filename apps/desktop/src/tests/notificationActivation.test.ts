// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { sendDesktopNotification } from '../lib/nativeNotify';
import { NotificationActivations } from '../lib/notificationActivation';

const plugin = vi.hoisted(() => ({
  onAction: vi.fn(), sendNotification: vi.fn(), isPermissionGranted: vi.fn(), requestPermission: vi.fn(),
}));
vi.mock('@tauri-apps/plugin-notification', () => plugin);

const unregister = vi.fn();
const activate = vi.fn();
const live = () => true;
let taps: NotificationActivations<string>;
const deliver = (target = 'private-session', current = live) =>
  sendDesktopNotification('questions', {}, taps.prepare(target, current));
const notice = (i = 0) => plugin.sendNotification.mock.calls[i][0];
const click = (notification: unknown, actionId = 'tap', listener = 0) =>
  plugin.onAction.mock.calls[listener][0]({ actionId, notification, inputValue: null });

beforeEach(() => {
  vi.useFakeTimers();
  vi.resetAllMocks();
  vi.stubGlobal('Notification', class {});
  plugin.isPermissionGranted.mockResolvedValue(true);
  unregister.mockResolvedValue(undefined);
  plugin.onAction.mockResolvedValue({ unregister });
  taps = new NotificationActivations(activate);
});

afterEach(() => {
  taps.dispose();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it('registers once before concurrent sends and only accepts an exact, single-use tap', async () => {
  let release!: () => void;
  plugin.onAction.mockImplementationOnce(() => new Promise((resolve) => {
    release = () => resolve({ unregister });
  }));
  const sent = Promise.all([deliver(), deliver('next')]);
  await vi.advanceTimersByTimeAsync(1);
  expect(plugin.onAction).toHaveBeenCalledOnce();
  expect(plugin.sendNotification).not.toHaveBeenCalled();
  release();
  await sent;
  const first = notice();
  expect(first).toEqual({
    title: 'TruongCode', body: 'The agent has a question.', id: expect.any(Number),
    extra: { truongcodeTap: expect.stringMatching(/^[0-9a-f-]{36}$/) },
  });
  expect(first.extra).not.toEqual(notice(1).extra);
  expect(JSON.stringify(first)).not.toContain('private-session');
  click(null);
  click(first, 'allow');
  click({ ...first, id: first.id + 1 });
  click({ ...first, extra: { truongcodeTap: 'no' } });
  expect(activate).not.toHaveBeenCalled();
  click(first);
  click(first);
  expect(activate).toHaveBeenCalledExactlyOnceWith('private-session', expect.any(Function));
  const current = activate.mock.calls[0][1];
  expect(current()).toBe(true);
  taps.retire();
  expect(current()).toBe(false);
  click(notice(1));
  expect(activate).toHaveBeenCalledOnce();
});

it('bounds receipts, expires stale ones and rejects a clock reversal', async () => {
  for (let i = 0; i < 33; i++) await deliver(String(i));
  click(notice(0));
  expect(activate).not.toHaveBeenCalled();
  click(notice(1));
  await vi.advanceTimersByTimeAsync(5 * 60_000);
  click(notice(32));
  vi.setSystemTime(Date.now() - 10 * 60_000);
  click(notice(31));
  expect(activate).toHaveBeenCalledExactlyOnceWith('1', expect.any(Function));
});

it('keeps plain sends on registration failure, timeout or missing strong randomness', async () => {
  plugin.onAction.mockRejectedValueOnce(new Error('unavailable'));
  await deliver();
  vi.stubGlobal('crypto', {});
  await deliver();
  taps.dispose();
  plugin.onAction.mockImplementationOnce(() => new Promise(() => {}));
  const pending = deliver();
  await vi.advanceTimersByTimeAsync(2000);
  await pending;
  expect(plugin.sendNotification).toHaveBeenCalledTimes(3);
  for (const [payload] of plugin.sendNotification.mock.calls) {
    expect(payload).toEqual({ title: 'TruongCode', body: 'The agent has a question.' });
    click(payload);
  }
  expect(activate).not.toHaveBeenCalled();
});

it('revokes failed sends and unregisters on disposal even with late registration', async () => {
  plugin.sendNotification.mockImplementationOnce(() => { throw new Error('closed'); });
  expect((await deliver()).status).toBe('error');
  click(notice());
  taps.dispose();
  expect(unregister).toHaveBeenCalledOnce();
  let release!: () => void;
  plugin.onAction.mockImplementationOnce(() => new Promise((resolve) => {
    release = () => resolve({ unregister });
  }));
  const pending = deliver();
  await vi.advanceTimersByTimeAsync(1);
  taps.dispose();
  release();
  expect((await pending).status).toBe('stale');
  expect(unregister).toHaveBeenCalledTimes(2);
  await deliver();
  click(notice(1), 'tap', 1);
  expect(activate).not.toHaveBeenCalled();
  click(notice(1), 'tap', 2);
  expect(activate).toHaveBeenCalledOnce();
});

it('avoids registration on denied permission and rechecks ownership before delivery', async () => {
  plugin.isPermissionGranted.mockResolvedValueOnce(false);
  plugin.requestPermission.mockResolvedValueOnce('denied');
  expect((await deliver()).status).toBe('denied');
  expect(plugin.onAction).not.toHaveBeenCalled();
  const current = vi.fn().mockReturnValueOnce(true).mockReturnValue(false);
  expect((await deliver('old', current)).status).toBe('stale');
  expect(plugin.sendNotification).not.toHaveBeenCalled();
});
