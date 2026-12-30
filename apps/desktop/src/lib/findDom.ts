// Measure the rendered transcript without changing its nodes or selection.
// Unchanged text nodes reuse their original offsets as replies stream in.
// Query-specific offsets are separate from the open search's text index.
import { findSnippet } from './find';
import { markdownWhitespace } from './markdownFind';
import { findAnchor, findHitPosition, type FindAnchor } from './findAnchor';
import { sessionChipText } from './sessionChip';
import { indexLiteralText, prepareLiteralQuery } from './textSearch';

export interface FindOverlayRect {
  left: number;
  top: number;
  width: number;
  height: number;
  /** Zero-based match ordinal (a match may span several line rects). */
  index: number;
}

export interface FindPreview {
  index: number;
  source: 'Prompt' | 'Reply' | 'Tool' | 'Message';
  prompt?: string;
  before: string;
  match: string;
  after: string;
}

/** Local to the current transcript, so a replacement node cannot
 * inherit the prior selection just because it has the same ordinal. */
export interface FindPoint { node: Text; offset: number }

export interface TranscriptFindScan {
  anchor?: FindAnchor;
  point?: FindPoint;
  /** End of the same active rendered run, only while Find is open. */
  end?: FindPoint;
  total: number;
  /** Only set when a requested message has a visible matching text run. */
  targetIndex?: number;
  rects: FindOverlayRect[];
  previews: FindPreview[];
  /** Only while the same opt-in scan is active. Does not measure or reveal matches. */
  previewPage?: (first: number) => FindPreview[];
}

export const FIND_PREVIEW_LIMIT = 7;
export const FIND_HIGHLIGHT_LIMIT = 512;

const SKIP_SELECTOR =
  'button, input, textarea, select, script, style, [hidden], [aria-hidden="true"], .sr-only, .find-overlay, ' +
  // A code fence adds a language badge even for an unlabelled block (TEXT).
  // Leave the actual first code line, live raw text and UI mockup caption intact.
  '.md-code[data-lang]:not(.md-ui) > .md-code-head > .md-code-lang';

const REPLY_LINK = 'button.md-reply-link:is([data-reply-link], [data-reply-folder])';
const replyLinks = new WeakMap<HTMLButtonElement, {
  body: HTMLElement; feed: Element; parent: Element | null; caption: string;
}>();

// The Markdown renderer deliberately uses buttons to route links through
// the desktop review flow. Only register the displayed prose, never the URL,
// tooltip, image description or accessible name.
export function bindFindReplyLinks(body: HTMLElement) {
  const feed = body.closest('.turn-feed');
  if (!feed) return;
  const buttons = body.querySelectorAll<HTMLButtonElement>(REPLY_LINK);
  if (!buttons.length) return;
  for (const button of buttons) {
    replyLinks.set(button, { body, feed, parent: button.parentElement, caption: button.textContent ?? '' });
  }
  return () => { for (const button of buttons) replyLinks.delete(button); };
}

function replyCaption(button: HTMLButtonElement): boolean {
  const label = replyLinks.get(button);
  return !!label && button.isConnected && button.matches(REPLY_LINK) &&
    button.parentElement === label.parent && button.closest('.md-body') === label.body &&
    label.body.closest('.turn-feed') === label.feed && button.textContent === label.caption &&
    !button.closest(':disabled, [hidden], [inert], [aria-hidden="true"], [aria-disabled="true"], .sr-only, [data-md-mermaid]') &&
    !button.querySelector('[inert]') && displayed(button) &&
    Array.from(button.querySelectorAll<HTMLElement>('[style]')).every(displayed);
}

function sourceFor(node: Text): FindPreview['source'] {
  const parent = node.parentElement;
  if (parent?.closest('.turn-bubble')) return 'Prompt';
  if (parent?.closest('.tool-row, .tool-card, .tool-timeline, .tool-result')) return 'Tool';
  return parent?.closest('.turn-feed') ? 'Reply' : 'Message';
}

// Consecutive inline fragments belong to the same displayed phrase. Never
// synthesize matches across paragraphs, hidden regions or action controls.
const INLINE = new Set([
  'A', 'ABBR', 'B', 'BDI', 'BDO', 'CITE', 'CODE', 'DEL', 'EM', 'I', 'INS', 'KBD', 'MARK',
  'Q', 'S', 'SAMP', 'SMALL', 'SPAN', 'STRONG', 'SUB', 'SUP', 'TIME', 'U', 'VAR', 'WBR',
]);

interface Piece { node: Text; from: number }
type Matches = { pieces: Piece[]; text: string; offsets: number[]; first: number; chip?: HTMLButtonElement };
type Index = { root: HTMLElement; blocks: Matches[]; total: number };

