// Pure model behind the command palette (T5.2): command definitions, disabled
// states, cross-project recent-session search and wrap/skip-disabled keyboard
// navigation. No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import type { HomeSession, WorkspaceFileMatch } from '../contract';
import { shortcutHints } from '../lib/view';
import {
  PALETTE_FILE_DEBOUNCE_MS,
  PALETTE_FILE_LIMIT,
  PALETTE_SESSION_LIMIT,
  boundPaletteFiles,
  filterPaletteCommands,
  filterPaletteSessions,
  firstSelectableIndex,
  isPaletteEntrySelectable,
  movePaletteIndex,
  movePaletteSection,
  paletteMove,
  paletteSectionStarts,
  paletteCommands,
  paletteEntryKey,
  paletteResults,
  type PaletteCommandInput,
  type PaletteEntry,
} from '../lib/palette';

describe('palette section keys', () => {
  it('skips disabled leading entries and entire unavailable sections in either direction', () => {
    const command = (disabled: boolean): PaletteEntry => ({
      kind: 'command', command: { id: 'home', label: 'Home', description: '', keywords: [], disabled },
    });
    const first = command(true);
    const file: PaletteEntry = { kind: 'file', file: { path: 'a', name: 'a', dir: '' } };
    const project: PaletteEntry = { kind: 'project', project: {
      name: 'chat', path: '/work/chat', updatedAt: 7, sessionCount: 2, isCurrent: true,
    }, disabledReason: 'Unavailable' };
    const entries: PaletteEntry[] = [first, command(false), command(false), project, file, file, {
      kind: 'session', session: session(),
    }];
    const starts = paletteSectionStarts(entries);
    expect(starts).toEqual([1, 4, 6]);
    expect(entries.map((_, i) => movePaletteSection(starts, i, 1))).toEqual([1, 4, 4, 4, 6, 6, 1]);
    expect(entries.map((_, i) => movePaletteSection(starts, i, -1))).toEqual([6, 6, 1, 1, 1, 4, 4]);
    for (const direction of [-1, 1] as const) {
      expect(movePaletteSection(starts, -1, direction)).toBe(direction === -1 ? 6 : 1);
      expect(movePaletteSection([4], 4, direction)).toBe(4);
      expect(movePaletteSection(paletteSectionStarts([first, project]), -1, direction)).toBe(-1);
    }
  });

  it('respects text selection, physical Mac shortcuts on non-Latin layouts and platform key differences', () => {
    for (const mac of [true, false]) {
      expect(paletteMove({ key: 'ArrowDown', altKey: true }, mac)).toBe('next-section');
      expect(paletteMove({ key: 'ArrowUp', altKey: true }, mac)).toBe('previous-section');
      expect(paletteMove({ key: 'ArrowUp', metaKey: true }, mac)).toBe(mac ? 'previous-section' : null);
      expect(paletteMove({ key: 'ArrowDown', metaKey: true }, mac)).toBe(mac ? 'next-section' : null);
      expect(paletteMove({ key: 'n', code: 'KeyP', ctrlKey: true }, mac)).toBe(mac ? 'next' : null);
      expect(paletteMove({ key: 'P', ctrlKey: true }, mac)).toBe(mac ? 'previous' : null);
      expect(paletteMove({ key: 'т', code: 'KeyN', ctrlKey: true }, mac)).toBe(mac ? 'next' : null);
      expect(paletteMove({ key: 'π', code: 'KeyP', ctrlKey: true }, mac)).toBe(mac ? 'previous' : null);
      for (const key of ['ArrowUp', 'ArrowDown', 'Home', 'End']) {
        for (const init of [{ shiftKey: true }, { shiftKey: true, altKey: true }, { ctrlKey: true },
          { ctrlKey: true, altKey: true }, { isComposing: true }, { keyCode: 229 }]) {
          expect(paletteMove({ key, ...init }, mac)).toBeNull();
        }
      }
      for (const key of ['x', 'Dead', 'Process', 'Unidentified', 'ñ', 'Enter']) {
        expect(paletteMove({ key, code: 'KeyN', ctrlKey: true }, mac)).toBeNull();
      }
      expect(paletteMove({ key: 'n' }, mac)).toBeNull();
      expect(paletteMove({ key: 'p', ctrlKey: true, shiftKey: true }, mac)).toBeNull();
      expect(paletteMove({ key: 'p', ctrlKey: true, altKey: true }, mac)).toBeNull();
    }
  });
});

const HINTS = shortcutHints(true);
const BASE: PaletteCommandInput = {
  hints: HINTS,
  hasSession: true,
  busy: false,
  inspectorOpen: false,
  canPrevious: true,
  canNext: true,
  canUnseen: true,
  canCycleVariant: true,
};
const commandInput = (overrides: Partial<PaletteCommandInput> = {}) => ({ ...BASE, ...overrides });

it('keeps Fork visible with the specific running or changed target explanation', () => {
  for (const busy of [false, true]) {
    const forkBlocked = busy ? 'Stop this turn before forking.' : 'Reopen the palette for this chat';
    expect(paletteCommands(commandInput({ busy, forkBlocked })).find(row => row.id === 'fork-session'))
      .toMatchObject({ disabled: true, disabledReason: forkBlocked });
  }
});

it('keeps OpenCode export distinct from the existing JSON actions and scoped to the current desktop chat', () => {
  const match = (args: Partial<PaletteCommandInput> = {}) =>
    filterPaletteCommands(paletteCommands(commandInput(args)), 'Save OpenCode JSON');
  expect(match()).toEqual([]);
  expect(match({ openCodeExport: {} })).toMatchObject([{
    id: 'save-session-opencode', disabled: false, label: 'Save OpenCode JSON…',
  }]);
  for (const args of [{ worker: true }, { busy: true }, { hasSession: false }]) {
    expect(match({ ...args, openCodeExport: {} })).toMatchObject([{ disabled: true }]);
  }
  expect(match({ openCodeExport: { blocked: 'Check the chat' } })).toMatchObject([
    { disabled: true, disabledReason: 'Check the chat' },
  ]);
});

it('offers a searchable resume command only for a verified blank launch', () => {
  const commands = (hasSession: boolean, canResumePreviousChat?: boolean) =>
    paletteCommands(commandInput({ hasSession, canResumePreviousChat }));
  expect(filterPaletteCommands(commands(false, true), 'resume previous chat')).toMatchObject([
    { id: 'resume-previous-chat', label: 'Resume previous chat' },
  ]);
  expect(filterPaletteCommands(commands(false), 'resume previous chat')).toEqual([]);
  expect(filterPaletteCommands(commands(true, true), 'resume previous chat')).toEqual([]);
});

it('offers local queue search during a run and never reuses it for another chat', () => {
  const options = (input: Partial<PaletteCommandInput>) =>
    filterPaletteCommands(paletteCommands(commandInput(input)), 'Search queued prompts');
  expect(options({ busy: true, queue: {} })).toMatchObject([{ id: 'search-queue', disabled: false }]);
  expect(options({ worker: true, queue: {} })).toMatchObject([{ disabled: true }]);
  expect(options({ hasSession: false, queue: {} })).toMatchObject([{ disabled: true }]);
  expect(options({ queue: { blocked: 'Queue changed' } })).toMatchObject([
    { id: 'search-queue', disabled: true, disabledReason: 'Queue changed' },
  ]);
  expect(options({})).toEqual([]);
});

it('finds the explicit workspace reload by action id, label or slash command, including in an idle draft', () => {
  const reload = (input: Partial<PaletteCommandInput> = {}) =>
    paletteCommands(commandInput({ reloadWorkspace: {}, ...input }));
  for (const name of ['config.reload', '/reload', 'Reload workspace settings', 'Reload configuration']) {
    expect(filterPaletteCommands(reload({ hasSession: false }), name)).toMatchObject([
      { id: 'reload-workspace', disabled: false, label: 'Reload workspace settings' },
    ]);
  }
  for (const input of [{ busy: true }, { worker: true }, { settingsLocked: true },
    { reloadWorkspace: { blocked: 'Chat changed' } }]) {
    expect(filterPaletteCommands(reload(input), 'config.reload')[0]).toMatchObject({
      id: 'reload-workspace', disabled: true, disabledReason: expect.any(String),
    });
  }
  expect(filterPaletteCommands(paletteCommands(commandInput()), 'config.reload')).toEqual([]);
});

