import { ensureHighlighter, isHighlighterReady, onThemeRecovery, pageTokenizer } from './highlight';
import { currentShikiTheme } from './themes';

interface Color {
  start: number;
  end: number;
  color: string;
}

interface Page {
  element: HTMLElement;
  colors?: Color[];
}

interface Fence {
  language: string;
  pages: Page[];
  next: number;
  through: number;
  tokenize?: ReturnType<typeof pageTokenizer>;
  unsubscribe?: () => void;
}

// Only verified offsets into the original text may be colored. A dense row
// of punctuation should not create thousands of live ranges.
function colors(code: string, tokenize: NonNullable<Fence['tokenize']>): Color[] | null {
  const result = tokenize(code);
  if (!result) return null;
  const foreground = result.fg?.toUpperCase();
  const spans: Color[] = [];
  let cursor = 0;
  for (const line of result.tokens) {
    if (cursor && code[cursor - 1] !== '\n') return null;
    for (const token of line) {
      if (token.offset !== cursor || !code.startsWith(token.content, cursor)) return null;
      const start = cursor;
      cursor += token.content.length;
      const color = token.color?.toUpperCase();
      if (!color || color === foreground || !/^#[0-9a-f]{6}(?:[0-9a-f]{2})?$/i.test(color) ||
          !token.content.trim()) continue;
      if (spans.length >= 384) return [];
      spans.push({ start, end: cursor, color });
    }
    cursor++;
  }
  return cursor === code.length + 1 ? spans : null;
}

let serial = 0;

/** Optional foreground colors for larger fences. Static ranges leave the
 * original text nodes alone, including during a selection or a Find jump.
 * Unsupported hosts retain the same readable, escaped code and controls. */
export function observeMarkdownSyntax(root: HTMLElement) {
  if (typeof IntersectionObserver === 'undefined' || typeof StaticRange === 'undefined' ||
      typeof Highlight === 'undefined' || !globalThis.CSS?.highlights ||
      !('adoptedStyleSheets' in document) || !CSSStyleSheet.prototype.replaceSync) return;
  const theme = currentShikiTheme();
  const prefix = 'tc-code-' + ++serial + '-';
  const sheet = new CSSStyleSheet();
  const registered = new Set<string>();
  const pages = new Map<Element, Fence>();
  const visible = new Set<Element>();
  const fences: Fence[] = [];
  let applied = '';
  let disposed = false;
  let changed = false;
  let frame = 0;

  function clear() {
    for (const name of registered) CSS.highlights.delete(name);
    registered.clear();
  }

  function paint() {
    const byColor = new Map<string, StaticRange[]>();
    let left = 768;
    for (const fence of fences) {
      for (const { element, colors } of fence.pages) {
        if (!colors?.length || colors.length > left || !visible.has(element)) continue;
        if (!element.isConnected) continue;
        // Indented lines may span more than one stable text node. Token
        // offsets are ordered, so walk each visible page just once.
        const source = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
        let node = source.nextNode() as Text | null;
        let offset = 0;
        for (const { start, end, color } of colors) {
          while (node && start >= offset + node.length) {
            offset += node.length;
            node = source.nextNode() as Text | null;
          }
          if (!node) break;
          const startContainer = node;
          const startOffset = start - offset;
          while (node && end > offset + node.length) {
            offset += node.length;
            node = source.nextNode() as Text | null;
          }
          if (!node) break;
          const ranges = byColor.get(color) ?? [];
          ranges.push(new StaticRange({ startContainer, startOffset, endContainer: node, endOffset: end - offset }));
          byColor.set(color, ranges);
          left--;
        }
      }
    }

    clear();
    // Names and styles consist solely of our numeric instance id and
    // allowlisted, bundled hex foregrounds. No CSS from the document.
    const rules: string[] = [];
    for (const [color, ranges] of byColor) {
      const name = prefix + color.slice(1);
      rules.push('::highlight(' + name + '){color:' + color + '}');
      registered.add(name);
      CSS.highlights.set(name, new Highlight(...ranges));
    }
    // Off-screen views do not keep the stylesheet or any live ranges.
    const css = rules.sort().join('');
    if (css === applied) return;
    sheet.replaceSync(css);
    if (!applied) document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    else if (!css) document.adoptedStyleSheets = document.adoptedStyleSheets.filter((style) => style !== sheet);
    applied = css;
  }

  function schedule() {
    if (!disposed && !frame) frame = requestAnimationFrame(advance);
  }

  function advance() {
    frame = 0;
    if (disposed || currentShikiTheme() !== theme) return;
    const until = performance.now() + 4;
    for (const fence of fences) {
      while (fence.tokenize && fence.next <= fence.through) {
        const page = fence.pages[fence.next++];
        const ranges = colors(page.element.textContent ?? '', fence.tokenize);
        if (!ranges) {
          fence.tokenize = undefined;
          break;
        }
        page.colors = ranges;
        if (visible.has(page.element)) changed = true;
        if (performance.now() >= until) {
          schedule();
          break;
        }
      }
      if (frame) break;
    }
    if (changed) {
      changed = false;
      try { paint(); } catch { dispose(); }
    }
  }

  function prepare(fence: Fence) {
    const ready = () => {
      if (disposed || currentShikiTheme() !== theme || !isHighlighterReady(fence.language, theme)) return;
      fence.tokenize = pageTokenizer(fence.language, theme);
      schedule();
    };
    if (isHighlighterReady(fence.language, theme)) ready();
    else void ensureHighlighter(fence.language).then((ok) => {
      if (disposed || currentShikiTheme() !== theme) return;
      if (ok || isHighlighterReady(fence.language, theme)) ready();
      else fence.unsubscribe = onThemeRecovery(theme, ready);
    });
  }

  const observer = new IntersectionObserver((entries) => {
    if (disposed || currentShikiTheme() !== theme) return;
    const affected = new Set<Fence>();
    for (const entry of entries) {
      if (entry.isIntersecting) visible.add(entry.target);
      else if (!visible.delete(entry.target)) continue;
      const fence = pages.get(entry.target);
      if (fence) affected.add(fence);
    }
    for (const fence of affected) {
      fence.through = fence.pages.length - 1;
      while (fence.through >= 0 && !visible.has(fence.pages[fence.through].element)) fence.through--;
      if (fence.through >= 0 && fence.next < 0) {
        fence.next = 0;
        prepare(fence);
      }
    }
    if (affected.size) {
      changed = true;
      schedule();
    }
  });

  function dispose() {
    if (disposed) return;
    disposed = true;
    observer.disconnect();
    if (frame) cancelAnimationFrame(frame);
    for (const fence of fences) fence.unsubscribe?.();
    clear();
    if (applied) document.adoptedStyleSheets = document.adoptedStyleSheets.filter((style) => style !== sheet);
  }

  for (const block of root.querySelectorAll<HTMLElement>('.md-code')) {
    const parts = Array.from(block.querySelectorAll<HTMLElement>('.md-code-page'), (element) => ({ element }));
    if (!parts.length) continue;
    const fence = { language: block.dataset.lang ?? '', pages: parts, next: -1, through: -1 };
    fences.push(fence);
    for (const { element } of parts) {
      pages.set(element, fence);
      observer.observe(element);
    }
  }
  return dispose;
}
