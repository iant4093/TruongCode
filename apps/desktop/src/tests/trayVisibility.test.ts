// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { observeTrayVisibility, watchVisibility, windowVisible } from '../lib/visibility';

type Listener = Parameters<typeof observeTrayVisibility>[0];
let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

function install(visible: () => Promise<boolean>) {
  const callbacks = new Map<boolean, () => void>();
  const stop = vi.fn();
  dispose = observeTrayVisibility(async (hidden, callback) => {
    callbacks.set(hidden, callback);
    return stop;
  }, visible);
  return { hide: callbacks.get(true)!, show: callbacks.get(false)!, stop };
}

const settle = async () => {
  for (let i = 0; i < 6; i++) await Promise.resolve();
};

it('pauses playing workbench previews in the tray even when the document reports visible', async () => {
  const video = document.createElement('video');
  const audio = document.createElement('audio');
  const other = document.createElement('audio');
  video.dataset.videoPreview = '';
  audio.dataset.audioPreview = '';
  document.body.append(video, audio, other);
  for (const player of [video, audio, other]) {
    Object.defineProperty(player, 'paused', { value: false });
    player.pause = vi.fn();
    player.play = vi.fn();
  }
  let visible = true;
  const { hide, show } = install(async () => visible);
  await settle();
  const changes: boolean[] = [];
  const unwatch = watchVisibility(() => changes.push(windowVisible()));
  expect(windowVisible()).toBe(true);
  visible = false;
  hide();
  expect(document.hidden).toBe(false);
  expect(windowVisible()).toBe(false);
  expect(video.pause).toHaveBeenCalledOnce();
  expect(audio.pause).toHaveBeenCalledOnce();
  expect(other.pause).not.toHaveBeenCalled();
  hide();
  show();
  await settle();
  expect(changes).toEqual([false]);
  visible = true;
  show();
  expect(windowVisible()).toBe(false);
  await settle();
  expect(windowVisible()).toBe(true);
  expect(changes).toEqual([false, true]);
  expect(video.play).not.toHaveBeenCalled();
  expect(audio.play).not.toHaveBeenCalled();
  expect(video.pause).toHaveBeenCalledOnce();
  unwatch();
  hide();
  expect(changes).toEqual([false, true]);
});

it('drops late visibility reads and recovers via native focus without requiring another tray click', async () => {
  const resolve: ((visible: boolean) => void)[] = [];
  const { hide, show } = install(() => new Promise((done) => resolve.push(done)));
  await settle();
  hide();
  show();
  hide();
  resolve[3](false);
  resolve[2](true);
  resolve[1](true);
  resolve[0](true);
  await settle();
  expect(windowVisible()).toBe(false);
  window.dispatchEvent(new Event('focus'));
  resolve[4](true);
  await settle();
  expect(windowVisible()).toBe(true);
  const doc = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
  show();
  resolve[5](true);
  await settle();
  expect(windowVisible()).toBe(false);
  doc.mockReturnValue(false);
  expect(windowVisible()).toBe(true);
});

it('unsubscribes both late registrations and ignores delivered events and old native answers after unmount', async () => {
  const callbacks: (() => void)[] = [];
  const stop = vi.fn();
  const settles: ((unsubscribe: () => void) => void)[] = [];
  const listen: Listener = (_, callback) => new Promise((resolve) => {
    callbacks.push(callback);
    settles.push(resolve);
  });
  let finish!: (visible: boolean) => void;
  const check = vi.fn(() => new Promise<boolean>((done) => { finish = done; }));
  const close = observeTrayVisibility(listen, check);
  window.dispatchEvent(new Event('focus'));
  close();
  for (const ready of settles) ready(stop);
  for (const callback of callbacks) callback();
  finish(false);
  window.dispatchEvent(new Event('focus'));
  await settle();
  expect(stop).toHaveBeenCalledTimes(2);
  expect(check).toHaveBeenCalledOnce();
  expect(windowVisible()).toBe(true);
});

it('restores a page loaded while hidden, even with one unavailable listener and a failed native check', async () => {
  const stop = vi.fn();
  const visible = vi.fn().mockResolvedValueOnce(false).mockRejectedValueOnce(new Error('busy')).mockResolvedValue(true);
  const close = observeTrayVisibility(async (hidden) => {
    if (hidden) throw new Error('not available');
    return stop;
  }, visible);
  await settle();
  expect(windowVisible()).toBe(false);
  window.dispatchEvent(new Event('focus'));
  await settle();
  expect(windowVisible()).toBe(false);
  window.dispatchEvent(new Event('focus'));
  await settle();
  expect(windowVisible()).toBe(true);
  close();
  expect(stop).toHaveBeenCalledOnce();
});
