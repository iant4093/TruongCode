// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { TranscriptPlaces } from '../lib/transcriptPlace';
import { TranscriptPlaceStore, TRANSCRIPT_PLACES_KEY, type ReadingPosition } from '../lib/transcriptPlaceStore';
import { createTurn } from '../lib/ledger';
import { MESSAGE_ID, NOW, SESSION_ID, SESSION_ID_2, session } from './fixtures';

const path = 'D:/Projects/private-repo';
const anchor: ReadingPosition = {
  turnId: 'turn-' + MESSAGE_ID, started: NOW, area: 'response', height: 720, probe: 24, offset: -14, request: true,
};
const enable = (value: unknown) =>
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ rememberTranscriptPosition: value }));
const raw = () => localStorage.getItem(TRANSCRIPT_PLACES_KEY);
const saved = () => JSON.parse(raw() ?? '{"rows":[]}') as {
  revision?: number; rows: Array<ReadingPosition & { workspace: string; session: string; created: number }>;
};
const prepare = async () => {
  const store = new TranscriptPlaceStore();
  await store.prepare(path);
  return store;
};

beforeEach(() => {
  localStorage.clear();
  enable(true);
});
afterEach(() => {
  localStorage.clear();
  document.body.replaceChildren();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

it('persists only a verified workspace digest, primary and turn identities, and a bounded offset', async () => {
  const one = await prepare();
  one.open(path, SESSION_ID, NOW);
  const untrusted = { ...anchor, workspace: 'folder', key: 'raw owner', title: 'private', text: 'message' };
  one.save(untrusted);
  expect(saved().rows).toEqual([{ ...anchor, created: NOW, session: SESSION_ID, workspace: expect.stringMatching(/^[0-9a-f]{64}$/) }]);
  expect(raw()).not.toMatch(/private|folder|raw owner|message/);
  const first = raw();
  one.save(anchor);
  expect(raw()).toEqual(first);
  const two = await prepare();
  expect(two.open(path, SESSION_ID, NOW)).toMatchObject(anchor);
  await two.prepare('/elsewhere');
  expect(two.open('/elsewhere', SESSION_ID, NOW)).toBeUndefined();
  expect(two.open(path, SESSION_ID_2, NOW)).toBeUndefined();
  expect(two.open(path, SESSION_ID, NOW - 1)).toBeUndefined();
  two.save(null);
  expect(raw()).toEqual(first);
  expect(two.open(path, SESSION_ID, NOW + 1)).toBeUndefined();
  two.save(null);
  expect(saved().rows).toHaveLength(0);
});

it('does not read or write through a disabled preference, malformed owner or unavailable digest', async () => {
  const store = await prepare();
  const lookup = vi.spyOn(Storage.prototype, 'getItem');
  for (const value of [false, 1, 'true', null, {}]) {
    enable(value);
    store.open(path, SESSION_ID, NOW);
    store.save(anchor);
    expect(store.recording).toBe(false);
  }
  expect(lookup).not.toHaveBeenCalledWith(TRANSCRIPT_PLACES_KEY);
  enable(true);
  await store.prepare('/work/../escape');
  vi.spyOn(crypto.subtle, 'digest').mockRejectedValueOnce(new Error('unsupported'));
  await store.prepare('/insecure');
  for (const owner of ['/work/../escape', '/insecure', '/unknown']) {
    store.open(owner, SESSION_ID, NOW);
    expect(store.recording).toBe(false);
  }
  for (const id of ['not an id', ' ' + SESSION_ID, '00000000-0000-0000-0000-000000000000']) {
    store.open(path, id, NOW);
    expect(store.recording).toBe(false);
  }
  expect(raw()).toBeNull();
});

it('preserves other owners through bounded eviction, deletion and late writes', async () => {
  const store = await prepare();
  for (let i = 0; i < 66; i++) {
    const id = '11110000-1111-4111-8111-' + String(i).padStart(12, '0');
    store.open(path, id, NOW);
    store.save(anchor);
  }
  expect(saved().rows).toHaveLength(64);
  const first = saved().rows[0]!.session;
  expect(first.endsWith('000000000002')).toBe(true);
  await store.prepare('/elsewhere');
  store.forget('/elsewhere', new Set([first]));
  expect(saved().rows).toHaveLength(64);
  const stale = await prepare();
  stale.open(path, first, NOW);
  store.forget(path, new Set([first]));
  stale.save({ ...anchor, offset: 0 });
  expect(saved().rows).toHaveLength(63);
  expect(saved().rows.some(row => row.session === first)).toBe(false);
});

it('never overwrites a newer position, a cleared end pin or a revoked preference from a stale reader', async () => {
  const left = await prepare();
  const right = await prepare();
  left.open(path, SESSION_ID, NOW);
  right.open(path, SESSION_ID, NOW);
  left.save(anchor);
  right.save({ ...anchor, offset: -80 });
  expect(saved().rows[0]?.offset).toBe(anchor.offset);
  right.open(path, SESSION_ID, NOW);
  left.save(null);
  right.save({ ...anchor, offset: -20 });
  expect(saved().rows).toEqual([]);
  left.save(anchor);
  enable(false);
  left.save({ ...anchor, offset: -40 });
  expect(saved().rows[0]?.offset).toBe(anchor.offset);
  expect(right.disable()).toBe(true);
  expect(raw()).toBeNull();
  enable(true);
  left.save({ ...anchor, offset: -30 });
  expect(raw()).toBeNull();
});

it('rejects malformed or ambiguous storage and preserves it for an explicit reset', async () => {
  const store = await prepare();
  store.open(path, SESSION_ID, NOW);
  store.save(anchor);
  const row = saved().rows[0]!;
  const bad = [
    '{', 'null', ' '.repeat(32769),
    JSON.stringify({ revision: 0, rows: [row] }),
    JSON.stringify({ revision: 2, rows: [row, row] }),
    JSON.stringify({ revision: 1, rows: [null] }),
    ...[{ request: 1 }, { unexpected: 'payload' }, { workspace: '/folder' }, { session: 'alias' },
      { height: 0 }, { offset: -721 }, { probe: 25 }, { area: 'tool' }, { turnId: 'turn-temp' }, { started: 0.5 }]
      .map(data => JSON.stringify({ revision: 1, rows: [{ ...row, ...data }] })),
  ];
  for (const value of bad) {
    localStorage.setItem(TRANSCRIPT_PLACES_KEY, value);
    expect(store.open(path, SESSION_ID, NOW)).toBeUndefined();
    expect(store.recording).toBe(false);
    store.save(anchor);
    expect(raw()).toEqual(value);
  }
  enable(false);
  expect(store.disable()).toBe(true);
  expect(raw()).toBeNull();
});

it.each(['hidden', 'archived'])('checks %s state before lookup and before each delayed write', async (field) => {
  const store = await prepare();
  store.open(path, SESSION_ID, NOW);
  store.save(anchor);
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ [field]: [SESSION_ID] }));
  store.save({ ...anchor, offset: 0 });
  expect(store.open(path, SESSION_ID, NOW)).toBeUndefined();
  expect(store.recording).toBe(false);
  expect(saved().rows[0]?.offset).toBe(anchor.offset);
});

