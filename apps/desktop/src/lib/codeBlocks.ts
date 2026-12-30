/** Use the original leading whitespace as the first line's indent. A tab
 * is measured from the start of a line, so isolate mixed tabs and spaces
 * from the negative text indent used to align continuation lines. Bound
 * deep leading whitespace by the same amount as the continuation indent. */
function indentLine(line: HTMLElement, prefix: string, plain?: string) {
  let columns = 0;
  for (const char of prefix) columns += char === '\t' ? 8 - columns % 8 : 1;
  const lead = document.createElement('span');
  lead.className = 'md-code-lead';
  if (plain !== undefined) {
    lead.textContent = prefix;
    line.append(lead, plain.slice(prefix.length));
  } else {
    const source = document.createTreeWalker(line, NodeFilter.SHOW_TEXT);
    let rest = prefix.length;
    for (let node = source.nextNode(); node; node = source.nextNode()) {
      const length = (node as Text).length;
      if (length < rest) {
        rest -= length;
        continue;
      }
      const range = document.createRange();
      range.setStart(line, 0);
      range.setEnd(node, rest);
      lead.append(range.extractContents());
      line.prepend(lead);
      break;
    }
  }
  line.classList.add('md-code-indent');
  line.style.setProperty('--code-indent', columns + 'ch');
}

const prepared = new WeakSet<HTMLElement>();

/** Shiki has one span per line. Plain fences and lazy syntax pages start
 * with just one text node. Group only indented lines, once before first
 * paint, leaving the real newline characters between them. Never split
 * nodes on Wrap, resize, Find, theme updates or virtual page exposure. */
function prepareIndents(code: HTMLElement, budget: { rows: number; chars: number }) {
  if (prepared.has(code)) return;
  prepared.add(code);
  const pages = code.querySelectorAll<HTMLElement>(':scope > .md-code-page');
  for (const page of pages.length ? pages : [code]) {
    if (budget.rows <= 0) return;
    const node = page.firstChild;
    if (!(node instanceof Text) || node !== page.lastChild || node.length > budget.chars) continue;
    budget.chars -= node.length;
    const source = node.data;
    const group = document.createDocumentFragment();
    let from = 0;
    for (const match of source.matchAll(/^([ \t]+)[^ \t\n][^\n]*/gm)) {
      if (match.index > from) group.append(source.slice(from, match.index));
      const line = document.createElement('span');
      indentLine(line, match[1], match[0]);
      group.append(line);
      from = match.index + match[0].length;
      if (--budget.rows === 0) break;
    }
    if (from) {
      if (from < source.length) group.append(source.slice(from));
      page.replaceChildren(group);
    }
  }
  for (const line of code.querySelectorAll<HTMLElement>(':scope > .line')) {
    if (budget.rows <= 0) return;
    const text = line.textContent ?? '';
    if (text.includes('\n')) continue;
    const prefix = /^([ \t]+)[^ \t]/.exec(text)?.[1];
    if (!prefix) continue;
    indentLine(line, prefix);
    budget.rows--;
  }
}

interface Block {
  card: HTMLElement;
  pre: HTMLPreElement;
  code: HTMLElement;
  button: HTMLButtonElement | null;
  budget: { rows: number; chars: number };
  wrapped: () => boolean;
  width: number;
  natural: number;
  zoom: string;
  overflows: boolean;
}

function clipped({ code, pre }: Block) {
  return code.getBoundingClientRect().right > pre.getBoundingClientRect().right + 0.5;
}

