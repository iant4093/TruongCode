import type { TurnView } from './ledger';
import { historyContext } from './localContextHistory';

export interface PromptRow {
  turnId: string;
  number: number;
  label: string;
}

export interface PromptCursor {
  sessionId: string;
  turnId: string;
  scrollTop: number;
}

/** Follow visible user turns, including steers and image-only messages.
 * Background results and assistant-only history are not navigation targets. */
export function promptRows(turns: readonly Pick<TurnView, 'id' | 'request' | 'steerPending'>[]): PromptRow[] {
  const rows: PromptRow[] = [];
  for (const turn of turns) {
    const prompt = turn.request;
    if (!prompt || turn.steerPending) continue;
    const attachments = prompt.attachments ?? prompt.images ?? [];
    const history = historyContext(prompt);
    const text = (history?.prompt ?? prompt.text).trim().replace(/\s+/g, ' ');
    const label = text || history?.files[0]?.name || attachments[0]?.name ||
      (attachments.length ? 'Image attachment' : 'User message');
    rows.push({ turnId: turn.id, number: rows.length + 1, label });
  }
  return rows;
}

/** The newest prompt is first in the picker. The number stays chronological. */
export function filterPrompts(rows: readonly PromptRow[], query: string): PromptRow[] {
  const needle = query.trim().toLowerCase();
  return rows.filter(({ number, label }) =>
    !needle || label.toLowerCase().includes(needle) || `#${number}` === needle,
  ).reverse();
}

function visibleTargets(scroller: HTMLElement) {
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
export function adjacentPrompt(
  scroller: HTMLElement,
  sessionId: string,
  cursor: PromptCursor | null,
  direction: -1 | 1,
): string | null | undefined {
  const nodes = visibleTargets(scroller);
  if (nodes.length === 0) return undefined;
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
  const target = base + direction;
  if (target === nodes.length) return null;
  return nodes[target]?.dataset.turnId;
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
