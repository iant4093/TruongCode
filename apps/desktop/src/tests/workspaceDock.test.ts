// T72 — pure model tests for the unified right-hand Workspace dock.
//
// Covers the single open/tab/expanded state transitions that replace the old
// independent files/browser/review/inspector booleans, the top-right trigger
// semantics (open / switch / click-active-to-close), the single dock toggle,
// T61 Review expansion reset rules, width clamping at 1440/1280/1101/940,
// pointer-drag + keyboard resize math, double-click reset and the persisted
// width/tab preferences (read/write/validation).
import { describe, expect, it } from 'vitest';
import {
  CHAT_DOCKS_KEY,
  CHAT_DOCK_LIMIT,
  CLOSED_WORKSPACE_DOCK,
  DEFAULT_WORKSPACE_DOCK_WIDTH,
  MAX_WORKSPACE_DOCK_WIDTH,
  MIN_WORKSPACE_DOCK_WIDTH,
  WORKSPACE_DOCK_TABS,
  WORKSPACE_DOCK_TAB_LABELS,
  WORKSPACE_DOCK_TAB_STORAGE_KEY,
  WORKSPACE_DOCK_WIDTH_STEP,
  WORKSPACE_DOCK_WIDTH_STEP_LARGE,
  WORKSPACE_DOCK_WIDTH_STORAGE_KEY,
  adoptDraftDock,
  chatDockOwner,
  clampWorkspaceDockWidth,
  closeWorkspaceDock,
  closeWorkspaceDockTab,
  closeWorkspaceDockTabs,
  dockTabOpen,
  dockToggleLabel,
  dockTriggerLabel,
  dragWorkspaceDockWidth,
  initialWorkspaceDockState,
  isWorkspaceDockTab,
  maxWorkspaceDockWidth,
  openWorkspaceDockTab,
  parseWorkspaceDockWidth,
  readChatDocks,
  recordChatDock,
  restoreChatDock,
  readWorkspaceDockTab,
  readWorkspaceDockWidth,
  setWorkspaceDockExpanded,
  stepWorkspaceDockWidth,
  toggleWorkspaceDock,
  toggleWorkspaceDockTab,
  writeChatDocks,
  writeWorkspaceDockTab,
  writeWorkspaceDockWidth,
  type WorkspaceDockStorage,
  type WorkspaceDockTab,
  type ChatDock,
} from '../lib/workspaceDock';

function memoryStorage(initial: Record<string, string> = {}): WorkspaceDockStorage & {
  data: Map<string, string>;
} {
  const data = new Map(Object.entries(initial));
  return {
    data,
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => {
      data.set(key, value);
    },
  };
}

const brokenStorage: WorkspaceDockStorage = {
  getItem: () => {
    throw new Error('blocked');
  },
  setItem: () => {
    throw new Error('blocked');
  },
};

