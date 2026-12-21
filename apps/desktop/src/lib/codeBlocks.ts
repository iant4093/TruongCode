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
  for (const card of root.querySelectorAll<HTMLElement>('.md-code')) {
    const pre = card.querySelector('pre');
    const code = pre?.querySelector('code');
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