it('finds the workspace dock by side without displacing the sidebar or changing Review', () => {
  const commands = (options: Partial<PaletteCommandInput> = {}) => paletteCommands(commandInput(options));
  const side = filterPaletteCommands(commands(), '  SIDE ');
  expect(side[0]).toMatchObject({ id: 'toggle-dock', label: 'Toggle workspace dock', shortcut: '', disabled: false });
  expect(side.map(c => c.id)).toContain('toggle-sidebar');
  const edited = commands({ hints: shortcutHints(false, { toggleDock: ['F8'] }) });
  expect(filterPaletteCommands(edited, 'workspace dock')[0]).toMatchObject({ id: 'toggle-dock', shortcut: 'F8' });
  expect(edited.find(c => c.id === 'review')?.shortcut).toBe('Ctrl+Shift+R');
  for (const options of [{ settingsLocked: true }, { dockBlocked: 'Finish editing' }]) {
    expect(filterPaletteCommands(commands(options), 'side')[0]).toMatchObject({
      id: 'toggle-dock', disabled: true, disabledReason: options.dockBlocked ?? 'Another action is in progress',
    });
  }
});

it('finds the two explicit panel layouts independently of toggle and Review', () => {
  const panelLayouts = { chatOnly: 'F8', split: 'F2' };
  const commands = (options: Partial<PaletteCommandInput> = {}) => paletteCommands(commandInput(options));
  for (const [query, id, label, shortcut] of [
    ['panel.chatOnly', 'panel-chat-only', 'Chat only', 'F8'],
    ['panel.split', 'panel-split', 'Split panel', 'F2'],
  ] as const) {
    expect(commands().some(row => row.id === id)).toBe(false);
    expect(filterPaletteCommands(commands({ panelLayouts }), query)[0])
      .toMatchObject({ id, label, shortcut, disabled: false });
    expect(commands({ panelLayouts, settingsLocked: true }).find(row => row.id === id)?.disabled).toBe(true);
  }
  const pending = commands({ panelLayouts, dockBlocked: 'Finish a note' });
  expect(pending.find(row => row.id === 'panel-chat-only')?.disabledReason).toBe('Finish a note');
  expect(pending.find(row => row.id === 'panel-split')?.disabled).toBe(false);
});

it('distinguishes Full panel from the existing Review expansion and provides a named exit', () => {
  const commands = (options: Partial<PaletteCommandInput> = {}) => paletteCommands(commandInput(options));
  expect(commands().some(row => row.id === 'panel-full')).toBe(false);
  for (const active of [false, true]) {
    const panelLayouts = { chatOnly: '', split: '', full: { active, shortcut: 'F3' } };
    const rows = commands({ panelLayouts, reviewExpansion: { expanded: false, shortcut: 'F8' } });
    const label = active ? 'Exit full panel' : 'Full panel';
    for (const query of [label, 'panel.focus', 'panel.full']) {
      expect(filterPaletteCommands(rows, query)[0]).toMatchObject({ id: 'panel-full', label, shortcut: 'F3', disabled: false });
    }
    expect(filterPaletteCommands(rows, 'Expand Review')[0]?.id).toBe('expand-review');
    expect(commands({ panelLayouts, settingsLocked: true }).find(row => row.id === 'panel-full')?.disabled).toBe(true);
  }
});

it('offers the live chat command only while Full panel is active', () => {
  const commands = (options: Partial<PaletteCommandInput> = {}) => paletteCommands(commandInput(options));
  expect(commands().some(row => row.id === 'panel-overlay')).toBe(false);
  for (const shown of [false, true]) {
    const full = { active: true, shortcut: 'F3' };
    const panelLayouts = { chatOnly: '', split: '', full, overlay: { shown, shortcut: 'F4' } };
    const rows = commands({ panelLayouts });
    const label = shown ? 'Hide chat' : 'Show chat';
    for (const query of [label, 'panel.focus.overlay', 'toggle stream']) {
      expect(filterPaletteCommands(rows, query)[0]).toMatchObject({ id: 'panel-overlay', label, shortcut: 'F4', disabled: false });
    }
    expect(filterPaletteCommands(rows, 'panel.focus')[0]?.id).toBe('panel-full');
    expect(commands({ panelLayouts, settingsLocked: true }).find(row => row.id === 'panel-overlay')?.disabled).toBe(true);
    expect(commands({ panelLayouts: { ...panelLayouts, full: { ...full, active: false } } })
      .some(row => row.id === 'panel-overlay')).toBe(false);
  }
});

it('offers only the current Review width action with its own shortcut and panel.focus alias', () => {
  const commands = (options: Partial<PaletteCommandInput> = {}) => paletteCommands(commandInput(options));
  expect(commands().some(row => row.id === 'expand-review')).toBe(false);
  for (const expanded of [false, true]) {
    const reviewExpansion = { expanded, shortcut: 'F8' };
    const rows = commands({ reviewExpansion });
    const label = expanded ? 'Restore Review' : 'Expand Review';
    for (const query of [label, 'panel.focus']) {
      expect(filterPaletteCommands(rows, query)[0]).toMatchObject({
        id: 'expand-review', label, shortcut: 'F8', disabled: false,
      });
    }
    expect(commands({ reviewExpansion, settingsLocked: true }).find(row => row.id === 'expand-review'))
      .toMatchObject({ disabled: true, disabledReason: 'Another action is in progress' });
  }
});

it('matches canonical user navigation aliases without exposing unavailable prompts', () => {
  const commands = (options: Partial<PaletteCommandInput> = {}) => paletteCommands(commandInput(options));
  for (const [name, id] of [
    ['session.message.user.previous', 'previous-message'],
    ['session.message.user.next', 'next-message'],
    ['session.messages_last_user', 'last-user-message'],
    ['Jump to first prompt', 'first-user-message'],
    ['Last prompt', 'last-user-message'],
  ] as const) {
    expect(filterPaletteCommands(commands(), name).map(command => command.id)).toEqual([id]);
    expect(filterPaletteCommands(commands({ canNavigateMessages: false }), name)[0]).toMatchObject({
      id, disabled: true, disabledReason: 'No visible user messages',
    });
  }
  // The existing title suggestion also matches this shorter query. The
  // local jump remains first and disabled Enter must not transfer to it.
  expect(filterPaletteCommands(commands(), 'First prompt').map(command => command.id))
    .toEqual(['first-user-message', 'generate-title']);
  const promptNavigation = { previous: false, next: true, latest: true };
  expect(commands({ promptNavigation }).find(row => row.id === 'previous-message')?.disabled).toBe(true);
  expect(commands({ promptNavigation }).find(row => row.id === 'next-message'))
    .toMatchObject({ disabled: false, description: 'Return to the latest message' });
  const moved = commands({ promptNavigation: { ...promptNavigation, moved: true } });
  expect(moved.find(row => row.id === 'next-message')?.disabled).toBe(true);
  expect(moved.find(row => row.id === 'last-user-message')?.disabled).toBe(false);
});

it('offers the canonical collapse command only for a pinned tool group', () => {
  const result = (pinnedTools?: PaletteCommandInput['pinnedTools']) =>
    filterPaletteCommands(paletteCommands(commandInput({ pinnedTools })), 'session.group.collapse');
  expect(result()).toEqual([]);
  expect(result({})).toEqual([expect.objectContaining({
    id: 'collapse-group', label: 'Collapse group', disabled: false,
  })]);
  expect(result({ blocked: 'Reopen' })).toEqual([expect.objectContaining({
    id: 'collapse-group', disabled: true, disabledReason: 'Reopen',
  })]);
});

it('prioritizes the local summary when visible and keeps model compaction distinct', () => {
  const matching = (compaction?: PaletteCommandInput['compaction']) =>
    filterPaletteCommands(paletteCommands(commandInput({ compaction })), 'compaction');
  expect(matching().map(row => row.id)).toEqual(['compact']);
  expect(matching({ open: true }).map(row => row.id)).toEqual(['toggle-compaction', 'compact']);
  expect(matching({ open: true })[0].description).toMatch(/^Hide /);
  expect(matching({ open: false })[0].description).toMatch(/^Show /);
  expect(filterPaletteCommands(matching({ open: true }), 'session.compaction.toggle')).toEqual([
    expect.objectContaining({ id: 'toggle-compaction', disabled: false }),
  ]);
  expect(matching({ blocked: 'Changed' })[0]).toMatchObject({ disabled: true, disabledReason: 'Changed' });
});

