import { validTabPath } from './fileTabs';
import type { ReviewAnchorLine } from './reviewComments';
import type { ReviewChunk } from './reviewQuoteRange';

interface CommentPane {
  owner: object;
  select: (first: string, last: string) => ReviewAnchorLine | 'limit' | null;
  open: (anchor: ReviewAnchorLine) => boolean;
}

export interface CommentOffer {
  pane: Element;
  owner: object;
  anchor: ReviewAnchorLine;
}

// The floating toolbar lives outside the lazy Review panel. Only a visible
// pane registers, and a new file, source or editor invalidates its offers.
const panes = new WeakMap<Element, CommentPane>();

export function registerCommentPane(pane: Element, receiver: CommentPane) {
  panes.set(pane, receiver);
  return () => {
    if (panes.get(pane) === receiver) panes.delete(pane);
  };
}

function chunk(node: Node) {
  return (node instanceof Element ? node : node.parentElement)?.closest('.diff-text');
}

function rendered(line: string) {
  // ReviewDiff gives an empty source line a single selectable space.
  return line || ' ';
}

/** The selection may start or end halfway through a token. Use its real
 * rows to address the whole lines the reviewer can comment on. Label text
 * may be clipped or contain punctuation and never supplies coordinates. */
export function selectionComment(
  pane: Element, view: Element, range: Range, chunks: ReviewChunk[],
): CommentOffer | undefined {
  const receiver = panes.get(pane);
  if (!receiver || pane.hasAttribute('data-review-truncated') || !chunks.length) return;
  const start = chunk(range.startContainer);
  const end = chunk(range.endContainer);
  const hunk = start?.closest('.diff-hunk');
  if (!start || !end || !hunk || hunk !== end.closest('.diff-hunk') || !view.contains(hunk)) return;
  const path = view.getAttribute('data-review-new-path') ?? view.getAttribute('data-review-old-path');
  if (!validTabPath(path) || path !== pane.getAttribute('data-review-path')) return;

  // A browser may include column zero of an adjacent line. Keep blank
  // interior lines, and never infer an anchor from a marker or a split copy.
  let first = 0;
  let last = chunks.length - 1;
  while (first < last && !chunks[first]!.text) first++;
  while (last > first && !chunks[last]!.text) last--;
  const row = chunks[first]!.element;
  const side = row.hasAttribute('data-review-new-line') ? 'new' : 'old';
  const coordinate = 'data-review-' + side + '-line';
  const sidePath = view.getAttribute('data-review-' + side + '-path');
  if (!validTabPath(sidePath)) return;
  const from = side + ':' + row.getAttribute(coordinate);
  const to = side + ':' + chunks[last]!.element.getAttribute(coordinate);
  const anchor = receiver.select(from, to);
  if (!anchor || anchor === 'limit' || anchor.snippetOnly || anchor.hunkIndex === undefined ||
      anchor.line < 1 || anchor.line > 100_000_000 || /[\r\u0000]/.test(anchor.text) ||
      anchor.path !== path || (side === 'old' ? anchor.oldPath ?? anchor.path : anchor.path) !== sidePath ||
      (anchor.endLine ?? anchor.line) - anchor.line !== last - first) return;

  const lines = anchor.text.split('\n');
  if ((first === 0 && start.textContent !== rendered(lines[0]!)) ||
      (last === chunks.length - 1 && end.textContent !== rendered(lines.at(-1)!))) return;
  for (let i = first; i <= last; i++) {
    const { element, text } = chunks[i]!;
    const line = lines[i - first]!;
    const number = anchor.line + i - first;
    if (!element.matches('.diff-text') || element.getAttribute(coordinate) !== String(number) ||
        element.closest('[data-review-anchor]')?.getAttribute('data-review-anchor') !== side + ':' + number) return;
    if (!line && text === ' ') continue;
    const matches = first === last ? line.includes(text)
      : i === first ? line.endsWith(text)
      : i === last ? line.startsWith(text) : line === text;
    if (!matches) return;
  }
  return { pane, owner: receiver.owner, anchor };
}

export function liveCommentOffer(offer: CommentOffer | undefined) {
  return !!offer && offer.pane.isConnected && !offer.pane.closest('[hidden], [inert], [aria-hidden="true"]') &&
    panes.get(offer.pane)?.owner === offer.owner;
}

export function activateCommentOffer(before?: CommentOffer, current?: CommentOffer) {
  if (!before || !current || before.pane !== current.pane || before.owner !== current.owner ||
      before.anchor.key !== current.anchor.key || before.anchor.endLine !== current.anchor.endLine ||
      before.anchor.text !== current.anchor.text || !liveCommentOffer(current)) return false;
  return panes.get(current.pane)?.open(current.anchor) ?? false;
}
