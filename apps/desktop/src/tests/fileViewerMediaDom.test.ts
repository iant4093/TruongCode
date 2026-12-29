// @vitest-environment jsdom
// T83 FileViewer DOM tests: audio/video/PDF preview states, playback errors +
// Retry, Source fallback, unsandboxed opaque-origin PDF iframe, and the live
// refresh policy (auto refresh for text, stale badge + manual Refresh for
// media, removed files, blur/focus gating, unmount cleanup, stale fetch
// cancellation). Playwright mock-IPC QA covers the full App wiring.
import { act, createElement, useRef, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import type { WorkspaceFileContent, WorkspaceMedia } from '../contract';
import {
  AUDIO_PLAYBACK_ERROR,
  PDF_VIEWER_NOTICE,
  VIDEO_PLAYBACK_ERROR,
} from '../lib/filePreview';
import { FILE_STAT_POLL_MS, UPDATED_LABEL } from '../lib/fileLiveRefresh';
import { observeTrayVisibility } from '../lib/visibility';

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return { ...actual, readWorkspaceMedia: vi.fn(), workspaceFileStat: vi.fn() };
});
vi.mock('../components/MarkdownView', () => ({
  MarkdownView: ({ text }: { text: string }) => createElement('div', { 'data-md-mock': text }, text),
}));
import { readWorkspaceMedia, workspaceFileStat } from '../contract';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const MTIME = 1_700_000_000_000;
const onOpenInEditor = vi.fn();

let container: HTMLDivElement;
let root: Root;

function fileOf(
  name: string,
  overrides: Partial<WorkspaceFileContent> = {},
): WorkspaceFileContent {
  const dot = name.lastIndexOf('.');
  const extension = dot > 0 ? name.slice(dot + 1).toLowerCase() : null;
  return {
    path: name,
    name,
    dir: '',
    extension,
    language: null,
    size: 100,
    mtime_ms: MTIME,
    truncated: false,
    binary: true,
    content: '',
    ...overrides,
  };
}

function mediaOf(
  mime: string,
  base64: string,
  overrides: Partial<WorkspaceMedia> = {},
): WorkspaceMedia {
  return {
    path: 'media.bin',
    name: 'media.bin',
    mime,
    bytes: 100,
    mtime_ms: MTIME,
    base64,
    ...overrides,
  };
}

function textFile(name: string, content: string, overrides: Partial<WorkspaceFileContent> = {}) {
  return fileOf(name, {
    size: content.length,
    binary: false,
    language: name.endsWith('.md') ? 'Markdown' : 'Text',
    content,
    ...overrides,
  });
}

interface HarnessProps {
  initialFile: WorkspaceFileContent;
  suspended?: boolean;
  refresh?: () => Promise<WorkspaceFileContent | null>;
  onRefreshCalled?: () => void;
}

/** Minimal parent mirroring App: `onRefresh` reads the disk and swaps the file. */
function Harness({ initialFile, refresh, onRefreshCalled, suspended }: HarnessProps) {
  const [file, setFile] = useState<WorkspaceFileContent | null>(initialFile);
  const [error, setError] = useState<string | null>(null);
  const refreshRef = useRef(refresh);
  refreshRef.current = refresh;
  return createElement(FileViewer, {
    path: initialFile.path,
    suspended,
    file,
    loading: false,
    error,
    editors: [{ id: 'system', label: 'System default', available: true }],
    revealLabel: 'Reveal in Finder',
    onClose: () => undefined,
    onRetry: () => undefined,
    onRefresh: async () => {
      onRefreshCalled?.();
      const next = await (refreshRef.current
        ? refreshRef.current()
        : Promise.resolve(null));
      if (next !== null) {
        setFile(next);
        setError(null);
      } else {
        // Mirror `refreshFileViewer`'s failure path: the viewer shows the error
        // (a stale/aborted refresh has already been unmounted by the parent).
        setFile(null);
        setError('Could not refresh this file.');
      }
      return next;
    },
    onOpenInEditor,
    onReveal: () => undefined,
    onOpenFile: () => undefined,
  });
}

async function settle(): Promise<void> {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
}

async function render(
  initialFile: WorkspaceFileContent,
  options: Omit<HarnessProps, 'initialFile'> = {},
): Promise<void> {
  act(() => {
    root.render(
      createElement(Harness, { key: initialFile.path, initialFile, ...options }),
    );
  });
  await settle();
}

async function advance(ms: number): Promise<void> {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
  await settle();
}

function q<T extends Element = HTMLElement>(selector: string): T {
  const node = container.querySelector<T>(selector);
  if (node === null) throw new Error(`Missing ${selector}`);
  return node;
}

function maybe<T extends Element = HTMLElement>(selector: string): T | null {
  return container.querySelector<T>(selector);
}

async function click(node: Element): Promise<void> {
  act(() => {
    node.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
  });
  await settle();
}

