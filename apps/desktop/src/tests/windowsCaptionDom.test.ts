// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  ensureWindowStateWatcher,
  runCaptionKey,
  isWindowsPlatform,
  WindowsCaptionButtons,
} from '../components/WindowControls';

const native = vi.hoisted(() => ({
  onResized: vi.fn(async (_listener: () => Promise<void>) => () => {}),
  isMaximized: vi.fn(async () => false),
  label: 'main',
  isFullscreen: vi.fn(async () => false),
  setFullscreen: vi.fn(async (_enabled: boolean) => {}),
  minimize: vi.fn(async () => {}),
  toggleMaximize: vi.fn(async () => {}),
  close: vi.fn(async () => {}),
}));
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: () => native }));

afterEach(() => {
  vi.unstubAllGlobals();
  document.documentElement.classList.remove('is-maximized', 'is-fullscreen');
});

describe('Windows frameless caption controls', () => {
  it('recognizes WebView2 even if platform is unavailable and leaves macOS alone', () => {
    vi.stubGlobal('navigator', { platform: 'Win32', userAgent: '' });
    expect(isWindowsPlatform()).toBe(true);
    vi.stubGlobal('navigator', { platform: '', userAgent: 'Mozilla/5.0 (Windows NT 10.0)' });
    expect(isWindowsPlatform()).toBe(true);
    vi.stubGlobal('navigator', { platform: 'MacIntel', userAgent: 'Darwin' });
    expect(isWindowsPlatform()).toBe(false);
  });

  it('uses only main, ignores a second press or a stale read and releases the guard after errors', async () => {
    vi.stubGlobal('__TAURI_INTERNALS__', {});
    vi.clearAllMocks();
    let owns = true;
    const current = () => owns;
    let finish!: (value: boolean) => void;
    try {
      native.label = 'settings';
      await runCaptionKey('windowClose', current);
      await runCaptionKey('windowFullscreen', current);
      expect(native.isFullscreen).not.toHaveBeenCalled();
      native.label = 'main';
      native.isFullscreen.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
      const first = runCaptionKey('windowFullscreen', current);
      await runCaptionKey('windowFullscreen', current);
      await runCaptionKey('windowClose', current);
      expect(native.isFullscreen).toHaveBeenCalledOnce();
      owns = false;
      finish(false);
      await first;
      await runCaptionKey('windowClose', current);
      expect(native.close).not.toHaveBeenCalled();
      expect(native.setFullscreen).not.toHaveBeenCalled();
      owns = true;
      native.setFullscreen.mockRejectedValueOnce(new Error('closed'));
      await expect(runCaptionKey('windowFullscreen', current)).rejects.toThrow('closed');
      native.isFullscreen.mockResolvedValueOnce(true);
      await runCaptionKey('windowFullscreen', current);
      expect(native.setFullscreen.mock.calls).toEqual([[true], [false]]);
      await runCaptionKey('windowClose', current);
      expect(native.close).toHaveBeenCalledOnce();
      expect(native.toggleMaximize).not.toHaveBeenCalled();
    } finally {
      native.label = 'main';
      vi.clearAllMocks();
    }
  });

  it('keeps the latest resize state and sends minimize, toggle, and close to the host', async () => {
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    vi.stubGlobal('__TAURI_INTERNALS__', {});
    const container = document.createElement('div');
    const root = createRoot(container);
    const click = async (label: string) => {
      const button = container.querySelector<HTMLButtonElement>(`button[aria-label="${label} window"]`);
      expect(button).not.toBeNull();
      await act(async () => button?.click());
    };
    try {
      await act(async () => root.render(createElement(WindowsCaptionButtons)));
      ensureWindowStateWatcher();
      expect(native.onResized).toHaveBeenCalledTimes(1);
      await click('Minimize');
      expect(native.minimize).toHaveBeenCalledOnce();

      const resize = native.onResized.mock.calls[0][0];
      let resolveOld!: (state: boolean) => void;
      native.isMaximized.mockReturnValueOnce(new Promise((resolve) => { resolveOld = resolve; }));
      const stale = resize();
      native.isMaximized.mockResolvedValueOnce(true);
      await click('Maximize');
      resolveOld(false);
      await act(async () => stale);
      expect(document.documentElement.classList.contains('is-maximized')).toBe(true);
      await click('Restore');
      expect(native.toggleMaximize).toHaveBeenCalledTimes(2);
      expect(document.documentElement.classList.contains('is-maximized')).toBe(false);
      native.isFullscreen.mockResolvedValueOnce(true);
      await act(resize);
      expect(document.documentElement.classList.contains('is-fullscreen')).toBe(true);
      await click('Close');
      expect(native.close).toHaveBeenCalledOnce();
    } finally {
      await act(async () => root.unmount());
    }
  });
});