function walkRuns(root: HTMLElement, visit: (pieces: Piece[], text: string, chip?: HTMLButtonElement) => void) {
  let pieces: Piece[] = [];
  let text = '';
  const flush = () => {
    if (!pieces.length) return;
    visit(pieces, text);
    pieces = [];
    text = '';
  };
  // A null entry ends a block. Walk iteratively even for deeply nested HTML.
  const stack: (Node | null)[] = [root];
  while (stack.length) {
    const node = stack.pop();
    if (!node) {
      flush();
      continue;
    }
    if (node.nodeType === Node.TEXT_NODE) {
      const part = node as Text;
      if (!part.length) continue;
      pieces.push({ node: part, from: text.length });
      text += part.data;
      continue;
    }
    if (node.nodeType !== Node.ELEMENT_NODE) continue;
    const element = node as HTMLElement;
    if (element !== root) {
      const caption = element instanceof HTMLButtonElement && replyCaption(element);
      if ((!caption && element.matches(SKIP_SELECTOR)) ||
          element.style?.display === 'none' || element.style?.visibility === 'hidden') {
        flush();
        // One renderer-owned text run. Never descend into controls or
        // join a title to the prose on either side of the token.
        if (element instanceof HTMLButtonElement) {
          const label = sessionChipText(element);
          if (label) visit([{ node: label, from: 0 }], label.data, element);
        }
        continue;
      }
      if (!caption && !INLINE.has(element.tagName)) {
        flush();
        stack.push(null);
      }
      if (element.tagName === 'DETAILS' && !element.hasAttribute('open')) {
        const summary = element.querySelector(':scope > summary');
        if (summary) stack.push(summary);
        continue;
      }
    }
    for (let child = element.lastChild; child; child = child.previousSibling) stack.push(child);
  }
  flush();
}

function displayed(element: HTMLElement) {
  if (element.checkVisibility) return element.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true });
  for (let el: HTMLElement | null = element; el; el = el.parentElement) {
    const style = getComputedStyle(el);
    if (style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') return false;
  }
  return true;
}

// Only measure chips matching this query. A transcript can be offscreen
// and still searchable, but a concealed or clipped title must not surface.
function visibleTitle(node: Text) {
  const span = node.parentElement!;
  if (!displayed(span)) return false;
  const box = span.getBoundingClientRect();
  if (!box.width || !box.height) return false;
  const range = node.ownerDocument.createRange();
  range.selectNodeContents(node);
  const text = range.getBoundingClientRect?.();
  return !!text && text.width > 0 && text.height > 0 && text.left >= box.left && text.right <= box.right &&
    text.top >= box.top && text.bottom <= box.bottom;
}

function pieceAt(pieces: Piece[], offset: number): Piece {
  let lo = 0;
  let hi = pieces.length;
  while (lo + 1 < hi) {
    const mid = (lo + hi) >>> 1;
    if (pieces[mid]!.from <= offset) lo = mid;
    else hi = mid;
  }
  return pieces[lo]!;
}

function selectMatch(range: Range, { offsets, pieces, first }: Matches, index: number) {
  const offset = (index - first) * 2;
  const start = offsets[offset]!;
  const end = offsets[offset + 1]!;
  const left = pieceAt(pieces, start);
  const right = pieceAt(pieces, end - 1);
  range.setStart(left.node, start - left.from);
  range.setEnd(right.node, end - right.from);
  return { node: left.node, last: right.node };
}

function ordinalAt(blocks: Matches[], point: FindPoint): number | undefined {
  for (const block of blocks) {
    const piece = block.pieces.find((item) => item.node === point.node);
    if (!piece) continue;
    const start = piece.from + point.offset;
    let low = 0;
    let high = block.offsets.length / 2;
    while (low < high) {
      const mid = (low + high) >>> 1;
      const offset = block.offsets[mid * 2]!;
      if (offset === start) return block.first + mid;
      if (offset < start) low = mid + 1;
      else high = mid;
    }
    return;
  }
}

function blockAt(blocks: Matches[], index: number) {
  let low = 0;
  let high = blocks.length;
  while (low + 1 < high) {
    const mid = (low + high) >>> 1;
    if (blocks[mid]!.first <= index) low = mid;
    else high = mid;
  }
  return blocks[low]!;
}

