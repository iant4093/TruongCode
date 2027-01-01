import { captureFindPosition, restoreFindPosition, type FindPosition } from './findPosition';
import { TranscriptPlaceStore, type ReadingPosition, type ReadingVisit } from './transcriptPlaceStore';
import { normalizeSessionId } from './sessionMentions';
import type { TurnView } from './ledger';
import type { WorkbenchState } from './workbench';

type Board = Pick<WorkbenchState, 'workspacePath' | 'activeSessionId' | 'activeSession' | 'turns'> &
  Partial<Pick<WorkbenchState, 'sessions'>>;
type Owner = { key: string; created: number; parent: string | null };
type Place = ReadingPosition & Owner;
type ReadView = () => { board: Board; scroller: HTMLElement | null; following: boolean } | null;

// WebKit can finish a smooth Jump to latest without moving a single
// pixel after a resize. Only a native scrollend for that untouched view
// may retry it. A timeout alone says nothing about the reader's intent.
function unmovedJump(scroller: HTMLElement, destination: number, signal: AbortSignal) {
  const doc = scroller.ownerDocument;
  const focus = doc.activeElement;
  const { scrollTop, clientHeight, clientWidth } = scroller;
  if (!clientHeight || !clientWidth || destination - clientHeight - scrollTop <= 1 || doc.hidden ||
      doc.getSelection()?.isCollapsed === false) return;
  let quiet = true;
  const retire = () => { quiet = false; };
  const options = { capture: true, passive: true, signal };
  for (const name of ['wheel', 'touchstart', 'pointerdown', 'keydown', 'beforeinput', 'input',
    'compositionstart', 'selectionchange', 'visibilitychange', 'focusin']) {
    doc.addEventListener(name, retire, options);
  }
  window.addEventListener('blur', retire, options);
  window.addEventListener('resize', retire, options);
  scroller.addEventListener('scroll', event => {
    if (event.target === scroller && scroller.scrollTop !== scrollTop) retire();
  }, options);
  return () => quiet && !doc.hidden && doc.activeElement === focus && doc.getSelection()?.isCollapsed !== false &&
    !scroller.closest('[inert], [hidden], [aria-hidden="true"]') && scroller.scrollTop === scrollTop &&
    scroller.clientHeight === clientHeight && scroller.clientWidth === clientWidth && scroller.scrollHeight === destination;
}

function primary(board: Board) {
  const chat = board.activeSession;
  if (!chat || chat.parent_id !== null || !board.sessions) return false;
  const matching = board.sessions.filter(row => normalizeSessionId(row.id) === chat.id);
  return matching.length === 1 && matching[0]?.id === chat.id && matching[0].parent_id === null &&
    matching[0].created_at === chat.created_at;
}

const key = (workspace: string, session: string) => JSON.stringify([workspace, session]);

function owner(board: Board): Owner | null {
  const { workspacePath, activeSession: chat, activeSessionId } = board;
  if (!workspacePath || workspacePath.length > 8192 || !chat || chat.id !== activeSessionId ||
      normalizeSessionId(chat.id) !== chat.id || !Number.isSafeInteger(chat.created_at) ||
      (chat.parent_id !== null && normalizeSessionId(chat.parent_id) !== chat.parent_id)) return null;
  return { key: key(workspacePath, chat.id), created: chat.created_at, parent: chat.parent_id };
}

function sameOwner(a: Owner | null | undefined, b: Owner | null) {
  return !!a && !!b && a.key === b.key && a.created === b.created && a.parent === b.parent;
}

// Only a durable, unambiguous turn survives a reload. Optimistic IDs may
// be adopted or disappear before we return.
function locate(turns: readonly TurnView[], id: string) {
  const index = turns.findIndex(turn => turn.id === id);
  const turn = turns[index];
  const message = id.slice(5);
  if (!turn || turn.steerPending || turn.startedAt === null || !Number.isSafeInteger(turn.startedAt) ||
      !id.startsWith('turn-') || normalizeSessionId(message) !== message ||
      (turn.request && (turn.request.id !== message || turn.request.createdAt !== turn.startedAt)) ||
      turns.some((row, i) => i !== index && row.id === id)) return null;
  return { index, started: turn.startedAt, request: !!turn.request };
}