it('survives denied reads, writes and cleanup without interrupting the reader', async () => {
  const store = await prepare();
  store.open(path, SESSION_ID, NOW);
  const deny = () => { throw new Error('denied'); };
  vi.spyOn(Storage.prototype, 'setItem').mockImplementationOnce(deny);
  store.save(anchor);
  expect(raw()).toBeNull();
  vi.spyOn(Storage.prototype, 'getItem').mockImplementationOnce(deny);
  expect(store.open(path, SESSION_ID, NOW)).toBeUndefined();
  expect(store.recording).toBe(false);
  enable(false);
  vi.spyOn(Storage.prototype, 'removeItem').mockImplementationOnce(deny);
  expect(store.disable()).toBe(false);
});

async function display(options: { child?: boolean; expired?: boolean; duplicate?: boolean; missing?: boolean } = {}) {
  const activeSession = session({ parent_id: options.child ? SESSION_ID_2 : null });
  const board = {
    workspacePath: path, activeSession, activeSessionId: SESSION_ID,
    sessions: options.duplicate ? [activeSession, activeSession] : options.missing ? [] : [activeSession],
    turns: [createTurn(anchor.turnId, { id: MESSAGE_ID, text: 'Private', createdAt: NOW }, NOW)],
  };
  if (options.expired) board.turns[0]!.startedAt = NOW + 1;
  const scroller = document.createElement('div');
  scroller.innerHTML = '<div class="transcript-content"><div class="turns"><article data-turn-id="' +
    anchor.turnId + '"><div class="turn-response"></div></article></div></div>';
  document.body.appendChild(scroller);
  Object.defineProperties(scroller, { scrollHeight: { value: 720 }, clientHeight: { value: 240 } });
  scroller.getBoundingClientRect = () => new DOMRect(0, 0, 640, 240);
  const box = () => new DOMRect(0, -scroller.scrollTop, 640, 720);
  scroller.querySelector('article')!.getBoundingClientRect = box;
  scroller.querySelector('.turn-response')!.getBoundingClientRect = box;
  const places = new TranscriptPlaces();
  await places.prepare(path);
  const enter = (explicit = false) => places.enter(board, scroller, explicit, () => board, true);
  const read = vi.fn(() => ({ board, scroller, following: false }));
  return { scroller, places, board, read, enter };
}