beforeEach(() => {
  vi.mocked(readWorkspaceMedia).mockReset();
  vi.mocked(workspaceFileStat).mockReset();
  onOpenInEditor.mockReset();
  // jsdom reports `visible` but not focus consistently; pin the poll gate open.
  Object.defineProperty(document, 'visibilityState', {
    configurable: true,
    get: () => 'visible',
  });
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

describe('T83 audio preview', () => {
  it('renders a native audio player with filename, data URL, controls and duration', async () => {
    vi.mocked(readWorkspaceMedia).mockResolvedValue(
      mediaOf('audio/mpeg', 'SUQz', { path: 'song.mp3', name: 'song.mp3', bytes: 1536 }),
    );
    await render(fileOf('song.mp3', { size: 1536 }));
    expect(readWorkspaceMedia).toHaveBeenCalledWith('song.mp3');
    const audio = q<HTMLAudioElement>('audio[data-audio-preview]');
    expect(audio.controls).toBe(true);
    expect(audio.getAttribute('preload')).toBe('metadata');
    expect(audio.getAttribute('src')).toBe('data:audio/mpeg;base64,SUQz');
    expect(q('[data-audio-stage]').textContent).toContain('song.mp3');
    expect(q('[data-audio-meta]').textContent).toBe('1.5 KB · audio/mpeg');
    // `loadedmetadata` supplies the duration only when the WebView reports one.
    Object.defineProperty(audio, 'duration', { configurable: true, value: 12 });
    act(() => {
      audio.dispatchEvent(new Event('loadedmetadata'));
    });
    expect(q('[data-audio-meta]').textContent).toBe('1.5 KB · audio/mpeg · 0:12');
    // The Preview/Source toggle exists, Preview is pressed by default.
    expect(q('[data-file-view-mode="preview"]').getAttribute('aria-pressed')).toBe('true');
  });

  it('shows a playback error with Retry and refetches the payload on retry', async () => {
    vi.mocked(readWorkspaceMedia).mockResolvedValue(
      mediaOf('audio/mpeg', 'SUQz', { path: 'song.mp3', name: 'song.mp3' }),
    );
    await render(fileOf('song.mp3'));
    const audio = q<HTMLAudioElement>('audio[data-audio-preview]');
    act(() => {
      audio.dispatchEvent(new Event('error'));
    });
    const errorPanel = q('[data-audio-error]');
    expect(errorPanel.textContent).toContain('Could not preview this audio file');
    expect(errorPanel.textContent).toContain(AUDIO_PLAYBACK_ERROR);
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
    await click(q('[data-audio-error] button'));
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(2);
    expect(maybe('audio[data-audio-preview]')).not.toBeNull();
    expect(maybe('[data-audio-error]')).toBeNull();
  });

  it('shows the backend media error with Retry and recovers on retry', async () => {
    vi.mocked(readWorkspaceMedia)
      .mockRejectedValueOnce('File is too large to preview (max 24 MiB).')
      .mockResolvedValueOnce(mediaOf('audio/mpeg', 'SUQz', { path: 'song.mp3', name: 'song.mp3' }));
    await render(fileOf('song.mp3'));
    expect(q('[data-audio-error]').textContent).toContain(
      'File is too large to preview (max 24 MiB).',
    );
    await click(q('[data-audio-error] button'));
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(2);
    expect(q('audio[data-audio-preview]')).toBeTruthy();
  });
});

describe('T83 video preview', () => {
  it('keeps mixed-case M4V as a checked MP4 with explicit playback', async () => {
    const name = 'scene.M4v';
    const bytes = 'AAAAEGZ0eXBNNFYgAAAAAAAAACxtb292AAAAJHRyYWsAAAAcbWRpYQAAABRoZGxyAAAAAAAAAAB2aWRlAAAACW1kYXR4';
    vi.mocked(readWorkspaceMedia).mockResolvedValue(
      mediaOf('video/mp4', bytes, { path: name, name, bytes: 69 }),
    );
    await render(fileOf(name));
    const video = q<HTMLVideoElement>('video[data-video-preview]');
    expect(video.controls).toBe(true);
    expect(video.autoplay).toBe(false);
    expect(video.getAttribute('src')).toBe('data:video/mp4;base64,' + bytes);
    expect(q('.file-preview-media-caption').textContent).toContain(name);
  });

  it('rejects a mismatched M4V preview before creating a player', async () => {
    vi.mocked(readWorkspaceMedia).mockResolvedValue(
      mediaOf('video/quicktime', 'AAAA', { path: 'movie.m4v', name: 'movie.m4v', bytes: 3 }),
    );
    await render(fileOf('movie.m4v'));
    expect(maybe('video')).toBeNull();
    expect(q('[role="alert"][data-video-error="true"]').textContent).toContain('MP4 video');
  });

  it('renders a contained video player with playsInline, metadata and duration', async () => {
    vi.mocked(readWorkspaceMedia).mockResolvedValue(
      mediaOf('video/mp4', 'AAAA', { path: 'movie.mp4', name: 'movie.mp4', bytes: 2048 }),
    );
    await render(fileOf('movie.mp4', { size: 2048 }));
    const video = q<HTMLVideoElement>('video[data-video-preview]');
    expect(video.controls).toBe(true);
    expect(video.hasAttribute('playsinline')).toBe(true);
    expect(video.getAttribute('preload')).toBe('metadata');
    expect(video.getAttribute('src')).toBe('data:video/mp4;base64,AAAA');
    expect(q('.file-preview-media-caption').textContent).toContain('movie.mp4');
    expect(q('[data-video-meta]').textContent).toBe('2.0 KB · video/mp4');
    Object.defineProperty(video, 'duration', { configurable: true, value: 65 });
    act(() => {
      video.dispatchEvent(new Event('loadedmetadata'));
    });
    expect(q('[data-video-meta]').textContent).toBe('2.0 KB · video/mp4 · 1:05');
  });

  it('shows a video playback error with Retry', async () => {
    vi.mocked(readWorkspaceMedia).mockResolvedValue(
      mediaOf('video/webm', 'GkXfow==', { path: 'clip.webm', name: 'clip.webm' }),
    );
    await render(fileOf('clip.webm'));
    const video = q<HTMLVideoElement>('video[data-video-preview]');
    act(() => {
      video.dispatchEvent(new Event('error'));
    });
    expect(q('[data-video-error]').textContent).toContain(VIDEO_PLAYBACK_ERROR);
    await click(q('[data-video-error] button'));
    expect(q('video[data-video-preview]')).toBeTruthy();
  });

  it('plays QuickTime MOV from a blob URL and revokes it when the viewer unmounts', async () => {
    const create = vi.fn((_blob: Blob) => 'blob:t83-quicktime');
    const revoke = vi.fn();
    const originalCreate = URL.createObjectURL;
    const originalRevoke = URL.revokeObjectURL;
    Object.defineProperty(URL, 'createObjectURL', {
      configurable: true,
      writable: true,
      value: create,
    });
    Object.defineProperty(URL, 'revokeObjectURL', {
      configurable: true,
      writable: true,
      value: revoke,
    });
    try {
      vi.mocked(readWorkspaceMedia).mockResolvedValue(
        mediaOf('video/quicktime', 'AAAA', { path: 'film.mov', name: 'film.mov' }),
      );
      await render(fileOf('film.mov'));
      const video = q<HTMLVideoElement>('video[data-video-preview]');
      expect(video.getAttribute('src')).toBe('blob:t83-quicktime');
      expect(create).toHaveBeenCalledTimes(1);
      expect(create.mock.calls[0]?.[0]).toBeInstanceOf(Blob);
      expect((create.mock.calls[0]?.[0] as Blob).type).toBe('video/quicktime');
      act(() => root.unmount());
      root = createRoot(container);
      expect(revoke).toHaveBeenCalledWith('blob:t83-quicktime');
    } finally {
      Object.defineProperty(URL, 'createObjectURL', {
        configurable: true,
        writable: true,
        value: originalCreate,
      });
      Object.defineProperty(URL, 'revokeObjectURL', {
        configurable: true,
        writable: true,
        value: originalRevoke,
      });
    }
  });
});

function key(target: HTMLElement, key: string, extra: KeyboardEventInit = {}, type = 'keydown') {
  const event = new KeyboardEvent(type, { key, bubbles: true, cancelable: true, ...extra });
  act(() => { target.dispatchEvent(event); });
  return event.defaultPrevented;
}

function checkPlayerVolume(media: HTMLMediaElement, speed: HTMLSelectElement) {
  const keys = media.getAttribute('aria-keyshortcuts')?.split(' ');
  expect(keys).toContain('ArrowUp');
  expect(keys).toContain('ArrowDown');
  const help = document.getElementById(media.getAttribute('aria-describedby')!);
  expect(help?.textContent).toContain('volume by 5%');
  media.volume = 0.4;
  speed.focus();
  expect(key(media, 'ArrowDown')).toBe(false);
  expect(key(speed, 'ArrowUp')).toBe(false);
  media.focus();
  for (const init of [{ metaKey: true }, { ctrlKey: true }, { shiftKey: true }, { altKey: true },
    { isComposing: true }, { keyCode: 229 }]) expect(key(media, 'ArrowUp', init)).toBe(false);
  expect(media.volume).toBe(0.4);
  const native = vi.fn();
  media.addEventListener('keydown', native);
  media.addEventListener('keyup', native);
  expect(key(media, 'ArrowUp')).toBe(true);
  expect(key(media, 'ArrowUp', {}, 'keyup')).toBe(true);
  expect(media.volume).toBeCloseTo(0.45);
  key(media, 'ArrowUp', { repeat: true });
  expect(media.volume).toBeCloseTo(0.5);
  key(media, 'm');
  key(media, 'ArrowDown');
  key(media, 'ArrowDown', {}, 'keyup');
  expect(media.volume).toBeCloseTo(0.45);
  expect(media.muted).toBe(true);
  media.volume = 0.02;
  key(media, 'ArrowDown');
  expect(media.volume).toBe(0);
  key(media, 'ArrowUp');
  expect(media.volume).toBeCloseTo(0.05);
  expect(media.muted).toBe(true);
  key(media, 'm');
  media.volume = 0.98;
  key(media, 'ArrowUp');
  expect(media.volume).toBe(1);
  expect(media.muted).toBe(false);
  act(() => { window.dispatchEvent(new Event('blur')); });
  key(media, 'ArrowDown');
  expect(media.volume).toBe(1);
  act(() => { window.dispatchEvent(new Event('focus')); });
  key(media, 'ArrowDown');
  expect(media.volume).toBeCloseTo(0.95);
  media.setAttribute('src', 'blob:replacement');
  key(media, 'ArrowDown');
  expect(media.volume).toBeCloseTo(0.95);
  expect(native).not.toHaveBeenCalled();
  expect(media.currentTime).toBe(0);
  expect(media.playbackRate).toBe(1);
  expect(media.paused).toBe(true);
  expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
}

describe('Audio controls and interruption', () => {
  const file = fileOf('song.mp3');
  async function preview() {
    vi.mocked(readWorkspaceMedia).mockResolvedValue(mediaOf('audio/mpeg', 'SUQz', { path: file.path, name: file.name }));
    await render(file);
    const audio = q<HTMLAudioElement>('audio[data-audio-preview]');
    const speed = q<HTMLSelectElement>('[data-audio-speed]');
    let playing = false;
    Object.defineProperties(audio, { duration: { value: 14 }, paused: { get: () => !playing } });
    const pause = vi.spyOn(audio, 'pause').mockImplementation(() => { playing = false; });
    const play = vi.spyOn(audio, 'play').mockResolvedValue(undefined);
    const start = () => act(() => {
      playing = true;
      audio.dispatchEvent(new Event('play'));
    });
    return { audio, speed, start, play, pause };
  }

  it('adjusts the current audio volume one step at a time without unmuting or playing', async () => {
    const { audio, speed, play } = await preview();
    checkPlayerVolume(audio, speed);
    expect(play).not.toHaveBeenCalled();
  });

  it('makes playback and speed reachable, consuming each shortcut once on the focused player', async () => {
    const { audio, speed, start, play, pause } = await preview();
    expect(audio.autoplay).toBe(false);
    expect(audio.getAttribute('tabindex')).toBe('0');
    expect(audio.getAttribute('aria-label')).toContain(file.name);
    expect(audio.getAttribute('aria-keyshortcuts')).toContain('ArrowRight');
    expect(audio.getAttribute('controlslist')).toContain('noremoteplayback');
    expect(speed.getAttribute('tabindex')).toBe('0');
    // jsdom has no layout. Present both measured stops to the viewer trap.
    for (const control of [audio, speed]) Object.defineProperty(control, 'offsetParent', { value: container });
    speed.focus();
    expect(key(audio, 'ArrowRight')).toBe(false);
    expect(key(speed, 'Tab', { shiftKey: true, ctrlKey: true })).toBe(false);
    expect(key(speed, 'Tab', { shiftKey: true })).toBe(true);
    expect(document.activeElement).toBe(audio);
    expect(key(audio, 'f')).toBe(false);
    expect(key(audio, 'ArrowRight', { altKey: true })).toBe(false);
    expect(key(audio, 'ArrowRight', { isComposing: true })).toBe(false);
    const native = vi.fn();
    audio.addEventListener('keydown', native);
    expect(key(audio, 'ArrowRight')).toBe(true);
    expect(key(audio, 'ArrowRight', {}, 'keyup')).toBe(true);
    expect(audio.currentTime).toBe(5);
    expect(native).not.toHaveBeenCalled();
    key(audio, 'ArrowRight', { repeat: true });
    key(audio, 'ArrowRight', { repeat: true });
    expect(audio.currentTime).toBe(14);
    key(audio, 'ArrowLeft');
    expect(audio.currentTime).toBe(9);
    key(audio, 'm');
    key(audio, 'm', { repeat: true });
    expect(audio.muted).toBe(true);
    start();
    key(audio, ' ');
    key(audio, ' ', {}, 'keyup');
    key(audio, ' '); // synthetic keys never start playback
    expect(pause).toHaveBeenCalledTimes(1);
    expect(play).not.toHaveBeenCalled();
  });

  it('preserves the exact player and native rate across permission takeover without restarting', async () => {
    const { audio, speed, start, play } = await preview();
    act(() => {
      speed.value = '1.75';
      speed.dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(audio.playbackRate).toBe(1.75);
    act(() => {
      audio.currentTime = 7;
      audio.playbackRate = 1.125;
      audio.dispatchEvent(new Event('ratechange'));
    });
    expect(speed.value).toBe('1.125');
    start();
    const prompt = document.body.appendChild(document.createElement('button'));
    prompt.setAttribute('aria-modal', 'true');
    try {
      act(() => prompt.focus());
      expect(audio.paused).toBe(true);
      start();
      expect(audio.paused).toBe(true);
      await render(file, { suspended: true });
      expect(speed.disabled).toBe(true);
      expect(document.activeElement).toBe(prompt);
      await render(file);
      expect(document.activeElement).toBe(prompt);
      expect(q('audio')).toBe(audio);
      expect(audio.currentTime).toBe(7);
      expect(audio.playbackRate).toBe(1.125);
      expect(play).not.toHaveBeenCalled();
      expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
    } finally {
      prompt.remove();
    }
  });

  it('pauses audio behind the tray, on blur and on retirement, including late playback', async () => {
    const { audio, start, play } = await preview();
    const listeners = new Map<boolean, () => void>();
    let visible = true;
    const stop = observeTrayVisibility(async (hidden, callback) => {
      listeners.set(hidden, callback);
      return () => { listeners.delete(hidden); };
    }, async () => visible);
    try {
      await settle();
      start();
      expect(audio.paused).toBe(false);
      visible = false;
      act(() => listeners.get(true)!());
      expect(document.hidden).toBe(false);
      expect(audio.paused).toBe(true);
      start();
      expect(audio.paused).toBe(true);
      visible = true;
      act(() => listeners.get(false)!());
      await settle();
      expect(audio.paused).toBe(true);
      start();
      expect(audio.paused).toBe(false);
      act(() => { window.dispatchEvent(new Event('blur')); });
      start();
      expect(audio.paused).toBe(true);
      act(() => { window.dispatchEvent(new Event('focus')); });
      expect(audio.paused).toBe(true);
      start();
      await click(q('[data-file-view-mode="source"]'));
      expect(audio.paused).toBe(true);
      expect(audio.isConnected).toBe(false);
      expect(play).not.toHaveBeenCalled();
      expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
    } finally {
      stop();
    }
  });
});

describe('Video controls and interruption', () => {
  const file = fileOf('movie.mp4');
  async function preview() {
    vi.mocked(readWorkspaceMedia).mockResolvedValue(
      mediaOf('video/mp4', 'AAAA', { path: file.path, name: file.name }),
    );
    await render(file);
    const video = q<HTMLVideoElement>('video');
    const play = vi.spyOn(video, 'play').mockResolvedValue(undefined);
    let playing = false;
    const pause = vi.spyOn(video, 'pause').mockImplementation(() => { playing = false; });
    Object.defineProperties(video, {
      duration: { value: 36 },
      paused: { get: () => !playing },
    });
    const start = () => act(() => {
      playing = true;
      video.dispatchEvent(new Event('play'));
    });
    return { video, play, pause, start };
  }
  it('adjusts the current video volume one step at a time without unmuting or playing', async () => {
    const { video, play } = await preview();
    checkPlayerVolume(video, q<HTMLSelectElement>('[data-video-speed]'));
    expect(play).not.toHaveBeenCalled();
  });

  it('captures native arrow and Space actions once, only on the focused player', async () => {
    const { video, play, pause, start } = await preview();
    expect(video.autoplay).toBe(false);
    expect(video.getAttribute('aria-keyshortcuts')).toContain('ArrowRight');
    expect(video.getAttribute('controlslist')).toContain('nofullscreen');
    const speed = q<HTMLSelectElement>('[data-video-speed]');
    speed.focus();
    expect(key(video, 'ArrowRight')).toBe(false);
    expect(key(speed, 'f')).toBe(false);
    expect(maybe('[data-video-fullscreen]')).toBeNull();
    video.focus();
    expect(key(video, 'ArrowRight', { ctrlKey: true })).toBe(false);
    expect(key(video, 'ArrowRight', { isComposing: true })).toBe(false);
    expect(video.currentTime).toBe(0);
    // A native timeline listener would otherwise run before React's bubble.
    const native = vi.fn();
    video.addEventListener('keydown', native);
    expect(key(video, 'ArrowRight')).toBe(true);
    expect(key(video, 'ArrowRight', {}, 'keyup')).toBe(true);
    expect(native).not.toHaveBeenCalled();
    expect(video.currentTime).toBe(5);
    expect(key(video, 'ArrowRight', { repeat: true })).toBe(true);
    expect(video.currentTime).toBe(10);
    key(video, 'ArrowLeft');
    expect(video.currentTime).toBe(5);
    key(video, 'm');
    key(video, 'm', { repeat: true });
    expect(video.muted).toBe(true);
    start();
    expect(key(video, ' ')).toBe(true);
    expect(key(video, ' ', {}, 'keyup')).toBe(true);
    key(video, ' ', { repeat: true });
    key(video, ' '); // untrusted key cannot initiate playback
    expect(pause).toHaveBeenCalledTimes(1);
    expect(play).not.toHaveBeenCalled();
  });

  it('preserves playback, rate, position and focus through expansion without a second read', async () => {
    const { video, pause, start } = await preview();
    const speed = q<HTMLSelectElement>('[data-video-speed]');
    const expand = q('[data-video-expand]');
    act(() => {
      speed.value = '1.5';
      speed.dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(video.playbackRate).toBe(1.5);
    video.currentTime = 12;
    start();
    await click(expand);
    expect(q('[data-video-fullscreen]').getAttribute('aria-modal')).toBe('true');
    expect(document.activeElement).toBe(video);
    key(video, 'Escape');
    expect(maybe('[data-video-fullscreen]')).toBeNull();
    expect(document.activeElement).toBe(expand);
    video.focus();
    key(video, 'f');
    key(video, 'f', { repeat: true });
    expect(q('[data-video-fullscreen] video')).toBe(video);
    act(() => {
      video.playbackRate = 1.125;
      video.dispatchEvent(new Event('ratechange'));
    });
    expect(speed.value).toBe('1.125');
    await click(expand);
    expect(document.activeElement).toBe(video);
    expect(q('video')).toBe(video);
    expect(video.currentTime).toBe(12);
    expect(video.playbackRate).toBe(1.125);
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
    expect(pause).not.toHaveBeenCalled();
  });

  it('pauses for a prompt, preserves its focus, rejects late play and stays stopped on return', async () => {
    const { video, play, pause, start } = await preview();
    start();
    await click(q('[data-video-expand]'));
    const prompt = document.createElement('button');
    prompt.setAttribute('aria-modal', 'true');
    document.body.append(prompt);
    try {
      act(() => prompt.focus());
      expect(document.activeElement).toBe(prompt);
      expect(video.paused).toBe(true);
      expect(maybe('[data-video-fullscreen]')).toBeNull();
      start();
      expect(video.paused).toBe(true);
      await render(file, { suspended: true });
      expect(q<HTMLButtonElement>('[data-video-expand]').disabled).toBe(true);
      expect(q<HTMLSelectElement>('[data-video-speed]').disabled).toBe(true);
      start();
      expect(pause).toHaveBeenCalledTimes(3);
      expect(document.activeElement).toBe(prompt);
      expect(video.paused).toBe(true);
      await render(file);
      expect(maybe('[data-video-fullscreen]')).toBeNull();
      expect(q('video')).toBe(video);
      expect(play).not.toHaveBeenCalled();
      expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
    } finally {
      prompt.remove();
    }
  });

  it('releases playback on hidden window, blur and retirement without restarting automatically', async () => {
    const { video, play, pause, start } = await preview();
    start();
    await click(q('[data-video-expand]'));
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    act(() => { document.dispatchEvent(new Event('visibilitychange')); });
    expect(video.paused).toBe(true);
    expect(maybe('[data-video-fullscreen]')).toBeNull();
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });
    act(() => { document.dispatchEvent(new Event('visibilitychange')); });
    start();
    act(() => { window.dispatchEvent(new Event('blur')); });
    expect(video.paused).toBe(true);
    start();
    await click(q('[data-file-view-mode="source"]'));
    expect(video.isConnected).toBe(false);
    expect(pause).toHaveBeenCalledTimes(3);
    expect(play).not.toHaveBeenCalled();
    act(() => { window.dispatchEvent(new Event('pagehide')); });
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
  });
});

describe('T83 PDF preview', () => {
  it('renders an unsandboxed opaque-origin data: iframe with notice + default-app fallback', async () => {
    vi.mocked(readWorkspaceMedia).mockResolvedValue(
      mediaOf('application/pdf', 'JVBERg==', { path: 'doc.pdf', name: 'doc.pdf', bytes: 1024 }),
    );
    await render(fileOf('doc.pdf', { size: 1024 }));
    expect(readWorkspaceMedia).toHaveBeenCalledWith('doc.pdf');
    const frame = q<HTMLIFrameElement>('iframe[data-pdf-preview]');
    expect(frame.getAttribute('src')).toBe('data:application/pdf;base64,JVBERg==');
    expect(frame.getAttribute('title')).toBe('PDF preview of doc.pdf');
    expect(frame.hasAttribute('srcdoc')).toBe(false);
    // Chromium's built-in viewer refuses sandboxed frames; the iframe is
    // deliberately unsandboxed with an opaque-origin data: URL instead.
    expect(frame.hasAttribute('sandbox')).toBe(false);
    expect(frame.getAttribute('referrerpolicy')).toBe('no-referrer');
    expect(q('[data-pdf-notice]').textContent).toBe(PDF_VIEWER_NOTICE);
    expect(q('[data-pdf-meta]').textContent).toBe('1.0 KB · application/pdf');
    // A loading overlay disappears once the frame fires load.
    expect(q('[data-pdf-frame-loading]')).toBeTruthy();
    act(() => {
      frame.dispatchEvent(new Event('load'));
    });
    expect(maybe('[data-pdf-frame-loading]')).toBeNull();
    // "Open in default app" uses the existing Open-in path with the system editor.
    await click(q('[data-pdf-open-external]'));
    expect(onOpenInEditor).toHaveBeenCalledWith('doc.pdf', null);
  });

  it('shows the backend over-cap error with Retry and recovers', async () => {
    vi.mocked(readWorkspaceMedia)
      .mockRejectedValueOnce('File is too large to preview (max 32 MiB).')
      .mockResolvedValueOnce(
        mediaOf('application/pdf', 'JVBERg==', { path: 'doc.pdf', name: 'doc.pdf' }),
      );
    await render(fileOf('doc.pdf'));
    expect(q('[data-pdf-error]').textContent).toContain(
      'File is too large to preview (max 32 MiB).',
    );
    expect(q('[data-pdf-error]').textContent).toContain('Could not preview this PDF');
    await click(q('[data-pdf-error] button'));
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(2);
    expect(q('iframe[data-pdf-preview]')).toBeTruthy();
  });
});

describe('T83 Source fallback + unchanged T59 image preview', () => {
  it('keeps Source as the binary hint for audio/video/PDF and refetches on Preview', async () => {
    const cases: Array<[string, string, string, string]> = [
      ['song.mp3', 'audio/mpeg', 'SUQz', 'an audio preview'],
      ['movie.mp4', 'video/mp4', 'AAAA', 'a video preview'],
      ['doc.pdf', 'application/pdf', 'JVBERg==', 'a PDF preview'],
    ];
    for (const [name, mime, base64, hint] of cases) {
      vi.mocked(readWorkspaceMedia).mockClear();
      vi.mocked(readWorkspaceMedia).mockResolvedValue(mediaOf(mime, base64, { path: name, name }));
      act(() => root.unmount());
      root = createRoot(container);
      container.innerHTML = '';
      await render(fileOf(name));
      expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
      await click(q('[data-file-view-mode="source"]'));
      const binary = q('[data-file-binary]');
      expect(binary.textContent).toContain('Binary file');
      expect(binary.textContent).toContain(`Switch to Preview for ${hint}`);
      expect(maybe('iframe[data-pdf-preview]')).toBeNull();
      expect(maybe('audio[data-audio-preview]')).toBeNull();
      expect(maybe('video[data-video-preview]')).toBeNull();
      // Returning to Preview refetches the media payload.
      await click(q('[data-file-view-mode="preview"]'));
      expect(readWorkspaceMedia).toHaveBeenCalledTimes(2);
    }
  });

  it('keeps the T59 image preview, dimensions caption and Source binary hint', async () => {
    vi.mocked(readWorkspaceMedia).mockResolvedValue(
      mediaOf('image/png', 'iVBORw0KGgo=', { path: 'pixel.png', name: 'pixel.png', bytes: 1536 }),
    );
    await render(fileOf('pixel.png', { size: 1536 }));
    const image = q<HTMLImageElement>('img[data-image-preview]');
    expect(image.getAttribute('src')).toBe('data:image/png;base64,iVBORw0KGgo=');
    expect(q('[data-image-meta]').textContent).toBe('1.5 KB · image/png');
    Object.defineProperty(image, 'naturalWidth', { configurable: true, value: 640 });
    Object.defineProperty(image, 'naturalHeight', { configurable: true, value: 480 });
    act(() => {
      image.dispatchEvent(new Event('load'));
    });
    expect(q('[data-image-meta]').textContent).toBe('1.5 KB · image/png · 640 × 480 px');
    await click(q('[data-file-view-mode="source"]'));
    expect(q('[data-file-binary]').textContent).toContain(
      'Switch to Preview for an image preview, or open it in an external app.',
    );
  });
});

describe('T83 live refresh policy', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  it('auto-refreshes Markdown when the stat changes and shows Updated just now', async () => {
    const disk = { size: 0, mtime_ms: MTIME, content: '# v1\n' };
    disk.size = disk.content.length;
    vi.mocked(workspaceFileStat).mockImplementation(async (path: string) => ({
      path,
      exists: true,
      size: disk.size,
      mtime_ms: disk.mtime_ms,
    }));
    let refreshCalls = 0;
    const refresh = async () => {
      refreshCalls += 1;
      return textFile('notes.md', disk.content, { size: disk.size, mtime_ms: disk.mtime_ms });
    };
    await render(textFile('notes.md', '# v1\n'), { refresh });
    expect(q('[data-md-mock]').textContent).toBe('# v1\n');
    expect(workspaceFileStat).toHaveBeenCalledWith('notes.md');
    expect(refreshCalls).toBe(0);
    expect(maybe('[data-file-updated]')).toBeNull();

    // Unchanged stat → still no refresh.
    await advance(FILE_STAT_POLL_MS);
    expect(refreshCalls).toBe(0);

    // The file changes on disk: the next poll detects size+mtime and refreshes.
    disk.content = '# version two\n';
    disk.size = disk.content.length;
    disk.mtime_ms = MTIME + 5000;
    await advance(FILE_STAT_POLL_MS);
    expect(refreshCalls).toBe(1);
    expect(q('[data-md-mock]').textContent).toBe('# version two\n');
    expect(q('[data-file-updated]').textContent).toContain(UPDATED_LABEL);
    // The new snapshot is the baseline: further polls do not refresh again.
    await advance(FILE_STAT_POLL_MS);
    expect(refreshCalls).toBe(1);
  });

  it('never auto-replaces audio: changed file shows the stale badge until Refresh', async () => {
    const disk = { size: 100, mtime_ms: MTIME, base64: 'SUQz' };
    const file = () => fileOf('song.mp3', { size: disk.size, mtime_ms: disk.mtime_ms });
    vi.mocked(readWorkspaceMedia).mockImplementation(async (path: string) =>
      mediaOf('audio/mpeg', disk.base64, { path, name: 'song.mp3', bytes: disk.size }),
    );
    vi.mocked(workspaceFileStat).mockImplementation(async (path: string) => ({
      path,
      exists: true,
      size: disk.size,
      mtime_ms: disk.mtime_ms,
    }));
    let refreshCalls = 0;
    const refresh = async () => {
      refreshCalls += 1;
      return file();
    };
    await render(file(), { refresh });
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
    const audio = q<HTMLAudioElement>('audio[data-audio-preview]');

    // Disk changes while the preview is open: the poll marks it stale only.
    disk.size = 120;
    disk.mtime_ms = MTIME + 5000;
    disk.base64 = 'U1VReA==';
    await advance(FILE_STAT_POLL_MS);
    expect(refreshCalls).toBe(0);
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
    const stale = q('[data-file-stale="changed"]');
    expect(stale.textContent).toContain('File changed — Refresh');
    // The existing player is untouched (same element / src; playback not interrupted).
    expect(q('audio[data-audio-preview]')).toBe(audio);
    expect(audio.getAttribute('src')).toBe('data:audio/mpeg;base64,SUQz');
    await advance(FILE_STAT_POLL_MS);
    expect(refreshCalls).toBe(0);
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
    expect(q('[data-file-stale="changed"]')).toBeTruthy();

    // Manual toolbar Refresh re-reads both the file and the media payload.
    await click(q('[data-refresh-file]'));
    expect(refreshCalls).toBe(1);
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(2);
    expect(q('audio[data-audio-preview]').getAttribute('src')).toBe(
      'data:audio/mpeg;base64,U1VReA==',
    );
    expect(maybe('[data-file-stale="changed"]')).toBeNull();
    expect(q('[data-file-updated]').textContent).toContain(UPDATED_LABEL);
  });

  it('also defers image, video and PDF previews to the Refresh button', async () => {
    for (const [name, mime, base64] of [
      ['doc.pdf', 'application/pdf', 'JVBERg=='],
      ['movie.mp4', 'video/mp4', 'AAAA'],
    ] as const) {
      vi.mocked(readWorkspaceMedia).mockClear();
      vi.mocked(workspaceFileStat).mockReset();
      act(() => root.unmount());
      root = createRoot(container);
      container.innerHTML = '';
      const disk = { size: 100, mtime_ms: MTIME };
      vi.mocked(readWorkspaceMedia).mockResolvedValue(mediaOf(mime, base64, { path: name, name }));
      vi.mocked(workspaceFileStat).mockImplementation(async (path: string) => ({
        path,
        exists: true,
        size: disk.size,
        mtime_ms: disk.mtime_ms,
      }));
      let refreshCalls = 0;
      await render(fileOf(name, { size: 100, mtime_ms: MTIME }), {
        refresh: async () => {
          refreshCalls += 1;
          return fileOf(name, { size: disk.size, mtime_ms: disk.mtime_ms });
        },
      });
      expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
      disk.size = 140;
      disk.mtime_ms = MTIME + 9000;
      await advance(FILE_STAT_POLL_MS);
      expect(refreshCalls).toBe(0);
      expect(maybe('[data-file-stale="changed"]')).not.toBeNull();
      // Clicking the stale badge itself also triggers the manual refresh.
      await click(q('[data-file-stale="changed"]'));
      expect(refreshCalls).toBe(1);
      expect(readWorkspaceMedia).toHaveBeenCalledTimes(2);
      expect(maybe('[data-file-stale="changed"]')).toBeNull();
    }
  });

  it('marks a removed file stale without auto-refreshing', async () => {
    const refresh = vi.fn(async () => null);
    vi.mocked(workspaceFileStat).mockResolvedValue({
      path: 'notes.md',
      exists: false,
      size: 0,
      mtime_ms: 0,
    });
    await render(textFile('notes.md', '# still here\n'), { refresh });
    await advance(FILE_STAT_POLL_MS);
    expect(refresh).not.toHaveBeenCalled();
    expect(q('[data-file-stale="removed"]').textContent).toContain('File removed — Refresh');
  });

  it('pauses polling on blur, resumes immediately on focus and stops when unmounted', async () => {
    const refresh = vi.fn(async () => null);
    const file = textFile('notes.md', '# still here\n');
    vi.mocked(workspaceFileStat).mockResolvedValue({
      path: 'notes.md',
      exists: true,
      size: file.size,
      mtime_ms: MTIME,
    });
    await render(file, { refresh });
    expect(vi.mocked(workspaceFileStat).mock.calls.length).toBeGreaterThanOrEqual(1);

    vi.mocked(workspaceFileStat).mockClear();
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    await advance(FILE_STAT_POLL_MS * 3);
    expect(workspaceFileStat).not.toHaveBeenCalled();

    act(() => {
      window.dispatchEvent(new Event('focus'));
    });
    await settle();
    expect(workspaceFileStat).toHaveBeenCalledTimes(1);
    expect(workspaceFileStat).toHaveBeenCalledWith('notes.md');

    vi.mocked(workspaceFileStat).mockClear();
    act(() => root.unmount());
    root = createRoot(container);
    await advance(FILE_STAT_POLL_MS * 3);
    expect(workspaceFileStat).not.toHaveBeenCalled();
  });

  it('does not claim Updated when the refresh read fails, and stops polling', async () => {
    vi.mocked(workspaceFileStat).mockResolvedValue({
      path: 'notes.md',
      exists: true,
      size: 20,
      mtime_ms: MTIME + 1,
    });
    const refresh = vi.fn(async () => null);
    await render(textFile('notes.md', '# still here\n'), { refresh });
    await advance(FILE_STAT_POLL_MS);
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(maybe('[data-file-updated]')).toBeNull();
    expect(container.textContent).toContain('Could not refresh this file.');
    await advance(FILE_STAT_POLL_MS * 2);
    expect(refresh).toHaveBeenCalledTimes(1);
  });
});

describe('T83 stale media fetch guard', () => {
  it('drops a media response for a file that was switched away', async () => {
    let resolveFirst: ((media: WorkspaceMedia) => void) | null = null;
    const first = new Promise<WorkspaceMedia>((resolve) => {
      resolveFirst = resolve;
    });
    vi.mocked(readWorkspaceMedia)
      .mockImplementationOnce(() => first)
      .mockResolvedValueOnce(
        mediaOf('video/mp4', 'AAAA', { path: 'second.mp4', name: 'second.mp4' }),
      );
    await render(fileOf('first.mp3'));
    expect(readWorkspaceMedia).toHaveBeenCalledWith('first.mp3');
    // Switch files before the first media read resolves; App remounts by path.
    await render(fileOf('second.mp4'));
    expect(readWorkspaceMedia).toHaveBeenCalledWith('second.mp4');
    expect(q('video[data-video-preview]').getAttribute('src')).toBe(
      'data:video/mp4;base64,AAAA',
    );
    // The stale audio response lands later and must be ignored by the old
    // (unmounted) FileViewer instance.
    await act(async () => {
      resolveFirst?.(mediaOf('audio/mpeg', 'SUQz', { path: 'first.mp3', name: 'first.mp3' }));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(maybe('audio[data-audio-preview]')).toBeNull();
    expect(q('video[data-video-preview]').getAttribute('src')).toBe(
      'data:video/mp4;base64,AAAA',
    );
  });
});
