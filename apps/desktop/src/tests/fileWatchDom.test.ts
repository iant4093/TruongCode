// @vitest-environment jsdom
// T105 FileViewer filesystem-watch DOM tests: a matching (App-debounced)
// `workspace-files-changed` match refreshes text/Markdown/Mermaid in place,
// media only gets the immediate stale badge (T83 policy), removed files mark
// `File removed — Refresh` without auto-refreshing into an error, renamed/any
// hints are confirmed with the path-guarded stat probe, stale probes are
// dropped, the seq the viewer mounted with is never replayed, and the T83
// 1.8 s stat poll still reconciles when no watch event arrives.
import { act, createElement, useRef, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import type { WorkspaceFileContent, WorkspaceMedia } from '../contract';
import { FILE_STAT_POLL_MS, UPDATED_LABEL } from '../lib/fileLiveRefresh';
import type { WorkspaceWatchMatch } from '../lib/workspaceWatch';

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return { ...actual, readWorkspaceMedia: vi.fn(), workspaceFileStat: vi.fn() };
});
vi.mock('../components/MarkdownView', () => ({
  MarkdownView: ({ text }: { text: string }) => createElement('div', { 'data-md-mock': text }, text),
}));
vi.mock('../components/MermaidDiagram', () => ({
  MermaidDiagram: ({ code }: { code: string }) =>
    createElement('div', { 'data-mermaid-mock': code }, code),
}));
import { readWorkspaceMedia, workspaceFileStat } from '../contract';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const MTIME = 1_700_000_000_000;
const onOpenInEditor = vi.fn();

let container: HTMLDivElement;
let root: Root;
let pushWatch: ((event: { seq: number; kind: WorkspaceWatchMatch } | null) => void) | null = null;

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
    binary: false,
    content: 'x',
    ...overrides,
  };
}

function textFile(name: string, content: string, overrides: Partial<WorkspaceFileContent> = {}) {
  return fileOf(name, {
    size: content.length,
    binary: false,
    language: name.endsWith('.md') ? 'Markdown' : name.endsWith('.mmd') ? 'Mermaid' : 'Text',
    content,
    ...overrides,
  });
}