it('offers local references only on desktop, with the current custom binding and owner guard', () => {
  const item = (overrides: Partial<PaletteCommandInput>) =>
    paletteCommands(commandInput(overrides)).find((entry) => entry.id === 'attach-reference');
  expect(item({})).toBeUndefined();
  const enabled = { reference: { shortcut: 'F7' } };
  expect(item(enabled)).toMatchObject({ label: 'Attach from reference…', shortcut: 'F7', disabled: false });
  expect(item({ reference: {} })?.shortcut).toBeUndefined();
  expect(item({ reference: { blocked: 'Finish the comment first' } })).toMatchObject({
    disabled: true, disabledReason: 'Finish the comment first',
  });
  expect(item({ ...enabled, settingsLocked: true })?.disabled).toBe(true);
  expect(filterPaletteCommands(paletteCommands(commandInput(enabled)), 'reference.attach').map((entry) => entry.id))
    .toContain('attach-reference');
});

it('offers background jobs to the active Build chat even while busy', () => {
  const jobs = (patch: Partial<PaletteCommandInput>) =>
    paletteCommands(commandInput({ sessionJobs: {}, ...patch })).find((row) => row.id === 'session-jobs');
  expect(jobs({ busy: true })?.disabled).toBe(false);
  expect(jobs({ busy: false })?.label).toBe('Background jobs');
  expect(jobs({ sessionJobs: { blocked: 'Switching' } })?.disabledReason).toBe('Switching');
  for (const patch of [{ hasSession: false }, { worker: true }, { shellMode: true }, { sessionJobs: undefined }]) {
    expect(jobs(patch)).toBeUndefined();
  }
});

const NOW = new Date(2026, 11, 15, 12, 0, 0).getTime();
const HOUR = 3_600_000;
let seq = 0;
function session(overrides: Partial<HomeSession> = {}): HomeSession {
  seq += 1;
  return {
    id: `session-${seq}`,
    parent_id: null,
    title: `Thread ${seq}`,
    mode: 'build',
    model_id: 'muse-ember-1.1',
    workspace_path: '/Users/ian/projects/aurora',
    created_at: NOW - 5 * HOUR,
    updated_at: NOW - HOUR,
    ...overrides,
  };
}

