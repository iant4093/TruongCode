import { bundledLanguage } from './highlight';
import { syntaxPointer } from './syntaxPointer';

// The ordinary source viewer caps syntax at 96 Ki UTF-16 units, 2,000
// lines and 2,000 units per line. Share that staged allowance across a
// Markdown view, including segments separated by diagrams, with a small
// independent reserve for ordinary snippets that follow a large example.
const MAX_CODE = 96 * 1024;
const MAX_LINES = 2_000;
const MAX_LINE = 2_000;

export function markdownSyntaxBudget() {
  let remaining = MAX_CODE;
  let rows = MAX_LINES;
  let blocks = 128;
  // Small snippets keep full, synchronous Shiki styling. A view with many
  // snippets must not build an unbounded number of token nodes in one pass.
  let inline = 4 * 1024;
  let inlineRows = 96;
  let inlineBlocks = 16;

  return (code: string): 'plain' | 'inline' | string[] => {
    if ((!blocks && !inlineBlocks) || !code || code.length > Math.max(remaining, inline)) return 'plain';
    const lines = code.split('\n', Math.max(rows, inlineRows) + 1);

    if (inlineBlocks && code.length <= inline && lines.length <= inlineRows &&
        lines.every((line) => line.length <= 500)) {
      inline -= code.length;
      inlineRows -= lines.length;
      inlineBlocks--;
      return 'inline';
    }

    if (!blocks || code.length > remaining || lines.length > rows ||
        lines.some((line) => line.length > MAX_LINE)) return 'plain';
    remaining -= code.length;
    rows -= lines.length;
    blocks--;

    // Split on whole lines only. Each group is a small unit of grammar
    // work and a stable text node, independent of colors and scrolling.
    const pages: string[] = [];
    let start = 0;
    let size = 0;
    for (let i = 0; i < lines.length; i++) {
      if (i > start && (i - start >= 16 || size + lines[i].length > 2_048)) {
        pages.push(lines.slice(start, i).join('\n'));
        start = i;
        size = 0;
      }
      size += lines[i].length + 1;
    }
    pages.push(lines.slice(start).join('\n'));
    return pages;
  };
}

// Observe the code, not the enclosing reply. A long answer can have
// several screens of text before its first fence. Share one observer across
// the entire feed and retain no code or detached targets after cleanup.
function syntaxObserver(root: Element | Document) {
  const targets = new Map<Element, () => void>();
  const observer = new IntersectionObserver((entries) => {
    for (const entry of entries) {
      if (entry.isIntersecting && entry.target.isConnected) targets.get(entry.target)?.();
    }
  }, { root: root instanceof Document ? null : root, rootMargin: '400px 0px' });
  if (typeof observer.unobserve !== 'function' || typeof observer.disconnect !== 'function') {
    throw new Error('Incomplete IntersectionObserver');
  }
  return { observer, targets };
}
const observers = new WeakMap<Node, ReturnType<typeof syntaxObserver>>();

/** Each language is activated once per reply, within the small inline
 * budget. A WebView without a working observer keeps eager highlighting. */
export function observeReplySyntax(
  root: HTMLElement, fences: ReadonlyMap<number, string>, start: (languages: string[]) => void,
) {
  const viewport = root.closest('.workbench-scroll') ?? root.ownerDocument;
  const pending = new Set(fences.values());
  const observed: Element[] = [];
  function clear() {
    const group = observers.get(viewport);
    if (!group) return;
    for (const target of observed) {
      group.observer.unobserve(target);
      group.targets.delete(target);
    }
    if (!group.targets.size) {
      group.observer.disconnect();
      observers.delete(viewport);
    }
  }
  try {
    let group = observers.get(viewport);
    if (!group) {
      group = syntaxObserver(viewport);
      observers.set(viewport, group);
    }
    // Ordinals count only bundled languages, just like the renderer. An
    // oversized fence sharing a language must never activate a later snippet.
    let index = 0;
    for (const card of root.querySelectorAll<HTMLElement>('.md-code[data-lang]')) {
      const language = bundledLanguage(card.dataset.lang ?? '');
      if (!language || fences.get(index++) !== language) continue;
      const pre = card.querySelector('pre.md-code-plain');
      if (!pre) continue;
      observed.push(pre);
      group.targets.set(pre, () => {
        if (pending.delete(language)) start([language]);
      });
      group.observer.observe(pre);
      if (observed.length === fences.size) break;
    }
    if (observed.length) return clear;
  } catch {
    // Some embedded WebViews expose an incomplete observer implementation.
  }
  clear();
  start([...pending]);
}

/** Updating the HTML of one small snippet would also replace neighboring
 * controls or selected code. Coalesce delayed color changes until the user
 * finishes selecting or moves focus outside this Markdown view. */
export function whenMarkdownIdle(root: HTMLElement, repaint: () => void) {
  const doc = root.ownerDocument;
  const busy = () => {
    if (root.contains(doc.activeElement)) return true;
    const selection = doc.getSelection();
    return !!selection?.rangeCount && !selection.isCollapsed && selection.getRangeAt(0).intersectsNode(root);
  };
  const pressed = syntaxPointer(root);
  if (!pressed && !busy()) {
    repaint();
    return;
  }
  const listener = new AbortController();
  const { signal } = listener;
  let timer: number | undefined;
  function cancel() {
    window.clearTimeout(timer);
    listener.abort();
  }
  function check() {
    if (signal.aborted) return;
    const pointer = syntaxPointer(root);
    if (pointer) {
      pointer.addEventListener('abort', check, { once: true, signal });
      return;
    }
    if (busy()) return;
    cancel();
    repaint();
  }
  pressed?.addEventListener('abort', check, { once: true, signal });
  doc.addEventListener('selectionchange', check, { signal });
  // Allow Tab to complete a transfer between controls in the same block.
  root.addEventListener('focusout', () => {
    window.clearTimeout(timer);
    timer = window.setTimeout(check, 0);
  }, { signal });
  return cancel;
}