it.each(['absent', 'other', 'exact', 'malformed', 'blocked'] as const)(
  'checks one %s book on entry and stages only a confirmed empty position', async kind => {
    const { places, board, enter, scroller } = await display();
    if (kind === 'exact' || kind === 'other') {
      const savedElsewhere = await prepare();
      savedElsewhere.open(path, kind === 'exact' ? SESSION_ID : SESSION_ID_2, board.activeSession.created_at);
      savedElsewhere.save(anchor);
    } else if (kind === 'malformed') localStorage.setItem(TRANSCRIPT_PLACES_KEY, '{');
    const read = Storage.prototype.getItem;
    let reads = 0;
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(function (this: Storage, key) {
      if (key === TRANSCRIPT_PLACES_KEY) {
        reads++;
        if (kind === 'blocked') throw Error('Storage unavailable');
      }
      return read.call(this, key);
    });
    const stage = kind === 'absent' || kind === 'other';
    expect(places.mayMountTail(board, true)).toBe(false);
    places.prepareMount(board);
    expect(places.mayMountTail(board, true)).toBe(stage);
    expect(places.mayMountTail(board, true)).toBe(stage);
    expect(enter()).toBe(kind === 'exact');
    places.attach(board);
    expect(scroller.scrollTop).toBe(kind === 'exact' ? 14 : 0);
    expect(places.mayMountTail(board, true)).toBe(stage);
    expect(reads).toBe(1);
  },
);

it('binds an incoming visit to its exact display and keeps newer writes from another window', async () => {
  const { places, board, enter, scroller } = await display();
  places.prepareMount(board);
  expect(places.mayMountTail(board, true)).toBe(true);
  expect(places.mayMountTail({ ...board, workspacePath: '/other' }, true)).toBe(false);
  expect(places.mayMountTail({ ...board, sessions: [] }, true)).toBe(false);
  expect(places.mayMountTail({ ...board, sessions: [...board.sessions, board.activeSession] }, true)).toBe(false);
  const later = await prepare();
  later.open(path, SESSION_ID, board.activeSession.created_at);
  later.save(anchor);
  expect(enter()).toBe(false);
  scroller.scrollTop = 140;
  places.leave(board, scroller, false);
  expect(saved().rows[0]?.offset).toBe(anchor.offset);
  places.prepareMount(board);
  expect(places.mayMountTail(board, true)).toBe(false);
  scroller.scrollTop = 0;
  expect(enter()).toBe(true);
  expect(scroller.scrollTop).toBe(140);
});

it('retires a skipped display and never stages a replacement chat against its older visit', async () => {
  const { places, board, enter, scroller } = await display();
  places.prepareMount(board);
  const newer = await prepare();
  newer.open(path, SESSION_ID, board.activeSession.created_at + 1);
  newer.save(anchor);
  board.activeSession.created_at++;
  expect(places.mayMountTail(board, true)).toBe(false);
  expect(enter()).toBe(true);
  expect(scroller.scrollTop).toBe(14);
  places.leave(board, scroller, true);
  places.prepareMount(board);
  expect(places.mayMountTail(board, true)).toBe(true);
  places.leave(board, null, true);
  expect(places.mayMountTail(board, true)).toBe(false);
});

it('restores a paused turn after switching away during the initial history mount', async () => {
  const { places, board, scroller } = await display();
  const start = () => places.enter(board, scroller, false, () => board);
  const older = '11111111-2222-4333-8444-555555555555';
  board.turns.unshift(createTurn('turn-' + older, null, NOW - 1));
  const rows = scroller.querySelector<HTMLElement>('.turns')!;
  rows.dataset.turnStart = '1';
  expect(places.mayMountTail(board)).toBe(true);
  expect(start()).toBe(false);
  scroller.scrollTop = 120;
  places.leave(board, scroller, false);
  expect(places.mayMountTail(board)).toBe(false);
  expect(raw()).toBeNull();

  scroller.scrollTop = 0;
  delete rows.dataset.turnStart;
  const first = document.createElement('article');
  first.dataset.turnId = 'turn-' + older;
  rows.prepend(first);
  expect(start()).toBe(true);
  expect(scroller.scrollTop).toBe(120);
  places.leave(board, scroller, true);
  expect(places.mayMountTail(board)).toBe(true);
});