describe('Per-chat panel recall', () => {
  const origin = { workspace: '/work', session: 'a' };
  const other = { workspace: '/other', session: 'a' };
  const worker = { workspace: '/work', session: 'child' };
  const draft = { workspace: '/work', session: null };
  const files = { open: true, tab: 'files', expanded: false } as const;
  const review = { open: true, tab: 'review', expanded: true } as const;

  it('requires a matching active chat and never substitutes a worker parent or other project', () => {
    const board = { activeSessionId: 'child', workspacePath: '/work', activeSession: { id: 'child' } };
    expect(chatDockOwner(board)).toEqual(worker);
    expect(chatDockOwner({ ...board, activeSession: null })).toBeNull();
    expect(chatDockOwner({ ...board, activeSessionId: 'a' })).toBeNull();
    expect(chatDockOwner({ ...board, activeSessionId: null })).toBeNull();
    expect(chatDockOwner({ ...board, workspacePath: '' })).toBeNull();
    expect(chatDockOwner({ ...board, activeSessionId: null, activeSession: null })).toEqual(draft);
    let memory = recordChatDock([], origin, review);
    expect(restoreChatDock(memory, worker)).toBe(CLOSED_WORKSPACE_DOCK);
    expect(restoreChatDock(memory, other)).toBe(CLOSED_WORKSPACE_DOCK);
    memory = recordChatDock(memory, worker, files);
    memory = recordChatDock(memory, other, { ...files, open: false });
    expect(restoreChatDock(memory, worker)).toEqual(files);
    expect(restoreChatDock(memory, origin)).toEqual({ ...review, expanded: false });
    expect(restoreChatDock(memory, other)).toEqual({ ...files, open: false });
  });

  it('closes a remembered safe tab when switching to a browser or a selected tool', () => {
    for (const tab of ['browser', 'inspector'] as const) {
      const unsafe = { open: true, tab, expanded: false };
      expect(recordChatDock([], origin, unsafe)).toEqual([]);
      const memory = recordChatDock(recordChatDock([], origin, files), origin, unsafe);
      expect(restoreChatDock(memory, origin)).toEqual({ ...files, open: false });
      expect(JSON.stringify(memory)).not.toContain(tab);
    }
  });

  it('keeps drafts in memory and migrates only the intended project without replacing a prior choice', () => {
    const store = memoryStorage();
    const memory = recordChatDock([], draft, files);
    writeChatDocks(memory, store);
    expect(readChatDocks(store)).toEqual([]);
    expect(adoptDraftDock(memory, other.workspace, other.session)).toBe(memory);
    const adopted = adoptDraftDock(memory, origin.workspace, origin.session);
    expect(restoreChatDock(adopted, origin)).toEqual(files);
    expect(restoreChatDock(adopted, draft)).toBe(CLOSED_WORKSPACE_DOCK);
    const prior = recordChatDock(memory, origin, review);
    const preserved = adoptDraftDock(prior, origin.workspace, origin.session);
    expect(restoreChatDock(preserved, origin)).toEqual({ ...review, expanded: false });
    expect(restoreChatDock(preserved, draft)).toBe(CLOSED_WORKSPACE_DOCK);
  });

  it('bounds and defensively validates storage, excluding transient and unknown fields', () => {
    const store = memoryStorage({ [CHAT_DOCKS_KEY]: JSON.stringify([
      { ...origin, ...files, url: 'secret', path: 'secret', expanded: true },
      { ...origin, ...review }, { ...worker, ...files, tab: 'browser' },
      { ...other, ...files, tab: 'inspector' }, { ...other, ...files, tab: 'terminal' },
      { ...other, ...files, open: 'true' }, { ...draft, ...files }, { ...files, workspace: '', session: 'a' },
    ]) });
    const stored = readChatDocks(store);
    expect(stored).toEqual([{ ...origin, tab: 'files', open: true }]);
    writeChatDocks(stored, store);
    expect(store.data.get(CHAT_DOCKS_KEY)).not.toContain('secret');
    expect(readChatDocks(brokenStorage)).toEqual([]);
    expect(readChatDocks(memoryStorage({ [CHAT_DOCKS_KEY]: '!' }))).toEqual([]);
    expect(() => writeChatDocks(stored, brokenStorage)).not.toThrow();
    let recent: ChatDock[] = [];
    for (let i = 0; i < CHAT_DOCK_LIMIT + 3; i++) {
      recent = recordChatDock(recent, { ...origin, session: String(i) }, files);
    }
    expect(recent).toHaveLength(CHAT_DOCK_LIMIT);
    expect(recent.at(-1)?.session).toBe('3');
  });
});

