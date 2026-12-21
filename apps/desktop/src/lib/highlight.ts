// Lazy Shiki highlighter for fenced Markdown code blocks and T92 Review diffs.
//
// Uses Shiki's JavaScript regex engine (`shiki/engine/javascript`) instead of
// the Oniguruma wasm build: the Tauri CSP is `default-src 'self'` (no
// `wasm-unsafe-eval`), so pure-JS tokenization keeps the strict CSP untouched
// and avoids shipping a second wasm asset. Language and theme registrations are
// dynamic imports. A supported code fence, source or diff requests just its
// language and dependencies. Prose never initializes the tokenizer.
//
// Highlighting is always an enhancement: `highlightCode` returns `null` until
// the highlighter is ready (or when a language is not in the bundled subset),
// and callers fall back to escaped plaintext. Nothing here can block or break
// streaming Markdown.
//
// T92: `highlightTokens` exposes the same lazy highlighter as structured,
// per-line tokens (`content` / `color` / `fontStyle`) instead of HTML so the
// Review diff can render React spans — untrusted diff text never touches
// `dangerouslySetInnerHTML`. The bundled language subset gains Java, C and C++
// (still code-split, loaded with the single lazy highlighter).
//
// T40: the highlighter loads a small curated set of themes and picks one per
// resolved scheme / palette (light → `github-light-high-contrast`, never dark
// syntax on a light code surface; dark presets → palette-matched themes; Default keeps
// `houston`). `MarkdownView` listens for appearance changes and re-highlights
// without a reload.

import type { createHighlighterCore } from 'shiki/core';
import { currentShikiTheme, type CodeThemeId } from './themes';

/** Default Codex Dark Shiki theme (`houston`: amber keywords, mint strings). */
export const SHIKI_THEME = 'houston';

type Highlighter = Awaited<ReturnType<typeof createHighlighterCore>>;

/** One Shiki token flattened to the fields the Review diff renders. */
export interface HighlightToken {
  /** Exact source text of the token (concatenation per line equals the line). */
  content: string;
  /** Theme foreground colour (hex), when the theme set one. */
  color?: string;
  /** Shiki/vscode-textmate FontStyle bitmask (1 italic, 2 bold, 4 underline, 8 strikethrough). */
  fontStyle?: number;
}

// Curated theme set: one per dark preset + a dedicated light syntax theme.
// Loaded with the highlighter (tiny, code-split with the first code block).
const THEME_LOADERS = {
  houston: () => import('@shikijs/themes/houston'),
  'tokyo-night': () => import('@shikijs/themes/tokyo-night'),
  'github-dark': () => import('@shikijs/themes/github-dark'),
  'gruvbox-dark-medium': () => import('@shikijs/themes/gruvbox-dark-medium'),
  'github-light-high-contrast': () => import('@shikijs/themes/github-light-high-contrast'),
} satisfies Record<CodeThemeId, () => Promise<unknown>>;

/** Shiki theme ids loaded by `ensureHighlighter` (for tests/diagnostics). */
export const SHIKI_THEMES: readonly CodeThemeId[] = Object.keys(THEME_LOADERS) as CodeThemeId[];

// Explicit static import thunks keep Vite/Rollup code-splitting per language.
const LANGUAGE_LOADERS = {
  typescript: () => import('@shikijs/langs/typescript'),
  tsx: () => import('@shikijs/langs/tsx'),
  javascript: () => import('@shikijs/langs/javascript'),
  jsx: () => import('@shikijs/langs/jsx'),
  json: () => import('@shikijs/langs/json'),
  rust: () => import('@shikijs/langs/rust'),
  bash: () => import('@shikijs/langs/bash'),
  python: () => import('@shikijs/langs/python'),
  markdown: () => import('@shikijs/langs/markdown'),
  html: () => import('@shikijs/langs/html'),
  css: () => import('@shikijs/langs/css'),
  scss: () => import('@shikijs/langs/scss'),
  toml: () => import('@shikijs/langs/toml'),
  yaml: () => import('@shikijs/langs/yaml'),
  sql: () => import('@shikijs/langs/sql'),
  go: () => import('@shikijs/langs/go'),
  diff: () => import('@shikijs/langs/diff'),
  java: () => import('@shikijs/langs/java'),
  c: () => import('@shikijs/langs/c'),
  cpp: () => import('@shikijs/langs/cpp'),
};
type Language = keyof typeof LANGUAGE_LOADERS;

// Preserve Shiki aliases and the extra grammars shipped with C++. Never
// interpolate a model-provided language or file suffix into an import path.
const aliases = new Map<string, Language>([
  ['ts', 'typescript'], ['cts', 'typescript'], ['mts', 'typescript'],
  ['js', 'javascript'], ['cjs', 'javascript'], ['mjs', 'javascript'],
  ['rs', 'rust'], ['sh', 'bash'], ['shell', 'bash'], ['zsh', 'bash'], ['shellscript', 'bash'],
  ['py', 'python'], ['md', 'markdown'], ['yml', 'yaml'], ['c++', 'cpp'],
  ['cpp-macro', 'cpp'], ['regexp', 'cpp'], ['regex', 'cpp'], ['glsl', 'cpp'],
]);

export function bundledLanguage(raw: string): Language | null {
  const lang = normalizeLanguage(raw);
  return Object.hasOwn(LANGUAGE_LOADERS, lang) ? lang as Language : aliases.get(lang) ?? null;
}

