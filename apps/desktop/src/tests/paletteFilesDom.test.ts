// @vitest-environment jsdom
// T69 DOM tests for the command palette's workspace-file search: debounce →
// `search_workspace_files`, bounded Files section, grouping order, subtle
// loading/error rows, stale-response guard, mixed keyboard navigation and
// Enter/click opening the file viewer handler (never running a command).
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { CommandPalette } from '../components/CommandPalette';
import type { HomeSession, WorkspaceFileMatch } from '../contract';
import {
  PALETTE_FILE_DEBOUNCE_MS,
  PALETTE_FILE_LIMIT,
  paletteCommands,
  type PaletteCommand,
  type PaletteScope,
  type PaletteCommandId,
} from '../lib/palette';
import { shortcutHints } from '../lib/view';
import { effectiveKeymap, type EffectiveKeymap } from '../lib/keymap';
import type { SettingHit } from '../lib/settingsSearch';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function file(path: string): WorkspaceFileMatch {
  const slash = path.lastIndexOf('/');
  return {
    path,
    name: slash >= 0 ? path.slice(slash + 1) : path,
    dir: slash >= 0 ? path.slice(0, slash) : '',
  };
}

const SESSION: HomeSession = {
  id: 'session-1',
  parent_id: null,
  title: 'Session notes',
  mode: 'build',
  model_id: 'test-model',
  workspace_path: '/work/demo',
  created_at: 1_800_000_000_000,
  updated_at: 1_800_000_000_000,
};

const COMMANDS: PaletteCommand[] = [
  {
    id: 'settings',
    label: 'Settings',
    description: 'Providers, models and updates',
    keywords: ['preferences'],
  },
  {
    id: 'new-session',
    label: 'New session',
    description: 'Start a fresh thread',
    keywords: ['new', 'thread'],
  },
];

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

interface Harness {
  container: HTMLDivElement;
  root: Root;
  onCommand: ReturnType<typeof vi.fn>;
  onOpenSession: ReturnType<typeof vi.fn>;
  onOpenProject: ReturnType<typeof vi.fn>;
  onOpenFile: ReturnType<typeof vi.fn>;
  onDismiss: ReturnType<typeof vi.fn>;
  searchFiles: ReturnType<typeof vi.fn>;
  input: () => HTMLInputElement;
  type: (value: string) => void;
  key: (key: string) => void;
  advance: (ms?: number) => Promise<void>;
  settle: () => Promise<void>;
}

const harnesses: Harness[] = [];

function renderPalette(
  overrides: PaletteScope & {
    onOpenSetting?: (hit: SettingHit) => void;
    commands?: PaletteCommand[];
    pickerKeymap?: EffectiveKeymap;
    fileShortcutOwner?: () => string | null;
    workspacePath?: string;
    sessions?: HomeSession[];
    searchFiles?: (query: string, limit: number) => Promise<WorkspaceFileMatch[]>;
  } = {},
): Harness {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container);
  const onCommand = vi.fn();
  const onOpenSession = vi.fn();
  const onOpenProject = vi.fn();
  const onOpenFile = vi.fn();
  const onDismiss = vi.fn();
  const searchFiles = vi.fn(
    overrides.searchFiles ?? (async () => [] as WorkspaceFileMatch[]),
  );
  act(() => {
    root.render(
      createElement(CommandPalette, {
        mode: overrides.mode,
        recentFiles: overrides.recentFiles,
        onOpenSetting: overrides.onOpenSetting,
        settingsBlocked: overrides.settingsBlocked,
        projects: overrides.projects,
        archived: overrides.archived,
        projectBlocked: overrides.projectBlocked,
        onOpenProject,
        commands: overrides.commands ?? COMMANDS,
        pickerKeymap: overrides.pickerKeymap,
        fileShortcutOwner: overrides.fileShortcutOwner,
        workspacePath: overrides.workspacePath,
        inventory: overrides.inventory,
        sessions: overrides.sessions ?? [SESSION],
        pinnedIds: [],
        onDismiss,
        onCommand,
        onOpenSession,
        onOpenFile,
        searchFiles,
      }),
    );
  });
  const input = () => {
    const element = container.querySelector<HTMLInputElement>('.palette-search-input');
    if (!element) throw new Error('palette search input not found');
    return element;
  };
  const settle = async () => {
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
  };
  const harness: Harness = {
    container,
    root,
    onCommand,
    onOpenSession,
    onOpenProject,
    onOpenFile,
    onDismiss,
    searchFiles,
    input,
    settle,
    type: (value: string) => {
      const target = input();
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
      act(() => {
        setter?.call(target, value);
        target.dispatchEvent(new Event('input', { bubbles: true }));
      });
    },
    key: (key: string) => {
      act(() => {
        input().dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
      });
    },
    advance: async (ms = PALETTE_FILE_DEBOUNCE_MS) => {
      await act(async () => {
        vi.advanceTimersByTime(ms);
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });
    },
  };
  harnesses.push(harness);
  return harness;
}

beforeEach(() => {
  vi.useFakeTimers();
  Element.prototype.scrollIntoView = vi.fn();
  document.body.innerHTML = '';
});

afterEach(() => {
  for (const harness of harnesses.splice(0)) {
    act(() => harness.root.unmount());
    harness.container.remove();
  }
  document.body.innerHTML = '';
  vi.useRealTimers();
  vi.restoreAllMocks();
});

function headings(container: HTMLElement): string[] {
  return Array.from(container.querySelectorAll('.palette-section-heading')).map(
    (node) => node.textContent?.trim() ?? '',
  );
}

