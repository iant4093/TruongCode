import type { ToolStepView, TurnView } from './ledger';
import { normalizeSessionId } from './sessionMentions';
import { timelineFamily } from './timelineDisclosure';
import { pinnedToolRow } from './toolTimelinePosition';
import { locateTurn, sameTranscriptOwner, transcriptOwner, type TranscriptBoard, type TranscriptOwner } from './transcriptPlace';

// Only the actual, currently mounted ToolTimeline button can opt in. The
// palette holds the registration token, never a second copy of the output.
interface Group {
  token: symbol;
  turn: TurnView;
  tools: readonly ToolStepView[];
}
const groups = new WeakMap<HTMLButtonElement, Group>();

export function toolGroupRef(turn: TurnView, tools: readonly ToolStepView[]) {
  return (button: HTMLButtonElement | null) => {
    if (!button) return;
    const group = { token: Symbol(), turn, tools };
    groups.set(button, group);
    return () => { if (groups.get(button) === group) groups.delete(button); };
  };
}

export interface ToolDisclosure {
  token: symbol;
  button: HTMLButtonElement;
  scroller: HTMLElement;
  scrollTop: number;
  box: DOMRect;
  owner: TranscriptOwner;
  family: string;
  receipts: Pick<ToolStepView, 'messageId' | 'callId' | 'resultId' | 'seq'>[];
}

function validId(value?: string | null) {
  return !!value && value !== '00000000-0000-0000-0000-000000000000' && normalizeSessionId(value) === value;
}

function currentGroup(board: TranscriptBoard, { turn, tools }: Group) {
  const match = locateTurn(board.turns, turn.id);
  if (!match || board.turns[match.index] !== turn || turn.status !== 'completed' ||
      !validId(turn.id.slice(5)) || tools.length < 2) return false;
  // A group can be a subset of the turn. Reject duplicate or reordered
  // identities, including collisions in the hidden portion of that turn.
  const calls = new Set<string>();
  const order = new Set<number>();
  let i = 0;
  for (const step of turn.tools) {
    if (calls.has(step.callId) || order.has(step.seq)) return false;
    calls.add(step.callId);
    order.add(step.seq);
    if (step !== tools[i]) continue;
    if (!validId(step.messageId) || !validId(step.resultId) || !step.callId.trim() ||
        step.status === 'running' || step.status === 'unknown') return false;
    i++;
  }
  return i === tools.length;
}

/** Match the first complete pinned heading, never one sliding out below
 * another group or a normal, unpinned header elsewhere in the transcript. */
export function pinnedTools(scroller: HTMLElement | null, board: TranscriptBoard, inPalette = false)
  : ToolDisclosure | undefined {
  if (!scroller?.isConnected || document.hidden || scroller.closest('[data-dock-covered],[hidden],[aria-hidden="true"]') ||
      scroller.parentElement?.querySelector(':scope > .session-find-bar')) return;
  const buttons = scroller.querySelectorAll<HTMLButtonElement>(
    '.tool-timeline[data-tool-group] > .tool-summary-row > .tool-summary-toggle[aria-expanded="true"]',
  );
  let found: ToolDisclosure | undefined;
  for (const button of buttons) {
    const group = groups.get(button);
    if (!group) continue;
    const pinned = pinnedToolRow(button);
    if (!pinned || pinned.scroller !== scroller || Math.abs(pinned.row.top - pinned.viewport.top) >= 1) continue;
    if (found || button.disabled || button.closest('[hidden],[aria-hidden="true"]') ||
        (button.checkVisibility && !button.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true }))) return;
    const inert = button.closest('[inert]');
    if (inert && (!inPalette || inert !== scroller.closest('.app-window-frame'))) return;
    const box = button.getBoundingClientRect();
    const view = pinned.viewport;
    if (!box.width || !box.height || box.top < Math.max(0, view.top) || box.bottom > Math.min(innerHeight, view.bottom) ||
        box.left < Math.max(0, view.left) || box.right > Math.min(innerWidth, view.right)) return;
    if (!inPalette && document.elementFromPoint &&
        !button.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2))) return;
    const owner = transcriptOwner(board);
    const family = timelineFamily(board);
    if (!owner || !family || button.closest<HTMLElement>('[data-turn-id]')?.dataset.turnId !== group.turn.id ||
        !currentGroup(board, group)) return;
    const receipts = group.tools.map(({ messageId, callId, resultId, seq }) => ({ messageId, callId, resultId, seq }));
    found = { token: group.token, button, scroller, scrollTop: scroller.scrollTop, box, owner, family, receipts };
  }
  return found;
}

export function currentPinnedTools(target: ToolDisclosure, scroller: HTMLElement | null, board: TranscriptBoard, inPalette: boolean) {
  if (target.scroller !== scroller || target.scrollTop !== scroller.scrollTop) return false;
  const next = pinnedTools(scroller, board, inPalette);
  return !!next && next.token === target.token && next.button === target.button &&
    sameTranscriptOwner(target.owner, next.owner) && target.family === next.family &&
    next.receipts.length === target.receipts.length && target.receipts.every((before, i) => {
      const after = next.receipts[i]!;
      return before.seq === after.seq && before.messageId === after.messageId &&
        before.callId === after.callId && before.resultId === after.resultId;
    }) &&
    (['top', 'left', 'width', 'height'] as const).every(key => Math.abs(target.box[key] - next.box[key]) < 1);
}
