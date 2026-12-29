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
import type { Token, TokenizerAndRendererExtension, Tokens, TokensList } from 'marked';
import DOMPurify, { type Config } from 'dompurify';
import { maxOutlineBytes } from './uiOutline';
import { isPlainLanguage, normalizeLanguage } from './highlight';
import {
  MAX_SESSION_MENTIONS_PER_TEXT, SESSION_MENTION_PREFIX, matchSessionMentionAtStart,
  mayContainSessionId, sessionIdCandidates, siblingSessionId,
} from './sessionMentions';
import { fileTargetLabel, replyFolder, replyTarget } from './fileNavigation';
import { inlineFile } from './inlineFile';
import { formulaBlock, formulaExtension, type Formula, type FormulaPlan } from './mathFormula';

/** Callback provided by the view: returns Shiki HTML or null for plaintext. */
export type HighlightFn = (code: string, lang: string) => string | null;

export interface MarkdownOptions {
  /** Optional synchronous highlighter; absent/`null` result → plain code. */
  highlight?: HighlightFn;
  /** Enable inert sketches only for complete assistant reply fences. */
  uiPreviews?: boolean;
  /**
   * T44: render `@session:<uuid>` tokens outside code as clickable session
   * chips. Omit to keep the original plain-text behavior (tests, callers
   * without session metadata). Labels are escaped text, never HTML.
   */
  sessionMention?: SessionMentionRenderOptions;
  /** Transcript links route through the guarded workspace viewer. */
  workspace?: string;
  /** Only a completed reply in the foreground chat can reveal folders. */
  replyFolders?: boolean;
  /** A file preview supplies its own destination hint, never an authored title. */
  previewLinks?: boolean;
  /** Only the file reader can resolve inline code against a live document. */
  previewCode?: (text: string) => string | null;
  /** Document-relative pictures become inert, numbered slots in file previews. */
  previewImage?: (href: string, alt: string) => number | null;
  /** The active workbench can offer named workspace files in complete replies. */
  replyImage?: (href: string, alt: string) => number | null;
  /** The original inline file remains a selectable Open file link. */
  replyImageMention?: (text: string) => number | null;
  /** Complete visible replies can register inline code and stand-alone links. */
  replyClip?: (text: string, linked?: boolean) => number | null;
  /** A split document shares one link budget across all diagram segments. */
  inlineFiles?: ReturnType<typeof inlineFileBudget>;
  /** Opt-in collection for complete prose or files. The sanitized HTML
   * contains only escaped source. The view enhances it after mounting. */
  formulas?: FormulaPlan;
}

export function inlineFileBudget() {
  return { remaining: 128 };
}