function apply(block: Block, fade?: boolean) {
  const { button, card, pre, overflows } = block;
  const wrap = block.wrapped();
  card.toggleAttribute('data-code-wrapped', wrap);
  if (button) {
    // Most replies already have exactly this hidden Wrap control. Even
    // writing the same text can invalidate layout for the next reply.
    if (button.hidden === overflows) button.hidden = !overflows;
    if (button.getAttribute('aria-pressed') !== String(wrap)) button.setAttribute('aria-pressed', String(wrap));
    const label = wrap ? 'Unwrap' : 'Wrap';
    if (button.textContent !== label) button.textContent = label;
  }
  if (overflows && !wrap) {
    if (pre.tabIndex !== 0) pre.tabIndex = 0;
    if (!pre.hasAttribute('aria-keyshortcuts')) pre.setAttribute('aria-keyshortcuts', 'ArrowLeft ArrowRight');
    card.toggleAttribute('data-code-fade', fade ?? clipped(block));
  } else {
    if (pre === pre.ownerDocument.activeElement) {
      if (pre.tabIndex !== -1) pre.tabIndex = -1;
    } else pre.removeAttribute('tabindex');
    pre.removeAttribute('aria-keyshortcuts');
    card.removeAttribute('data-code-fade');
  }
}

/** A chat can mount many separate Markdown roots in the same commit.
 * Prepare every indent before the first layout read. Then measure all
 * changing widths, unwrap together, read natural sizes and apply together. */
function measure(blocks: Iterable<Block>, force = false) {
  const changed: { block: Block; right: number; fade: boolean; reuse: boolean }[] = [];
  for (const block of blocks) {
    const { width, right } = block.pre.getBoundingClientRect();
    // Wrapping can change height, but cannot change the underlying line
    // lengths. A new font is an exception even if the viewport is unchanged.
    const zoom = block.pre.ownerDocument.documentElement.style.getPropertyValue('--ui-zoom');
    if (!force && width === block.width && block.zoom === zoom) continue;
    // An animated dock can change width on every frame. Temporarily
    // unwrapping inside a ResizeObserver callback also changes height and
    // invalidates the enclosing transcript observer. At the same zoom the
    // natural line width remains valid until text or fonts change.
    const reuse = !force && block.natural > 0 && block.zoom === zoom &&
      block.card.hasAttribute('data-code-wrapped');
    block.width = width;
    block.zoom = zoom;
    changed.push({ block, right, fade: false, reuse });
  }
  for (const { block, reuse } of changed) {
    if (!reuse) block.card.removeAttribute('data-code-wrapped');
  }
  for (const item of changed) {
    const { block } = item;
    // Compare both boxes in the same fractional coordinate system. At
    // 120% WebKit can report scrollWidth > clientWidth even on empty lines.
    if (!item.reuse) {
      const content = block.code.getBoundingClientRect();
      block.natural = content.width;
      item.fade = content.right > item.right + 0.5;
    }
    block.overflows = block.width > 0 && block.natural > block.width;
  }
  for (const { block, fade } of changed) apply(block, fade);
}

const pending = new Set<Block>();
function schedule(blocks: Iterable<Block>) {
  const queued = pending.size > 0;
  for (const block of blocks) pending.add(block);
  if (queued || !pending.size) return;
  queueMicrotask(() => {
    const batch = [...pending];
    pending.clear();
    for (const block of batch) prepareIndents(block.code, block.budget);
    measure(batch, true);
  });
}

interface CodeLayout {
  blocks: Map<Element, Block>;
  observer?: ResizeObserver;
  stop: () => void;
}
const layouts = new WeakMap<Document, CodeLayout>();

/** One resize callback per document so resizing a dock also batches
 * across replies. Retire all listeners with the final Markdown root. */
function layoutFor(doc: Document): CodeLayout {
  const active = layouts.get(doc);
  if (active) return active;
  const blocks = new Map<Element, Block>();
  const controller = new AbortController();
  const { signal } = controller;
  const observer = typeof ResizeObserver === 'undefined' ? undefined : new ResizeObserver(entries => {
    const changed = entries?.map(entry => blocks.get(entry.target)).filter(block => !!block);
    measure(changed ?? blocks.values());
  });
  if (!observer) doc.defaultView?.addEventListener('resize', () => measure(blocks.values()), { signal });
  const fonts = () => schedule(blocks.values());
  doc.fonts?.addEventListener('loadingdone', fonts, { signal });
  doc.fonts?.addEventListener('loadingerror', fonts, { signal });
  const layout = {
    blocks, observer,
    stop() {
      controller.abort();
      observer?.disconnect();
      layouts.delete(doc);
    },
  };
  layouts.set(doc, layout);
  return layout;
}