it.each([undefined, '0', '2', '01'])('rejects an unverified partial turn offset of %s', async offset => {
  const { places, board, scroller } = await display();
  board.turns.unshift(createTurn('older', null, NOW - 1));
  if (offset !== undefined) scroller.querySelector<HTMLElement>('.turns')!.dataset.turnStart = offset;
  places.enter(board, scroller, false, () => board);
  scroller.scrollTop = 120;
  places.leave(board, scroller, false);
  expect(places.mayMountTail(board)).toBe(true);
  expect(raw()).toBeNull();
});

it('settles only the current connected jump and never records its intermediate rows', async () => {
  const { places, enter, scroller, board, read } = await display();
  enter();
  vi.useFakeTimers();
  scroller.scrollTo = vi.fn();
  const settled = vi.fn();
  places.latest(scroller, false, settled);
  expect(places.jumping(scroller)).toBe(true);
  expect(places.jumping(document.body)).toBe(false);
  scroller.scrollTop = 120;
  places.schedule(read);
  places.flush();
  expect(read).not.toHaveBeenCalled();
  expect(saved().rows).toEqual([]);

  vi.advanceTimersByTime(1000);
  places.latest(scroller, false, settled);
  vi.advanceTimersByTime(1000);
  expect(places.jumping(scroller)).toBe(true);
  expect(settled).not.toHaveBeenCalled();
  scroller.dispatchEvent(new Event('scrollend'));
  scroller.dispatchEvent(new Event('wheel'));
  expect(settled).toHaveBeenCalledTimes(1);
  expect(places.jumping(scroller)).toBe(false);

  places.latest(scroller, false, settled);
  expect(places.leave(board, scroller, false)).toBe(true);
  scroller.dispatchEvent(new Event('scrollend'));
  vi.runAllTimers();
  expect(settled).toHaveBeenCalledTimes(1);
  expect(saved().rows).toEqual([]);

  places.latest(scroller, false, settled);
  scroller.remove();
  vi.runAllTimers();
  expect(places.jumping(scroller)).toBe(false);
  expect(settled).toHaveBeenCalledTimes(1);
});

it('recovers a settled smooth trip with zero progress once, leaving reduced motion and ordinary travel alone', async () => {
  const { places, enter, scroller } = await display();
  enter();
  Object.defineProperty(scroller, 'clientWidth', { value: 640 });
  scroller.scrollTop = 120;
  const settled = vi.fn();
  const move = vi.fn(({ behavior }: ScrollToOptions) => {
    if (behavior === 'instant') scroller.scrollTop = 480;
  });
  Object.defineProperty(scroller, 'scrollTo', { value: move });
  const end = () => scroller.dispatchEvent(new Event('scrollend'));
  places.latest(scroller, false, settled);
  scroller.firstElementChild!.dispatchEvent(new Event('scrollend', { bubbles: true }));
  expect(places.jumping(scroller)).toBe(true);
  scroller.dispatchEvent(new Event('scroll'));
  end();
  end();
  expect(move.mock.calls).toEqual([
    [{ top: 720, behavior: 'smooth' }], [{ top: 720, behavior: 'instant' }],
  ]);
  expect(scroller.scrollTop).toBe(480);
  expect(settled).toHaveBeenCalledTimes(1);
  expect(places.jumping(scroller)).toBe(false);
  move.mockClear();
  scroller.scrollTop = 35;
  places.latest(scroller, false, settled);
  scroller.scrollTop = 480;
  end();
  scroller.scrollTop = 42;
  places.latest(scroller, true, settled);
  end();
  expect(move.mock.calls).toEqual([
    [{ top: 720, behavior: 'smooth' }], [{ top: 720, behavior: 'auto' }],
  ]);
  expect(settled).toHaveBeenCalledTimes(2);
});