describe('paletteCommands', () => {
  it('offers the snoozed tab manager only when a return is pending', () => {
    const manager = (count: number) => paletteCommands(commandInput({ snoozedCount: count }))
      .find((command) => command.id === 'snoozed-tabs');
    expect(manager(0)).toBeUndefined();
    expect(manager(2)?.label).toBe('Snoozed tabs…');
  });

  it('lists only direct session close with its own shortcut, even during a turn', () => {
    const close = (input: Partial<PaletteCommandInput>) => paletteCommands(commandInput(input))
      .filter((command) => command.id.startsWith('close-'));
    expect(close({ hasActiveTab: true, busy: true })).toEqual([
      expect.objectContaining({ id: 'close-session-tab', shortcut: '⌥⌘W', disabled: false }),
    ]);
    const hints = shortcutHints(false, { closeTab: ['F7'], closeSessionTab: ['F8'] });
    expect(close({ hasActiveTab: true, hints })[0]?.shortcut).toBe('F8');
    expect(close({ hasActiveTab: true, closeSessionBlocked: 'Finish editing' })[0]?.disabledReason)
      .toBe('Finish editing');
    expect(close({ hasActiveTab: false })[0]?.disabledReason).toBe('No active tab');
  });

  it('lists the everyday OpenCode actions in a fixed order with platform shortcut hints', () => {
    const commands = paletteCommands(commandInput());
    expect(commands.map((c) => c.id)).toEqual([
      'new-session',
      'home',
      'search-sessions',
      'find-in-session',
      'open-file',
      'toggle-files',
      'previous-session',
      'next-session',
      'previous-unseen',
      'next-unseen',
      'jump-message',
      'previous-message',
      'next-message',
      'first-user-message',
      'last-user-message',
      'open-project',
      'settings',
      'rename-session',
      'generate-title',
      'export-session',
      'save-session-export',
      'save-session-markdown',
      'import-session',
      'import-opencode',
      'import-opencode-files',
      'fork-session',
      'delete-session',
      'undo',
      'redo',
      'toggle-inspector',
      'review',
      'browser',
      'toggle-terminal',
      'new-terminal',
      'compact',
      'open-model',
      'cycle-variant',
      'fast-mode',
      'cycle-speed',
      'focus-composer',
      'prompt-mode-toggle',
      'prompt-mode-shell',
      'go-back',
      'go-forward',
      'manage-mcp',
      'manage-providers',
      'search-commands',
      'select-project',
      'open-folder',
      'archived-sessions',
      'copy-session-id',
      'copy-project',
      'archive-session',
      'move-session',
      'toggle-dock',
      'toggle-sidebar',
      'previous-tab',
      'next-tab',
      'close-session-tab',
      'reopen-tab',
      'search-closed-tabs',
      'zoom-in',
      'zoom-out',
      'zoom-reset',
      'cycle-text-rendering',
      'open-artifacts',
      'inspect-diagnostics',
      'save-diagnostics',
      'export-logs',
      'open-diagnostics',
      'cycle-agent',
      'reverse-cycle-agent',
      'attach-file',
      'stop-prompt',
      'manage-secrets',
      'toggle-auto-accept',
    ]);
    expect(commands).toHaveLength(76);
    const byId = Object.fromEntries(commands.map((c) => [c.id, c]));
    expect(byId['new-session']?.label).toBe('New session');
    expect(byId['new-session']?.shortcut).toBe('⌘T');
    expect(byId.home?.shortcut).toBe('⌘B');
    expect(byId['search-sessions']?.shortcut).toBe('⇧⌘F');
    expect(byId['find-in-session']?.label).toBe('Find in session');
    expect(byId['find-in-session']?.shortcut).toBe('⌘F');
    expect(byId['open-file']?.label).toBe('Open file…');
    expect(byId['open-file']?.shortcut).toBe('⌘P');
    expect(byId['toggle-files']?.label).toBe('Toggle file tree');
    expect(byId['toggle-files']?.shortcut).toBe('⌘\\');
    expect(byId['toggle-files']?.disabled).toBeFalsy();
    expect(byId['previous-session']?.shortcut).toBe('⌥↑');
    expect(byId['next-session']?.shortcut).toBe('⌥↓');
    expect(byId['previous-unseen']?.label).toBe('Previous unread session');
    expect(byId['previous-unseen']?.shortcut).toBe('⌥⇧↑');
    expect(byId['next-unseen']?.label).toBe('Next unread session');
    expect(byId['next-unseen']?.shortcut).toBe('⌥⇧↓');
    expect(byId['previous-unseen']?.disabled).toBeFalsy();
    expect(byId['next-unseen']?.disabled).toBeFalsy();
    expect(byId['open-project']?.shortcut).toBe('⌘O');
    expect(byId.settings?.shortcut).toBe('⌘,');
    expect(byId['rename-session']?.shortcut).toBe('⌃R');
    expect(byId['open-model']?.shortcut).toBe("⌘'");
    expect(byId['focus-composer']?.shortcut).toBe('⌃L');
    expect(byId['cycle-variant']?.shortcut).toBe('⇧⌘D');
    expect(byId.review?.label).toBe('Review changes');
    expect(byId.review?.shortcut).toBe('⌥⌘B');
    expect(byId.review?.disabled).toBeFalsy();
    expect(byId['toggle-terminal']?.label).toBe('Toggle terminal');
    expect(byId['new-terminal']?.shortcut).toBe('⌃⌥T');
    expect(byId['new-terminal']?.disabled).toBeFalsy();
    expect(byId['toggle-terminal']?.shortcut).toBe('⌘J');
    expect(byId['toggle-terminal']?.disabled).toBeFalsy();
    expect(byId['export-session']?.shortcut).toBeUndefined();
    expect(byId['save-session-export']?.label).toBe('Save session JSON…');
    expect(byId['save-session-export']?.shortcut).toBeUndefined();
    expect(byId['import-session']?.label).toBe('Import session JSON…');
    expect(byId['import-opencode-files']?.label).toBe('Import OpenCode conversation with files…');
    expect(byId['import-session']?.shortcut).toBeUndefined();
    expect(byId['import-session']?.disabled).toBeFalsy();
    expect(byId['import-opencode']?.label).toBe('Import OpenCode conversation (text only)…');
    expect(byId.redo?.label).toBe('Redo');
    expect(byId.redo?.description).toBe('Redo the last undone snapshot');
    expect(byId.redo?.shortcut).toBeUndefined();
    expect(byId['fork-session']?.label).toBe('Fork session');
    expect(byId['fork-session']?.shortcut).toBeUndefined();
    expect(byId['delete-session']?.label).toBe('Delete session…');
    expect(byId['delete-session']?.shortcut).toBeUndefined();
    for (const command of commands) {
      expect(command.description.trim().length).toBeGreaterThan(0);
      expect(command.keywords.length).toBeGreaterThan(0);
    }
    // Non-mac hints use Ctrl/Alt chords instead of glyphs.
    const win = paletteCommands(commandInput({ hints: shortcutHints(false), closedSearchShortcut: 'Ctrl+H' }));
    expect(byId['search-closed-tabs']?.shortcut).toBeUndefined();
    expect(win.find((c) => c.id === 'search-closed-tabs')?.shortcut).toBe('Ctrl+H');
    expect(win.find((c) => c.id === 'new-session')?.shortcut).toBe('Ctrl+T');
    expect(win.find((c) => c.id === 'previous-session')?.shortcut).toBe('Alt+↑');
    expect(win.find((c) => c.id === 'rename-session')?.shortcut).toBe('Ctrl+R');
    expect(win.find((c) => c.id === 'toggle-terminal')?.shortcut).toBe('Ctrl+J');
    expect(win.find((c) => c.id === 'review')?.shortcut).toBe('Ctrl+Shift+R');
    expect(win.find((c) => c.id === 'open-model')?.shortcut).toBe("Ctrl+'");
    expect(win.find((c) => c.id === 'focus-composer')?.shortcut).toBe('Ctrl+L');
    expect(win.find((c) => c.id === 'cycle-variant')?.shortcut).toBe('Ctrl+Shift+D');
    expect(win.find((c) => c.id === 'find-in-session')?.shortcut).toBe('Ctrl+F');
    expect(win.find((c) => c.id === 'open-file')?.shortcut).toBe('Ctrl+P');
    expect(win.find((c) => c.id === 'toggle-files')?.shortcut).toBe('Ctrl+\\');
  });

  it('disables session-only commands when there is no active session, but keeps them visible', () => {
    const commands = paletteCommands(commandInput({ hasSession: false }));
    const byId = Object.fromEntries(commands.map((c) => [c.id, c]));
    for (const id of [
      'jump-message',
      'previous-message',
      'next-message',
      'first-user-message',
      'last-user-message',
      'rename-session',
      'generate-title',
      'export-session',
      'save-session-export',
      'save-session-markdown',
      'fork-session',
      'delete-session',
      'undo',
      'redo',
      'toggle-inspector',
      'review',
      'compact',
    ]) {
      expect(byId[id]?.disabled, id).toBe(true);
      expect(byId[id]?.disabledReason).toBe('No active session');
    }
    // App-wide / composer commands stay available without a session.
    for (const id of [
      'new-session',
      'home',
      'search-sessions',
      'open-project',
      'settings',
      'open-model',
      'cycle-variant',
      'focus-composer',
      'toggle-terminal',
      'new-terminal',
      'toggle-files',
      'toggle-dock',
      'import-session',
      'import-opencode',
      'import-opencode-files',
    ]) {
      expect(byId[id]?.disabled, id).toBeFalsy();
    }
  });

  it('keeps explicit file consent separate from the original text-only import and honors draft locks', () => {
    const list = paletteCommands(commandInput({ importBlocked: 'Finish editing first' }));
    expect(filterPaletteCommands(list, 'attachments').map((entry) => entry.id)).toEqual(['import-opencode-files']);
    for (const id of ['import-session', 'import-opencode', 'import-opencode-files']) {
      expect(list.find((entry) => entry.id === id)).toMatchObject({
        disabled: true, disabledReason: 'Finish editing first',
      });
    }
  });

  it('disables the reasoning-variant cycle when the active model has no variants', () => {
    const plain = Object.fromEntries(
      paletteCommands(commandInput({ canCycleVariant: false })).map((c) => [c.id, c]),
    );
    expect(plain['cycle-variant']?.disabled).toBe(true);
    expect(plain['cycle-variant']?.disabledReason).toBe('This model has no reasoning variants');
    expect(plain['open-model']?.disabled).toBeFalsy();
    const reasoning = Object.fromEntries(
      paletteCommands(commandInput({ canCycleVariant: true })).map((c) => [c.id, c]),
    );
    expect(reasoning['cycle-variant']?.disabled).toBeFalsy();
  });

  it('exposes the four offline diagnostics actions with preview and modal guards', () => {
    const actions = (input: Partial<PaletteCommandInput>) =>
      filterPaletteCommands(paletteCommands(commandInput(input)), 'diagnostics');
    const native = actions({ diagnosticsFiles: true, busy: true, hasSession: false });
    expect(native.map((item) => item.id)).toEqual(['inspect-diagnostics', 'save-diagnostics', 'export-logs', 'open-diagnostics']);
    for (const query of ['export logs', 'logs_export', 'support log']) {
      const hits = filterPaletteCommands(native, query);
      expect(hits.map((item) => item.id)).toEqual(['export-logs']);
      expect(hits[0]?.disabled).toBe(false);
    }
    for (const name of ['inspect', 'save', 'open']) {
      const hits = filterPaletteCommands(native, 'diag.' + name + '_capture');
      expect(hits.map((item) => item.id)).toEqual([name + '-diagnostics']);
      expect(hits[0]?.disabled).toBe(false);
    }
    for (const query of ['provider check', 'key source']) {
      expect(filterPaletteCommands(paletteCommands(commandInput({ diagnosticsFiles: true })), query)
        .map((item) => item.id)).toContain('inspect-diagnostics');
    }
    expect(actions({ diagnosticsFiles: false }).map((item) => item.disabled)).toEqual([false, true, true, true]);
    expect(actions({ diagnosticsFiles: true, diagnosticsBlocked: 'Busy' })
      .map((item) => item.disabledReason)).toEqual(['Busy', 'Busy', 'Busy', 'Busy']);
  });

  it('explains Fast mode availability and cycles to standard without binding existing shortcuts', () => {
    const commands = (input: Partial<PaletteCommandInput>) =>
      paletteCommands(commandInput(input)).filter((command) => ['fast-mode', 'cycle-speed'].includes(command.id));
    expect(commands({}).map((item) => item.disabledReason)).toEqual([
      'This model does not offer Fast mode', 'This model does not offer Fast mode',
    ]);
    const fast = { armed: false };
    expect(commands({ fast, hasSession: false }).map((item) => item.label)).toEqual(['Fast mode', 'Cycle model speed']);
    expect(commands({ fast }).every((item) => !item.disabled && !item.shortcut && item.description.includes('2×'))).toBe(true);
    expect(commands({ fast, busy: true }).every((item) => item.disabled)).toBe(true);
    expect(commands({ fast, worker: true }).every((item) => item.disabled)).toBe(true);
    expect(commands({ fast: { armed: true } }).every((item) => item.description.includes('standard'))).toBe(true);
  });

  it('disables turn-conflicting commands while busy and explains why; rename/export/inspector stay usable', () => {
    const commands = paletteCommands(commandInput({ busy: true }));
    const byId = Object.fromEntries(commands.map((c) => [c.id, c]));
    for (const id of ['undo', 'redo', 'compact', 'import-session', 'import-opencode', 'import-opencode-files', 'generate-title']) {
      expect(byId[id]?.disabled, id).toBe(true);
      expect(byId[id]?.disabledReason).toBe('Unavailable while a turn is running');
    }
    for (const id of [
      'rename-session',
      'export-session',
      'save-session-export',
      'save-session-markdown',
      'fork-session',
      'delete-session',
      'toggle-inspector',
      'review',
      'open-model',
    ]) {
      expect(byId[id]?.disabled, id).toBeFalsy();
    }
  });

  it('reflects inspector state in labels (no Build/Plan mode command since T60)', () => {
    const build = Object.fromEntries(paletteCommands(commandInput()).map((c) => [c.id, c]));
    expect(build['toggle-inspector']?.label).toBe('Show inspector');
    expect(build['toggle-mode']).toBeUndefined();
    expect(build['compact']?.label).toBe('Compact context');

    const inspector = Object.fromEntries(
      paletteCommands(commandInput({ inspectorOpen: true })).map((c) => [c.id, c]),
    );
    expect(inspector['toggle-inspector']?.label).toBe('Hide inspector');
  });

  it('disables previous/next session when no target exists', () => {
    const byId = Object.fromEntries(
      paletteCommands(commandInput({ canPrevious: false, canNext: false })).map((c) => [c.id, c]),
    );
    expect(byId['previous-session']?.disabled).toBe(true);
    expect(byId['previous-session']?.disabledReason).toBe('No previous session');
    expect(byId['next-session']?.disabled).toBe(true);
    expect(byId['next-session']?.disabledReason).toBe('No next session');
  });

  it('disables previous/next unread session when no unseen session exists', () => {
    const none = Object.fromEntries(
      paletteCommands(commandInput({ canUnseen: false })).map((c) => [c.id, c]),
    );
    expect(none['previous-unseen']?.disabled).toBe(true);
    expect(none['previous-unseen']?.disabledReason).toBe('No unseen sessions');
    expect(none['next-unseen']?.disabled).toBe(true);
    expect(none['next-unseen']?.disabledReason).toBe('No unseen sessions');
    // The stateful commands stay independent from the unseen list.
    expect(none['previous-session']?.disabled).toBeFalsy();
    expect(none['next-session']?.disabled).toBeFalsy();
  });
});

