import type { TurnView } from './ledger';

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
    const text = prompt.text.trim().replace(/\s+/g, ' ');
    const label = text || attachments[0]?.name || (attachments.length ? 'Image attachment' : 'User message');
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
      const top = scroller.getBoundingClientRect().top + 24;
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
  const delta = target.getBoundingClientRect().top - scroller.getBoundingClientRect().top;
  scroller.scrollTop += delta - 16;
  return { sessionId, turnId, scrollTop: scroller.scrollTop };
}
