import type { TurnView } from './ledger';

export type PromptTurn = Pick<TurnView, 'id' | 'request' | 'steerPending'>;

/** Match the picker without building excerpts or reading any attachment. */
export function isPrompt(turn: PromptTurn): turn is PromptTurn & { request: NonNullable<PromptTurn['request']> } {
  return !!turn.request && !turn.request.report && !turn.steerPending;
}

export interface PromptCursor {
  sessionId: string;
  turnId: string;
  scrollTop: number;
}

function visibleTargets(scroller: HTMLElement) {
  if (scroller.classList.contains('chat-window-log')) {
    return Array.from(scroller.querySelectorAll<HTMLElement>(
      ':scope > .chat-window-column > article[data-role="user"][data-prompt-turn]',
    )).filter(node => !node.closest('[hidden], [inert], [aria-hidden="true"]'));
  }
  return Array.from(scroller.querySelectorAll<HTMLElement>(
    ':scope > .transcript-content > .turns > [data-prompt-turn]',
  ));
}

// Client rectangles include the workbench's CSS zoom. scrollTop, like
// the transcript's layout spacing, stays in unscaled CSS pixels.
function transcriptScale(scroller: HTMLElement, bounds: DOMRect) {
  const scale = scroller.currentCSSZoom ||
    Number(scroller.ownerDocument.documentElement.style.getPropertyValue('--ui-zoom')) ||
    (scroller.offsetWidth && bounds.width / scroller.offsetWidth);
  return Number.isFinite(scale) && scale > 0 ? scale : 1;
}

/** The end of the transcript is one step after the last user message.
 * Remember the selected turn when several prompts fit within one viewport.
 * A manual scroll or session switch invalidates that position. */
function promptPosition(
  scroller: HTMLElement, sessionId: string, cursor: PromptCursor | null, nodes: readonly HTMLElement[],
) {
  let base = -1;
  if (cursor?.sessionId === sessionId && Math.abs(cursor.scrollTop - scroller.scrollTop) < 1) {
    base = nodes.findIndex((node) => node.dataset.turnId === cursor.turnId);
  }
  if (base < 0) {
    if (scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop <= 2) {
      base = nodes.length;
    } else {
      const bounds = scroller.getBoundingClientRect();
      const top = bounds.top + 24 * transcriptScale(scroller, bounds);
      for (let i = nodes.length - 1; i >= 0; i--) {
        if (nodes[i].getBoundingClientRect().top <= top) {
          base = i;
          break;
        }
      }
    }
  }
  return base;
}

function relativePrompt(nodes: readonly HTMLElement[], target: number) {
  if (target === nodes.length) return null;
  return nodes[target]?.dataset.turnId;
}

export function adjacentPrompt(
  scroller: HTMLElement, sessionId: string, cursor: PromptCursor | null, direction: -1 | 1,
): string | null | undefined {
  const nodes = visibleTargets(scroller);
  if (!nodes.length) return undefined;
  return relativePrompt(nodes, promptPosition(scroller, sessionId, cursor, nodes) + direction);
}

export interface PromptCommands {
  sessionId: string;
  scroller: HTMLElement;
  scrollTop: number;
  moved?: boolean;
  first: string;
  last: string;
  previous?: string;
  next?: string | null;
}

/** Capture only IDs for the currently mounted prompt list. A null next
 * destination is the existing jump from the last prompt to the latest reply. */
export function commandPrompts(
  scroller: HTMLElement | null, sessionId: string | null, cursor: PromptCursor | null,
  turns: readonly PromptTurn[],
): PromptCommands | undefined {
  if (!scroller?.isConnected || !sessionId || scroller.ownerDocument.hidden ||
      scroller.closest('[hidden],[data-dock-covered],[aria-hidden="true"],[inert]:not(.app-window-frame)')) return;
  const nodes = visibleTargets(scroller);
  if (!nodes.length) return;
  const ids = new Set<string>();
  const requests = new Set<string>();
  let i = 0;
  for (const turn of turns) {
    if (!isPrompt(turn)) continue;
    const node = nodes[i++];
    if (!turn.id || ids.has(turn.id) || (turn.request.id !== null && requests.has(turn.request.id)) ||
        node?.dataset.turnId !== turn.id || node.closest('[hidden],[aria-hidden="true"],[inert]:not(.app-window-frame)')) return;
    ids.add(turn.id);
    if (turn.request.id !== null) requests.add(turn.request.id);
  }
  if (i !== nodes.length) return;
  const base = promptPosition(scroller, sessionId, cursor, nodes);
  return {
    sessionId, scroller, scrollTop: scroller.scrollTop, first: nodes[0]!.dataset.turnId!, last: nodes[i - 1]!.dataset.turnId!,
    previous: relativePrompt(nodes, base - 1) ?? undefined, next: relativePrompt(nodes, base + 1),
  };
}

/** Scroll only the transcript, never the outer window or an adjacent panel. */
export function scrollToPrompt(scroller: HTMLElement, sessionId: string, turnId: string): PromptCursor | null {
  const target = visibleTargets(scroller).find((node) => node.dataset.turnId === turnId);
  if (!target) return null;
  const bounds = scroller.getBoundingClientRect();
  const scale = transcriptScale(scroller, bounds);
  const delta = (target.getBoundingClientRect().top - bounds.top) / scale;
  const position = scroller.scrollTop + delta - 16;
  // WebKit rounds down when applying a fractional scroll offset and again
  // when zoomed out. Round once before handing it a reduced-scale position.
  scroller.scrollTop = scale < 1 ? Math.ceil(position) : position;
  return { sessionId, turnId, scrollTop: scroller.scrollTop };
}