it.each(['motion', 'resize', 'geometry', 'selection', 'input', 'focus', 'pointer', 'wheel', 'key',
  'blur', 'timeout', 'cancel', 'supersession', 'owner', 'unmount'] as const)(
  'retires a zero-progress fallback on %s', async reason => {
    const { places, enter, board, scroller } = await display();
    enter();
    vi.useFakeTimers();
    let width = 640;
    Object.defineProperty(scroller, 'clientWidth', { get: () => width });
    scroller.scrollTop = 120;
    scroller.scrollTo = vi.fn();
    places.latest(scroller, false);
    switch (reason) {
      case 'motion':
        scroller.scrollTop++;
        scroller.dispatchEvent(new Event('scroll'));
        scroller.scrollTop--;
        break;
      case 'resize': window.dispatchEvent(new Event('resize')); break;
      case 'geometry': width -= 100; break;
      case 'selection': document.dispatchEvent(new Event('selectionchange')); break;
      case 'input': document.body.dispatchEvent(new Event('beforeinput')); break;
      case 'focus': document.body.appendChild(document.createElement('input')).focus(); break;
      case 'pointer': document.body.dispatchEvent(new Event('pointerdown')); break;
      case 'wheel': scroller.dispatchEvent(new WheelEvent('wheel', { deltaY: -20 })); break;
      case 'key': scroller.dispatchEvent(new KeyboardEvent('keydown', { key: 'PageUp' })); break;
      case 'blur': window.dispatchEvent(new Event('blur')); break;
      case 'timeout': vi.advanceTimersByTime(2000); break;
      case 'cancel': places.cancel(); break;
      case 'supersession': places.latest(scroller, false); break;
      case 'owner': places.enter({ ...board, workspacePath: '/different' }, scroller, false, () => board); break;
      case 'unmount': scroller.remove(); break;
    }
    scroller.dispatchEvent(new Event('scrollend'));
    vi.runAllTimers();
    expect(scroller.scrollTo).not.toHaveBeenCalledWith({ top: 720, behavior: 'instant' });
    expect(places.jumping(scroller)).toBe(false);
  },
);

it('coalesces scrolls, flushes on demand, and reads the visible geometry at the quiet or maximum deadline', async () => {
  const { places, enter, scroller, read } = await display();
  enter();
  vi.useFakeTimers();
  for (const top of [10, 20, 30]) {
    scroller.scrollTop = top;
    places.schedule(read);
    vi.advanceTimersByTime(1999);
    expect(read).not.toHaveBeenCalled();
  }
  vi.advanceTimersByTime(3);
  expect(read).toHaveBeenCalledTimes(1);
  expect(saved().rows[0]?.offset).toBe(-30);
  scroller.scrollTop = 80;
  places.schedule(read);
  vi.advanceTimersByTime(2999);
  expect(read).toHaveBeenCalledTimes(1);
  vi.advanceTimersByTime(1);
  expect(saved().rows[0]?.offset).toBe(-80);
  scroller.scrollTop = 120;
  places.schedule(read);
  places.flush();
  expect(saved().rows[0]?.offset).toBe(-120);
  places.schedule(read);
  places.bottom();
  vi.runAllTimers();
  expect(read).toHaveBeenCalledTimes(3);
  expect(saved().rows).toEqual([]);
});

it.each(['child', 'duplicate', 'missing'] as const)('never writes a %s session', async (kind) => {
  const { places, enter, scroller, board, read } = await display({ [kind]: true });
  enter();
  scroller.scrollTop = 75;
  places.schedule(read);
  places.flush();
  places.leave(board, scroller, false);
  expect(read).not.toHaveBeenCalled();
  expect(raw()).toBeNull();
});

it('rejects a stale scheduled display and skips writes while the document is hidden', async () => {
  const { places, enter, scroller, board, read } = await display();
  enter();
  scroller.scrollTop = 25;
  places.schedule(read);
  board.activeSession.created_at++;
  places.flush();
  expect(raw()).toBeNull();
  board.activeSession.created_at--;
  const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
  places.schedule(read);
  places.flush();
  places.leave(board, scroller, false);
  expect(raw()).toBeNull();
  hidden.mockRestore();
  enter();
  places.schedule(read);
  places.forget(path, [SESSION_ID]);
  places.flush();
  places.leave(board, scroller, false);
  expect(raw()).toBeNull();
});

it.each(['explicit', 'expired'] as const)('a fresh view discards the stored anchor on %s navigation', async (kind) => {
  const first = await display();
  first.enter();
  first.scroller.scrollTop = 90;
  first.places.leave(first.board, first.scroller, false);
  expect(saved().rows[0]?.offset).toBe(-90);
  const second = await display({ expired: kind === 'expired' });
  expect(second.enter(kind === 'explicit')).toBe(false);
  expect(second.scroller.scrollTop).toBe(0);
  expect(saved().rows).toHaveLength(0);
  const reloaded = await display();
  expect(reloaded.enter()).toBe(false);
});