describe('T69 palette workspace-file results', () => {
  const commands = paletteCommands(commandInput({ canPrevious: false, busy: false, hasActiveTab: true }));
  const sessions = [
    session({ id: 'aurora-1', title: 'Refactor the session store', workspace_path: '/work/aurora' }),
  ];
  function file(path: string, name = path.split('/').pop() ?? path): WorkspaceFileMatch {
    const slash = path.lastIndexOf('/');
    return { path, name, dir: slash >= 0 ? path.slice(0, slash) : '' };
  }
  const files = [
    file('src/session.ts'),
    file('src/tests/session.test.ts'),
    file('src/sessionStore.ts'),
  ];

  it('hides Files for an empty/whitespace query and caps results at the bounded limit', () => {
    expect(PALETTE_FILE_LIMIT).toBe(8);
    expect(PALETTE_FILE_DEBOUNCE_MS).toBeGreaterThan(0);
    const empty = paletteResults(commands, sessions, '', [], files);
    expect(empty.files).toEqual([]);
    expect(empty.entries.some((entry) => entry.kind === 'file')).toBe(false);
    const spaces = paletteResults(commands, sessions, '   ', [], files);
    expect(spaces.files).toEqual([]);
    // The host may return more than the palette shows; the section is capped.
    const many = Array.from({ length: 20 }, (_, index) => file(`src/file-${index}.ts`));
    expect(boundPaletteFiles(many)).toHaveLength(8);
    expect(boundPaletteFiles(many, 3).map((entry) => entry.path)).toEqual([
      'src/file-0.ts',
      'src/file-1.ts',
      'src/file-2.ts',
    ]);
    expect(boundPaletteFiles(many, -1)).toEqual([]);
    expect(boundPaletteFiles(many, 0)).toEqual([]);
  });

  it('orders Commands → Files → Recent sessions and keys file entries by workspace path', () => {
    const results = paletteResults(commands, sessions, 'session', [], files);
    expect(results.files.map((entry) => entry.path)).toEqual([
      'src/session.ts',
      'src/tests/session.test.ts',
      'src/sessionStore.ts',
    ]);
    // Includes project, archive, move and tab actions.
    expect(results.commands.length).toBe(21);
    // Files sit after matching commands and before matching sessions.
    expect(results.entries).toHaveLength(21 + 3 + 1);
    expect(results.entries[21]).toEqual({ kind: 'file', file: files[0] });
    expect(results.entries[22]?.kind).toBe('file');
    expect(results.entries[23]?.kind).toBe('file');
    expect(results.entries[24]?.kind).toBe('session');
    expect(paletteEntryKey(results.entries[21] as PaletteEntry)).toBe('file:src/session.ts');
    expect(paletteEntryKey(results.entries[24] as PaletteEntry)).toBe('session:aurora-1');
  });

  it('makes file rows selectable and lets keyboard navigation cross commands, files and sessions', () => {
    const results = paletteResults(commands, sessions, 'session', [], files);
    for (const entry of results.entries.filter((item) => item.kind === 'file')) {
      expect(isPaletteEntrySelectable(entry)).toBe(true);
    }
    // Last matching command (index 20) → first file → second file → session → wraps.
    expect(results.entries[20]?.kind).toBe('command');
    expect(movePaletteIndex(results.entries, 20, 1)).toBe(21);
    expect(movePaletteIndex(results.entries, 21, 1)).toBe(22);
    expect(movePaletteIndex(results.entries, 22, 1)).toBe(23);
    expect(movePaletteIndex(results.entries, 23, 1)).toBe(24);
    expect(movePaletteIndex(results.entries, 24, 1)).toBe(0);
    expect(movePaletteIndex(results.entries, 24, -1)).toBe(23);
    expect(movePaletteIndex(results.entries, 21, -1)).toBe(20);
  });

  it('falls back to file rows as the first selectable entries when only Files match', () => {
    const results = paletteResults(commands, sessions, 'zzz-nothing', [], [file('src/zzz-nothing.ts')]);
    expect(results.commands).toEqual([]);
    expect(results.sessions).toEqual([]);
    expect(results.files).toHaveLength(1);
    expect(results.entries).toEqual([{ kind: 'file', file: results.files[0] }]);
    expect(firstSelectableIndex(results.entries)).toBe(0);
    expect(movePaletteIndex(results.entries, -1, 1)).toBe(0);
    expect(movePaletteIndex(results.entries, 0, -1)).toBe(0);
  });
});

describe('filterPaletteCommands', () => {
  const commands = paletteCommands(commandInput());

  it('matches label, description and keywords case-insensitively while keeping order', () => {
    expect(filterPaletteCommands(commands, 'rename').map((c) => c.id)).toEqual(['rename-session']);
    expect(filterPaletteCommands(commands, '  TITLE ').map((c) => c.id)).toEqual([
      'search-sessions',
      'rename-session',
      'generate-title',
    ]);
    expect(filterPaletteCommands(commands, 'SETTINGS').map((c) => c.id)).toEqual(['settings']);
    expect(filterPaletteCommands(commands, 'clipboard').map((c) => c.id)).toEqual(['export-session', 'copy-session-id', 'copy-project']);
    expect(filterPaletteCommands(commands, 'save').map((c) => c.id)).toEqual([
      'save-session-export',
      'save-session-markdown',
      'save-diagnostics',
    ]);
    expect(filterPaletteCommands(commands, 'JSON file').map((c) => c.id)).toEqual([
      'save-session-export',
      'export-logs',
    ]);
    expect(filterPaletteCommands(commands, 'export markdown').map((c) => c.id)).toEqual([
      'save-session-markdown',
    ]);
    expect(filterPaletteCommands(commands, 'read-only')).toEqual([]);
    expect(filterPaletteCommands(commands, 'find').map((c) => c.id)).toEqual([
      'search-sessions',
      'find-in-session',
    ]);
    expect(filterPaletteCommands(commands, 'quick').map((c) => c.id)).toEqual(['open-file', 'open-project']);
    expect(filterPaletteCommands(commands, 'transcript').map((c) => c.id)).toEqual(['find-in-session', 'save-session-markdown']);
    expect(filterPaletteCommands(commands, 'terminal').map((c) => c.id)).toEqual(['toggle-terminal', 'new-terminal']);
    expect(filterPaletteCommands(commands, 'shell').map((c) => c.id)).toEqual([
      'toggle-terminal', 'new-terminal', 'prompt-mode-toggle', 'prompt-mode-shell',
    ]);
    expect(filterPaletteCommands(commands, 'mode').map((c) => c.id)).toEqual([
      'settings',
      'open-model',
      'cycle-variant',
      'fast-mode',
      'cycle-speed',
      'prompt-mode-toggle',
      'prompt-mode-shell',
    ]);
    expect(filterPaletteCommands(commands, 'project').map((c) => c.id)).toEqual([
      'home',
      'open-project',
      'select-project',
      'open-folder',
      'copy-project',
      'move-session',
    ]);
    expect(filterPaletteCommands(commands, '').map((c) => c.id)).toEqual(commands.map((c) => c.id));
  });

  it('returns no commands for an unmatched query', () => {
    expect(filterPaletteCommands(commands, 'zzz-not-a-command')).toEqual([]);
  });
});