describe('Workspace dock — tabs, labels and initial state', () => {
  it('orders the four workbench tools Files · Review · Browser · Inspector', () => {
    expect([...WORKSPACE_DOCK_TABS]).toEqual(['files', 'review', 'browser', 'inspector']);
    expect(WORKSPACE_DOCK_TAB_LABELS).toEqual({
      files: 'Files',
      review: 'Review',
      browser: 'Browser',
      inspector: 'Inspector',
    });
  });

  it('validates tab ids', () => {
    for (const tab of WORKSPACE_DOCK_TABS) expect(isWorkspaceDockTab(tab)).toBe(true);
    for (const value of [null, undefined, '', 'terminal', 'Files', 7, {}]) {
      expect(isWorkspaceDockTab(value)).toBe(false);
    }
  });

  it('exposes the persisted preference keys and sensible defaults', () => {
    expect(WORKSPACE_DOCK_WIDTH_STORAGE_KEY).toBe('truongcode.ui.workspaceDockWidth.v1');
    expect(WORKSPACE_DOCK_TAB_STORAGE_KEY).toBe('truongcode.ui.workspaceDockTab.v1');
    expect(DEFAULT_WORKSPACE_DOCK_WIDTH).toBe(520);
    expect(MIN_WORKSPACE_DOCK_WIDTH).toBe(360);
    expect(MAX_WORKSPACE_DOCK_WIDTH).toBe(860);
    expect(WORKSPACE_DOCK_WIDTH_STEP).toBe(24);
    expect(WORKSPACE_DOCK_WIDTH_STEP_LARGE).toBe(64);
    expect(CLOSED_WORKSPACE_DOCK).toEqual({ open: false, tab: null, expanded: false });
  });

  it('starts closed with the remembered tab (or null) and ignores garbage', () => {
    expect(initialWorkspaceDockState(memoryStorage())).toEqual({
      open: false,
      tab: null,
      expanded: false,
    });
    expect(
      initialWorkspaceDockState(memoryStorage({ [WORKSPACE_DOCK_TAB_STORAGE_KEY]: 'review' })),
    ).toEqual({ open: false, tab: 'review', expanded: false });
    expect(
      initialWorkspaceDockState(memoryStorage({ [WORKSPACE_DOCK_TAB_STORAGE_KEY]: 'terminal' })),
    ).toEqual({ open: false, tab: null, expanded: false });
    expect(initialWorkspaceDockState(brokenStorage)).toEqual({
      open: false,
      tab: null,
      expanded: false,
    });
    expect(initialWorkspaceDockState(null)).toEqual({ open: false, tab: null, expanded: false });
  });
});