/** Measure the actual scrollport, including the effect of list/quote indents,
 * panel resizing and zoom. Never duplicate or rewrite the selectable source. */
export function observeCodeBlocks(root: HTMLElement, overrides: Map<number, boolean>) {
  const cards = root.querySelectorAll<HTMLElement>('.md-code');
  if (!cards.length) return;
  // File previews have their own block controls. The chat default belongs
  // only to the transcript and never changes the file editor's wrapping.
  const shell = root.closest('.transcript-content')?.closest('.workbench-shell');
  const wrapDefault = () => !!shell?.hasAttribute('data-wrap-code');
  const budget = { rows: 2_000, chars: 96 * 1024 };
  const blocks: Block[] = [];
  const controller = new AbortController();
  const { signal } = controller;
  for (const card of cards) {
    const pre = card.querySelector('pre');
    const code = pre?.querySelector('code');
    if (!pre || !code) continue;
    const index = blocks.length;
    const block: Block = {
      card, pre, code, budget, button: card.querySelector('[data-code-wrap]'),
      wrapped: () => overrides.get(index) ?? wrapDefault(),
      width: -1, natural: 0, zoom: '', overflows: false,
    };
    blocks.push(block);
    block.button?.addEventListener('click', () => {
      if (!block.overflows) return;
      const next = !block.wrapped();
      if (next === wrapDefault()) overrides.delete(index);
      else overrides.set(index, next);
      apply(block);
    }, { signal });
    // WebKit can ignore the first arrow on an overflow scroller. Only
    // handle a plain horizontal arrow on the focused, unwrapped code pane.
    pre.addEventListener('keydown', event => {
      if ((event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') || !event.cancelable || event.defaultPrevented ||
          event.ctrlKey || event.metaKey || event.altKey || event.shiftKey || event.isComposing || event.keyCode === 229 ||
          event.target !== pre || pre.ownerDocument.activeElement !== pre || !block.overflows || block.wrapped() ||
          pre.ownerDocument.getSelection()?.isCollapsed === false || pre.closest('[hidden],[inert]')) return;
      // Clamp explicitly. Fractional RTL boxes can report a one-pixel
      // movement past the right edge even when starting at zero.
      const extent = pre.scrollWidth - pre.clientWidth;
      if (extent <= 0) return;
      const rtl = getComputedStyle(pre).direction === 'rtl';
      const left = pre.scrollLeft;
      const right = event.key === 'ArrowRight';
      const next = right ? Math.min(rtl ? 0 : extent, left + 40) : Math.max(rtl ? -extent : 0, left - 40);
      if (right ? next <= left : next >= left) return;
      pre.scrollLeft = next;
      if (pre.scrollLeft === left) return;
      event.preventDefault();
      event.stopPropagation();
    }, { signal });
    pre.addEventListener('scroll', () => {
      card.toggleAttribute('data-code-fade', block.overflows && !block.wrapped() && clipped(block));
    }, { passive: true, signal });
  }
  if (!blocks.length) return;

  const layout = layoutFor(root.ownerDocument);
  const settings = shell ? new MutationObserver(() => {
    schedule(blocks.filter(block => block.wrapped() !== block.card.hasAttribute('data-code-wrapped')));
  }) : null;
  if (shell) settings?.observe(shell, { attributes: true, attributeFilter: ['data-wrap-code'] });
  for (const block of blocks) {
    layout.blocks.set(block.pre, block);
    layout.observer?.observe(block.pre);
  }
  schedule(blocks);
  return () => {
    if (signal.aborted) return;
    controller.abort();
    settings?.disconnect();
    for (const block of blocks) {
      pending.delete(block);
      if (layout.blocks.get(block.pre) !== block) continue;
      layout.blocks.delete(block.pre);
      layout.observer?.unobserve?.(block.pre);
    }
    if (!layout.blocks.size) layout.stop();
  };
}