// Prompt folds share the same display and durable-turn checks as scroll anchors.
export {
  key as transcriptKey,
  owner as transcriptOwner,
  sameOwner as sameTranscriptOwner,
  locate as locateTurn,
  type Board as TranscriptBoard,
  type Owner as TranscriptOwner,
};

/** Same-run positions remain independent of the opt-in restart cache.
 * Only IDs, times and geometry outlive a display switch. */
export class TranscriptPlaces {
  private readonly saved = new Map<string, Place>();
  private displayed: Owner | null = null;
  private stop?: () => void;
  private jump?: { scroller: HTMLElement; cancel: () => void };
  private readonly store = new TranscriptPlaceStore();
  private entering?: { owner: Owner; visit: ReadingVisit | null };
  private pending?: { timer: number; deadline: number; read: ReadView };

  prepare(workspace: string) { return this.store.prepare(workspace); }

  // Only inspect a new display, after saving the previous reader. Leave
  // recording closed until that same display actually commits.
  prepareMount(board: Board) {
    const next = owner(board);
    if (!next || this.saved.has(next.key) || !primary(board)) return;
    this.entering = { owner: next, visit: this.store.inspect(board.workspacePath, board.activeSessionId!, next.created) };
  }

  // During staging, renders must not reopen storage. Before commit consult
  // the incoming visit. After commit use the same book opened by enter().
  mayMountTail(board: Board, remember = false) {
    const next = owner(board);
    if (!next || next.parent !== null || this.saved.has(next.key)) return false;
    if (!remember) return true;
    if (this.entering) return sameOwner(this.entering.owner, next) && !!this.entering.visit &&
      !this.entering.visit.row && primary(board);
    return sameOwner(this.displayed, next) && this.store.empty;
  }

  // Enabling the setting mid-chat starts recording at this position.
  // It must never move a reader who is already using the chat.
  attach(board: Board) {
    if (this.store.checked || !sameOwner(this.displayed, owner(board)) || !primary(board)) return;
    this.store.open(board.workspacePath, board.activeSessionId!, board.activeSession!.created_at);
  }

  disable() {
    this.entering = undefined;
    this.stopSaving();
    return this.store.disable();
  }

  private stopSaving() {
    if (this.pending) window.clearTimeout(this.pending.timer);
    this.pending = undefined;
  }

  // No layout reads or storage calls per scroll event. Save after three
  // seconds of quiet, or at most six seconds into continuous scrolling.
  schedule(read: ReadView) {
    if (!this.store.recording || this.jump || document.hidden) return;
    const now = performance.now();
    const deadline = this.pending?.deadline ?? now + 6000;
    this.stopSaving();
    const delay = Math.max(0, Math.min(3000, deadline - now));
    this.pending = { read, deadline, timer: window.setTimeout(() => this.flush(), delay) };
  }

  flush() {
    const read = this.pending?.read;
    this.stopSaving();
    const view = read?.();
    if (!view || !this.displayed || this.jump || !sameOwner(this.displayed, owner(view.board)) ||
        !primary(view.board)) return;
    if (view.following) this.store.save(null);
    else {
      const place = this.capture(view.board, view.scroller, this.displayed);
      if (place) this.store.save(place);
    }
  }

  bottom() {
    this.stopSaving();
    this.store.save(null);
  }

  jumping(scroller: HTMLElement) { return this.jump?.scroller === scroller; }

  cancelRestore() { this.stop?.(); }

  cancel() {
    this.cancelRestore();
    this.jump?.cancel();
  }

