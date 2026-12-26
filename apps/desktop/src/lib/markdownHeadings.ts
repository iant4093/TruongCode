/** Match Files' heading anchors. Keep underscores, hyphens, Unicode letters
 * and numbers. Spaces map one for one to dashes. Convert case per character
 * to avoid locale-specific or context-sensitive word transformations. */
export function markdownHeadingSlug(text: string): string {
  let slug = '';
  for (const character of text.trim()) {
    if (character === ' ') slug += '-';
    else if (/[\p{Alphabetic}\p{N}_-]/u.test(character)) slug += character.toLowerCase();
  }
  return slug;
}

/** Inspect only the sanitized headings of the current Markdown region, in
 * document order across fenced diagrams. No IDs, selectors from user input,
 * hash changes or references kept across renders. */
export function scrollToMarkdownHeading(root: HTMLElement, fragment: string): boolean {
  const viewport = root.parentElement;
  if (!root.isConnected || !viewport?.classList.contains('file-preview-scroll') ||
      root.closest('[hidden], [inert]')) return false;
  const target = markdownHeadingSlug(fragment);
  if (!target) return false;
  const used = new Set<string>();
  const counts = new Map<string, number>();
  for (const heading of root.querySelectorAll<HTMLElement>('h1,h2,h3,h4,h5,h6')) {
    if (heading.closest('pre,code,[data-md-mermaid],[hidden],[inert]')) continue;
    const base = markdownHeadingSlug(heading.textContent ?? '');
    let count = counts.get(base) ?? 0;
    let slug = count ? base + '-' + count : base;
    // A real "Usage-1" may already occupy the next duplicate's name.
    while (used.has(slug)) slug = base + '-' + (++count);
    counts.set(base, count + 1);
    used.add(slug);
    if (slug !== target) continue;
    return focusReaderHeading(root, heading);
  }
  return false;
}

/** A contents list already knows the exact heading, even if its name is
 * repeated or has no usable slug. Only move this document's scroller. */
export function focusReaderHeading(root: HTMLElement, heading: HTMLElement) {
  const viewport = root.parentElement;
  if (!root.isConnected || !viewport?.classList.contains('file-preview-scroll') || !root.contains(heading) ||
      !heading.matches('h1,h2,h3,h4,h5,h6') || heading.closest('pre,code,[data-md-mermaid],[hidden],[inert]')) return false;
  const bounds = viewport.getBoundingClientRect();
  // offsetHeight is rounded. Its error is magnified by a long jump in
  // a short, zoomed reader, especially with Find open.
  const zoom = viewport.currentCSSZoom || (viewport.offsetWidth && bounds.width / viewport.offsetWidth) || 1;
  const offset = (heading.getBoundingClientRect().top - bounds.top) / zoom;
  viewport.scrollTop = Math.max(0, viewport.scrollTop + offset - 24);
  viewport.scrollLeft = 0;
  heading.tabIndex = -1;
  heading.focus({ preventScroll: true });
  return true;
}

/** A late syntax highlight replaces a sanitized Markdown segment as a unit.
 * Preserve a keyboard landing point only across a replacement of the exact
 * same link or heading in that segment. Disconnect on a real focus change
 * or a new document revision, and never replay the activation itself. */
export function retainMarkdownFocus(root: HTMLElement, current: () => boolean) {
  const selector = 'a[href],h1,h2,h3,h4,h5,h6';
  let pending: MutationObserver | undefined;
  function track(event: FocusEvent) {
    pending?.disconnect();
    const target = event.target;
    if (!(target instanceof HTMLElement) || !target.matches(selector) || target.closest('[data-md-mermaid]')) return;
    const block = target.closest<HTMLElement>('[data-md-segment],.md-body');
    if (!block || !root.contains(block)) return;
    const index = Array.from(block.querySelectorAll(selector)).indexOf(target);
    const observer = new MutationObserver(() => {
      if (target.isConnected) return;
      observer.disconnect();
      const doc = root.ownerDocument;
      if (observer !== pending || !root.isConnected || !root.contains(block) || root.closest('[hidden], [inert]') ||
          doc.activeElement !== doc.body || !doc.hasFocus() || !current()) return;
      const next = block.querySelectorAll<HTMLElement>(selector)[index];
      if (!next || next.tagName !== target.tagName || next.textContent !== target.textContent ||
          next.getAttribute('href') !== target.getAttribute('href')) return;
      if (next.tagName !== 'A') next.tabIndex = -1;
      next.focus({ preventScroll: true });
    });
    pending = observer;
    observer.observe(block, { childList: true });
  }
  function release(event: FocusEvent) {
    const target = event.target;
    const observer = pending;
    // A removed link can emit focusout before the replacement is connected.
    queueMicrotask(() => {
      if (target instanceof Element && target.isConnected && pending === observer) observer?.disconnect();
    });
  }
  root.addEventListener('focusin', track);
  root.addEventListener('focusout', release);
  return () => {
    pending?.disconnect();
    root.removeEventListener('focusin', track);
    root.removeEventListener('focusout', release);
  };
}
