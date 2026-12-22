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
  if (!busy()) {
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
    if (signal.aborted || busy()) return;
    cancel();
    repaint();
  }
  doc.addEventListener('selectionchange', check, { signal });
  // Allow Tab to complete a transfer between controls in the same block.
  root.addEventListener('focusout', () => {
    window.clearTimeout(timer);
    timer = window.setTimeout(check, 0);
  }, { signal });
  return cancel;
}
