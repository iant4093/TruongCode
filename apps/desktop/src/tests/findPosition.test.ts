// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { TranscriptPlaces } from '../lib/transcriptPlace';
import { createTurn } from '../lib/ledger';
import { NOW, SESSION_ID_2, session } from './fixtures';
import { captureFindPosition, findResultRange, restoreFindPosition } from '../lib/findPosition';

afterEach(() => {
  document.body.replaceChildren();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

function transcript(zoom = 1) {
  const scroller = document.createElement('div');
  scroller.innerHTML = '<div class="transcript-content"><div class="turns">' +
    Array.from({ length: 8 }, (_, index) => '<article data-turn-id="row-' + index + '">' +
      '<div class="turn-request-row"></div><div class="turn-response">Saved answer</div></article>').join('') +
    '</div></div>';
  document.body.appendChild(scroller);
  let request = 240;
  const stride = () => request + 176;
  const rows = Array.from(scroller.querySelectorAll<HTMLElement>('[data-turn-id]'));
  const bounds = (y: number, height: number) =>
    new DOMRect(20, 90 + (y - scroller.scrollTop) * zoom, 287.4 * zoom, height * zoom);
  Object.defineProperties(scroller, {
    clientHeight: { value: 440 }, clientWidth: { value: 287 }, currentCSSZoom: { value: zoom },
    scrollHeight: { get: () => stride() * rows.length + 32 },
  });
  scroller.getBoundingClientRect = () => bounds(scroller.scrollTop, 440);
  rows.forEach((row, i) => {
    const top = () => stride() * i + 32;
    row.getBoundingClientRect = () => bounds(top(), request + 160);
    row.querySelector('.turn-request-row')!.getBoundingClientRect = () => bounds(top(), request);
    row.querySelector('.turn-response')!.getBoundingClientRect = () => bounds(top() + request, 160);
  });
  return {
    scroller, rows,
    size: (height: number) => { request = height; },
    top: (index: number) => stride() * index + 32,
  };
}

it('keeps the original Find endpoints separate from the section that may refold', () => {
  const { scroller, rows } = transcript();
  const text = rows[2].querySelector('.turn-response')!.firstChild as Text;
  const start = { node: text, offset: 1 }, end = { node: text, offset: 5 };
  const result = findResultRange(scroller, start, end)!;
  expect(result.range.toString()).toBe('aved');
  expect(result.current()).toBe(true);
  expect(result.sameRange()).toBe(true);
  expect(findResultRange(scroller, start, { node: rows[1].querySelector('.turn-response')!.firstChild as Text, offset: 3 }))
    .toBeNull();
  text.replaceWith(text.cloneNode());
  expect(result.current()).toBe(true);
  expect(result.sameRange()).toBe(false);
  rows[2].dataset.turnId = 'new-turn';
  expect(result.current()).toBe(false);
  expect(document.getSelection()?.isCollapsed).toBe(true);
});

it.each([0.9, 1, 1.1, 1.2])('compensates once for earlier folds at %s zoom', (zoom) => {
  const { scroller, size, top } = transcript(zoom);
  scroller.scrollTop = top(4) - 16;
  const current = captureFindPosition(scroller, false)!;
  expect(current.turnId).toBe('row-4');
  size(720);
  expect(restoreFindPosition(scroller, current)).toBe(true);
  expect(scroller.scrollTop).toBeCloseTo(top(4) - 16);
  // Chromium may already have compensated for some or all of the delta.
  size(600);
  scroller.scrollTop = top(4) - 16;
  expect(restoreFindPosition(scroller, current)).toBe(true);
  expect(scroller.scrollTop).toBeCloseTo(top(4) - 16);
});

it('anchors a visible reply after its own prompt shrinks, keeping the selection intact', () => {
  const { scroller, rows, size, top } = transcript(1.2);
  size(720);
  scroller.scrollTop = top(3) + 520;
  const reply = rows[3]!.querySelector<HTMLElement>('.turn-response')!;
  const selection = window.getSelection()!;
  selection.selectAllChildren(reply);
  const current = captureFindPosition(scroller, false, {
    index: 0, top: top(3) + 740, left: 0, width: 32, height: 16,
  })!;
  expect(current.section).toBe(reply);
  size(240);
  expect(restoreFindPosition(scroller, current)).toBe(true);
  expect(scroller.scrollTop).toBeCloseTo(top(3) + 40);
  expect(selection.toString()).toBe('Saved answer');
});

it('shows the request when its hit folds away and honors a reader who scrolled away', () => {
  const { scroller, size, top } = transcript();
  size(720);
  const hit = { index: 0, top: top(2) + 679, left: 12, width: 50, height: 18 };
  scroller.scrollTop = top(2) + 400;
  const hidden = captureFindPosition(scroller, false, hit)!;
  size(240);
  expect(restoreFindPosition(scroller, hidden)).toBe(true);
  expect(scroller.scrollTop).toBeCloseTo(top(2) - 16);
  size(720);
  scroller.scrollTop = top(5) + 80;
  const manual = captureFindPosition(scroller, false, hit)!;
  expect(manual.turnId).toBe('row-5');
  size(240);
  expect(restoreFindPosition(scroller, manual)).toBe(true);
  expect(scroller.scrollTop).toBeCloseTo(top(5) + 80);
});

it('preserves end-follow mode and rejects detached, reused or replaced nodes', () => {
  const { scroller, rows, size } = transcript();
  scroller.scrollTop = scroller.scrollHeight - scroller.clientHeight;
  const latest = captureFindPosition(scroller, true)!;
  size(720);
  expect(restoreFindPosition(scroller, latest)).toBe(true);
  expect(scroller.scrollTop).toBe(scroller.scrollHeight - scroller.clientHeight);
  const top = scroller.scrollTop;
  expect(restoreFindPosition(transcript().scroller, latest)).toBe(false);
  latest.turn.dataset.turnId = 'replacement';
  expect(restoreFindPosition(scroller, latest)).toBe(false);
  latest.turn.dataset.turnId = latest.turnId;
  rows[0]!.append(latest.section);
  expect(restoreFindPosition(scroller, latest)).toBe(false);
  scroller.remove();
  expect(restoreFindPosition(scroller, latest)).toBe(false);
  expect(captureFindPosition(scroller, false)).toBeNull();
  expect(scroller.scrollTop).toBe(top);
});

function placeFixture(zoom = 1, workspacePath = '/work/a', activeSession = session()) {
  const view = transcript(zoom);
  const turns = view.rows.map((row, index) => {
    const id = '55555555-5555-4555-8555-' + String(index).padStart(12, '0');
    row.dataset.turnId = 'turn-' + id;
    const createdAt = NOW + index;
    return createTurn('turn-' + id, { id, text: 'Private request', createdAt }, createdAt);
  });
  const board = { activeSession, activeSessionId: activeSession.id, workspacePath, turns };
  return {
    ...view, board,
    enter: (places: TranscriptPlaces, explicit = false) =>
      places.enter(board, view.scroller, explicit, () => board),
    leave: (places: TranscriptPlaces, pinned = false) => places.leave(board, view.scroller, pinned),
  };
}

it('restores the exact reply, including after zoom, folded prompts and streamed additions', () => {
  const places = new TranscriptPlaces();
  const prior = placeFixture(0.9);
  prior.enter(places);
  prior.scroller.scrollTop = prior.top(4) + 276;
  prior.leave(places);
  prior.scroller.remove();

  const next = placeFixture(1.2);
  next.size(640);
  next.board.turns.push(createTurn('live', null, NOW + 10));
  expect(next.enter(places)).toBe(true);
  expect(next.scroller.scrollTop).toBeCloseTo(next.top(4) + 676);
  // Explicit latest discards the earlier, detached position.
  next.scroller.scrollTop = next.scroller.scrollHeight - 440;
  next.leave(places, true);
  expect(placeFixture().enter(places)).toBe(false);
});

it('matches the original workspace, worker parent, creation, turn and visible section', () => {
  const source = placeFixture();
  const places = new TranscriptPlaces();
  const actor = source.board.activeSession;
  const recall = (next: ReturnType<typeof placeFixture>) => {
    source.enter(places);
    source.scroller.scrollTop = source.top(4);
    source.leave(places);
    expect(next.enter(places)).toBe(false);
    expect(next.scroller.scrollTop).toBe(0);
  };
  recall(placeFixture(1, '/work/b'));
  recall(placeFixture(1, undefined, session({ id: SESSION_ID_2 })));
  recall(placeFixture(1, undefined, session({ parent_id: SESSION_ID_2 })));
  recall(placeFixture(1, undefined, session({ created_at: actor.created_at + 1 })));
  const moved = placeFixture();
  moved.board.turns[4]!.startedAt = NOW + 99;
  moved.board.turns[4]!.request!.createdAt = NOW + 99;
  recall(moved);
  const missing = placeFixture();
  missing.board.turns.splice(4, 1);
  recall(missing);
  const duplicate = placeFixture();
  duplicate.board.turns.push(duplicate.board.turns[4]!);
  recall(duplicate);
  const replaced = placeFixture();
  replaced.rows[4]!.dataset.turnId = 'replacement';
  recall(replaced);
  const collapsed = placeFixture();
  collapsed.rows[4]!.querySelector('.turn-request-row')!.remove();
  recall(collapsed);
  const pending = placeFixture();
  pending.board.turns[4]!.steerPending = true;
  recall(pending);
  const optimistic = placeFixture();
  optimistic.board.turns[4]!.request!.id = null;
  recall(optimistic);
});

it('consumes a saved position on an explicit destination, even if the jump later fails', () => {
  const places = new TranscriptPlaces();
  const first = placeFixture();
  first.enter(places);
  first.scroller.scrollTop = first.top(4);
  first.leave(places);
  const next = placeFixture();
  next.scroller.scrollTop = 80;
  expect(next.enter(places, true)).toBe(false);
  expect(next.scroller.scrollTop).toBe(80);
  expect(placeFixture().enter(places)).toBe(false);
});

it('never reclaims a deleted or imported chat with identical IDs, even before the outgoing DOM changes', () => {
  const places = new TranscriptPlaces();
  const chat = placeFixture();
  chat.enter(places);
  chat.scroller.scrollTop = 345;
  const retire = () => places.forget(chat.board.workspacePath, [chat.board.activeSessionId]);
  retire();
  chat.leave(places);
  expect(chat.enter(places)).toBe(false);
  chat.leave(places);
  retire();
  expect(chat.enter(places)).toBe(false);
  chat.leave(places);
  places.forget('/other', [chat.board.activeSessionId]);
  places.forget(chat.board.workspacePath, [SESSION_ID_2]);
  expect(placeFixture().enter(places)).toBe(true);
});

it('keeps a bounded set across rapid switches without recording an unpainted chat', () => {
  const places = new TranscriptPlaces();
  const chat = placeFixture();
  for (let i = 0; i < 65; i++) {
    chat.board.workspacePath = '/work/' + i;
    chat.enter(places);
    chat.scroller.scrollTop = 100 + i;
    chat.leave(places);
  }
  const skipped = placeFixture(1, '/other');
  skipped.scroller.scrollTop = 92;
  skipped.leave(places);
  expect(skipped.enter(places)).toBe(false);
  expect(placeFixture(1, '/work/0').enter(places)).toBe(false);
  const last = placeFixture(1, '/work/64');
  expect(last.enter(places)).toBe(true);
  expect(last.scroller.scrollTop).toBe(164);
});

function settling() {
  vi.useFakeTimers();
  let emit = () => {};
  const disconnect = vi.fn();
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: () => void) { emit = callback; }
    observe() {}
    disconnect = disconnect;
  });
  const places = new TranscriptPlaces();
  const first = placeFixture();
  first.enter(places);
  first.scroller.scrollTop = first.top(3) + 44;
  first.leave(places);
  const current = placeFixture();
  expect(current.enter(places)).toBe(true);
  current.size(580);
  emit();
  expect(current.scroller.scrollTop).toBe(current.top(3) + 44);
  current.size(620);
  return { current, places, emit, disconnect };
}

