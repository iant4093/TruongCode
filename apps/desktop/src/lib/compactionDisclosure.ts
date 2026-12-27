import type { CompactionBlock, TurnView } from './ledger';

// Native details keeps its own open state. Only accept disclosures registered
// by TurnCard, never lookalike markup embedded in a message.
const disclosures = new WeakMap<HTMLDetailsElement, { turn: TurnView; block: CompactionBlock }>();

export function compactionRef(turn: TurnView, block: CompactionBlock) {
  return (details: HTMLDetailsElement | null) => {
    if (!details) return;
    disclosures.set(details, { turn, block });
    return () => { disclosures.delete(details); };
  };
}

export interface CompactionDisclosure {
  details: HTMLDetailsElement;
  header: HTMLElement;
  block: CompactionBlock;
  scroller: HTMLElement;
  open: boolean;
  scrollTop: number;
  top: number;
}

function uniqueOwner(items: readonly { id: string }[], owner: { id: string }) {
  const index = items.findIndex(item => item.id === owner.id);
  return items[index] === owner && !items.some((item, i) => i !== index && item.id === owner.id);
}

/** Use the bottommost visible summary header, never a cut-off history row
 * or the body of an expanded summary whose header is already above view. */
export function visibleCompaction(scroller: HTMLElement | null, turns: readonly TurnView[], inPalette = false)
  : CompactionDisclosure | undefined {
  if (!scroller?.isConnected || document.hidden || scroller.closest('[data-dock-covered],[hidden],[aria-hidden="true"]')) return;
  const rows = scroller.querySelectorAll<HTMLDetailsElement>('details.compaction-block');
  if (!rows.length) return;
  const view = scroller.getBoundingClientRect();
  for (let i = rows.length - 1; i >= 0; i--) {
    const details = rows[i];
    const row = disclosures.get(details);
    const header = details.firstElementChild;
    if (!row || !(header instanceof HTMLElement) || !header.matches('summary.compaction-summary-row') ||
        header.closest('[hidden],[aria-hidden="true"]') ||
        (header.checkVisibility && !header.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true }))) continue;
    // The app frame itself is inert while commands own the keyboard.
    const inert = header.closest('[inert]');
    if (inert && (!inPalette || inert !== scroller.closest('.app-window-frame'))) continue;
    const box = header.getBoundingClientRect();
    if (!(Math.min(window.innerHeight, view.bottom, box.bottom) > Math.max(0, view.top, box.top) &&
        Math.min(window.innerWidth, view.right, box.right) > Math.max(0, view.left, box.left))) continue;
    const { turn, block } = row;
    if (!block.summary.trim()) continue;
    if (details.closest<HTMLElement>('[data-turn-id]')?.dataset.turnId !== turn.id ||
        !uniqueOwner(turns, turn) || !uniqueOwner(turn.blocks, block)) return;
    return { details, header, block, scroller, open: details.open, scrollTop: scroller.scrollTop, top: box.top };
  }
}

/** Never redirect a stale command to a replacement row or a new viewport. */
export function toggleCompaction(target: CompactionDisclosure, scroller: HTMLElement | null, turns: readonly TurnView[]) {
  if (scroller !== target.scroller || scroller.scrollTop !== target.scrollTop) return false;
  const current = visibleCompaction(scroller, turns, true);
  if (!current || current.details !== target.details || current.header !== target.header ||
      current.block !== target.block || current.open !== target.open || Math.abs(current.top - target.top) >= 1) return false;
  current.details.open = !current.open;
  return true;
}