  // A smooth trip to the end may outlive this chat's display. Never save
  // one of its intermediate frames unless the reader took over scrolling.
  latest(scroller: HTMLElement, reduceMotion: boolean, onSettled?: () => void) {
    const replacing = this.jumping(scroller);
    this.cancel();
    this.bottom();
    const destination = scroller.scrollHeight;
    if (!reduceMotion) {
      const controller = new AbortController();
      const displayed = this.displayed;
      const retry = displayed && !replacing ? unmovedJump(scroller, destination, controller.signal) : undefined;
      const cancel = () => {
        this.jump = undefined;
        controller.abort();
        window.clearTimeout(timer);
      };
      // A replacement chat or an explicit destination cancels silently.
      // Only the original trip can ask the UI to check its final position.
      const end = (interrupted = false, settled = false) => {
        if (this.jump?.cancel !== cancel) return;
        cancel();
        if (!scroller.isConnected) return;
        // WebKit can keep animating through a wheel or pointer event.
        // Stop at this frame and leave the reader's input untouched.
        if (interrupted) scroller.scrollTo({ top: scroller.scrollTop, behavior: 'instant' });
        else if (settled && this.displayed === displayed && retry?.()) {
          scroller.scrollTo({ top: destination, behavior: 'instant' });
        }
        onSettled?.();
      };
      const takeover = () => end(true);
      const timer = window.setTimeout(end, 2000);
      this.jump = { scroller, cancel };
      const options = { capture: true, passive: true, signal: controller.signal };
      for (const name of ['wheel', 'touchstart', 'pointerdown']) {
        scroller.addEventListener(name, takeover, options);
      }
      scroller.addEventListener('scrollend', event => {
        if (event.target === scroller) end(false, true);
      }, options);
      scroller.addEventListener('keydown', event => {
        if (!event.altKey && !event.metaKey &&
            [' ', 'Home', 'End', 'PageUp', 'PageDown', 'ArrowUp', 'ArrowDown'].includes(event.key)) takeover();
      }, options);
    }
    scroller.scrollTo({ top: destination, behavior: reduceMotion ? 'auto' : 'smooth' });
  }

  forget(workspace: string, sessions: Iterable<string>) {
    const ids = new Set(sessions);
    this.store.forget(workspace, ids);
    for (const id of ids) {
      const address = key(workspace, id);
      this.saved.delete(address);
      if (this.entering?.owner.key === address) this.entering = undefined;
      if (this.displayed?.key === address) {
        this.cancel();
        this.stopSaving();
        this.store.close();
        this.displayed = null;
      }
    }
  }

  /** Before React unmounts the old turns. A session visited but never
   * painted during a fast round trip cannot inherit someone else's place.
   * Return true if the next transcript needs a fresh scroll container. */
  leave(board: Board, scroller: HTMLElement | null, following: boolean): boolean {
    this.entering = undefined;
    const jumping = this.jump?.scroller === scroller;
    this.stopSaving();
    this.cancel();
    const previous = this.displayed;
    this.displayed = null;
    if (jumping && scroller) {
      this.store.close();
      // The destination needs a fresh element to isolate native motion.
      scroller.scrollTo({ top: scroller.scrollTop, behavior: 'instant' });
      return true;
    }
    if (previous && sameOwner(previous, owner(board))) {
      const place = following ? null : this.capture(board, scroller, previous);
      if (place) {
        this.saved.set(previous.key, place);
        if (this.saved.size > 64) this.saved.delete(this.saved.keys().next().value!);
      }
      if (this.store.recording && !document.hidden && (following || place) && primary(board)) this.store.save(place);
    }
    this.store.close();
    return false;
  }