it.each(['wheel', 'pointerdown', 'touchstart', 'keydown', 'scroll', 'timeout', 'owner', 'same-id', 'turn', 'leave'])(
  'retires even an already-queued resize callback on %s', (action) => {
    const { current, places, emit, disconnect } = settling();
    const { board, scroller } = current;
    switch (action) {
      case 'timeout': vi.advanceTimersByTime(1100); break;
      case 'owner': board.workspacePath = '/work/b'; break;
      case 'same-id': board.turns[3]!.startedAt = NOW + 42; break;
      case 'turn': current.rows[3]!.replaceWith(current.rows[3]!.cloneNode(true)); break;
      case 'leave': current.leave(places); break;
      case 'scroll': scroller.scrollTop += 150; scroller.dispatchEvent(new Event('scroll')); break;
      default: scroller.dispatchEvent(new Event(action, { bubbles: true }));
    }
    const top = scroller.scrollTop;
    emit();
    emit();
    expect(scroller.scrollTop).toBe(top);
    expect(disconnect).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBe(0);
  },
);

it('keeps an explicit tail through a delayed flush or a smooth jump, and respects a takeover', () => {
  const places = new TranscriptPlaces();
  const view = placeFixture();
  view.enter(places);
  view.scroller.scrollTop = 300;
  view.leave(places, true);
  expect(view.enter(places)).toBe(false);
  const scroll = view.scroller.scrollTo = vi.fn();
  places.latest(view.scroller, false);
  expect(scroll).toHaveBeenCalledWith({ top: view.scroller.scrollHeight, behavior: 'smooth' });
  view.scroller.scrollTop = 500;
  view.leave(places);
  expect(scroll).toHaveBeenLastCalledWith({ top: 500, behavior: 'instant' });
  expect(view.enter(places)).toBe(false);
  places.latest(view.scroller, false);
  view.scroller.dispatchEvent(new Event('wheel'));
  view.scroller.scrollTop = 600;
  view.leave(places);
  const next = placeFixture();
  expect(next.enter(places)).toBe(true);
  expect(next.scroller.scrollTop).toBe(600);
});