// Only use a plain prompt beside the saved reply it introduced. Never
// search back through other turns or extract text from a tool or control.
function precedingPrompt(root: HTMLElement, hit: Text): string | undefined {
  const reply = hit.parentElement?.closest<HTMLElement>('.turn-feed > .md-body');
  const feed = reply?.parentElement;
  const response = feed?.parentElement;
  const turn = response?.parentElement;
  if (!reply?.dataset.findMessageId || !feed?.matches('[data-quote-role="assistant"]') ||
      feed.dataset.quoteMessageId !== reply.dataset.findMessageId || !response?.matches('.turn-response') ||
      !turn?.matches('.turns > article.turn[data-prompt-turn]:not(.is-streaming)') ||
      turn.parentElement?.parentElement !== root || !turn.isConnected) return;
  const row = response.previousElementSibling;
  const bubble = row?.firstElementChild as HTMLElement | null;
  const prompt = bubble?.firstElementChild as HTMLElement | null;
  if (!row?.matches('.turn-request-row') || !bubble?.matches('.turn-bubble[data-quote-role="user"]') ||
      !bubble.dataset.quoteMessageId || turn.dataset.turnId !== 'turn-' + bubble.dataset.quoteMessageId ||
      bubble.childElementCount !== 1 || !prompt?.matches('.turn-bubble-text:not(.is-folded, .has-quoted-preview)') ||
      prompt.dataset.findMessageId !== bubble.dataset.quoteMessageId) return;

  // Foldable prompts have one measuring div. A single, short line also
  // excludes raw attachment blocks, quoted context, links and hidden chips.
  const body = prompt.firstChild instanceof HTMLDivElement ? prompt.firstChild : prompt;
  const text = body.firstChild;
  if (prompt.childNodes.length !== 1 || body.childNodes.length !== 1 || !(text instanceof Text) ||
      text.length > 512 || /[\r\n\u2028\u2029]/u.test(text.data) ||
      body.closest('[hidden], [inert], [aria-hidden="true"], [data-quote-ignore], .sr-only, details:not([open])') ||
      !displayed(body)) return;
  // Find temporarily opens folded text. Don't show a normally folded
  // prompt that wrapped past the reader's twelve-line limit.
  if (body !== prompt) {
    const line = Number.parseFloat(getComputedStyle(body).lineHeight);
    if (line > 0 && body.offsetHeight > 12 * line + 1) return;
  }
  const value = text.data.trim().replace(/\s+/gu, ' ');
  const label = findSnippet(value, 0, value.length).match;
  return !label || label === '…' ? undefined : label;
}

function previewPage({ root, blocks, total }: Index, first: number) {
  if (!Number.isSafeInteger(first) || first < 0 || first >= total) return [];
  const rows: FindPreview[] = [];
  const replies = new Map<string, { row: FindPreview; node: Text }[]>();
  for (let index = first; index < Math.min(total, first + FIND_PREVIEW_LIMIT); index++) {
    const { pieces, offsets, text, first: base, chip } = blockAt(blocks, index);
    if (chip && sessionChipText(chip) !== pieces[0]!.node) return [];
    const offset = (index - base) * 2;
    const start = offsets[offset]!;
    const node = pieceAt(pieces, start).node;
    const source = sourceFor(node);
    const row: FindPreview = { index, source, ...findSnippet(text, start, offsets[offset + 1]!) };
    rows.push(row);
    if (source === 'Reply') {
      const key = JSON.stringify([row.before, row.match, row.after]);
      const group = replies.get(key) ?? [];
      group.push({ row, node });
      replies.set(key, group);
    }
  }
  // Stay within the displayed page. A unique excerpt or a repeated
  // prompt already reads as clearly without another label.
  for (const group of replies.values()) {
    if (group.length < 2) continue;
    const labels = group.map(({ node }) => precedingPrompt(root, node));
    if (new Set(labels.filter(Boolean)).size < 2) continue;
    group.forEach(({ row }, i) => { if (labels[i]) row.prompt = labels[i]; });
  }
  return rows;
}

function revealMatch(port: HTMLElement, box: DOMRect, range: Range, zoom: number) {
  // Inline emphasis can put the same match in several pieces.
  const pieces = range.getClientRects?.();
  if (!pieces) return;
  let left = Infinity;
  let right = -Infinity;
  for (let i = 0; i < pieces.length && i < 24; i++) {
    const piece = pieces[i]!;
    if (piece.width <= 0.5 || piece.height <= 0.5) continue;
    left = Math.min(left, piece.left);
    right = Math.max(right, piece.right);
  }
  if (left < box.left || right > box.right) {
    const margin = Math.max(0, (box.width - (right - left)) / 2);
    port.scrollLeft += (left - box.left - margin) / zoom;
  }
}

/** The width ratio uses rounded CSS pixels. A small error there can move
 * a distant match by an entire line and re-center it on every scroll. */