describe('filterPaletteSessions', () => {
  const sessions = [
    session({ title: 'Refactor the session store', workspace_path: '/work/aurora', updated_at: NOW - 30 * 60_000 }),
    session({ title: 'Add stats module', workspace_path: '/work/tc-work', updated_at: NOW - 20 * 60_000 }),
    session({ title: 'Review the CI workflow', workspace_path: '/work/aurora', updated_at: NOW - 10 * 60_000 }),
    session({ title: 'Refactor the session store', workspace_path: '/work/TruongCode', updated_at: NOW - 60 * 60_000 }),
    session({ title: 'Child thread', parent_id: 'parent-1', workspace_path: '/work/aurora', updated_at: NOW - 1000 }),
    session({ title: 'Older thread', workspace_path: '/work/stat-lab', updated_at: NOW - 3 * HOUR }),
  ];

  it('returns newest first, excludes subagent children and respects the limit', () => {
    const recent = filterPaletteSessions(sessions, '');
    expect(recent.map((s) => s.title)).toEqual([
      'Review the CI workflow',
      'Add stats module',
      'Refactor the session store',
      'Refactor the session store',
      'Older thread',
    ]);
    expect(recent.every((s) => s.parent_id === null)).toBe(true);
    expect(filterPaletteSessions(sessions, '', 2).map((s) => s.title)).toEqual([
      'Review the CI workflow',
      'Add stats module',
    ]);
    expect(PALETTE_SESSION_LIMIT).toBe(8);
  });

  it('matches session titles case-insensitively across every project', () => {
    expect(filterPaletteSessions(sessions, 'REFACTOR').map((s) => s.workspace_path)).toEqual([
      '/work/aurora',
      '/work/TruongCode',
    ]);
    expect(filterPaletteSessions(sessions, 'stats').map((s) => s.title)).toEqual(['Add stats module']);
  });

  it('matches project names as well as titles', () => {
    expect(filterPaletteSessions(sessions, 'aurora').map((s) => s.title)).toEqual([
      'Review the CI workflow',
      'Refactor the session store',
    ]);
    expect(filterPaletteSessions(sessions, 'tc-work').map((s) => s.title)).toEqual(['Add stats module']);
    expect(filterPaletteSessions(sessions, 'truong').map((s) => s.title)).toEqual([
      'Refactor the session store',
    ]);
  });

  it('never lists children and returns [] when nothing matches', () => {
    expect(filterPaletteSessions(sessions, 'child')).toEqual([]);
    expect(filterPaletteSessions(sessions, 'zzz')).toEqual([]);
  });

  it('sorts pinned threads first before applying the limit (T20)', () => {
    const older = sessions.find((s) => s.title === 'Older thread');
    expect(older).toBeDefined();
    const pinnedId = older?.id ?? '';
    const recent = filterPaletteSessions(sessions, '', 8, [pinnedId]);
    expect(recent[0]?.title).toBe('Older thread');
    expect(recent.slice(1).map((s) => s.title)).toEqual([
      'Review the CI workflow',
      'Add stats module',
      'Refactor the session store',
      'Refactor the session store',
    ]);
    // Pinned-first happens before the limit, so a pinned older thread is kept.
    expect(filterPaletteSessions(sessions, '', 2, [pinnedId]).map((s) => s.title)).toEqual([
      'Older thread',
      'Review the CI workflow',
    ]);
    // Without pins the original newest-first order is unchanged.
    expect(filterPaletteSessions(sessions, '', 2).map((s) => s.title)).toEqual([
      'Review the CI workflow',
      'Add stats module',
    ]);
  });
});

describe('paletteResults + keyboard navigation', () => {
  const commands = paletteCommands(commandInput({ canPrevious: false, busy: false }));
  const sessions = [
    session({ id: 'aurora-1', title: 'Refactor the session store', workspace_path: '/work/aurora', updated_at: NOW - HOUR }),
    session({ id: 'tc-1', title: 'Add stats module', workspace_path: '/work/tc-work', updated_at: NOW - 20 * 60_000 }),
  ];

  it('orders matching commands first, then sessions, and keys entries stably', () => {
    const all = paletteResults(commands, sessions, '');
    expect(all.commands).toHaveLength(76);
    expect(all.sessions).toHaveLength(2);
    expect(all.entries).toHaveLength(78);
    expect(all.entries[0]?.kind).toBe('command');
    expect(all.entries[76]?.kind).toBe('session');
    expect(paletteEntryKey(all.entries[0] as PaletteEntry)).toBe('command:new-session');
    expect(paletteEntryKey(all.entries[76] as PaletteEntry)).toBe('session:tc-1');

    const filtered = paletteResults(commands, sessions, 'session');
    expect(filtered.commands.map((c) => c.id)).toEqual([
      'new-session',
      'home',
      'search-sessions',
      'find-in-session',
      'previous-session',
      'next-session',
      'previous-unseen',
      'next-unseen',
      'open-project',
      'rename-session',
      'export-session',
      'save-session-export',
      'save-session-markdown',
      'import-session',
      'fork-session',
      'delete-session',
      'archived-sessions',
      'copy-session-id',
      'archive-session',
      'move-session',
      'close-session-tab',
    ]);
    expect(filtered.sessions.map((s) => s.id)).toEqual(['aurora-1']);
    expect(filtered.entries).toHaveLength(22);
    // Commands come before recent sessions in keyboard order.
    expect(filtered.entries[21]?.kind).toBe('session');
  });

  it('orders pinned recent sessions first in palette results', () => {
    const pinned = paletteResults(commands, sessions, '', ['tc-1']);
    expect(pinned.sessions.map((s) => s.id)).toEqual(['tc-1', 'aurora-1']);
    expect(pinned.entries[pinned.entries.length - 2]?.kind).toBe('session');
  });

  it('returns an empty result set for an unmatched query (empty state)', () => {
    const none = paletteResults(commands, sessions, 'zzz-nothing');
    expect(none.commands).toEqual([]);
    expect(none.sessions).toEqual([]);
    expect(none.entries).toEqual([]);
    expect(firstSelectableIndex(none.entries)).toBe(-1);
    expect(movePaletteIndex(none.entries, -1, 1)).toBe(-1);
  });

  it('skips disabled commands while moving and wraps at both ends', () => {
    const all = paletteResults(commands, sessions, '');
    // Layout: 0 new, 1 home, 2 search-sessions, 3 find-in-session, 4 open-file,
    // 5 toggle-files, 6 previous (disabled), 7 next.
    expect(isPaletteEntrySelectable(all.entries[6] as PaletteEntry)).toBe(false);
    expect(firstSelectableIndex(all.entries)).toBe(0);
    expect(movePaletteIndex(all.entries, 0, 1)).toBe(1);
    // From Search sessions (2) down lands Find in session (3).
    expect(movePaletteIndex(all.entries, 2, 1)).toBe(3);
    // From Open file… (4) down lands Toggle file tree (5); from there down
    // skips Previous session (6), lands Next (7).
    expect(movePaletteIndex(all.entries, 4, 1)).toBe(5);
    expect(movePaletteIndex(all.entries, 5, 1)).toBe(7);
    // Up from Next session (7) skips Previous session (6), lands Toggle file tree (5).
    expect(movePaletteIndex(all.entries, 7, -1)).toBe(5);
    // Wrapping: up from the first entry lands on the last session; down from
    // the last lands on the first entry.
    expect(movePaletteIndex(all.entries, 0, -1)).toBe(all.entries.length - 1);
    expect(movePaletteIndex(all.entries, all.entries.length - 1, 1)).toBe(0);
    // Starting with nothing active: down → first, up → last selectable.
    expect(movePaletteIndex(all.entries, -1, 1)).toBe(0);
    expect(movePaletteIndex(all.entries, -1, -1)).toBe(all.entries.length - 1);
  });

  it('returns -1 when every entry is disabled', () => {
    const allDisabled: PaletteEntry[] = [
      { kind: 'command', command: { ...commands[0]!, disabled: true, disabledReason: 'No' } },
      { kind: 'command', command: { ...commands[1]!, disabled: true, disabledReason: 'No' } },
    ];
    expect(firstSelectableIndex(allDisabled)).toBe(-1);
    expect(movePaletteIndex(allDisabled, -1, 1)).toBe(-1);
    expect(movePaletteIndex(allDisabled, 0, -1)).toBe(-1);
  });
});