function mediaOf(mime: string, base64: string, overrides: Partial<WorkspaceMedia> = {}): WorkspaceMedia {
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

interface HarnessProps {
  expectedWorkspace?: string;
  initialFile: WorkspaceFileContent;
  refresh?: () => Promise<WorkspaceFileContent | null>;
  initialWatch?: { seq: number; kind: WorkspaceWatchMatch } | null;
}

/** Minimal parent mirroring App: `onRefresh` reads disk and swaps the file. */
function Harness({ initialFile, refresh, initialWatch = null, expectedWorkspace }: HarnessProps) {
  const [file, setFile] = useState<WorkspaceFileContent | null>(initialFile);
  const [error, setError] = useState<string | null>(null);
  const [watchEvent, setWatchEvent] = useState<{ seq: number; kind: WorkspaceWatchMatch } | null>(
    initialWatch,
  );
  const refreshRef = useRef(refresh);
  refreshRef.current = refresh;
  pushWatch = setWatchEvent;
  return createElement(FileViewer, {
    path: initialFile.path,
    expectedWorkspace,
    file,
    loading: false,
    error,
    editors: [{ id: 'system', label: 'System default', available: true }],
    revealLabel: 'Reveal in Finder',
    onClose: () => undefined,
    onRetry: () => undefined,
    onRefresh: async () => {
      const next = await (refreshRef.current ? refreshRef.current() : Promise.resolve(null));
      if (next !== null) {
        setFile(next);
        setError(null);
      } else {
        // Mirrors `refreshFileViewer`'s failure path: the error is shown.
        setFile(null);
        setError('Could not refresh this file.');
      }
      return next;
    },
    watchEvent,
    onOpenInEditor,
    onReveal: () => undefined,
    onOpenFile: () => undefined,
  });
}

async function settle(): Promise<void> {
  await act(async () => {
    for (let index = 0; index < 8; index += 1) await Promise.resolve();
  });
}

async function render(
  initialFile: WorkspaceFileContent,
  options: Omit<HarnessProps, 'initialFile'> = {},
): Promise<void> {
  act(() => {
    root.render(createElement(Harness, { key: initialFile.path, initialFile, ...options }));
  });
  await settle();
}

/** Deliver one App-debounced watch match (the next seq). */
async function watch(kind: WorkspaceWatchMatch): Promise<void> {
  if (pushWatch === null) throw new Error('harness not mounted');
  act(() => {
    pushWatch!({ seq: (lastSeq += 1), kind });
  });
  await settle();
}

let lastSeq = 0;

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

function liveStat(exists: boolean, size = 100, mtime = MTIME) {
  return { path: 'x', exists, size, mtime_ms: mtime };
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.mocked(readWorkspaceMedia).mockReset();
  vi.mocked(workspaceFileStat).mockReset();
  onOpenInEditor.mockReset();
  Object.defineProperty(document, 'visibilityState', {
    configurable: true,
    get: () => 'visible',
  });
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  lastSeq = 0;
  pushWatch = null;
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  pushWatch = null;
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

describe('T105 FileViewer watch refresh — text', () => {
  it('ignores a late watch stat after an explicit refresh but still accepts the next change', async () => {
    vi.mocked(workspaceFileStat).mockResolvedValue(liveStat(true, 9));
    const refresh = vi.fn(async () => textFile('notes.md', '# manual\n'));
    await render(textFile('notes.md', '# origin\n'), { refresh });
    let resolve!: (stat: ReturnType<typeof liveStat>) => void;
    vi.mocked(workspaceFileStat).mockImplementationOnce(() => new Promise(done => { resolve = done; }));
    await watch('changed');
    await click(q('[data-refresh-file]'));
    expect(refresh).toHaveBeenCalledTimes(1);
    await act(async () => resolve(liveStat(true, 9)));
    await settle();
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(q('[data-md-mock]').textContent).toBe('# manual\n');
    refresh.mockResolvedValueOnce(textFile('notes.md', '# edited\n'));
    await watch('changed');
    expect(refresh).toHaveBeenCalledTimes(2);
    expect(q('[data-md-mock]').textContent).toBe('# edited\n');
  });

  it.each(['manual', 'watch'])('coalesces a later change during a %s read even with identical metadata', async (cause) => {
    const stat = vi.mocked(workspaceFileStat).mockResolvedValue(liveStat(true, 9));
    let finish!: (file: WorkspaceFileContent) => void;
    const refresh = vi.fn(async () => textFile('notes.md', '# latest\n'))
      .mockImplementationOnce(() => new Promise<WorkspaceFileContent>(resolve => { finish = resolve; }));
    await render(textFile('notes.md', '# origin\n'), { refresh });
    if (cause === 'manual') await click(q('[data-refresh-file]'));
    else await watch('changed');
    expect(refresh).toHaveBeenCalledTimes(1);
    stat.mockClear();
    await watch('removed');
    await watch('changed');
    await watch('changed');
    expect(refresh).toHaveBeenCalledTimes(1);
    await act(async () => finish(textFile('notes.md', '# middle\n')));
    await settle();
    expect(refresh).toHaveBeenCalledTimes(2);
    expect(stat).toHaveBeenCalledTimes(1);
    expect(q('[data-md-mock]').textContent).toBe('# latest\n');
    expect(maybe('[data-file-stale]')).toBeNull();
  });

  it('retains a later removal across the completion of a manual read', async () => {
    vi.mocked(workspaceFileStat).mockResolvedValue(liveStat(true, 9));
    let finish!: (file: WorkspaceFileContent) => void;
    const refresh = vi.fn(() => new Promise<WorkspaceFileContent>(resolve => { finish = resolve; }));
    await render(textFile('notes.md', '# origin\n'), { refresh });
    await click(q('[data-refresh-file]'));
    vi.mocked(workspaceFileStat).mockResolvedValue(liveStat(false, 0, 0));
    await watch('changed');
    await watch('removed');
    await act(async () => finish(textFile('notes.md', '# middle\n')));
    await settle();
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(q('[data-file-stale="removed"]').textContent).toContain('File removed');
    expect(q('[data-md-mock]').textContent).toBe('# middle\n');
  });

  it('drops a queued change when the active document closes or the read fails', async () => {
    const stat = vi.mocked(workspaceFileStat).mockResolvedValue(liveStat(true, 9));
    let finish!: (file: WorkspaceFileContent | null) => void;
    const refresh = vi.fn(() => new Promise<WorkspaceFileContent | null>(resolve => { finish = resolve; }));
    await render(textFile('notes.md', '# origin\n'), { refresh });
    await click(q('[data-refresh-file]'));
    await watch('changed');
    await render(textFile('other.md', '# second\n'), { refresh });
    stat.mockClear();
    await act(async () => finish(textFile('notes.md', '# middle\n')));
    await settle();
    expect(stat).not.toHaveBeenCalled();
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(q('[data-md-mock]').textContent).toBe('# second\n');
    await click(q('[data-refresh-file]'));
    await watch('changed');
    await act(async () => finish(null));
    await settle();
    expect(refresh).toHaveBeenCalledTimes(2);
    expect(container.textContent).toContain('Could not refresh this file.');
  });

  it('auto-refreshes Markdown in place immediately (no poll wait) and shows Updated just now', async () => {
    let disk = { content: '# v1\n', size: 5, mtime: MTIME };
    const stat = () => liveStat(true, disk.size, disk.mtime);
    vi.mocked(workspaceFileStat).mockImplementation(async () => stat());
    let refreshCalls = 0;
    const refresh = async () => {
      refreshCalls += 1;
      return textFile('notes.md', disk.content, { size: disk.size, mtime_ms: disk.mtime });
    };
    await render(textFile('notes.md', '# v1\n', { size: 5, mtime_ms: MTIME }), { refresh });
    expect(q('[data-md-mock]').textContent).toBe('# v1\n');
    expect(refreshCalls).toBe(0);
    const statCallsBefore = vi.mocked(workspaceFileStat).mock.calls.length;

    // External change while the viewer is open: the watch match arrives long
    // before the 1.8 s poll would fire.
    disk = { content: '# version two\n', size: 14, mtime: MTIME + 5000 };
    await watch('changed');
    expect(vi.mocked(workspaceFileStat).mock.calls.length).toBeGreaterThan(statCallsBefore);
    expect(refreshCalls).toBe(1);
    expect(q('[data-md-mock]').textContent).toBe('# version two\n');
    expect(q('[data-file-updated]').textContent).toContain(UPDATED_LABEL);
    expect(maybe('[data-file-stale]')).toBeNull();

    // The new snapshot is the baseline: no extra refresh from the poll later.
    await advance(FILE_STAT_POLL_MS);
    expect(refreshCalls).toBe(1);
  });

  it('keeps Source mode and updates the line-numbered content in place', async () => {
    let version = 'alpha\nbeta\n';
    let stat = liveStat(true, version.length, MTIME);
    vi.mocked(workspaceFileStat).mockImplementation(async () => stat);
    const refresh = async () => {
      stat = liveStat(true, version.length, MTIME);
      return textFile('notes.md', version, { size: version.length });
    };
    await render(textFile('notes.md', 'alpha\nbeta\n'), { refresh });
    await click(q('[data-file-view-mode="source"]'));
    expect(q('[data-file-view-mode="source"]').getAttribute('aria-pressed')).toBe('true');
    expect(q('[data-file-view-mode="preview"]').getAttribute('aria-pressed')).toBe('false');
    expect(container.textContent).toContain('alpha');

    version = 'alpha\nbeta\ngamma\n';
    await watch('changed');
    expect(q('[data-file-view-mode="source"]').getAttribute('aria-pressed')).toBe('true');
    expect(q('[data-file-view-mode="preview"]').getAttribute('aria-pressed')).toBe('false');
    expect(container.textContent).toContain('gamma');
    expect(q('[data-file-viewer-path]').textContent).toBe('notes.md');
  });

  it('re-renders a Mermaid diagram when the watched .mmd changes (T104 intact)', async () => {
    let version = 'flowchart TD\n  A --> B\n';
    let stat = liveStat(true, version.length, MTIME);
    vi.mocked(workspaceFileStat).mockImplementation(async () => stat);
    const refresh = async () => {
      stat = liveStat(true, version.length, MTIME);
      return textFile('flow.mmd', version, { size: version.length });
    };
    await render(textFile('flow.mmd', 'flowchart TD\n  A --> B\n'), { refresh });
    expect(q('[data-mermaid-mock]').textContent).toContain('A --> B');
    version = 'flowchart TD\n  A --> B\n  B --> C\n';
    await watch('changed');
    expect(q('[data-mermaid-mock]').textContent).toContain('B --> C');
    expect(q('[data-mermaid-preview]')).toBeTruthy();
  });
});

describe('T105 FileViewer watch refresh — media (never auto-replaced)', () => {
  it('keeps a same-stat media change during a manual read visible through the next poll', async () => {
    vi.mocked(workspaceFileStat).mockResolvedValue(liveStat(true, 100));
    vi.mocked(readWorkspaceMedia).mockResolvedValue(mediaOf('audio/mpeg', 'SUQz', { path: 'song.mp3', name: 'song.mp3' }));
    const file = () => fileOf('song.mp3', { size: 100, mtime_ms: MTIME, binary: true });
    let finish!: (file: WorkspaceFileContent) => void;
    const refresh = vi.fn(async () => file()).mockImplementationOnce(() =>
      new Promise<WorkspaceFileContent>(resolve => { finish = resolve; }));
    await render(file(), { refresh });
    await click(q('[data-refresh-file]'));
    await watch('changed');
    await act(async () => finish(file()));
    await settle();
    const badge = q('[data-file-stale="changed"]');
    await advance(FILE_STAT_POLL_MS * 2);
    expect(q('[data-file-stale="changed"]')).toBe(badge);
    expect(refresh).toHaveBeenCalledTimes(1);
    await click(badge);
    expect(refresh).toHaveBeenCalledTimes(2);
    expect(maybe('[data-file-stale]')).toBeNull();
  });

  it('marks an audio preview stale immediately and re-reads only on Refresh', async () => {
    let disk = { size: 100, mtime: MTIME, base64: 'SUQz' };
    const stat = () => liveStat(true, disk.size, disk.mtime);
    vi.mocked(workspaceFileStat).mockImplementation(async () => stat());
    vi.mocked(readWorkspaceMedia).mockImplementation(async (path: string) =>
      mediaOf('audio/mpeg', disk.base64, { path, name: 'song.mp3', bytes: disk.size }),
    );
    let refreshCalls = 0;
    const refresh = async () => {
      refreshCalls += 1;
      return fileOf('song.mp3', { size: disk.size, mtime_ms: disk.mtime, binary: true });
    };
    await render(fileOf('song.mp3', { size: 100, mtime_ms: MTIME, binary: true }), { refresh });
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
    const audio = q<HTMLAudioElement>('audio[data-audio-preview]');

    disk = { size: 120, mtime: MTIME + 5000, base64: 'U1VReA==' };
    await watch('changed');
    // No auto refresh, no media re-read, same player element / source.
    expect(refreshCalls).toBe(0);
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
    const stale = q('[data-file-stale="changed"]');
    expect(stale.textContent).toContain('File changed — Refresh');
    expect(q('audio[data-audio-preview]')).toBe(audio);
    expect(audio.getAttribute('src')).toBe('data:audio/mpeg;base64,SUQz');

    // Clicking the stale badge re-reads both the file and the media payload.
    await click(q('[data-file-stale="changed"]'));
    expect(refreshCalls).toBe(1);
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(2);
    expect(q('audio[data-audio-preview]').getAttribute('src')).toBe(
      'data:audio/mpeg;base64,U1VReA==',
    );
    expect(maybe('[data-file-stale]')).toBeNull();
    expect(q('[data-file-updated]').textContent).toContain(UPDATED_LABEL);
  });

  it('marks image previews stale too without replacing the image', async () => {
    vi.mocked(workspaceFileStat).mockResolvedValue(liveStat(true));
    vi.mocked(readWorkspaceMedia).mockResolvedValue(
      mediaOf('image/png', 'iVBORw0KGgo=', { path: 'pic.png', name: 'pic.png' }),
    );
    let refreshCalls = 0;
    const refresh = async () => {
      refreshCalls += 1;
      return fileOf('pic.png', { binary: true, size: 120 });
    };
    await render(fileOf('pic.png', { binary: true, size: 100 }), { refresh });
    const img = q<HTMLImageElement>('img[data-image-preview]');
    await watch('changed');
    expect(refreshCalls).toBe(0);
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
    expect(q('[data-file-stale="changed"]').textContent).toContain('File changed — Refresh');
    expect(q('img[data-image-preview]')).toBe(img);
  });
});

describe('T105 FileViewer watch refresh — removed / renamed / any', () => {
  it('marks a removed file stale, keeps the snapshot and does not auto-refresh', async () => {
    let stat = liveStat(true, 13, MTIME);
    vi.mocked(workspaceFileStat).mockImplementation(async () => stat);
    const refresh = vi.fn(async () => null);
    await render(textFile('notes.md', '# still here\n'), { refresh });
    stat = liveStat(false, 0, 0);
    await watch('removed');
    expect(refresh).not.toHaveBeenCalled();
    expect(q('[data-file-stale="removed"]').textContent).toContain('File removed — Refresh');
    // The rendered snapshot stays visible behind the stale badge.
    expect(container.textContent).toContain('# still here');
    // Clicking Refresh re-reads; the host says not found → clean error state.
    await click(q('[data-file-stale="removed"]'));
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(container.textContent).toContain('Could not refresh this file.');
  });

  it('reloads a reappearing document even when the replacement matches the old stat', async () => {
    const stat = vi.mocked(workspaceFileStat).mockResolvedValue(liveStat(true, 9));
    const refresh = vi.fn(async () => textFile('notes.md', '# latest\n'));
    await render(textFile('notes.md', '# origin\n'), { refresh });
    stat.mockResolvedValue(liveStat(false, 0, 0));
    await watch('removed');
    expect(q('[data-file-stale="removed"]')).toBeTruthy();
    stat.mockResolvedValue(liveStat(true, 9));
    await advance(FILE_STAT_POLL_MS);
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(q('[data-md-mock]').textContent).toBe('# latest\n');
    await advance(FILE_STAT_POLL_MS * 2);
    expect(refresh).toHaveBeenCalledTimes(1);
  });

  it('confirms an unpaired renamed hint with the stat probe (missing → removed)', async () => {
    let stat = liveStat(true, 13, MTIME);
    vi.mocked(workspaceFileStat).mockImplementation(async () => stat);
    const refresh = vi.fn(async () => null);
    await render(textFile('notes.md', '# moved away\n'), { refresh });
    stat = liveStat(false, 0, 0);
    await watch('renamed');
    expect(refresh).not.toHaveBeenCalled();
    expect(q('[data-file-stale="removed"]').textContent).toContain('File removed — Refresh');
  });

  it('confirms a renamed/any hint with the stat probe (present → refresh text)', async () => {
    let stat = liveStat(true, 6, MTIME);
    vi.mocked(workspaceFileStat).mockImplementation(async () => stat);
    let refreshCalls = 0;
    const refresh = async () => {
      refreshCalls += 1;
      const next = '# renamed into place\n';
      stat = liveStat(true, next.length, MTIME);
      return textFile('notes.md', next);
    };
    await render(textFile('notes.md', '# old\n'), { refresh });
    stat = liveStat(true, 30, MTIME + 100);
    await watch('renamed');
    expect(refreshCalls).toBe(1);
    expect(container.textContent).toContain('# renamed into place');
    await watch('any');
    expect(refreshCalls).toBe(2);
    expect(maybe('[data-file-stale]')).toBeNull();
  });

  it('falls back to the coarse hint when the stat probe itself fails', async () => {
    vi.mocked(workspaceFileStat).mockRejectedValue(new Error('stat unavailable'));
    const refresh = vi.fn(async () => null);
    await render(textFile('notes.md', '# kept\n'), { refresh });
    await watch('removed');
    expect(refresh).not.toHaveBeenCalled();
    expect(q('[data-file-stale="removed"]').textContent).toContain('File removed — Refresh');
  });

  it('drops a stale probe when a newer watch match supersedes it', async () => {
    let resolveFirst: ((value: ReturnType<typeof liveStat>) => void) | null = null;
    let calls = 0;
    vi.mocked(workspaceFileStat).mockImplementation(() => {
      calls += 1;
      // Mount poll: current (size 5 = '# v1\\n'); watcher probes follow.
      if (calls === 1) return Promise.resolve(liveStat(true, 5, MTIME));
      if (calls === 2) {
        return new Promise((resolve) => {
          resolveFirst = resolve;
        });
      }
      return Promise.resolve(liveStat(false, 0, 0)); // second match: gone
    });
    let refreshCalls = 0;
    const refresh = async () => {
      refreshCalls += 1;
      return textFile('notes.md', '# late\n');
    };
    await render(textFile('notes.md', '# v1\n'), { refresh });
    // First match: probe pending. Second match: probe says removed immediately.
    act(() => pushWatch!({ seq: 1, kind: 'changed' }));
    await settle();
    act(() => pushWatch!({ seq: 2, kind: 'renamed' }));
    await settle();
    expect(q('[data-file-stale="removed"]').textContent).toContain('File removed — Refresh');
    // The stale first probe resolves "exists" later: it must not refresh.
    expect(resolveFirst).not.toBeNull();
    await act(async () => {
      resolveFirst!(liveStat(true, 50, MTIME + 9));
      for (let index = 0; index < 8; index += 1) await Promise.resolve();
    });
    expect(refreshCalls).toBe(0);
    expect(maybe('[data-file-stale="removed"]')).not.toBeNull();
  });
});

describe('T105 FileViewer — event identity + T83 fallback', () => {
  it('never replays the seq the viewer mounted with and ignores duplicate seqs', async () => {
    // Mount poll: current (size 8 = '# older\\n').
    vi.mocked(workspaceFileStat).mockResolvedValue(liveStat(true, 8, MTIME));
    let refreshCalls = 0;
    const refresh = async () => {
      refreshCalls += 1;
      // Same size + mtime as the probe: the content change is only visible to
      // the watcher, and the T83 poll stays quiet (no second refresh).
      return textFile('notes.md', '# newer\n', { size: 8, mtime_ms: MTIME });
    };
    await render(textFile('notes.md', '# older\n'), {
      refresh,
      initialWatch: { seq: 4, kind: 'removed' },
    });
    expect(refreshCalls).toBe(0);
    expect(maybe('[data-file-stale]')).toBeNull();
    // Same seq (duplicate/out-of-order event) is ignored.
    act(() => pushWatch!({ seq: 4, kind: 'removed' }));
    await settle();
    expect(refreshCalls).toBe(0);
    expect(maybe('[data-file-stale]')).toBeNull();
    // The next seq applies.
    act(() => pushWatch!({ seq: 5, kind: 'changed' }));
    await settle();
    expect(refreshCalls).toBe(1);
    expect(container.textContent).toContain('# newer');
  });

  it('keeps the T83 1.8 s stat poll as the fallback when no watch event arrives', async () => {
    let disk = { content: '# poll v1\n', size: 10, mtime: MTIME };
    vi.mocked(workspaceFileStat).mockImplementation(async () =>
      liveStat(true, disk.size, disk.mtime),
    );
    let refreshCalls = 0;
    const refresh = async () => {
      refreshCalls += 1;
      return textFile('notes.md', disk.content, { size: disk.size, mtime_ms: disk.mtime });
    };
    await render(textFile('notes.md', '# poll v1\n', { size: 10, mtime_ms: MTIME }), { refresh });
    expect(refreshCalls).toBe(0);
    disk = { content: '# poll v2\n', size: 10, mtime: MTIME + 3000 };
    await advance(FILE_STAT_POLL_MS);
    expect(refreshCalls).toBe(1);
    expect(container.textContent).toContain('# poll v2');
  });
});

describe('Workspace-scoped file probes', () => {
  it('keeps the project on media and both watch and interval probes', async () => {
    const expectedWorkspace = '/work/mix';
    vi.mocked(workspaceFileStat).mockResolvedValue(liveStat(true));
    vi.mocked(readWorkspaceMedia).mockResolvedValue(mediaOf('audio/mpeg', 'SUQz', { path: 'song.mp3', name: 'song.mp3', bytes: 100 }));
    await render(fileOf('song.mp3', { size: 100, mtime_ms: MTIME, binary: true }), { expectedWorkspace });
    expect(readWorkspaceMedia).toHaveBeenCalledExactlyOnceWith('song.mp3', expectedWorkspace);
    expect(workspaceFileStat).toHaveBeenCalledExactlyOnceWith('song.mp3', expectedWorkspace);
    await watch('changed');
    expect(workspaceFileStat).toHaveBeenCalledTimes(2);
    expect(workspaceFileStat).toHaveBeenLastCalledWith('song.mp3', expectedWorkspace);
    expect(q('[data-file-stale="changed"]')).toBeTruthy();
  });

  it('keeps one slow poll in flight and ignores it after a newer removal', async () => {
    let finish!: (value: ReturnType<typeof liveStat>) => void;
    vi.mocked(workspaceFileStat)
      .mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }))
      .mockResolvedValue(liveStat(false));
    const refresh = vi.fn(async () => null);
    await render(textFile('notes.md', 'text', { size: 4, mtime_ms: MTIME }), { refresh, expectedWorkspace: '/work/files' });
    await advance(FILE_STAT_POLL_MS * 4);
    expect(workspaceFileStat).toHaveBeenCalledExactlyOnceWith('notes.md', '/work/files');
    await watch('removed');
    expect(q('[data-file-stale="removed"]')).toBeTruthy();
    finish(liveStat(true, 18, MTIME + 9000));
    await settle();
    expect(refresh).not.toHaveBeenCalled();
    expect(q('[data-file-stale="removed"]')).toBeTruthy();
    await advance(FILE_STAT_POLL_MS);
    expect(workspaceFileStat).toHaveBeenCalledTimes(3);
  });
});