/** Fenced languages rendered as plain escaped text without Shiki. */
const PLAIN_LANGUAGES = new Set(['', 'text', 'txt', 'plain', 'plaintext', 'console', 'output']);

let highlighter: Highlighter | null = null;
let engine: Promise<Highlighter> | null = null;
const languages = new Map<Language, Promise<boolean>>();

/** One regex engine. Keep all palettes available for synchronous appearance
 * changes while only registering grammars actually used in this window. */
async function createEngine(): Promise<Highlighter> {
  const [{ createHighlighterCore }, { createJavaScriptRegexEngine }, themes] = await Promise.all([
    import('shiki/core'),
    import('shiki/engine/javascript'),
    Promise.all(Object.values(THEME_LOADERS).map((load) => load())),
  ]);
  return createHighlighterCore({
    engine: createJavaScriptRegexEngine(), themes: themes.map((theme) => theme.default), langs: [],
  });
}

/** Readiness is language-specific after a partial load. */
export function isHighlighterReady(raw?: string): boolean {
  return highlighter !== null && (raw === undefined ||
    highlighter.getLoadedLanguages().includes(normalizeLanguage(raw)));
}

function loadLanguage(lang: Language): Promise<boolean> {
  const pending = languages.get(lang);
  if (pending) return pending;
  const request = Promise.all([engine ??= createEngine(), LANGUAGE_LOADERS[lang]()])
    .then(([instance, grammar]) => {
      // Commit synchronously so concurrent loads sharing embedded grammars
      // (HTML + JavaScript, C++ + C) always see a consistent registry.
      instance.loadLanguageSync(grammar.default);
      highlighter = instance;
      return true;
    })
    .catch(() => false);
  languages.set(lang, request);
  return request;
}

/** A failed grammar falls back to escaped text without disabling the rest.
 * Omit the language to explicitly prepare the entire bundled set. */
export async function ensureHighlighter(raw?: string): Promise<boolean> {
  if (raw === undefined) {
    const all = Object.keys(LANGUAGE_LOADERS) as Language[];
    return (await Promise.all(all.map(loadLanguage))).every(Boolean);
  }
  const lang = bundledLanguage(raw);
  return lang !== null && (isHighlighterReady(raw) || await loadLanguage(lang));
}

/**
 * Normalize a fenced info string (`{.ts} title="x"` → `ts`) into a language id.
 * Mirrors the TUI's fence parsing so the same fences highlight on both surfaces.
 */
export function normalizeLanguage(raw: string | null | undefined): string {
  const first = (raw ?? '').trim().split(/\s+/)[0] ?? '';
  return first.replace(/[{},.]/g, '').toLowerCase();
}

/** Whether a fenced language should always render as plain escaped text. */
export function isPlainLanguage(rawLang: string | null | undefined): boolean {
  return PLAIN_LANGUAGES.has(normalizeLanguage(rawLang));
}

/**
 * Highlight `code` with Shiki using the theme for the current resolved scheme
 * + preset (read from `<html data-resolved-scheme data-theme-preset>`).
 * Returns the highlighted `<pre>` HTML, or `null` when the highlighter is
 * still loading / the language is not bundled.
 */
export function highlightCode(code: string, rawLang: string): string | null {
  if (highlighter === null) {
    return null;
  }
  const lang = normalizeLanguage(rawLang);
  if (PLAIN_LANGUAGES.has(lang)) {
    return null;
  }
  try {
    if (!highlighter.getLoadedLanguages().includes(lang)) {
      return null;
    }
    return highlighter.codeToHtml(code, { lang, theme: currentShikiTheme() });
  } catch (error) {
    console.warn(`TruongCode: could not highlight \`${lang}\` code; using plain text.`, error);
    return null;
  }
}

/**
 * T92: tokenize `code` with the theme for the current resolved scheme +
 * preset (or an explicit `themeOverride` for tests/diagnostics) and return
 * one token array per input line. Returns `null` when the highlighter is not
 * ready, the language is not in the bundled subset, or tokenization fails —
 * callers fall back to plain escaped text (a single React text node).
 *
 * Pure JS regex engine, no HTML string: the Review diff renders each token's
 * `content` as a React text child, so `<script>`, event handlers and `&` are
 * escaped by React exactly like plain diff text. Token text is never parsed as
 * HTML and never reaches `dangerouslySetInnerHTML`.
 */
export function highlightTokens(
  code: string,
  rawLang: string,
  themeOverride?: CodeThemeId,
): HighlightToken[][] | null {
  if (highlighter === null) {
    return null;
  }
  const lang = normalizeLanguage(rawLang);
  if (PLAIN_LANGUAGES.has(lang)) {
    return null;
  }
  try {
    if (!highlighter.getLoadedLanguages().includes(lang)) {
      return null;
    }
    const result = highlighter.codeToTokens(code, {
      lang,
      theme: themeOverride ?? currentShikiTheme(),
    });
    return result.tokens.map((line) =>
      line.map((token) => ({
        content: token.content,
        ...(token.color !== undefined ? { color: token.color } : {}),
        ...(typeof token.fontStyle === 'number' ? { fontStyle: token.fontStyle } : {}),
      })),
    );
  } catch (error) {
    console.warn(`TruongCode: could not highlight \`${lang}\` code; using plain text.`, error);
    return null;
  }
}