  private capture(board: Board, scroller: HTMLElement | null, previous: Owner): Place | null {
    const position = captureFindPosition(scroller, false);
    if (!position || position.pinned) return null;
    const { section, turnId, probe, offset, height } = position;
    const match = locate(board.turns, turnId);
    const turns = scroller?.querySelector(':scope > .transcript-content > .turns');
    if (!match || !turns) return null;
    // A quick switch can interrupt the first history load. Translate only
    // an explicitly marked, exact suffix with this same durable turn.
    const start = board.turns.length - turns.children.length;
    if (start < 0 || turns.getAttribute('data-turn-start') !== (start ? String(start) : null) ||
        turns.children.item(match.index - start) !== position.turn) return null;
    return {
      ...previous, turnId, started: match.started, request: match.request, probe, offset, height,
      area: section === position.turn ? 'turn' : section.classList.contains('turn-response') ? 'response' : 'request',
    };
  }

  /** Consume once, before the new transcript paints. An explicit destination
   * always supersedes a remembered one, including if it later goes missing. */
  enter(board: Board, scroller: HTMLElement | null, explicit: boolean, current: () => Board, remember = false) {
    const entering = this.entering;
    this.entering = undefined;
    this.cancel();
    this.stopSaving();
    this.store.close();
    const displayed = owner(board);
    this.displayed = displayed;
    if (!displayed) return false;
    const visit = sameOwner(entering?.owner, displayed) ? entering?.visit : undefined;
    const stored = remember && primary(board)
      ? this.store.open(board.workspacePath, board.activeSessionId!, displayed.created, visit) : undefined;
    const place = this.saved.get(displayed.key) ?? (stored && { ...stored, ...displayed });
    this.saved.delete(displayed.key);
    if (!explicit && scroller && place && sameOwner(displayed, place) &&
        this.restore(board, scroller, place, displayed, current)) return true;
    this.store.save(null);
    return false;
  }

  private restore(board: Board, scroller: HTMLElement, place: Place, displayed: Owner, current: () => Board) {
    const match = locate(board.turns, place.turnId);
    if (!match || match.started !== place.started || match.request !== place.request) return false;
    const content = scroller.querySelector(':scope > .transcript-content');
    const turn = content?.querySelector(':scope > .turns')?.children.item(match.index);
    if (!content || !(turn instanceof HTMLElement)) return false;
    const section = place.area === 'turn' ? turn :
      turn.querySelector<HTMLElement>(place.area === 'response' ? ':scope > .turn-response' : ':scope > .turn-request-row');
    if (!section) return false;
    const position = { ...place, turn, scroller, section, pinned: false };
    if (!restoreFindPosition(scroller, position)) return false;
    this.settle(position, content, displayed, match.index, current);
    return true;
  }

  // Code highlighting, restored panel widths and font metrics can settle
  // a few frames later. Never chase the user, a new owner or a replaced row.
  private settle(position: FindPosition & Place, content: Element, displayed: Owner, index: number, current: () => Board) {
    if (typeof ResizeObserver === 'undefined') return;
    const { scroller } = position;
    let top = scroller.scrollTop;
    const events = ['wheel', 'touchstart', 'pointerdown', 'keydown'];
    const stop = () => {
      if (this.stop !== stop) return;
      this.stop = undefined;
      observer.disconnect();
      window.clearTimeout(timer);
      for (const event of events) window.removeEventListener(event, stop, true);
      scroller.removeEventListener('scroll', moved);
    };
    const moved = () => { if (Math.abs(scroller.scrollTop - top) > 1) stop(); };
    const observer = new ResizeObserver(() => {
      if (this.stop !== stop) return;
      const board = current();
      const match = locate(board.turns, position.turnId);
      if (this.displayed !== displayed || !sameOwner(displayed, owner(board)) || match?.index !== index ||
          match.started !== position.started || match.request !== position.request || Math.abs(scroller.scrollTop - top) > 1 ||
          !restoreFindPosition(scroller, position)) return stop();
      top = scroller.scrollTop;
    });
    const timer = window.setTimeout(stop, 1000);
    this.stop = stop;
    for (const event of events) window.addEventListener(event, stop, { capture: true, passive: true });
    scroller.addEventListener('scroll', moved);
    observer.observe(content);
    observer.observe(scroller);
  }
}