export function findScale(scroller: HTMLElement, bounds: DOMRect) {
  const width = scroller.offsetWidth || scroller.clientWidth;
  const scale = scroller.currentCSSZoom ||
    Number(scroller.ownerDocument.documentElement.style.getPropertyValue('--ui-zoom')) ||
    (width && bounds.width / width);
  return Number.isFinite(scale) && scale > 0.1 ? scale : 1;
}

interface PreparedRun {
  rendered: string;
  index: ReturnType<typeof indexLiteralText>;
}

interface SearchScope {
  current?: { root: HTMLElement; accents: boolean; runs: WeakMap<Text, PreparedRun> };
}

const MAX_PREPARED_RUNS = 4096;
const MAX_PREPARED_BYTES = 8 * 1024 * 1024;

/** One open search. Each query still visits live, visible nodes and owns
 * its own offsets. Only the normalized spelling of unchanged runs survives. */
export function createTranscriptSearch() {
  const scope: SearchScope = {};
  return (query: string) => transcriptScanner(query, scope);
}

export function createTranscriptScanner(query: string) {
  return transcriptScanner(query);
}

function transcriptScanner(query: string, scope?: SearchScope) {
  const needle = query.trim();
  const { accents, needle: folded, find } = prepareLiteralQuery(needle);
  const phrase = /[\t\n\r\f ]/.test(needle);
  const cache = new WeakMap<Text, { text: string; rendered: string; offsets: number[] }>();
  let index: Index | undefined;
  let scanId = 0;
  let revealed: { port: HTMLElement; ordinal: number } | undefined;

  function collect(root: HTMLElement): Index {
    const blocks: Matches[] = [];
    const prior = scope?.current;
    const previous = prior?.root === root && prior.accents === accents ? prior.runs : undefined;
    const next = scope ? new WeakMap<Text, PreparedRun>() : undefined;
    let remaining = MAX_PREPARED_RUNS;
    let bytes = MAX_PREPARED_BYTES;
    let total = 0;
    walkRuns(root, (pieces, text, chip) => {
      const first = pieces[0]!.node;
      // Keep the original run for DOM ranges and preview offsets. A soft
      // line break can display as a space without changing the source node.
      const collapsed = phrase && !chip ? markdownWhitespace(text, pieces, true) : undefined;
      const rendered = collapsed?.text ?? text;
      let cached = cache.get(first);
      let prepared = chip ? undefined : previous?.get(first);
      if (prepared?.rendered !== rendered) prepared = undefined;
      if (!cached || cached.text !== text || cached.rendered !== rendered) {
        const offsets: number[] = [];
        const add = (start: number, end: number) => {
          offsets.push(collapsed?.source(start) ?? start, collapsed?.source(end) ?? end);
        };
        // ASCII already has a fast direct search. Don't retain chip labels
        // or text outside this search's budget just to avoid lowercasing.
        if (!prepared && next && !chip && remaining > 0 && rendered.length * 4 <= bytes &&
            /[^\x00-\x7f]/.test(rendered)) {
          prepared = { rendered, index: indexLiteralText(rendered, accents) };
        }
        if (prepared) prepared.index.scanFolded(folded, add);
        else find(rendered, add);
        cached = { text, rendered, offsets };
        cache.set(first, cached);
      }
      if (next && prepared && remaining > 0) {
        const cost = rendered.length * 2 + prepared.index.bytes;
        if (cost <= bytes) {
          bytes -= cost;
          remaining--;
          next.set(first, prepared);
        }
      }
      if (!cached.offsets.length || (chip && !visibleTitle(first))) return;
      blocks.push({ pieces, text, offsets: cached.offsets, first: total, chip });
      total += cached.offsets.length / 2;
    });
    // Rebuild the weak table on every visit. Removed or hidden nodes no
    // longer contribute, even if another part of the UI keeps them mounted.
    if (scope && next) scope.current = { root, accents, runs: next };
    return { root, blocks, total };
  }

  // Only reuse the projection when the caller has checked for DOM mutations.
  // Re-measure the active window so nested scrolling, line wrapping and zoom
  // remain accurate without retaining stale client rectangles.
  return (
    content: HTMLElement, scroller: HTMLElement, current: number, preview: boolean,
    mode: 'refresh' | 'navigate' = 'refresh',
    targetMessage?: string,
    position?: { anchor: boolean; previous?: FindPoint },
  ): TranscriptFindScan => {
    const currentScan = ++scanId;
    const results: TranscriptFindScan = { total: 0, rects: [], previews: [] };
    if (!needle) {
      if (scope) scope.current = undefined;
      return results;
    }
    if (mode !== 'navigate' || index?.root !== content) index = collect(content);
    const { blocks, total } = index;
    results.total = total;
    if (!results.total) {
      revealed = undefined;
      return results;
    }

    // A broad search can have hundreds of thousands of matches. The total and
    // navigation stay exact while layout and preview work follow a small window.
    if (targetMessage) {
      const target = blocks.find(({ pieces }) =>
        pieces[0]?.node.parentElement?.closest<HTMLElement>('[data-find-message-id]')?.dataset.findMessageId === targetMessage);
      if (!target) return results;
      results.targetIndex = target.first;
    }
    const bounds = scroller.getBoundingClientRect();
    const zoom = findScale(scroller, bounds);
    const range = document.createRange();
    const clips = new Map<HTMLElement, DOMRect | null>();
    function clip(block: Matches) {
      const port = block.pieces[0]!.node.parentElement?.closest<HTMLElement>('.md-body table, .md-body pre');
      if (!port) return;
      if (!clips.has(port)) {
        const width = port.clientWidth;
        clips.set(port, width && port.scrollWidth > width + 1 ? port.getBoundingClientRect() : null);
      }
      const box = clips.get(port);
      if (box?.width) return { port, box };
    }
    if (position?.anchor && !targetMessage && mode === 'refresh' &&
        bounds.height > 0 && bounds.width > 0 && typeof range.getClientRects === 'function') {
      const sibling = scroller.previousElementSibling;
      const bar = sibling?.matches('.find-bar') ? sibling.getBoundingClientRect() : undefined;
      const preferred = position.previous && ordinalAt(blocks, position.previous);
      results.anchor = findAnchor(total, (ordinal) => {
        const block = blockAt(blocks, ordinal);
        selectMatch(range, block, ordinal);
        return findHitPosition(range.getClientRects(), bounds, clip(block)?.box, bar);
      }, preferred);
    }
    const active = results.targetIndex ?? results.anchor?.index ?? Math.max(0, Math.min(current, total - 1));
    const first = (limit: number) => Math.max(0,
      Math.min(total - limit, active - Math.floor(limit / 2)));
    const markFrom = first(FIND_HIGHLIGHT_LIMIT);
    if (preview) {
      results.previews = previewPage(index, first(FIND_PREVIEW_LIMIT));
      if (total > FIND_PREVIEW_LIMIT) {
        results.previewPage = (from) => currentScan === scanId && index ? previewPage(index, from) : [];
      }
    }
    // Pan before measuring any highlights, so earlier hits in the same
    // table use the final coordinates. Passive rescans (including a reader
    // panning away) only clip to the current scrollport.
    const target = blockAt(blocks, active);
    const nested = clip(target);
    if (nested && !results.anchor?.visible &&
        (targetMessage || nested.port !== revealed?.port || active !== revealed.ordinal)) {
      selectMatch(range, target, active);
      revealMatch(nested.port, nested.box, range, zoom);
    }
    revealed = nested && { port: nested.port, ordinal: active };
    for (const block of blocks) {
      const { offsets, first: base } = block;
      if (base >= markFrom + FIND_HIGHLIGHT_LIMIT) break;
      const through = Math.min(base + offsets.length / 2, markFrom + FIND_HIGHLIGHT_LIMIT);
      if (through <= markFrom) continue;
      const box = clip(block)?.box;
      for (let index = Math.max(markFrom, base); index < through; index++) {
        const { node, last } = selectMatch(range, block, index);
        if (position && index === active) {
          results.point = { node, offset: range.startOffset };
          results.end = { node: last, offset: range.endOffset };
        }
        const boxes = range.getClientRects?.();
        if (!boxes) continue;
        const limit = index === active ? 24 : 4;
        for (let i = 0; i < boxes.length && i < limit; i++) {
          const rect = boxes[i]!;
          const left = box ? Math.max(rect.left, box.left) : rect.left;
          const width = box ? Math.min(rect.right, box.right) - left : rect.width;
          if (width <= 0.5 || rect.height <= 0.5) continue;
          results.rects.push({
            left: (left - bounds.left) / zoom + scroller.scrollLeft,
            top: (rect.top - bounds.top) / zoom + scroller.scrollTop,
            width: width / zoom, height: rect.height / zoom, index,
          });
        }
      }
    }
    // A CSS-hidden block can still have text. Don't jump to another
    // message when the requested text has no visible rectangle.
    if (targetMessage && typeof range.getClientRects === 'function' && !results.rects.some((rect) => rect.index === active)) {
      delete results.targetIndex;
    }
    return results;
  };
}