/** Label/tooltip providers for the Markdown session-link extension (T44). */
export interface SessionMentionRenderOptions {
  /** Actual rendered tokens in document order, excluding nested links. */
  rendered?: (id: string, raw: string, siblingCreatedAt?: number) => void;
  /** Only a completed reply can resolve a plain reference in the active project. */
  sibling?: (id: string) => number | undefined;
  /** Chip text for a session id (title or short-id fallback). */
  label: (id: string) => string;
  /** Optional hover/accessible description; defaults to `Open session: <label>`. */
  title?: (id: string) => string;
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
  // GFM task lists emit a disabled checkbox; raw HTML is escaped upstream.
  'input',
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
  'checked',
  'class',
  'colspan',
  'data-code-copy',
  'data-code-wrap',
  'hidden',
  'data-lang',
  'disabled',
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

/**
 * T44 Marked inline extension: `@session:<uuid>` → a real `<button>` chip with
 * the same styling as prompt chips. The optional sibling pass runs after
 * lexing so it can recognize whole code spans without guessing boundaries.
 */
function sessionMentionExtension(
  options: SessionMentionRenderOptions,
  explicit: boolean,
): TokenizerAndRendererExtension {
  return {
    name: 'sessionMention',
    level: 'inline',
    start(src: string) {
      if (!explicit) return undefined;
      const at = src.indexOf(SESSION_MENTION_PREFIX);
      return at < 0 ? undefined : at;
    },
    tokenizer(src: string, tokens: Token[] | TokensList) {
      // `start` stops the preceding text token right before `@session:`, so
      // the previous token's last raw character is the source character
      // immediately before the `@` used by the boundary rules.
      let previousChar = '';
      if (tokens && tokens.length > 0) {
        const previous = tokens[tokens.length - 1];
        previousChar = (previous?.raw ?? '').slice(-1);
      }
      const match = matchSessionMentionAtStart(src, previousChar);
      if (!match) return undefined;
      return { type: 'sessionMention', raw: match.raw, id: match.id };
    },
    renderer(token) {
      const id = String(token.id ?? '');
      const raw = typeof token.raw === 'string' ? token.raw : '';
      if (typeof token.sibling === 'number') options.rendered?.(id, raw, token.sibling);
      else options.rendered?.(id, raw);
      const label = options.label(id);
      const title = options.title ? options.title(id) : `Open session: ${label}`;
      const aria = `Open session: ${label}`;
      // Every dynamic value is escaped; DOMPurify runs afterwards too.
      return (
        `<button type="button" class="session-link md-session-link${label === id ? ' session-link-id' : ''}" aria-keyshortcuts="Shift+F10"` +
        ` data-session-id="${escapeHtml(id)}"` +
        ` data-session-raw="${escapeHtml(raw)}"` +
        ` title="${escapeHtml(title)}"` +
        ` aria-label="${escapeHtml(aria)}">` +
        `<span class="session-link-label">${escapeHtml(label)}</span></button>`
      );
    },
  };
}

/**
 * Replace `sessionMention` tokens nested inside a link's inline children with
 * plain text: a chip inside an `<a>` would nest interactive elements and
 * change the link's destination, so `[see @session:…](url)` keeps showing the
 * raw token inside the link while the same token outside links becomes a chip.
 */
function neutralizeLinkMentions(tokens: Token[]): Token[] {
  return tokens.map((token) => {
    if (token.type === 'sessionMention') {
      return { type: 'text', raw: token.raw, text: token.raw } as Token;
    }
    const nested = token as Token & { tokens?: Token[] };
    if (Array.isArray(nested.tokens)) {
      nested.tokens = neutralizeLinkMentions(nested.tokens);
    }
    return token;
  });
}

// Only consume a complete prose token. A dot or question mark followed by
// more text could be an extension or URL, and backslashes can be escapes.
function separateSession(text: string, start: number, end: number) {
  const before = text[start - 1];
  if (before && !/[ \t\n("'“‘]/.test(before)) return false;
  const after = text[end];
  if (!after || /[ \t\n]/.test(after)) return true;
  return /[.,!?;)"'”’]/.test(after) && (!text[end + 1] || /[ \t\n.,!?;)"'”’]/.test(text[end + 1]));
}

/** Inspect the lexer's literal inline tokens, so fenced/indented code,
 * links, image captions, HTML and larger commands stay untouched. Work
 * forward once through each paragraph, including list item paragraphs. */
function siblingProse(owner: (id: string) => number | undefined) {
  let remaining = MAX_SESSION_MENTIONS_PER_TEXT;
  function reference(id: string | null, raw: string): Token | undefined {
    if (!id || !remaining) return;
    const sibling = owner(id);
    if (!sibling) return;
    remaining--;
    return { type: 'sessionMention', id, raw, sibling };
  }
  function inline(text: string, tokens: Token[], depth = 0) {
    if (!remaining || !mayContainSessionId(text) || tokens.some(t => t.type === 'html')) return tokens;
    const out: Token[] = [];
    let end = 0;
    for (const token of tokens) {
      const { raw } = token;
      const start = end;
      if (!text.startsWith(raw, start)) return tokens;
      end += raw.length;
      if (remaining && raw.length >= 36 && token.type === 'text' && !token.tokens && raw === token.text && !token.escaped) {
        let from = 0;
        for (const match of sessionIdCandidates(raw)) {
          const at = match.index;
          const through = at + match[0].length;
          if (!separateSession(text, start + at, start + through)) continue;
          const chip = reference(match[0].toLowerCase(), match[0]);
          if (!chip) continue;
          if (from < at) out.push({ type: 'text', text: raw.slice(from, at), raw: raw.slice(from, at) });
          out.push(chip);
          from = through;
          if (!remaining) break;
        }
        if (from) {
          if (from < raw.length) out.push({ type: 'text', text: raw.slice(from), raw: raw.slice(from) });
          continue;
        }
      } else if (remaining && token.type === 'codespan' && separateSession(text, start, end)) {
        out.push(reference(siblingSessionId(raw), raw) ?? token);
        continue;
      } else if (depth < 3 && (token.type === 'strong' || token.type === 'em') && token.tokens &&
                 separateSession(text, start, end)) {
        out.push({ ...token, tokens: inline(token.text, token.tokens, depth + 1) });
        continue;
      }
      out.push(token);
    }
    return out;
  }
  return (token: Token) => {
    if ((token.type === 'paragraph' || token.type === 'text') && token.tokens) {
      token.tokens = inline(token.text, token.tokens);
    }
  };
}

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

/** Marked accepts an unfinished fence as a code token. Keep Copy available,
 * but wait for a matching closing delimiter before offering a local override. */
function codeBlockSource(raw: string, text: string) {
  const fence = /^ {0,3}(`{3,}|~{3,})/.exec(raw)?.[1];
  if (!fence) return { text, complete: true }; // Indented code.
  const block = raw.trimEnd();
  const end = block.lastIndexOf('\n');
  if (end < 0) return { text, complete: false };
  const closing = /^ {0,3}(`+|~+)$/.exec(block.slice(end + 1))?.[1];
  const complete = !!closing && closing.startsWith(fence);
  // Marked normally omits the newline introducing the closing delimiter
  // but includes it after a blank final line. Keep exactly the authored
  // blank lines in Copy, selection and Find, including an empty snippet.
  return { complete, text: complete && text.endsWith('\n') ? text.slice(0, -1) : text };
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
  complete = true,
  uiCandidate = false,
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
    `<div class="md-code" data-lang="${safeLang}"${uiCandidate ? ' data-ui-outline' : ''}>` +
    `<div class="md-code-head">` +
    `<span class="md-code-lang">${escapeHtml(label)}</span>` +
    (complete ? '<button type="button" class="md-code-wrap" data-code-wrap hidden ' +
      'aria-label="Wrap code lines" aria-pressed="false">Wrap</button>' : '') +
    `<button type="button" class="md-code-copy" data-code-copy="true" aria-label="Copy ${safeLang} code">Copy</button>` +
    `</div>${body}</div>`
  );
}

/** Marked can consume a Windows separator as an escape, changing the
 * filename. Only admit the resolved value if it is a literal destination.
 * A reference with backslashes never has this proof at the point of use. */
function literalMediaLink(link: Tokens.Link, escapedReferences: Set<string>) {
  if (link.raw.endsWith(']')) return !link.href.includes('\\') && !escapedReferences.has(link.href);
  if (!link.raw.includes('\\') && !link.href.includes('\\')) return true;
  const start = link.raw.indexOf('](');
  if (start < 0 || start !== link.raw.lastIndexOf('](')) return false;
  const raw = link.raw.slice(start + 2).trimStart();
  const expected = raw.startsWith('<') ? '<' + link.href + '>' : link.href;
  return raw.startsWith(expected) && [' ', '\t', ')'].includes(raw[expected.length]);
}

/** Use Marked's resolved links (including reference definitions), never a
 * second interpretation of the raw destination. Only a direct child of a
 * top-level paragraph can occupy a line of its own. */
function standaloneLinks(blocks: TokensList, escapedReferences: Set<string>) {
  const links = new WeakSet<Token>();
  function caption(tokens: Token[], depth = 0): boolean {
    return depth < 8 && tokens.every(token => token.type === 'text' || token.type === 'escape' ||
      ((token.type === 'em' || token.type === 'strong') && !!token.tokens && caption(token.tokens, depth + 1)));
  }
  for (const block of blocks) {
    if (block.type !== 'paragraph') continue;
    const { text, tokens } = block as Tokens.Paragraph;
    if (!text.includes('[')) continue;
    let end = 0;
    for (const token of tokens) {
      const start = end;
      if (!text.startsWith(token.raw, start)) break;
      end += token.raw.length;
      if (token.type !== 'link' || !token.raw.startsWith('[') || token.raw.includes('\n')) continue;
      const link = token as Tokens.Link;
      if (!link.text.trim() || link.text.length > 512 || !caption(link.tokens) ||
          !literalMediaLink(link, escapedReferences)) continue;
      let left = start;
      let right = end;
      while (left && /[ \t]/.test(text[left - 1])) left--;
      while (right < text.length && /[ \t]/.test(text[right])) right++;
      if ((!left || text[left - 1] === '\n') && (right === text.length || text[right] === '\n')) links.add(link);
    }
  }
  return links;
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
  const sessionMention = options.sessionMention;
  const withClips = options.replyClip && options.workspace && !options.previewLinks && source.includes('[');
  let mediaLinks: WeakSet<Token> | undefined;
  let linkDepth = 0;
  const inlineFiles = options.inlineFiles ?? inlineFileBudget();
  const extensions: TokenizerAndRendererExtension[] = [];
  if (sessionMention) extensions.push(sessionMentionExtension(sessionMention, source.includes(SESSION_MENTION_PREFIX)));
  const formulas = options.formulas;
  function formula(item: Formula) {
    const index = !linkDepth && formulas ? formulas.add(item) : null;
    if (index === null) return null;
    const tag = item.fenced ? 'code' : 'span';
    return '<span class="md-formula" data-md-formula="' + index + '"' +
      (item.display ? ' data-display' : '') + '><' + tag + ' class="md-formula-text">' +
      escapeHtml(item.source) + '</' + tag + '></span>';
  }
  if (formulas && /\$|\\(?:\[|\()/.test(source)) {
    const render = (item: Formula) => formula(item) ?? escapeHtml(item.source);
    extensions.push(formulaBlock(render), formulaExtension(formulas, render));
  }
  const marked = new Marked({
    gfm: true,
    breaks: false,
    ...(extensions.length ? { extensions } : {}),
    renderer: {
      // Raw HTML is displayed literally; it is never trusted as markup.
      html({ text }) {
        return escapeHtml(text);
      },
      code({ text, lang, raw }) {
        const code = codeBlockSource(raw, text);
        if (formulas && code.complete && /^(?:math|latex)(?:\s|$)/i.test(lang?.trim() ?? '')) {
          const block = formula({ source: code.text, tex: code.text, display: true, fenced: true });
          if (block) return block;
        }
        const preview = !!options.uiPreviews && code.complete && lang?.trim() === 'ui' &&
          code.text.length <= maxOutlineBytes &&
          !/[\p{Cc}\p{Bidi_Control}]/u.test(code.text.replaceAll('\n', ''));
        return renderCodeBlock(code.text, lang ?? '', preview ? undefined : highlight, code.complete, preview);
      },
      codespan({ text, raw }) {
        if (linkDepth || !inlineFiles.remaining || /[\r\n]/.test(raw)) return false;
        if (options.previewLinks) {
          const href = !options.workspace && options.previewCode?.(text);
          if (!href) return false;
          inlineFiles.remaining--;
          return '<a data-inline-file href="' + escapeHtml(href) + '"><code>' + escapeHtml(text) + '</code></a>';
        }
        if (!options.workspace) return false;
        const clip = options.replyClip?.(text);
        if (clip != null) {
          inlineFiles.remaining--;
          return '<code data-md-clip="' + clip + '">' + escapeHtml(text) + '</code>';
        }
        const folder = options.replyFolders && replyFolder(text, options.workspace, true);
        if (folder) {
          inlineFiles.remaining--;
          return '<code data-inline-file data-reply-folder="' + escapeHtml(folder) + '">' + escapeHtml(text) + '</code>';
        }
        if (!inlineFile(text, options.workspace)) return false;
        inlineFiles.remaining--;
        const index = options.replyImageMention?.(text);
        const marker = index == null ? '' : ' data-md-image-mention="' + index + '"';
        return '<code data-inline-file' + marker + '>' + escapeHtml(text) + '</code>';
      },
      link(token) {
        const { href, title, tokens } = token;
        linkDepth++;
        const inner = this.parser.parseInline(tokens);
        linkDepth--;
        if (!href) {
          return inner;
        }
        if (options.workspace !== undefined) {
          const folder = options.replyFolders && !options.previewLinks && inlineFiles.remaining &&
            replyFolder(href, options.workspace);
          if (folder && inner.trim() && !/<button|data-md-(?:picture|clip)/.test(inner)) {
            inlineFiles.remaining--;
            return '<button type="button" class="md-reply-link" data-inline-file data-reply-folder="' +
              escapeHtml(folder) + '">' + inner + '</button>';
          }
          const target = replyTarget(href, options.workspace);
          if (!target) return inner;
          // No native navigation on middle-click, drag or context menus.
          // Revalidate the destination on activation, including external URLs.
          const label = target.kind === 'file' ? fileTargetLabel(target) : target.url;
          const index = target.kind === 'file' && mediaLinks?.has(token)
            ? options.replyClip?.(href, true) : null;
          const slot = index == null ? '' : '<span data-md-clip="' + index + '" data-quote-ignore></span>';
          return '<button type="button" class="md-reply-link" data-reply-link="' + escapeHtml(href) +
            '" title="' + escapeHtml(label) + '">' + inner + '</button>' + slot;
        }
        const titleAttr = title && !options.previewLinks ? ` title="${escapeHtml(title)}"` : '';
        return `<a href="${escapeHtml(href)}"${titleAttr}>${inner}</a>`;
      },
      image({ href, title, text }) {
        if (!href) {
          return escapeHtml(text ?? '');
        }
        // Authored image URLs must never reach the WebView, even briefly
        // during sanitization. Linked images keep their parent destination.
        const add = options.previewLinks ? options.previewImage : options.workspace ? options.replyImage : undefined;
        const index = !linkDepth ? add?.(href, text ?? '') : null;
        if (index != null) return '<span data-md-picture="' + index + '" data-quote-ignore></span>';
        const titleAttr = title && !options.workspace && !(options.previewLinks && linkDepth)
          ? ` title="${escapeHtml(title)}"` : '';
        const alt = escapeHtml(text || 'Image');
        return `<span class="md-picture-alt" data-quote-ignore${titleAttr}>` +
          `<img class="sr-only" alt="${alt}"><span aria-hidden="true" data-label="${alt}"></span></span>`;
      },
    },
  });

  let raw: string;
  try {
    if (sessionMention || withClips) {
      const tokens = marked.lexer(source);
      if (withClips) {
        const escaped = new Set<string>();
        // A reference in ordinary prose can resolve to a nested definition.
        if (source.includes('\\') && Object.keys(tokens.links).length) marked.walkTokens(tokens, token => {
          if (token.type === 'def' && token.raw.includes('\\')) escaped.add(token.href);
        });
        mediaLinks = standaloneLinks(tokens, escaped);
      }
      if (sessionMention?.sibling && !options.previewLinks) {
        marked.walkTokens(tokens, siblingProse(sessionMention.sibling));
      }
      // Links keep their own destination; mentions inside link text stay raw.
      if (sessionMention) marked.walkTokens(tokens, (token) => {
        if (token.type !== 'link') return;
        const link = token as Tokens.Link;
        if (Array.isArray(link.tokens)) {
          link.tokens = neutralizeLinkMentions(link.tokens);
        }
      });
      raw = marked.parser(tokens);
    } else {
      raw = marked.parse(source, { async: false });
    }
  } catch {
    return sanitizeHtml(`<p>${escapeHtml(source)}</p>`);
  }
  return sanitizeHtml(raw);
}