function fileRows(container: HTMLElement): HTMLElement[] {
  return Array.from(container.querySelectorAll<HTMLElement>('.palette-file-row'));
}

function activeRow(container: HTMLElement): HTMLElement | null {
  return container.querySelector<HTMLElement>('.palette-row.is-active');
}

describe('CommandPalette — T69 Files section', () => {
  it('jumps to files and recent chats, preserving the field, query and ordinary native editing', () => {
    vi.spyOn(window.navigator, 'platform', 'get').mockReturnValue('MacIntel');
    const h = renderPalette({ recentFiles: [file('a'), file('b')] });
    const dispatch = (key: string, init: KeyboardEventInit = {}) => {
      const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...init });
      act(() => { h.input().dispatchEvent(event); });
      return event.defaultPrevented;
    };
    const current = () => activeRow(h.container)?.getAttribute('aria-label');
    expect(h.input().getAttribute('aria-keyshortcuts')).toContain('Meta+ArrowDown');
    expect(current()).toBe('Settings');
    expect(dispatch('n', { ctrlKey: true })).toBe(true);
    expect(current()).toBe('New session');
    expect(dispatch('ArrowDown', { metaKey: true })).toBe(true);
    expect(current()).toBe('a');
    expect(dispatch('ArrowDown')).toBe(true);
    expect(current()).toBe('b');
    expect(dispatch('ArrowUp', { altKey: true })).toBe(true);
    expect(current()).toBe('a');
    expect(dispatch('ArrowDown', { altKey: true })).toBe(true);
    expect(activeRow(h.container)?.classList.contains('palette-session-row')).toBe(true);
    expect(dispatch('ArrowDown', { altKey: true })).toBe(true);
    expect(current()).toBe('Settings');
    expect(dispatch('ArrowUp', { altKey: true })).toBe(true);
    expect(dispatch('p', { ctrlKey: true })).toBe(true);
    expect(current()).toBe('b');
    for (const init of [{ shiftKey: true }, { ctrlKey: true }, { altKey: true, shiftKey: true },
      { isComposing: true }, { keyCode: 229 }]) {
      for (const key of ['ArrowDown', 'ArrowUp', 'Home', 'End']) expect(dispatch(key, init)).toBe(false);
    }
    for (const init of [{ altKey: true }, { shiftKey: true }, { metaKey: true }, { ctrlKey: true },
      { repeat: true }, { isComposing: true }, { keyCode: 229 }]) dispatch('Enter', init);
    expect(current()).toBe('b');
    expect(document.activeElement).toBe(h.input());
    expect(h.onOpenSession).not.toHaveBeenCalled();
    expect(h.onCommand).not.toHaveBeenCalled();
    expect(h.onOpenFile).not.toHaveBeenCalled();
    dispatch('Enter');
    expect(h.onOpenFile).toHaveBeenCalledExactlyOnceWith('b');
    for (const init of [{ repeat: true }, { ctrlKey: true }, { altKey: true }, { shiftKey: true },
      { metaKey: true }, { isComposing: true }, { keyCode: 229 }]) dispatch('Escape', init);
    expect(h.onDismiss).not.toHaveBeenCalled();
    h.type('session');
    h.input().setSelectionRange(1, 5, 'backward');
    expect(dispatch('ArrowDown', { altKey: true })).toBe(true);
    expect([h.input().value, h.input().selectionStart, h.input().selectionEnd, h.input().selectionDirection])
      .toEqual(['session', 1, 5, 'backward']);
    dispatch('Escape');
    expect(h.onDismiss).toHaveBeenCalledOnce();
  });

  it('hides Files for an empty query and never calls the workspace search', async () => {
    const harness = renderPalette({
      searchFiles: async () => [file('src/App.tsx')],
    });
    expect(headings(harness.container)).toEqual(['Commands', 'Recent sessions']);
    await harness.advance(1000);
    expect(harness.searchFiles).not.toHaveBeenCalled();
    expect(harness.container.querySelector('.palette-files')).toBeNull();
    // Whitespace-only queries also stay in the empty-query state.
    harness.type('   ');
    await harness.advance(1000);
    expect(harness.searchFiles).not.toHaveBeenCalled();
    expect(harness.container.querySelector('.palette-files')).toBeNull();
  });

  it('keeps late files below an explicit chat choice only for the current query', async () => {
    const pending = deferred<WorkspaceFileMatch[]>();
    const next = { ...SESSION, id: 'session-2', title: 'Session notes two', updated_at: SESSION.updated_at - 1 };
    const h = renderPalette({ commands: [], sessions: [SESSION, next], searchFiles: () => pending.promise });
    h.type('notes');
    await h.advance();
    h.key('ArrowDown');
    const selected = activeRow(h.container);
    expect(selected?.textContent).toContain(next.title);
    await act(async () => pending.resolve([file('src/notes.txt')]));
    expect(headings(h.container)).toEqual(['Recent sessions', 'Files']);
    expect(activeRow(h.container)).toBe(selected);
    h.key('ArrowDown');
    expect(activeRow(h.container)).toBe(fileRows(h.container)[0]);
    h.key('ArrowUp');
    h.key('Enter');
    expect(h.onOpenSession).toHaveBeenCalledExactlyOnceWith(next.id);
    h.type('note');
    await h.advance();
    expect(headings(h.container)).toEqual(['Files', 'Recent sessions']);
    expect(h.onOpenFile).not.toHaveBeenCalled();
  });

  it('debounces the query, shows a subtle loading row, then Commands → Files → Recent sessions', async () => {
    const pending = deferred<WorkspaceFileMatch[]>();
    const harness = renderPalette({
      sessions: [SESSION],
      searchFiles: () => pending.promise,
    });
    harness.type('session');
    // Debounced: no host call before the timer fires.
    expect(harness.searchFiles).not.toHaveBeenCalled();
    await harness.advance(PALETTE_FILE_DEBOUNCE_MS - 1);
    expect(harness.searchFiles).not.toHaveBeenCalled();
    await harness.advance(1);
    expect(harness.searchFiles).toHaveBeenCalledTimes(1);
    expect(harness.searchFiles).toHaveBeenCalledWith('session', PALETTE_FILE_LIMIT);
    // While the first search is in flight the Files section shows a quiet status.
    expect(harness.container.querySelector('.palette-files-status')?.textContent).toBe(
      'Searching files…',
    );
    await act(async () => {
      pending.resolve([file('src/session.ts'), file('src/sessionStore.ts')]);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(headings(harness.container)).toEqual(['Commands', 'Files', 'Recent sessions']);
    expect(fileRows(harness.container).map((row) => row.getAttribute('data-path'))).toEqual([
      'src/session.ts',
      'src/sessionStore.ts',
    ]);
    // Name on the left, right-aligned directory on the right; full path in the title/label.
    const first = fileRows(harness.container)[0]!;
    expect(first.querySelector('.palette-row-label')?.textContent).toBe('session.ts');
    expect(first.querySelector('.palette-file-dir')?.textContent).toBe('src');
    expect(first.getAttribute('aria-label')).toBe('src/session.ts');
    expect(first.getAttribute('title')).toBe('src/session.ts');
    // Trailing-space-only edits do not re-run the search (trimmed query).
    harness.type('session  ');
    await harness.advance(1000);
    expect(harness.searchFiles).toHaveBeenCalledTimes(1);
  });

  it('caps the Files section at 8 and never renders more than the bounded result set', async () => {
    const many = Array.from({ length: 20 }, (_, index) => file(`src/file-${index}.ts`));
    const harness = renderPalette({ searchFiles: async () => many });
    harness.type('file');
    await harness.advance();
    await harness.settle();
    expect(fileRows(harness.container)).toHaveLength(8);
    expect(harness.searchFiles).toHaveBeenCalledWith('file', 8);
  });

  it('navigates commands → files → sessions with the keyboard and opens the active file (not a command)', async () => {
    const harness = renderPalette({
      searchFiles: async () => [file('src/session.ts'), file('src/sessionStore.ts')],
    });
    harness.type('session');
    await harness.advance();
    await harness.settle();
    // Matching: New session (command), 2 files, Session notes (recent session).
    const rows = Array.from(harness.container.querySelectorAll<HTMLElement>('.palette-row'));
    expect(rows.map((row) => row.getAttribute('aria-label') ?? row.textContent?.trim())).toHaveLength(4);
    expect(activeRow(harness.container)?.getAttribute('aria-label')).toBe('New session');
    harness.key('ArrowDown');
    expect(activeRow(harness.container)?.getAttribute('data-path')).toBe('src/session.ts');
    harness.key('ArrowDown');
    expect(activeRow(harness.container)?.getAttribute('data-path')).toBe('src/sessionStore.ts');
    harness.key('ArrowUp');
    expect(activeRow(harness.container)?.getAttribute('data-path')).toBe('src/session.ts');
    // Enter on a file opens it through onOpenFile and runs no command/session.
    harness.key('Enter');
    expect(harness.onOpenFile).toHaveBeenCalledTimes(1);
    expect(harness.onOpenFile).toHaveBeenCalledWith('src/session.ts');
    expect(harness.onCommand).not.toHaveBeenCalled();
    expect(harness.onOpenSession).not.toHaveBeenCalled();
    // Moving past the last file lands on the recent session.
    harness.key('ArrowDown');
    harness.key('ArrowDown');
    expect(activeRow(harness.container)?.getAttribute('aria-label')).toBeNull();
    expect(activeRow(harness.container)?.textContent).toContain('Session notes');
    harness.key('Enter');
    expect(harness.onOpenSession).toHaveBeenCalledWith('session-1');
    expect(harness.onOpenFile).toHaveBeenCalledTimes(1);
    // Mouse click on a file row opens the viewer too.
    act(() => {
      fileRows(harness.container)[1]?.click();
    });
    expect(harness.onOpenFile).toHaveBeenCalledWith('src/sessionStore.ts');
  });

  it('Enter on the first file works when only Files match (no command or session rows)', async () => {
    const harness = renderPalette({
      sessions: [SESSION],
      searchFiles: async () => [file('src/App.tsx')],
    });
    harness.type('App');
    await harness.advance();
    await harness.settle();
    expect(headings(harness.container)).toEqual(['Files']);
    expect(activeRow(harness.container)?.getAttribute('data-path')).toBe('src/App.tsx');
    harness.key('Enter');
    expect(harness.onOpenFile).toHaveBeenCalledWith('src/App.tsx');
    expect(harness.onCommand).not.toHaveBeenCalled();
  });

  it('ignores a stale response that resolves after the query changed', async () => {
    const first = deferred<WorkspaceFileMatch[]>();
    const second = deferred<WorkspaceFileMatch[]>();
    const calls: Array<{ query: string; pending: typeof first }> = [];
    const harness = renderPalette({
      searchFiles: (query) => {
        const pending = query === 'app' ? first : second;
        calls.push({ query, pending });
        return pending.promise;
      },
    });
    harness.type('app');
    await harness.advance();
    expect(calls.map((call) => call.query)).toEqual(['app']);
    harness.type('src');
    await harness.advance();
    expect(calls.map((call) => call.query)).toEqual(['app', 'src']);
    // The newer query resolves first…
    await act(async () => {
      second.resolve([file('src/index.ts')]);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(fileRows(harness.container).map((row) => row.getAttribute('data-path'))).toEqual([
      'src/index.ts',
    ]);
    // …then the older in-flight response arrives late and must be dropped.
    await act(async () => {
      first.resolve([file('src/App.tsx')]);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(fileRows(harness.container).map((row) => row.getAttribute('data-path'))).toEqual([
      'src/index.ts',
    ]);
    expect(harness.searchFiles).toHaveBeenCalledTimes(2);
  });

  it('shows a quiet error row (and a failed-search empty hint) without breaking commands or sessions', async () => {
    const harness = renderPalette({
      searchFiles: async () => {
        throw new Error('workspace files unavailable');
      },
    });
    harness.type('session');
    await harness.advance();
    await harness.settle();
    // Commands + recent session still render; Files shows a single quiet status.
    expect(headings(harness.container)).toEqual(['Commands', 'Files', 'Recent sessions']);
    const status = harness.container.querySelector('.palette-files-status.is-error');
    expect(status?.textContent).toBe("Couldn't search workspace files.");
    expect(status?.getAttribute('title')).toBe('workspace files unavailable');
    expect(fileRows(harness.container)).toHaveLength(0);
    expect(harness.container.querySelectorAll('.palette-command-row').length).toBeGreaterThan(0);

    // With nothing else matching, the empty state explains that file search failed.
    const empty = renderPalette({
      sessions: [],
      searchFiles: async () => {
        throw 'offline';
      },
    });
    empty.type('zzz');
    await empty.advance();
    await empty.settle();
    expect(empty.container.querySelector('.palette-empty-title')?.textContent).toBe('No matches');
    expect(empty.container.querySelector('.palette-empty-hint')?.textContent).toBe(
      'File search failed. Try a command or session title.',
    );
  });

  it('clears file results when the query is emptied or Escape dismisses the dialog', async () => {
    const harness = renderPalette({
      sessions: [],
      searchFiles: async () => [file('src/App.tsx')],
    });
    harness.type('App');
    await harness.advance();
    await harness.settle();
    expect(fileRows(harness.container)).toHaveLength(1);
    harness.type('');
    await harness.settle();
    expect(harness.container.querySelector('.palette-files')).toBeNull();
    expect(fileRows(harness.container)).toHaveLength(0);
    // Sessions were not provided in this harness, so only Commands remains.
    expect(headings(harness.container)).toEqual(['Commands']);
    harness.key('Escape');
    expect(harness.onDismiss).toHaveBeenCalledTimes(1);
  });

  it('keeps the empty-state copy pointing at commands, files and sessions', async () => {
    const harness = renderPalette({ sessions: [], searchFiles: async () => [] });
    harness.type('zzz-nothing');
    await harness.advance();
    await harness.settle();
    expect(harness.container.querySelector('.palette-empty-title')?.textContent).toBe('No matches');
    expect(harness.container.querySelector('.palette-empty-hint')?.textContent).toBe(
      'Try a command, file or session title.',
    );
    expect(harness.container.querySelector('.palette-files')).toBeNull();
  });

  it('uses the same command list/shortcut input as before (no fake Files command)', () => {
    const ids = paletteCommands({
      hints: shortcutHints(true),
      hasSession: true,
      busy: false,
      inspectorOpen: false,
      canPrevious: true,
      canNext: true,
      canCycleVariant: true,
      canUnseen: true,
    }).map((command) => command.id);
    expect(ids).not.toContain('files-search');
    expect(ids).not.toContain('search-files');
    expect(ids as PaletteCommandId[]).toContain('open-file');
  });
});


describe('Scoped palette keyboard navigation', () => {
  it('offers static setting sections and pages by keyboard without firing a command or mutating a preference', async () => {
    const onOpenSetting = vi.fn();
    const h = renderPalette({ onOpenSetting, mode: 'quick' });
    h.type('appearance');
    expect(headings(h.container)).toEqual(['Settings', 'Files']);
    await h.advance();
    expect(headings(h.container)).toEqual(['Settings']);
    expect(h.container.querySelectorAll('.palette-setting-row')).toHaveLength(5);
    expect(activeRow(h.container)?.getAttribute('aria-label')).toBe('Appearance');
    h.key('Enter');
    expect(onOpenSetting).toHaveBeenLastCalledWith({ tab: 'appearance', label: 'Appearance', group: 'Appearance' });
    h.type('settings font kerning');
    h.key('Enter');
    expect(onOpenSetting).toHaveBeenLastCalledWith({
      tab: 'appearance', label: 'Text rendering', group: 'Appearance',
    });
    h.type('> font kerning');
    expect(h.container.querySelector('.palette-setting-row')).toBeNull();
    expect(h.onCommand).not.toHaveBeenCalled();
    expect(h.onOpenSession).not.toHaveBeenCalled();
    expect(h.onOpenFile).not.toHaveBeenCalled();
  });

  it('keeps unavailable entries out of keyboard traversal and rejects clicks', () => {
    const onOpenSetting = vi.fn();
    const h = renderPalette({ onOpenSetting, settingsBlocked: 'Busy' });
    h.type('rustfmt');
    const row = h.container.querySelector<HTMLElement>('.palette-setting-row')!;
    expect(row.getAttribute('aria-disabled')).toBe('true');
    expect(row.textContent).toContain('Busy');
    expect(h.input().getAttribute('aria-activedescendant')).toBeNull();
    h.key('Enter');
    act(() => row.click());
    expect(onOpenSetting).not.toHaveBeenCalled();
  });

  it('shows current files before typing and sends only the clean query while retaining the requested line', async () => {
    const h = renderPalette({
      mode: 'quick', sessions: [], recentFiles: [file('app.ts'), file('docs/app.ts')],
      searchFiles: async () => [file('src/author.ts')],
    });
    expect(headings(h.container)).toEqual(['Recent files']);
    expect(activeRow(h.container)?.dataset.path).toBe('app.ts');
    expect(h.searchFiles).not.toHaveBeenCalled();
    h.type('author#L24');
    await h.advance();
    expect(h.searchFiles).toHaveBeenCalledWith('author', PALETTE_FILE_LIMIT);
    expect(activeRow(h.container)?.textContent).toContain('Line 24');
    h.key('Enter');
    expect(h.onOpenFile).toHaveBeenCalledWith('src/author.ts', 24);
    h.type('author:42');
    h.key('Enter');
    expect(h.onOpenFile).toHaveBeenLastCalledWith('src/author.ts', 42);
    expect(h.searchFiles).toHaveBeenCalledTimes(1);
    h.type('>');
    expect(h.container.querySelector('.palette-file-row')).toBeNull();
  });

  const projects = [
    { path: '/work/a-b', name: 'Docs', isCurrent: true, sessionCount: 1, updatedAt: 1 },
    { path: '/work/a/b', name: 'Docs', isCurrent: false, sessionCount: 2, updatedAt: 2 },
  ];

  it('searches for the base name and offers only the current range on a non-literal result', async () => {
    const h = renderPalette({
      mode: 'quick', sessions: [],
      searchFiles: async () => [file('src/author.ts'), file('src/author.ts#L4-L9')],
    });
    h.type('author.ts#L4-L8');
    await h.advance();
    expect(activeRow(h.container)?.getAttribute('aria-description')).toBe('Lines 4–8');
    h.type('author.ts#L4-L9');
    h.key('Enter');
    expect(h.onOpenFile).toHaveBeenCalledExactlyOnceWith('src/author.ts', 4, undefined, 9);
    h.key('ArrowDown');
    expect(activeRow(h.container)?.getAttribute('aria-description')).toBeNull();
    h.key('Enter');
    expect(h.onOpenFile).toHaveBeenLastCalledWith('src/author.ts#L4-L9');
    expect(h.searchFiles).toHaveBeenCalledExactlyOnceWith('author.ts', PALETTE_FILE_LIMIT);
  });

  it('uses the current point and the selected literal path without duplicating file searches', async () => {
    const h = renderPalette({
      mode: 'quick', sessions: [],
      searchFiles: async () => [file('src/author.ts'), file('src/author.ts:4:8')],
    });
    h.type('author.ts#L4C7');
    await h.advance();
    expect(h.searchFiles).toHaveBeenCalledExactlyOnceWith('author.ts', PALETTE_FILE_LIMIT);
    expect(activeRow(h.container)?.getAttribute('aria-description')).toBe('Line 4, column 7');
    h.type('author.ts:4:8');
    h.key('Enter');
    expect(h.onOpenFile).toHaveBeenLastCalledWith('src/author.ts', 4, 8);
    h.key('ArrowDown');
    expect(activeRow(h.container)?.getAttribute('aria-description')).toBeNull();
    h.key('Enter');
    expect(h.onOpenFile).toHaveBeenLastCalledWith('src/author.ts:4:8');
    expect(h.searchFiles).toHaveBeenCalledOnce();
    expect(h.onCommand).not.toHaveBeenCalled();
  });

  it('keys same-named projects by exact path and keeps arrow navigation in visual order', async () => {
    const h = renderPalette({ mode: 'quick', projects, searchFiles: async () => [file('src/docs.txt')] });
    expect(headings(h.container)).toEqual(['Recent projects', 'Recent sessions']);
    const first = h.input().getAttribute('aria-activedescendant');
    expect(activeRow(h.container)?.dataset.path).toBe('/work/a-b');
    h.key('ArrowDown');
    expect(h.input().getAttribute('aria-activedescendant')).not.toBe(first);
    expect(activeRow(h.container)?.dataset.path).toBe('/work/a/b');
    h.key('ArrowDown');
    expect(activeRow(h.container)?.textContent).toContain('Session notes');
    h.key('ArrowUp');
    h.key('Enter');
    expect(h.onOpenProject).toHaveBeenCalledWith('/work/a/b');
    expect(h.onOpenSession).not.toHaveBeenCalled();
    h.type('docs');
    await h.advance();
    expect(headings(h.container)).toEqual(['Projects', 'Files']);
    h.key('End');
    h.key('Enter');
    expect(h.onOpenFile).toHaveBeenCalledWith('src/docs.txt');
  });

  it('keeps project-only and archived scopes out of workspace file search', async () => {
    const h = renderPalette({ mode: 'projects', projects });
    h.type('/work/a/b');
    h.key('Enter');
    await h.advance();
    expect(h.onOpenProject).toHaveBeenCalledWith('/work/a/b');
    expect(h.searchFiles).not.toHaveBeenCalled();
    const archived = renderPalette({ mode: 'archived', archived: [{ ...SESSION, id: 'old' }] });
    archived.type('session');
    archived.key('Enter');
    await archived.advance();
    expect(archived.onOpenSession).toHaveBeenCalledWith('old');
    expect(archived.searchFiles).not.toHaveBeenCalled();
    expect(headings(archived.container)).toEqual(['Archived sessions']);
  });

  it('cancels in-flight file results when switching to commands with >', async () => {
    const request = deferred<WorkspaceFileMatch[]>();
    const h = renderPalette({ searchFiles: () => request.promise });
    h.type('session');
    await h.advance();
    h.type('>session');
    request.resolve([file('stale/session.txt')]);
    await h.advance();
    expect(h.searchFiles).toHaveBeenCalledTimes(1);
    expect(headings(h.container)).toEqual(['Commands']);
    h.key('Enter');
    expect(h.onCommand).toHaveBeenCalledWith('new-session');
    expect(h.onOpenFile).not.toHaveBeenCalled();
  });

  it('skips locked projects, handles no matches and ignores composing / repeated Enter', () => {
    const h = renderPalette({ mode: 'quick', projects, projectBlocked: 'Finish the current turn' });
    expect(activeRow(h.container)?.textContent).toContain('Session notes');
    const blocked = h.container.querySelector<HTMLElement>('.palette-project-row')!;
    expect(blocked.getAttribute('aria-disabled')).toBe('true');
    act(() => blocked.click());
    for (const options of [{ isComposing: true }, { repeat: true }]) {
      act(() => h.input().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, ...options })));
    }
    expect(h.onOpenProject).not.toHaveBeenCalled();
    expect(h.onOpenSession).not.toHaveBeenCalled();
    h.key('Enter');
    expect(h.onOpenSession).toHaveBeenCalledWith(SESSION.id);
    h.type('>nothing-here');
    expect(h.container.querySelector('.palette-empty-hint')?.textContent).toBe('Try a different action.');
    expect(h.input().hasAttribute('aria-activedescendant')).toBe(false);
  });
});

it('focuses on the search row or shortcut hint and preserves command selection during conversion', () => {
  const { container, input, type, key, onCommand, onDismiss } = renderPalette();
  const press = (selector: string) => act(() => {
    container.querySelector(selector)!.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }));
  });
  for (const selector of ['.palette-search', '.palette-search-icon', '.palette-kbd']) {
    act(() => input().blur());
    press(selector);
    expect(document.activeElement).toBe(input());
  }
  type('new');
  const selected = input().getAttribute('aria-activedescendant');
  expect(selected).toBeTruthy();
  act(() => { input().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  press('.palette-search');
  key('Enter');
  expect(input().getAttribute('aria-activedescendant')).toBe(selected);
  expect(onCommand).not.toHaveBeenCalled();
  expect(onDismiss).not.toHaveBeenCalled();
  act(() => {
    input().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
    container.querySelector<HTMLButtonElement>('.palette-clear')!.click();
  });
  expect(input().value).toBe('');
  expect(document.activeElement).toBe(input());
});