describe('Desktop navigation palette shortcuts', () => {
  it('offers renderer cycling without displacing editable shortcuts and explains unavailable modes', () => {
    for (const isMac of [true, false]) {
      const hints = shortcutHints(isMac, { commandPalette: ['Mod+Shift+Y'] });
      const commands = paletteCommands(commandInput({ hints }));
      expect(hints.palette).toBe(isMac ? '⇧⌘Y' : 'Ctrl+Shift+Y');
      expect(filterPaletteCommands(commands, 'text-rendering.cycle')).toEqual([
        expect.objectContaining({ id: 'cycle-text-rendering', disabled: false, shortcut: undefined }),
      ]);
      const unavailable = paletteCommands(commandInput({ hints, textRenderingBlocked: 'Only Default' }));
      expect(unavailable.find((option) => option.id === 'cycle-text-rendering'))
        .toMatchObject({ disabled: true, disabledReason: 'Only Default' });
    }
  });

  it('offers history directions independently and targets MCP and providers directly', () => {
    const byId = Object.fromEntries(paletteCommands(commandInput({
      canGoBack: true, canGoForward: false,
    })).map((command) => [command.id, command]));
    expect(byId['go-back']).toMatchObject({ disabled: false, shortcut: '⌘[' });
    expect(byId['go-forward']).toMatchObject({ disabled: true, shortcut: '⌘]' });
    expect(byId['manage-mcp']?.shortcut).toBe('⌘;');
    expect(byId['manage-providers']?.shortcut).toBe('⇧⌘;');
    const locked = paletteCommands(commandInput({ settingsLocked: true }));
    for (const id of ['go-back', 'go-forward', 'manage-mcp', 'manage-providers']) {
      expect(locked.find((command) => command.id === id)?.disabled).toBe(true);
    }
  });
});

it('lists saved models under their actual preset numbers and marks a stale entry unavailable', () => {
  const commands = paletteCommands(commandInput({
    modelPresets: [{
      preset: { slot: 7, modelId: 'catalog-id', provider: 'openai', effort: 'high' },
      label: 'Test · high', shortcut: 'Alt+7', disabledReason: 'Model or provider unavailable',
    }],
  }));
  expect(filterPaletteCommands(commands, 'model preset')).toEqual([
    expect.objectContaining({ id: 'model-preset-7', shortcut: 'Alt+7', disabled: true }),
  ]);
});


describe('Project, command and archived session scopes', () => {
  const projects = Array.from({ length: 7 }, (_, index) => ({
    name: 'Project ' + index,
    path: 'C:/Workspace/p' + index,
    isCurrent: index === 0,
    sessionCount: index,
    updatedAt: NOW - HOUR * index,
  }));
  const commands = paletteCommands(commandInput());
  const sessions = [session({ title: 'Project notes' })];
  const files = [{ name: 'project.ts', path: 'src/project.ts', dir: 'src' }];

  it('limits recent projects to five and searches every name or folder on demand', () => {
    const recent = paletteResults(commands, sessions, '', [], [], { mode: 'quick', projects });
    expect(recent.projects.map(({ project }) => project.path)).toEqual(projects.slice(0, 5).map(({ path }) => path));
    expect(recent.entries.map(paletteEntryKey)).toEqual([
      ...projects.slice(0, 5).map(({ path }) => 'project:' + path),
      'session:' + sessions[0]!.id,
      'command:open-folder',
    ]);
    const all = paletteResults(commands, sessions, 'project', [], files, { mode: 'quick', projects });
    expect(all.projects).toHaveLength(7);
    expect(all.entries.slice(7).map((entry) => entry.kind)).toEqual(['session', 'file', 'command']);
    const folder = paletteResults(commands, sessions, 'C:/workspace/p6', [], files, { mode: 'projects', projects });
    expect(folder.entries.map(paletteEntryKey)).toEqual(['project:C:/Workspace/p6']);
    const windows = paletteResults(commands, sessions, projects[6]!.path.replaceAll('/', String.fromCharCode(92)), [], [], {
      mode: 'projects', projects,
    });
    expect(windows.entries.map(paletteEntryKey)).toEqual(['project:C:/Workspace/p6']);
  });

  it('keeps command-only results local and omits the command that opened the scope', () => {
    const only = paletteResults(commands, sessions, '', [], files, { mode: 'commands', projects });
    expect(only.commands).toEqual(commands.filter((command) => command.id !== 'search-commands'));
    expect(only.entries.every((row) => row.kind === 'command')).toBe(true);
    expect(only.files).toEqual([]);
    expect(only.sessions).toEqual([]);
    expect(only.projects).toEqual([]);
  });

  it('does not conflate archived and ordinary conversations or include worker threads', () => {
    const newer = session({ title: 'Newer', updated_at: NOW });
    const older = session({ title: 'Older', updated_at: NOW - HOUR });
    const only = paletteResults(commands, sessions, '', [older.id], files, {
      mode: 'archived', projects, archived: [older, session({ parent_id: older.id }), newer],
    });
    expect(only.entries.map(paletteEntryKey)).toEqual(['session:' + newer.id, 'session:' + older.id]);
  });

  it('shows live availability for agent, tab, archive, attachment and stop actions', () => {
    const pending = paletteCommands(commandInput({ worker: true, busy: true, cancelling: true, hasProject: false }));
    for (const id of ['archive-session', 'move-session', 'copy-project', 'previous-tab', 'next-tab', 'close-session-tab',
      'reopen-tab', 'cycle-agent', 'reverse-cycle-agent', 'open-folder', 'attach-file', 'stop-prompt']) {
      expect(pending.find((c) => c.id === id)?.disabled, id).toBe(true);
    }
    const available = paletteCommands(commandInput({
      archived: true, canCycleAgent: true, hasOtherTabs: true, hasActiveTab: true, canReopenTab: true, canAttachFile: true,
    }));
    expect(available.some((c) => c.id === 'archive-session')).toBe(false);
    for (const id of ['unarchive-session', 'move-session', 'copy-project', 'previous-tab', 'next-tab', 'close-session-tab',
      'reopen-tab', 'cycle-agent', 'reverse-cycle-agent', 'open-folder', 'attach-file']) {
      expect(available.find((c) => c.id === id)?.disabled, id).toBe(false);
    }
    expect(paletteCommands(commandInput({ busy: true })).find((c) => c.id === 'stop-prompt')?.disabled).toBe(false);
  });
});

describe('new-chat Git picker commands', () => {
  it('uses custom shortcuts, hides actions on an existing chat and reports unavailable states', () => {
    const draftWorktree = { workspace: 'F4', branch: 'F7', cycle: 'F8' };
    const pick = (input: Partial<PaletteCommandInput>) =>
      paletteCommands(commandInput({ hasSession: false, busy: false, draftWorktree, ...input }))
        .filter((item) => item.id === 'select-draft-workspace' || item.id === 'choose-draft-branch' || item.id === 'cycle-draft-workspace');
    const actions = pick({});
    expect(actions.map((item) => item.shortcut)).toEqual(['F4', 'F7', 'F8']);
    expect(actions.every((item) => !item.disabled)).toBe(true);
    expect(actions[0].keywords).toContain('session.location.select');
    expect(actions[1].keywords).toContain('session.branch.choose');
    expect(actions[2].keywords).toContain('session.location.cycle');
    expect(pick({ hasSession: true })).toEqual([]);
    expect(pick({ worker: true })).toEqual([]);
    for (const input of [{ busy: true }, { settingsLocked: true },
      { draftWorktree: { ...draftWorktree, blocked: 'Loading' } }]) {
      expect(pick(input).map((item) => item.disabled)).toEqual([true, true, true]);
    }
  });
});

it('keeps workspace permission defaults separate from the global toggle and disables risky changes', () => {
  const commands = paletteCommands(commandInput({
    autoAccept: false, workspaceAccess: { label: 'Accept all' },
  }));
  const entry = commands.find((command) => command.id === 'workspace-auto-accept');
  expect(entry).toMatchObject({ label: 'Workspace auto-accept…', description: 'This workspace · Accept all' });
  expect(entry?.shortcut).toBeUndefined();
  expect(filterPaletteCommands(commands, 'permissions.autoaccept.project')).toContain(entry);
  expect(commands.find((command) => command.id === 'toggle-auto-accept')).toMatchObject({
    label: 'Turn on default auto-accept', shortcut: HINTS.toggleAutoAccept,
  });
  const blocked = paletteCommands(commandInput({ workspaceAccess: { label: 'Ask', blocked: 'Busy workspace' } }));
  expect(blocked.find((command) => command.id === 'workspace-auto-accept')?.disabledReason).toBe('Busy workspace');
});

