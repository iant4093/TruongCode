import { copyToClipboard } from './clipboard';
import { whenMarkdownIdle } from './markdownSyntax';
import { safeFormula, type Formula } from './mathFormula';
import { mathMarkup } from './mathMarkup';

type Renderer = typeof import('katex').renderToString;

function typeset(item: Formula, render: Renderer, doc: Document) {
  try {
    const markup = render(item.tex, {
      output: 'mathml', displayMode: item.display, strict: 'error', throwOnError: true,
      trust: false, maxSize: 12, maxExpand: 128, globalGroup: false,
    });
    return mathMarkup(markup, doc, item.display);
  } catch { return null; }
}

function draw(slot: HTMLElement, item: Formula, render: Renderer, signal: AbortSignal) {
  const doc = slot.ownerDocument;
  if (!safeFormula(item.tex)) return;
  const math = typeset(item, render, doc);
  if (!math && !item.fenced) return;

  // The light DOM remains exactly the source, even for a whole-paragraph
  // quote or a heading slug. Project only the visual and controls here.
  const host = doc.createElement('span');
  host.className = 'md-formula-host';
  // The reader's focus trap and WebKit's reduced tab order both need
  // an explicit landing point. Delegate that stop to the native button.
  host.tabIndex = 0;
  const view = host.attachShadow({ mode: 'open', delegatesFocus: true });
  const toggle = doc.createElement('button');
  toggle.type = 'button';
  toggle.tabIndex = 0;
  toggle.setAttribute('part', 'toggle');
  const copy = doc.createElement('button');
  copy.type = 'button';
  copy.tabIndex = 0;
  copy.setAttribute('part', 'copy');
  copy.textContent = 'Copy TeX';
  copy.setAttribute('aria-live', 'polite');
  if (math) view.append(toggle);
  view.append(copy);
  slot.append(host);

  const current = () => !signal.aborted && slot.isConnected && host.parentElement === slot &&
    slot.textContent === item.source && !slot.closest('[hidden],[inert],[aria-hidden="true"]');
  const show = (source: boolean) => {
    slot.dataset.view = source ? 'source' : 'rendered';
    toggle.title = source ? 'Show formula' : 'Show TeX source';
    toggle.setAttribute('aria-label', toggle.title);
    toggle.setAttribute('aria-expanded', String(source));
    toggle.replaceChildren(source || !math ? 'Show formula' : math);
    copy.hidden = !source;
  };
  show(!math);
  let timer = 0;
  toggle.addEventListener('click', event => {
    event.stopPropagation();
    if (!current() || event.button || event.detail > 1 || doc.getSelection()?.isCollapsed === false) return;
    show(slot.dataset.view === 'rendered');
  }, { signal });
  copy.addEventListener('click', async event => {
    event.stopPropagation();
    const live = () => current() && !copy.hidden;
    if (!live() || event.button || event.detail > 1) return;
    const ok = await copyToClipboard(item.tex, live, host, { exact: true });
    if (!live()) return;
    copy.textContent = ok ? 'Copied' : 'Copy failed';
    window.clearTimeout(timer);
    timer = window.setTimeout(() => { copy.textContent = 'Copy TeX'; }, 1600);
  }, { signal });
  signal.addEventListener('abort', () => {
    window.clearTimeout(timer);
    host.remove();
    delete slot.dataset.view;
  }, { once: true });
}

/** A visible, still-owned expression is the only reason to load KaTeX.
 * Keep the source if the chunk, parser or projection fails. */
export function observeFormulas(root: HTMLElement, entries: readonly Formula[]) {
  if (!entries.length) return;
  const slots = root.querySelectorAll<HTMLElement>('[data-md-formula]');
  if (slots.length !== entries.length) return;
  const lifetime = new AbortController();
  const { signal } = lifetime;
  const queued: HTMLElement[] = [];
  let observer: IntersectionObserver | undefined;
  let cancelIdle: (() => void) | undefined;
  let timer = 0;
  let loading = false;
  let renderer: Renderer | undefined;

  function flush() {
    if (signal.aborted || !renderer) return;
    const start = performance.now();
    for (let n = 0; n < 4 && queued.length; n++) {
      const slot = queued.shift()!;
      const item = entries[Number(slot.dataset.mdFormula)];
      if (!item || slot.dataset.view || !slot.isConnected || !root.contains(slot) || slot.textContent !== item.source ||
          slot.closest('a,button,pre,code,[data-md-mermaid]')) continue;
      try { draw(slot, item, renderer, signal); } catch { /* Use the original TeX. */ }
      if (performance.now() - start > 6) break;
    }
    if (queued.length) schedule();
  }
  function schedule() {
    if (loading || timer || cancelIdle || signal.aborted || !queued.length) return;
    if (renderer) {
      timer = window.setTimeout(() => {
        timer = 0;
        // This appends a control and leaves existing text nodes alone.
        // Focus on a neighboring equation must not hold up later pages.
        if (root.ownerDocument.getSelection()?.isCollapsed !== false) return flush();
        cancelIdle = whenMarkdownIdle(root, () => {
          cancelIdle = undefined;
          flush();
        });
      }, 0);
      return;
    }
    loading = true;
    void import('katex').then(({ renderToString }) => {
      if (signal.aborted) return;
      renderer = renderToString;
      loading = false;
      schedule();
    }).catch(() => { observer?.disconnect(); });
  }
  if (typeof IntersectionObserver === 'function') {
    observer = new IntersectionObserver(changes => {
      if (signal.aborted) return;
      for (const { target, isIntersecting } of changes) {
        if (!isIntersecting || !(target instanceof HTMLElement)) continue;
        observer?.unobserve(target);
        queued.push(target);
      }
      schedule();
    }, { rootMargin: '240px' });
  }
  slots.forEach((slot, index) => {
    if (slot.dataset.mdFormula !== String(index) || slot.textContent !== entries[index]?.source) return;
    if (observer) observer.observe(slot);
    else queued.push(slot);
  });
  schedule();
  return () => {
    lifetime.abort();
    observer?.disconnect();
    cancelIdle?.();
    window.clearTimeout(timer);
  };
}
