import { captureFindPosition, restoreFindPosition, type FindPosition } from './findPosition';
import { normalizeSessionId } from './sessionMentions';
import type { TurnView } from './ledger';
import type { WorkbenchState } from './workbench';

type Board = Pick<WorkbenchState, 'workspacePath' | 'activeSessionId' | 'activeSession' | 'turns'>;
type Owner = { key: string; created: number; parent: string | null };
type Place = Pick<FindPosition, 'turnId' | 'offset' | 'probe' | 'height'> & Owner & {
  area: 'request' | 'response' | 'turn';
  started: number;
  request: boolean;
};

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

/** In-memory reading positions. Only IDs, times and geometry outlive a
 * display switch. Never keep a message, rendered node or pixel scrollback. */
export class TranscriptPlaces {
  private readonly saved = new Map<string, Place>();
  private displayed: Owner | null = null;
  private stop?: () => void;
  private unpin?: () => void;

  cancelRestore() { this.stop?.(); }

  cancel() {
    this.cancelRestore();
    this.unpin?.();
  }

  // A smooth trip to the end may outlive this chat's display. Never save
  // one of its intermediate frames unless the reader took over scrolling.
  latest(scroller: HTMLElement, reduceMotion: boolean) {
    this.cancel();
    if (!reduceMotion) {
      const controller = new AbortController();
      const end = () => {
        if (this.unpin !== end) return;
        this.unpin = undefined;
        controller.abort();
        window.clearTimeout(timer);
      };
      const timer = window.setTimeout(end, 2000);
      this.unpin = end;
      const options = { capture: true, passive: true, signal: controller.signal };
      for (const name of ['wheel', 'touchstart', 'pointerdown', 'scrollend']) {
        scroller.addEventListener(name, end, options);
      }
      scroller.addEventListener('keydown', event => {
        if (!event.altKey && !event.metaKey &&
            [' ', 'Home', 'End', 'PageUp', 'PageDown', 'ArrowUp', 'ArrowDown'].includes(event.key)) end();
      }, options);
    }
    scroller.scrollTo({ top: scroller.scrollHeight, behavior: reduceMotion ? 'auto' : 'smooth' });
  }

  forget(workspace: string, sessions: Iterable<string>) {
    for (const id of sessions) {
      const address = key(workspace, id);
      this.saved.delete(address);
      if (this.displayed?.key === address) {
        this.cancel();
        this.displayed = null;
      }
    }
  }

  /** Before React unmounts the old turns. A session visited but never
   * painted during a fast round trip cannot inherit someone else's place.
   * Return true if the next transcript needs a fresh scroll container. */
  leave(board: Board, scroller: HTMLElement | null, following: boolean): boolean {
    const jumping = !!this.unpin;
    this.cancel();
    const previous = this.displayed;
    this.displayed = null;
    if (jumping && scroller) {
      // The destination needs a fresh element to isolate native motion.
      scroller.scrollTo({ top: scroller.scrollTop, behavior: 'instant' });
      return true;
    }
    if (following || !previous || !sameOwner(previous, owner(board))) return false;
    const position = captureFindPosition(scroller, false);
    if (!position || position.pinned) return false;
    const { section, turnId, probe, offset, height } = position;
    const match = locate(board.turns, turnId);
    const turns = scroller?.querySelector(':scope > .transcript-content > .turns');
    if (!match || turns?.children.item(match.index) !== position.turn) return false;
    this.saved.set(previous.key, {
      ...previous, turnId, started: match.started, request: match.request, probe, offset, height,
      area: section === position.turn ? 'turn' : section.classList.contains('turn-response') ? 'response' : 'request',
    });
    if (this.saved.size > 64) this.saved.delete(this.saved.keys().next().value!);
    return false;
  }

  /** Consume once, before the new transcript paints. An explicit destination
   * always supersedes a remembered one, including if it later goes missing. */
  enter(board: Board, scroller: HTMLElement | null, explicit: boolean, current: () => Board) {
    this.cancel();
    const displayed = owner(board);
    this.displayed = displayed;
    if (!displayed) return false;
    const place = this.saved.get(displayed.key);
    this.saved.delete(displayed.key);
    if (explicit || !scroller || !place || !sameOwner(displayed, place)) return false;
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
