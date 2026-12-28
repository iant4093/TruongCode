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
  index: number;
  card: HTMLElement;
  pre: HTMLPreElement;
  code: HTMLElement;
  button: HTMLButtonElement | null;
  width: number;
  overflows: boolean;
}

/** Measure the actual scrollport, including the effect of list/quote indents,
 * panel resizing and zoom. Never duplicate or rewrite the selectable source. */
export function observeCodeBlocks(root: HTMLElement, overrides: Map<number, boolean>) {
  const blocks: Block[] = [];
  const budget = { rows: 2_000, chars: 96 * 1024 };
  for (const card of root.querySelectorAll<HTMLElement>('.md-code')) {
    const pre = card.querySelector('pre');
    const code = pre?.querySelector('code');
    if (code) prepareIndents(code, budget);
    if (pre && code) blocks.push({
      card, pre, code, index: blocks.length, button: card.querySelector('[data-code-wrap]'),
      width: -1, overflows: false,
    });
  }
  if (!blocks.length) return;
  // File previews have their own block controls. The chat default belongs
  // only to the transcript and never changes the file editor's wrapping.
  const shell = root.closest('.transcript-content')?.closest('.workbench-shell');
  const wrapDefault = () => !!shell?.hasAttribute('data-wrap-code');
  const wrapped = (block: Block) => overrides.get(block.index) ?? wrapDefault();

  function fade({ card, code, pre }: Block) {
    card.toggleAttribute('data-code-fade', code.getBoundingClientRect().right > pre.getBoundingClientRect().right + 0.5);
  }
  function apply(block: Block) {
    const { button, card, pre, overflows } = block;
    const wrap = wrapped(block);
    card.toggleAttribute('data-code-wrapped', wrap);
    if (button) {
      button.hidden = !overflows;
      button.setAttribute('aria-pressed', String(wrap));
      button.textContent = wrap ? 'Unwrap' : 'Wrap';
    }
    if (overflows && !wrap) {
      pre.tabIndex = 0;
      fade(block);
    } else {
      pre.removeAttribute('tabindex');
      card.removeAttribute('data-code-fade');
    }
  }
  function measure() {
    // Batch layout reads. Wrapping can change the height observed below,
    // but only a width change needs to measure unwrapped lines again.
    const changed = blocks.filter((block) => {
      const width = block.pre.getBoundingClientRect().width;
      if (width === block.width) return false;
      block.width = width;
      return true;
    });
    for (const { card } of changed) card.removeAttribute('data-code-wrapped');
    for (const block of changed) {
      // Compare both boxes in the same fractional coordinate system. At
      // 120% WebKit can report scrollWidth > clientWidth even on empty lines.
      block.overflows = block.width > 0 && block.code.getBoundingClientRect().width > block.width;
    }
    changed.forEach(apply);
  }

  const controller = new AbortController();
  const { signal } = controller;
  const observer = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(measure) : null;
  const settings = shell ? new MutationObserver(() => blocks.forEach(apply)) : null;
  if (shell) settings?.observe(shell, { attributes: true, attributeFilter: ['data-wrap-code'] });
  for (const block of blocks) {
    const { button, index, pre } = block;
    button?.addEventListener('click', () => {
      if (!block.overflows) return;
      const next = !wrapped(block);
      if (next === wrapDefault()) overrides.delete(index);
      else overrides.set(index, next);
      apply(block);
    }, { signal });
    pre.addEventListener('scroll', () => fade(block), { passive: true, signal });
    observer?.observe(pre);
  }
  if (!observer) window.addEventListener('resize', measure, { signal });
  measure();
  return () => {
    controller.abort();
    observer?.disconnect();
    settings?.disconnect();
  };
}