describe('Workspace dock — open / switch / close / toggle state', () => {
  const closed = { ...CLOSED_WORKSPACE_DOCK, tab: 'files' as WorkspaceDockTab };

  it('opens the dock on a tab and never stacks two tabs', () => {
    const files = openWorkspaceDockTab(CLOSED_WORKSPACE_DOCK, 'files');
    expect(files).toEqual({ open: true, tab: 'files', expanded: false });
    expect(dockTabOpen(files, 'files')).toBe(true);
    expect(dockTabOpen(files, 'review')).toBe(false);

    const review = openWorkspaceDockTab(files, 'review');
    expect(review).toEqual({ open: true, tab: 'review', expanded: false });
    expect(dockTabOpen(review, 'files')).toBe(false);
    expect(dockTabOpen(review, 'review')).toBe(true);
  });

  it('returns the same state object when opening the already-showing tab', () => {
    const open = openWorkspaceDockTab(closed, 'review');
    expect(openWorkspaceDockTab(open, 'review')).toBe(open);
  });

  it('a top-right trigger toggles: inactive opens/switches, active closes the dock', () => {
    // Closed → Files opens Files.
    expect(toggleWorkspaceDockTab(closed, 'files')).toEqual({
      open: true,
      tab: 'files',
      expanded: false,
    });
    // Files active → clicking Files again closes the dock (remembering Files).
    expect(toggleWorkspaceDockTab(openWorkspaceDockTab(closed, 'files'), 'files')).toEqual({
      open: false,
      tab: 'files',
      expanded: false,
    });
    // Files active → clicking Review switches (does not close).
    expect(toggleWorkspaceDockTab(openWorkspaceDockTab(closed, 'files'), 'review')).toEqual({
      open: true,
      tab: 'review',
      expanded: false,
    });
  });

  it('closing keeps the tab for the single dock toggle; the toggle reopens or closes', () => {
    const review = openWorkspaceDockTab(closed, 'review');
    const closedReview = closeWorkspaceDock(review);
    expect(closedReview).toEqual({ open: false, tab: 'review', expanded: false });
    expect(toggleWorkspaceDock(closedReview)).toEqual({
      open: true,
      tab: 'review',
      expanded: false,
    });
    expect(toggleWorkspaceDock(openWorkspaceDockTab(closedReview, 'review'))).toEqual({
      open: false,
      tab: 'review',
      expanded: false,
    });
    // A fresh profile (no remembered tab) falls back to Files.
    expect(toggleWorkspaceDock(CLOSED_WORKSPACE_DOCK)).toEqual({
      open: true,
      tab: 'files',
      expanded: false,
    });
    // Closing an already-closed dock is a no-op (same object).
    expect(closeWorkspaceDock(closedReview)).toBe(closedReview);
  });

  it('closeWorkspaceDockTab only acts when that tab is the one showing', () => {
    const files = openWorkspaceDockTab(closed, 'files');
    expect(closeWorkspaceDockTab(files, 'review')).toBe(files);
    expect(closeWorkspaceDockTab(files, 'files')).toEqual({
      open: false,
      tab: 'files',
      expanded: false,
    });
    expect(closeWorkspaceDockTab({ ...closed, open: false }, 'files')).toEqual({
      open: false,
      tab: 'files',
      expanded: false,
    });
  });

  it('closeWorkspaceDockTabs closes only when the active tab is in the set', () => {
    const review = openWorkspaceDockTab(closed, 'review');
    expect(closeWorkspaceDockTabs(review, ['inspector'])).toBe(review);
    expect(closeWorkspaceDockTabs(review, ['review', 'inspector'])).toEqual({
      open: false,
      tab: 'review',
      expanded: false,
    });
    expect(closeWorkspaceDockTabs(review, [])).toBe(review);
  });

  it('T61 expansion only applies to an open Review tab and resets on close/switch', () => {
    const review = openWorkspaceDockTab(closed, 'review');
    const expanded = setWorkspaceDockExpanded(review, true);
    expect(expanded).toEqual({ open: true, tab: 'review', expanded: true });
    expect(setWorkspaceDockExpanded(review, false)).toBe(review);
    expect(setWorkspaceDockExpanded(expanded, true)).toBe(expanded);
    expect(setWorkspaceDockExpanded(openWorkspaceDockTab(review, 'files'), true)).toEqual({
      open: true,
      tab: 'files',
      expanded: false,
    });
    expect(setWorkspaceDockExpanded({ ...review, open: false }, true)).toEqual({
      open: false,
      tab: 'review',
      expanded: false,
    });
    expect(closeWorkspaceDock(expanded)).toEqual({
      open: false,
      tab: 'review',
      expanded: false,
    });
    expect(toggleWorkspaceDockTab(expanded, 'browser')).toEqual({
      open: true,
      tab: 'browser',
      expanded: false,
    });
  });

  it('derives actionable trigger/toggle labels from the state', () => {
    expect(dockTriggerLabel('files', false)).toBe('Open Files tab');
    expect(dockTriggerLabel('files', true)).toBe('Close Files tab');
    expect(dockTriggerLabel('review', false)).toBe('Open Review tab');
    expect(dockTriggerLabel('review', true)).toBe('Close Review tab');
    expect(dockTriggerLabel('browser', true)).toBe('Close Browser tab');
    expect(dockTriggerLabel('inspector', false)).toBe('Open Inspector tab');
    expect(dockToggleLabel(false, 'review')).toBe('Open workspace dock — Review');
    expect(dockToggleLabel(false, null)).toBe('Open workspace dock — Files');
    expect(dockToggleLabel(true, 'browser')).toBe('Close workspace dock');
  });
});

