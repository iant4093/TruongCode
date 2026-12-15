// Safe, streaming-friendly Markdown rendering for assistant prose.
//
// Pipeline: `marked` (GFM) → custom renderer → DOMPurify allowlist → `{@html}`.
//
//  * Raw HTML in the Markdown source is escaped by the `html` renderer, never
//    passed through; DOMPurify is the second line of defence (and strips
//    `javascript:` URLs, event handlers, etc.).
//  * Fenced code blocks are highlighted with Shiki when the lazy highlighter is
//    ready; otherwise they render as escaped plaintext with the same shell and
//    copy button. Highlighting loading/failing can never break streaming.
//  * Fenced code keeps a copy button (`data-code-copy`) handled by the
//    MarkdownView click delegate; the code text is read from the DOM, not from
//    an injected attribute.

import { Marked } from 'marked';
import DOMPurify, { type Config } from 'dompurify';
import { isPlainLanguage, normalizeLanguage } from './highlight';

/** Callback provided by the view: returns Shiki HTML or null for plaintext. */
export type HighlightFn = (code: string, lang: string) => string | null;

export interface MarkdownOptions {
  /** Optional synchronous highlighter; absent/`null` result → plain code. */
  highlight?: HighlightFn;
}

/** Escape a string for safe interpolation into generated HTML. */
export function escapeHtml(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

// Explicit allowlist for the generated Markdown. Everything else is dropped by
// DOMPurify. `class`/`style` carry Shiki token styling and our shell classes;
// `data-*`/`aria-*` are allowed separately by DOMPurify.
const ALLOWED_TAGS = [
  'a',
  'blockquote',
  'br',
  'button',
  'code',
  'del',
  'div',
  'em',
  'h1',
  'h2',
  'h3',
  'h4',
  'h5',
  'h6',
  'hr',
  'img',
  'li',
  'ol',
  'p',
  'pre',
  's',
  'span',
  'strong',
  'sub',
  'sup',
  'table',
  'tbody',
  'td',
  'th',
  'thead',
  'tr',
  'ul',
];

const ALLOWED_ATTR = [
  'align',
  'alt',
  'aria-label',
  'class',
  'colspan',
  'data-code-copy',
  'data-lang',
  'height',
  'href',
  'rel',
  'rowspan',
  'src',
  'start',
  'style',
  'target',
  'title',
  'type',
  'width',
];

const SANITIZE_CONFIG: Config = {
  ALLOWED_TAGS,
  ALLOWED_ATTR,
  ALLOW_DATA_ATTR: true,
  ALLOW_ARIA_ATTR: true,
};

let hooksInstalled = false;

function installSanitizerHooks(): void {
  if (hooksInstalled) {
    return;
  }
  hooksInstalled = true;
  if (typeof DOMPurify.addHook !== 'function') {
    return;
  }
  // External links open outside the app document rather than replacing the
  // workbench; DOMPurify has already validated/removed unsafe href schemes.
  DOMPurify.addHook('afterSanitizeAttributes', (node) => {
    if (node.tagName !== 'A') {
      return;
    }
    const href = node.getAttribute('href') ?? '';
    if (/^(https?:|mailto:)/i.test(href)) {
      node.setAttribute('target', '_blank');
      node.setAttribute('rel', 'noopener noreferrer nofollow');
    }
  });
}

installSanitizerHooks();

/**
 * Sanitize generated HTML with DOMPurify. If the sanitizer is unavailable
 * (non-DOM environment) the HTML is escaped instead of passed through.
 */
export function sanitizeHtml(html: string): string {
  if (!html) {
    return '';
  }
  if (!DOMPurify.isSupported) {
    return escapeHtml(html);
  }
  try {
    const clean = DOMPurify.sanitize(html, SANITIZE_CONFIG);
    return typeof clean === 'string' ? clean : '';
  } catch {
    return escapeHtml(html);
  }
}

/**
 * Shell for one fenced code block: language label + copy button + body. The
 * body is Shiki's highlighted `<pre>` when available, otherwise escaped
 * plaintext in the same wrapper so streaming never waits on the highlighter.
 */
export function renderCodeBlock(
  code: string,
  rawLang: string,
  highlight?: HighlightFn,
): string {
  const lang = normalizeLanguage(rawLang);
  const label = lang.length > 0 ? lang.toUpperCase() : 'TEXT';
  const safeLang = escapeHtml(lang.length > 0 ? lang : 'text');
  let body: string;
  let highlighted: string | null = null;
  if (highlight && !isPlainLanguage(lang)) {
    try {
      highlighted = highlight(code, lang);
    } catch {
      highlighted = null;
    }
  }
  if (highlighted) {
    body = `<div class="md-code-body md-code-shiki">${highlighted}</div>`;
  } else {
    body = `<pre class="md-code-plain"><code>${escapeHtml(code)}</code></pre>`;
  }
  return (
    `<div class="md-code" data-lang="${safeLang}">` +
    `<div class="md-code-head">` +
    `<span class="md-code-lang">${escapeHtml(label)}</span>` +
    `<button type="button" class="md-code-copy" data-code-copy="true" aria-label="Copy ${safeLang} code">Copy</button>` +
    `</div>${body}</div>`
  );
}

/**
 * Render assistant Markdown to sanitized HTML.
 *
 * Safe for partial/streaming input: marked accepts an unclosed fence as a code
 * block, and unknown/invalid input falls back to escaped text.
 */
export function renderMarkdown(source: string, options: MarkdownOptions = {}): string {
  if (!source) {
    return '';
  }
  const highlight = options.highlight;
  const marked = new Marked({
    gfm: true,
    breaks: false,
    renderer: {
      // Raw HTML is displayed literally; it is never trusted as markup.
      html({ text }) {
        return escapeHtml(text);
      },
      code({ text, lang }) {
        return renderCodeBlock(text, lang ?? '', highlight);
      },
      link({ href, title, tokens }) {
        const inner = this.parser.parseInline(tokens);
        if (!href) {
          return inner;
        }
        const titleAttr = title ? ` title="${escapeHtml(title)}"` : '';
        return `<a href="${escapeHtml(href)}"${titleAttr}>${inner}</a>`;
      },
      image({ href, title, text }) {
        if (!href) {
          return escapeHtml(text ?? '');
        }
        const titleAttr = title ? ` title="${escapeHtml(title)}"` : '';
        return `<img src="${escapeHtml(href)}" alt="${escapeHtml(text ?? '')}"${titleAttr} loading="lazy">`;
      },
    },
  });

  let raw: string;
  try {
    raw = marked.parse(source, { async: false });
  } catch {
    return sanitizeHtml(`<p>${escapeHtml(source)}</p>`);
  }
  return sanitizeHtml(raw);
}