it('distinguishes section history from file snapshot undo and blocks stale actions', () => {
  const find = (locked: boolean) => paletteCommands(commandInput({
    settingsLocked: locked, sectionHistory: { undo: true, redo: false },
  })).filter((item) => item.id.endsWith('-tab-section'));
  const actions = find(false);
  expect(actions.map((a) => [a.label, !!a.disabled])).toEqual([
    ['Undo tab section change', false], ['Redo tab section change', true],
  ]);
  expect(find(true).every((action) => action.disabledReason === 'Another action is in progress')).toBe(true);
});

it('offers context usage independently from chat edits and workspace reports', () => {
  const usage = (more: Partial<PaletteCommandInput>) => paletteCommands(commandInput({ contextUsage: {}, ...more }))
    .find((item) => item.id === 'view-context-usage');
  expect(usage({ busy: true, worker: true })?.disabled).toBe(false);
  expect(usage({ hasSession: false })?.disabled).toBe(true);
  expect(usage({ contextUsage: { blocked: 'Please wait' } })?.disabledReason).toBe('Please wait');
  expect(usage({ contextUsage: undefined })).toBeUndefined();
  expect(usage({})?.label).toBe('View context usage');
});

it('finds the working plan during a running turn and carries the current blocking reason', () => {
  const commands = paletteCommands(commandInput({ workingPlan: {}, busy: true }));
  const plan = commands.find((item) => item.id === 'show-working-plan');
  expect(plan).toMatchObject({ label: 'Show working plan', disabled: false });
  for (const query of ['/todos', 'tasks', 'checklist', 'working plan']) {
    expect(filterPaletteCommands(commands, query)).toContain(plan);
  }
  const blocked = paletteCommands(commandInput({ workingPlan: { blocked: 'Finish editing' } }));
  expect(blocked.find((item) => item.id === 'show-working-plan')?.disabledReason).toBe('Finish editing');
});

it('distinguishes reviewed turn commands from file snapshots and exposes the exact disabled reason', () => {
  const entries = paletteCommands(commandInput({ turnHistory: { redoBlocked: 'No turn to redo' } }));
  expect(entries.find(row => row.id === 'undo')?.label).toBe('Undo latest snapshot');
  expect(entries.find(row => row.id === 'redo')?.description).toBe('Redo the last undone snapshot');
  expect(filterPaletteCommands(entries, 'undo turn')[0]?.id).toBe('undo-turn');
  expect(filterPaletteCommands(entries, '/redo turn')[0]).toMatchObject({
    id: 'redo-turn', disabled: true, disabledReason: 'No turn to redo',
  });
  for (const condition of [{ busy: true }, { worker: true }, { hasSession: false }]) {
    const list = paletteCommands(commandInput({ ...condition, turnHistory: {} }));
    expect(list.find(row => row.id === 'undo-turn')?.disabled).toBe(true);
    expect(list.find(row => row.id === 'redo-turn')?.disabled).toBe(true);
  }
});

describe('Project path spelling and ranking', () => {
  const matching = (text: string, paths: string[]) => {
    const projects = paths.map((path, index) => ({
      path, name: 'Folder', isCurrent: index === 0, sessionCount: 1, updatedAt: NOW,
    }));
    return paletteResults([], [], text, [], [], { mode: 'quick', projects }).projects.map(({ project }) => project.path);
  };

  it('prefers the precise host root and keeps every distinct partial path in its prior order', () => {
    for (const path of ['/my work/Case', 'D:/my work/Case', '//server/share/Code']) {
      const child = path + '/nested';
      expect(matching(path, [child, path + '-old', path])).toEqual([path, child, path + '-old']);
      expect(matching(path + '/', [child, path])).toEqual([path, child]);
      if (!path.startsWith('/my')) {
        const mixed = path.replaceAll('/', '\\').toUpperCase();
        expect(matching(mixed, [path + '-old', path])).toEqual([path, path + '-old']);
        expect(matching(path, [path.toUpperCase(), path])).toEqual([path, path.toUpperCase()]);
      }
    }
  });

  it('does not reinterpret Unix backslashes or collapse relative, drive-relative or dot segments', () => {
    const paths = ['/work/app', 'D:/work/app'];
    for (const query of ['/work\\app', '\\work\\app', 'D:work\\app', 'D:/src/../work/app', '/work//app']) {
      expect(matching(query, paths)).toEqual([]);
    }
    expect(matching('work\\app', paths)).toEqual(['D:/work/app']);
    expect(matching('app', paths)).toEqual(paths);
  });
});

describe('palette search for international names', () => {
  it('uses the same accent policy for commands, projects, sessions and archived titles', () => {
    const base = paletteCommands(commandInput())[0]!;
    const entries = [
      { ...base, label: 'Xem Trường', description: 'Café', keywords: ['İzmir'], disabled: true },
      { ...base, label: 'Xem Truong', description: 'Cafe', keywords: ['Łódź'] },
    ];
    for (const needle of ['TRUONG', 'cafe']) expect(filterPaletteCommands(entries, needle)).toEqual(entries);
    expect(filterPaletteCommands(entries, 'trường')).toEqual([entries[0]]);
    expect(filterPaletteCommands(entries, 'izmir')).toEqual([entries[0]]);
    expect(filterPaletteCommands(entries, 'lodz')).toEqual([entries[1]]);
    expect(filterPaletteCommands(entries, 'càfe')).toEqual([]);
    const note = session({ title: 'Miễn phí', workspace_path: '/x/Zürich' });
    const other = session({ title: 'Miên phí', updated_at: NOW });
    const child = session({ title: 'Miễn phí', parent_id: note.id });
    const rows = [note, other, child];
    expect(filterPaletteSessions(rows, 'mien phi')).toEqual([other, note]);
    expect(filterPaletteSessions(rows, 'miễn', 3, [], 'archived')).toEqual([note]);
    expect(filterPaletteSessions(rows, 'zurich')).toEqual([note]);
    const project = { name: 'Åland', path: '/srv/å', sessionCount: 0, isCurrent: false, updatedAt: NOW };
    const scope = { mode: 'projects' as const, projects: [project] };
    expect(paletteResults([], rows, 'aland', [], [], scope).projects[0]?.project).toBe(project);
    expect(paletteResults([], rows, '/srv/a', [], [], scope).projects).toEqual([]);
    expect(paletteResults(entries, rows, '\u0300', [], [], scope).entries).toEqual([]);
    expect(filterPaletteCommands(entries, '@session:00000000-0000-4000-8000-000000000000')).toEqual([]);
  });
});

describe('chat goal commands', () => {
  const rows = (args: Partial<PaletteCommandInput>) =>
    paletteCommands(commandInput(args)).filter(item => item.id.endsWith('-goal'));
  it('offers actions only for an appropriate primary chat with a saved goal', () => {
    const goal = { status: 'paused' as const };
    expect(rows({})).toEqual([]);
    for (const input of [{ goal: {} }, { goal, hasSession: false }, { goal, worker: true }]) {
      expect(rows(input).map(item => item.id)).toEqual(['manage-goal']);
    }
    expect(rows({ goal }).map(item => item.id)).toEqual(['manage-goal', 'resume-goal', 'clear-goal']);
    expect(rows({ goal: { status: 'complete' } }).map(item => item.id)).toEqual(['manage-goal', 'clear-goal']);
    const active = rows({ goal: { status: 'running' }, busy: true });
    expect(active.map(item => item.id)).toEqual(['manage-goal', 'pause-goal']);
    expect(active[1]?.disabled).toBe(false);
  });

  it('routes exact goal queries to the review and respects separate access and owner blocks', () => {
    for (const action of ['pause', 'resume', 'clear']) {
      const list = rows({ goal: { status: action === 'pause' ? 'running' : 'paused' } });
      expect(filterPaletteCommands(list, 'goal')[0]?.id).toBe('manage-goal');
      for (const query of [action + ' goal', '/goal ' + action, 'goal.' + action, 'goal ' + action]) {
        expect(filterPaletteCommands(list, query)[0]?.id, query).toBe(action + '-goal');
      }
    }
    const goal = { status: 'paused' as const, changeBlocked: 'Use Ask' };
    expect(rows({ goal }).map(item => item.disabledReason)).toEqual([undefined, 'Use Ask', 'Use Ask']);
    expect(rows({ goal, busy: true }).slice(1).every(item => item.disabled)).toBe(true);
    expect(rows({ goal: { status: 'running', blocked: 'Waiting' } })
      .every(item => item.disabled && item.disabledReason === 'Waiting')).toBe(true);
  });
});