describe('Workspace dock — width clamp, drag, keyboard and persistence', () => {
  it('clamps against the viewport budget at 1440 / 1280 / 1101 / 940', () => {
    // Desktop: transcript keeps ~500px; the 860px ceiling is reached at 1600+.
    expect(maxWorkspaceDockWidth(1440)).toBe(720);
    expect(maxWorkspaceDockWidth(1280)).toBe(560);
    expect(maxWorkspaceDockWidth(1200)).toBe(480);
    expect(maxWorkspaceDockWidth(1101)).toBe(381);
    // ≤1100 is a full-width overlay (CSS), so the preference only respects the absolute cap.
    expect(maxWorkspaceDockWidth(1100)).toBe(860);
    expect(maxWorkspaceDockWidth(940)).toBe(860);
    expect(maxWorkspaceDockWidth(1600)).toBe(MAX_WORKSPACE_DOCK_WIDTH);
    expect(maxWorkspaceDockWidth(2560)).toBe(MAX_WORKSPACE_DOCK_WIDTH);
    // Nonsense viewport → absolute ceiling.
    expect(maxWorkspaceDockWidth(Number.NaN)).toBe(MAX_WORKSPACE_DOCK_WIDTH);
    expect(maxWorkspaceDockWidth(0)).toBe(MAX_WORKSPACE_DOCK_WIDTH);
  });

  it('clamps widths to 360..max and defaults garbage to 520', () => {
    expect(clampWorkspaceDockWidth(100, 1440)).toBe(360);
    expect(clampWorkspaceDockWidth(360, 1440)).toBe(360);
    expect(clampWorkspaceDockWidth(520, 1440)).toBe(520);
    expect(clampWorkspaceDockWidth(720, 1440)).toBe(720);
    expect(clampWorkspaceDockWidth(2000, 1440)).toBe(720);
    expect(clampWorkspaceDockWidth(2000, 1280)).toBe(560);
    expect(clampWorkspaceDockWidth(520, 1280)).toBe(520);
    expect(clampWorkspaceDockWidth(700, 1280)).toBe(560);
    expect(clampWorkspaceDockWidth(400, 1101)).toBe(381);
    expect(clampWorkspaceDockWidth(500.4, 1440)).toBe(500);
    expect(clampWorkspaceDockWidth(Number.NaN, 1440)).toBe(DEFAULT_WORKSPACE_DOCK_WIDTH);
    expect(clampWorkspaceDockWidth(Number.POSITIVE_INFINITY, 1440)).toBe(
      DEFAULT_WORKSPACE_DOCK_WIDTH,
    );
  });

  it('preserves 320 logical pixels of chat inside the measured column at a larger zoom', () => {
    expect(maxWorkspaceDockWidth(1440, 770.9)).toBe(450);
    expect(maxWorkspaceDockWidth(1440, 1300)).toBe(720);
    expect(maxWorkspaceDockWidth(1101, 680)).toBe(360);
    expect(maxWorkspaceDockWidth(1100, 555)).toBe(MAX_WORKSPACE_DOCK_WIDTH);
    expect(clampWorkspaceDockWidth(Number.NaN, 1440, 770)).toBe(450);
    expect(stepWorkspaceDockWidth(400, 'End', 1440, false, 770)).toBe(450);
    expect(stepWorkspaceDockWidth(425, 'ArrowLeft', 1440, true, 770)).toBe(450);
    expect(dragWorkspaceDockWidth(400, 801, 741, 1440, 800, 1.2)).toBe(450);
    expect(dragWorkspaceDockWidth(450, 812, 848, 1440, 800, 0.9)).toBe(410);
  });

  it('pointer drag: moving the left-edge handle left grows the dock, right shrinks it', () => {
    // Handle starts at clientX 1000 with a 520px dock.
    expect(dragWorkspaceDockWidth(520, 1000, 900, 1440)).toBe(620);
    expect(dragWorkspaceDockWidth(520, 1000, 1100, 1440)).toBe(420);
    expect(dragWorkspaceDockWidth(520, 1000, 1000, 1440)).toBe(520);
    // Never below 360 / above the viewport budget.
    expect(dragWorkspaceDockWidth(400, 1000, 2000, 1440)).toBe(360);
    expect(dragWorkspaceDockWidth(700, 1000, 0, 1440)).toBe(720);
    expect(dragWorkspaceDockWidth(520, 1000, -2000, 1280)).toBe(560);
  });

  it('keyboard: ← grows, → shrinks, Shift is a larger step, Home/End jump to the bounds', () => {
    expect(stepWorkspaceDockWidth(520, 'ArrowLeft', 1440)).toBe(544);
    expect(stepWorkspaceDockWidth(520, 'ArrowRight', 1440)).toBe(496);
    expect(stepWorkspaceDockWidth(520, 'ArrowLeft', 1440, true)).toBe(584);
    expect(stepWorkspaceDockWidth(520, 'ArrowRight', 1440, true)).toBe(456);
    expect(stepWorkspaceDockWidth(360, 'ArrowRight', 1440)).toBe(360);
    expect(stepWorkspaceDockWidth(700, 'ArrowLeft', 1440)).toBe(720);
    expect(stepWorkspaceDockWidth(700, 'ArrowLeft', 1280)).toBe(560);
    expect(stepWorkspaceDockWidth(520, 'Home', 1440)).toBe(360);
    expect(stepWorkspaceDockWidth(520, 'End', 1440)).toBe(720);
    expect(stepWorkspaceDockWidth(520, 'End', 1280)).toBe(560);
    expect(stepWorkspaceDockWidth(520, 'End', 1600)).toBe(860);
    expect(stepWorkspaceDockWidth(520, 'Enter', 1440)).toBeNull();
    expect(stepWorkspaceDockWidth(520, 'Tab', 1440)).toBeNull();
  });

  it('parses stored widths strictly and clamps out-of-range values', () => {
    expect(parseWorkspaceDockWidth(null)).toBeNull();
    expect(parseWorkspaceDockWidth('')).toBeNull();
    expect(parseWorkspaceDockWidth('   ')).toBeNull();
    expect(parseWorkspaceDockWidth('abc')).toBeNull();
    expect(parseWorkspaceDockWidth('520px')).toBeNull();
    expect(parseWorkspaceDockWidth('Infinity')).toBeNull();
    expect(parseWorkspaceDockWidth('NaN')).toBeNull();
    expect(parseWorkspaceDockWidth('12345678901234567890')).toBeNull();
    expect(parseWorkspaceDockWidth('520')).toBe(520);
    expect(parseWorkspaceDockWidth(' 600 ')).toBe(600);
    expect(parseWorkspaceDockWidth('100')).toBe(360);
    expect(parseWorkspaceDockWidth('9999')).toBe(860);
    expect(parseWorkspaceDockWidth('519.6')).toBe(520);
  });

  it('round-trips the width preference (and falls back to 520 on garbage/missing/blocked)', () => {
    const storage = memoryStorage();
    expect(readWorkspaceDockWidth(storage)).toBe(DEFAULT_WORKSPACE_DOCK_WIDTH);
    writeWorkspaceDockWidth(618, storage);
    expect(storage.data.get(WORKSPACE_DOCK_WIDTH_STORAGE_KEY)).toBe('618');
    expect(readWorkspaceDockWidth(storage)).toBe(618);
    // Double-click reset writes the default.
    writeWorkspaceDockWidth(DEFAULT_WORKSPACE_DOCK_WIDTH, storage);
    expect(readWorkspaceDockWidth(storage)).toBe(DEFAULT_WORKSPACE_DOCK_WIDTH);
    // Writing clamps the persisted value.
    writeWorkspaceDockWidth(5000, storage);
    expect(storage.data.get(WORKSPACE_DOCK_WIDTH_STORAGE_KEY)).toBe('860');
    expect(readWorkspaceDockWidth(memoryStorage({ [WORKSPACE_DOCK_WIDTH_STORAGE_KEY]: 'oops' }))).toBe(
      DEFAULT_WORKSPACE_DOCK_WIDTH,
    );
    expect(readWorkspaceDockWidth(brokenStorage)).toBe(DEFAULT_WORKSPACE_DOCK_WIDTH);
    expect(readWorkspaceDockWidth(null)).toBe(DEFAULT_WORKSPACE_DOCK_WIDTH);
    expect(() => writeWorkspaceDockWidth(500, brokenStorage)).not.toThrow();
    expect(() => writeWorkspaceDockWidth(500, null)).not.toThrow();
  });

  it('remembers the last tab and ignores invalid stored values', () => {
    const storage = memoryStorage();
    expect(readWorkspaceDockTab(storage)).toBeNull();
    writeWorkspaceDockTab('browser', storage);
    expect(storage.data.get(WORKSPACE_DOCK_TAB_STORAGE_KEY)).toBe('browser');
    expect(readWorkspaceDockTab(storage)).toBe('browser');
    writeWorkspaceDockTab('inspector', storage);
    expect(readWorkspaceDockTab(storage)).toBe('inspector');
    // Null writes are ignored (no "null" string persisted).
    writeWorkspaceDockTab(null, storage);
    expect(readWorkspaceDockTab(storage)).toBe('inspector');
    expect(
      readWorkspaceDockTab(memoryStorage({ [WORKSPACE_DOCK_TAB_STORAGE_KEY]: 'bogus' })),
    ).toBeNull();
    expect(readWorkspaceDockTab(brokenStorage)).toBeNull();
    expect(readWorkspaceDockTab(null)).toBeNull();
    expect(() => writeWorkspaceDockTab('files', brokenStorage)).not.toThrow();
  });
});