describe('Palette viewport selection', () => {
  function viewport() {
    const h = renderPalette({ recentFiles: [file('a.ts'), file('b.ts'), file('c.ts')] });
    const list = h.container.querySelector<HTMLElement>('.palette-list')!;
    const options = [...list.querySelectorAll<HTMLElement>('[role=option]')];
    const rect = (top: number, height: number) => ({ top, bottom: top + height, height } as DOMRect);
    list.getBoundingClientRect = () => rect(60, 100);
    options.forEach((row, i) => { row.getBoundingClientRect = () => rect(60 + i * 40 - list.scrollTop, 36); });
    const hover = (i: number, x = 140) => act(() => {
      options[i].dispatchEvent(new MouseEvent('mousemove', { bubbles: true, clientX: x, clientY: 70 }));
    });
    const scroll = (y: number) => act(() => {
      list.scrollTop = y;
      list.dispatchEvent(new Event('scroll'));
    });
    return { h, list, options, hover, scroll };
  }

  it('does not run a hidden command before scroll delivery or revive it on a stationary pointer', () => {
    const { h, list, options, hover, scroll } = viewport();
    expect(activeRow(h.container)).toBe(options[0]);
    hover(0);
    list.scrollTop = 80;
    h.key('Enter');
    expect(h.onCommand).not.toHaveBeenCalled();
    scroll(80);
    expect(h.input().hasAttribute('aria-activedescendant')).toBe(false);
    expect(h.input().getAttribute('aria-description')).toContain('No result selected');
    hover(2);
    h.key('Enter');
    expect(activeRow(h.container)).toBeNull();
    expect(h.onOpenFile).not.toHaveBeenCalled();
    expect(h.onOpenSession).not.toHaveBeenCalled();
    hover(2, 145);
    expect(activeRow(h.container)).toBe(options[2]);
    h.key('Enter');
    expect(h.onOpenFile).toHaveBeenCalledExactlyOnceWith('a.ts');
    scroll(0);
    expect(activeRow(h.container)).toBeNull();
    act(() => options[0].click());
    expect(h.onCommand).toHaveBeenCalledExactlyOnceWith('settings');
    expect(h.searchFiles).not.toHaveBeenCalled();
  });

  it.each(['ArrowDown', 'ArrowUp'])('uses %s to choose a visible file without executing after a wheel', direction => {
    const { h, list, options, hover, scroll } = viewport();
    act(() => {
      list.dispatchEvent(new WheelEvent('wheel', { bubbles: true, clientX: 140, clientY: 70, deltaY: 80 }));
    });
    scroll(80);
    hover(2);
    expect(activeRow(h.container)).toBeNull();
    h.key(direction);
    const row = direction === 'ArrowDown' ? options[2] : options[3];
    expect(activeRow(h.container)).toBe(row);
    expect(h.input().getAttribute('aria-activedescendant')).toBe(row.id);
    expect(row.getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(h.input());
    expect(h.onOpenFile).not.toHaveBeenCalled();
    h.key('Enter');
    expect(h.onOpenFile).toHaveBeenCalledExactlyOnceWith(direction === 'ArrowDown' ? 'a.ts' : 'b.ts');
    scroll(0);
    h.key('Enter');
    expect(h.onCommand).not.toHaveBeenCalled();
    h.type('settings');
    h.key('Enter');
    expect(h.onCommand).toHaveBeenCalledExactlyOnceWith('settings');
  });
});

describe('Switching from the palette to Quick Open', () => {
  const command: PaletteCommand = {
    id: 'open-file', label: 'Open file…', description: 'Quick open a file', keywords: ['file'],
  };
  function press(h: Harness, key: string, options: KeyboardEventInit = {}, target: Element = h.input()) {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
    act(() => { target.dispatchEvent(event); });
    return event.defaultPrevented;
  }
  const workspacePath = '/work/demo';
  const inventory = {
    board: { workspacePath, sessions: [], activeSession: null },
    loading: false, error: false, hidden: [], archived: [], pending: [],
  };
  const matches = Array.from({ length: PALETTE_FILE_LIMIT }, (_, i) => file('src/search' + i + '.ts'));
  const more = (h: Harness) => h.container.querySelector<HTMLButtonElement>('[data-search-files]');
  const expanded = (owner: () => string | null = () => 'chat', options: Parameters<typeof renderPalette>[0] = {}) =>
    renderPalette({ workspacePath, inventory, commands: [command], pickerKeymap: effectiveKeymap({}, false),
      fileShortcutOwner: owner, searchFiles: async () => matches, ...options });

  it.each(['all', 'quick'] as const)('continues a capped or failed %s query only on an explicit request', async mode => {
    const h = expanded(undefined, {
      mode, pickerKeymap: effectiveKeymap({ quickOpen: [] }, false),
      searchFiles: async query => {
        if (query === 'failed') throw new Error('Lookup unavailable');
        return query === 'short' ? matches.slice(0, 7) : matches;
      },
    });
    for (const query of ['search:12:5', 'failed#L9']) {
      h.type(query);
      expect(more(h)).toBeNull();
      await h.advance();
      const button = more(h)!;
      expect(button.textContent).toBe('Search in Quick Open');
      expect(fileRows(h.container)).toHaveLength(query.startsWith('failed') ? 0 : 8);
      act(() => button.focus());
      for (const init of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }, { modifierAltGraph: true },
        { ctrlKey: true }, { shiftKey: true }, { altKey: true }, { metaKey: true }]) {
        expect(press(h, 'Enter', init, button)).toBe(true);
        expect(press(h, ' ', init, button)).toBe(true);
      }
      expect(h.onCommand).not.toHaveBeenCalled();
      act(() => button.click());
      expect(h.onCommand).toHaveBeenCalledExactlyOnceWith('open-file', query);
      h.onCommand.mockClear();
      act(() => h.input().focus());
    }
    h.type('short');
    await h.advance();
    expect(more(h)).toBeNull();
    expect(fileRows(h.container)).toHaveLength(7);
    expect(h.onOpenFile).not.toHaveBeenCalled();
    expect(h.onOpenSession).not.toHaveBeenCalled();
  });

  it('keeps project, session, command and outside-workspace queries out of the expansion action', async () => {
    const h = expanded(undefined, { mode: 'quick' });
    for (const query of [
      '>search', 'project:unknown', '@session:10000000-1000-4000-8000-000000000001', '/other/folder/a.ts',
      '/work/demo/src/search0.ts', 'https://localhost/', 'file:///work/demo/src/search.ts', '/review',
    ]) {
      h.type(query);
      await h.advance();
      expect(more(h), query).toBeNull();
    }
    expect(h.onCommand).not.toHaveBeenCalled();
    expect(h.onOpenFile).not.toHaveBeenCalled();
  });

  it('rejects stale expansion presses across edits, new owners, hidden controls and competing menus', async () => {
    let owner: string | null = 'chat';
    const h = expanded(() => owner);
    h.type('search:4');
    await h.advance();
    const button = more(h)!;
    const pointer = (type: string, options: MouseEventInit = {}) => act(() => {
      button.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, detail: 1, ...options }));
    });
    pointer('pointerdown');
    h.type('search:8');
    h.type('search:4');
    expect(more(h)).toBe(button);
    pointer('click');
    pointer('pointerdown');
    owner = 'next';
    pointer('click');
    pointer('pointerdown');
    pointer('pointercancel');
    pointer('click');
    for (const init of [{ detail: 2 }, { button: 1 }, { metaKey: true }, { ctrlKey: true }, { shiftKey: true }, { altKey: true }]) {
      pointer('pointerdown');
      pointer('click', init);
    }
    owner = null;
    act(() => button.click());
    owner = 'chat';
    const menu = h.container.appendChild(document.createElement('div'));
    menu.setAttribute('role', 'menu');
    act(() => button.click());
    menu.remove();
    h.container.setAttribute('aria-hidden', 'true');
    act(() => button.click());
    h.container.removeAttribute('aria-hidden');
    expect(h.onCommand).not.toHaveBeenCalled();
    pointer('pointerdown');
    pointer('click');
    expect(h.onCommand).toHaveBeenCalledExactlyOnceWith('open-file', 'search:4');
    expect(h.onOpenFile).not.toHaveBeenCalled();
  });

  it.each([false, true])('invokes the live file command once from the focused root field (Mac %s)', mac => {
    const map = effectiveKeymap({}, mac);
    const owner = vi.fn((): string | null => 'chat');
    const h = renderPalette({ pickerKeymap: map, commands: [command], fileShortcutOwner: owner });
    const mod = { code: 'KeyP', ctrlKey: !mac, metaKey: mac };
    const input = h.input();
    h.type('notes');
    input.setSelectionRange(1, 3, 'backward');
    expect(input.getAttribute('aria-keyshortcuts')).toContain(mac ? 'Meta+P' : 'Control+P');
    expect(press(h, 'p', { ...mod, repeat: true })).toBe(true);
    for (const init of [{ isComposing: true }, { keyCode: 229 }, { modifierAltGraph: true }]) {
      expect(press(h, 'p', { ...mod, ...init })).toBe(false);
    }
    const menu = document.createElement('div');
    menu.setAttribute('role', 'menu');
    h.container.append(menu);
    expect(press(h, 'p', mod)).toBe(false);
    menu.remove();
    h.container.setAttribute('inert', '');
    expect(press(h, 'p', mod)).toBe(false);
    h.container.removeAttribute('inert');
    const lost = vi.spyOn(document, 'hasFocus').mockReturnValue(false);
    expect(press(h, 'p', mod)).toBe(false);
    lost.mockRestore();
    expect(press(h, 'p', mod, h.container)).toBe(false);
    act(() => input.blur());
    expect(press(h, 'p', mod)).toBe(false);
    act(() => input.focus());
    owner.mockReturnValueOnce(null);
    expect(press(h, 'p', mod)).toBe(false);
    expect(h.onCommand).not.toHaveBeenCalled();
    expect(press(h, 'p', mod)).toBe(true);
    expect(h.onCommand).toHaveBeenCalledExactlyOnceWith('open-file');
    expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection])
      .toEqual(['notes', 1, 3, 'backward']);
    expect(h.onOpenFile).not.toHaveBeenCalled();
    expect(h.onDismiss).not.toHaveBeenCalled();
  });

  it.each(['projects', 'archived', 'workers', 'sessions', 'closed', 'filter', 'drill', 'absent', 'disabled', 'unbound'] as const)(
    'never takes over an unavailable action or a nested search (%s)', reason => {
      const mode = reason === 'filter' || reason === 'drill' ? 'quick'
        : reason === 'absent' || reason === 'disabled' || reason === 'unbound' ? 'all' : reason;
      const h = renderPalette({
        mode, pickerKeymap: effectiveKeymap(reason === 'unbound' ? { quickOpen: [] } : {}, false),
        fileShortcutOwner: () => 'chat',
        commands: reason === 'absent' ? [] : [{ ...command, disabled: reason === 'disabled' }],
      });
      if (reason === 'filter') h.type('project:notes');
      if (reason === 'drill') {
        expect(press(h, 'o', { code: 'KeyO', ctrlKey: true })).toBe(true);
        expect(h.input().getAttribute('aria-label')).toBe('Filter by project name or folder');
      }
      expect(h.input().getAttribute('aria-keyshortcuts') ?? '').not.toContain('Control+P');
      expect(press(h, 'p', { ctrlKey: true, code: 'KeyP' })).toBe(false);
      expect(document.activeElement).toBe(h.input());
      expect(h.onCommand).not.toHaveBeenCalled();
      expect(h.onOpenFile).not.toHaveBeenCalled();
      expect(h.onDismiss).not.toHaveBeenCalled();
    },
  );

  it('cancels an incomplete scoped sequence on a change of owner, query, composition, focus or menu', () => {
    let owner = 'first';
    const map = effectiveKeymap({ quickOpen: ['F2 F3 F4', 'F7'], commandPalette: ['F2 F8'] }, false);
    const h = renderPalette({ mode: 'commands', pickerKeymap: map, commands: [command],
      fileShortcutOwner: () => owner });
    const hint = () => h.container.querySelector('.shortcut-sequence-hint');
    expect(h.input().getAttribute('aria-keyshortcuts')).toContain('F7');
    expect(h.input().getAttribute('aria-keyshortcuts')).not.toContain('Control+P');
    expect(press(h, 'p', { ctrlKey: true, code: 'KeyP' })).toBe(false);
    for (const cancel of [
      () => { owner = 'next'; },
      () => h.type('notes'),
      () => press(h, 'F3', { isComposing: true }),
      () => press(h, 'Escape'),
      () => act(() => h.input().blur()),
      () => press(h, 'F8'),
      () => { h.container.setAttribute('hidden', ''); },
    ]) {
      act(() => h.input().focus());
      expect(press(h, 'F2')).toBe(true);
      expect(hint()?.textContent).toContain('F3');
      expect(hint()?.textContent).not.toContain('F8');
      cancel();
      expect(press(h, 'F3')).toBe(false);
      expect(press(h, 'F4')).toBe(false);
      expect(hint()).toBeNull();
      expect(h.onCommand).not.toHaveBeenCalled();
      expect(h.onDismiss).not.toHaveBeenCalled();
      h.container.removeAttribute('hidden');
    }
    for (const key of ['F2', 'F3', 'Backspace', 'F3', 'F4']) expect(press(h, key), key).toBe(true);
    expect(hint()).toBeNull();
    expect(h.onCommand).toHaveBeenCalledExactlyOnceWith('open-file');
    expect(press(h, 'F7')).toBe(true);
    expect(h.onCommand.mock.calls).toEqual([['open-file'], ['open-file']]);
    expect(h.onOpenFile).not.toHaveBeenCalled();
  });
});
