// Lazy Shiki highlighter for fenced Markdown code blocks and T92 Review diffs.
//
// Uses Shiki's JavaScript regex engine (`shiki/engine/javascript`) instead of
// the Oniguruma wasm build: the Tauri CSP is `default-src 'self'` (no
// `wasm-unsafe-eval`), so pure-JS tokenization keeps the strict CSP untouched
// and avoids shipping a second wasm asset. Language and theme registrations are
// dynamic imports. A supported code fence, source or diff requests just its
// active palette, language and dependencies. Prose never initializes the tokenizer.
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

import type { createHighlighterCore, GrammarState } from 'shiki/core';
import { prepareCppPatterns } from './cppHighlight';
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

// WebViews can retain failed module records. Only a later request for a
// missing palette retries its own packaged asset, with a fresh module key.
// URLs come from the build, never from a load error or a document.
function themeSource<T>(load: () => Promise<T>, url: string) {
  return (attempt: number): Promise<T> => attempt && import.meta.env.PROD
    ? import(/* @vite-ignore */ url + '?retry=' + attempt)
    : load();
}

const THEME_LOADERS = {
  'houston': themeSource(
    () => import('@shikijs/themes/houston'), '__packaged_theme__/houston',
  ),
  'tokyo-night': themeSource(
    () => import('@shikijs/themes/tokyo-night'), '__packaged_theme__/tokyo-night',
  ),
  'github-dark': themeSource(
    () => import('@shikijs/themes/github-dark'), '__packaged_theme__/github-dark',
  ),
  'gruvbox-dark-medium': themeSource(
    () => import('@shikijs/themes/gruvbox-dark-medium'), '__packaged_theme__/gruvbox-dark-medium',
  ),
  'github-light-high-contrast': themeSource(
    () => import('@shikijs/themes/github-light-high-contrast'), '__packaged_theme__/github-light-high-contrast',
  ),
} satisfies Record<CodeThemeId, (attempt: number) => Promise<unknown>>;

/** All packaged themes, loaded together only by explicit full preparation. */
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
  // Requesting just one of C++'s embedded grammars should not warm C++.
  regexp: () => import('@shikijs/langs/regexp'),
  glsl: () => import('@shikijs/langs/glsl'),
};
type Language = keyof typeof LANGUAGE_LOADERS;

// Preserve Shiki aliases and the extra grammars shipped with C++. Never
// interpolate a model-provided language or file suffix into an import path.
const aliases = new Map<string, Language>([
  ['ts', 'typescript'], ['cts', 'typescript'], ['mts', 'typescript'],
  ['js', 'javascript'], ['cjs', 'javascript'], ['mjs', 'javascript'],
  ['rs', 'rust'], ['sh', 'bash'], ['shell', 'bash'], ['zsh', 'bash'], ['shellscript', 'bash'],
  ['py', 'python'], ['md', 'markdown'], ['yml', 'yaml'], ['c++', 'cpp'],
  ['cpp-macro', 'cpp'], ['regex', 'regexp'],
]);

export function bundledLanguage(raw: string): Language | null {
  const lang = normalizeLanguage(raw);
  return Object.hasOwn(LANGUAGE_LOADERS, lang) ? lang as Language : aliases.get(lang) ?? null;
}

/** Fenced languages rendered as plain escaped text without Shiki. */
const PLAIN_LANGUAGES = new Set(['', 'text', 'txt', 'plain', 'plaintext', 'console', 'output']);

let highlighter: Highlighter | null = null;
let engine: ReturnType<typeof createEngine> | null = null;
const languages = new Map<Language, Promise<boolean>>();

const themes = new Map<CodeThemeId, Promise<boolean>>();
const failedThemes = new Map<CodeThemeId, { attempts: number; waiting: Set<() => void> }>();

/** One engine with independent grammar and palette registration. */
async function createEngine() {
  const [{ createHighlighterCore }, { createJavaScriptRegexEngine, defaultJavaScriptRegexConstructor }] = await Promise.all([
    import('shiki/core'),
    import('shiki/engine/javascript'),
  ]);
  const engine = createJavaScriptRegexEngine({
    regexConstructor(pattern) {
      // On WebKit, compiling Unicode sets for TypeScript identifiers can
      // exhaust Shiki's 500 ms line budget. Its u-mode compiler handles
      // these classes cheaply. Scoped case flags still need the native
      // target, e.g. to preserve the distinction between HTML tag names.
      if ((pattern.includes('[:alpha:]') || pattern.includes('[:alnum:]')) && !/\(\?[a-z-]*i/.test(pattern)) {
        try {
          return defaultJavaScriptRegexConstructor(pattern, { target: 'ES2018', accuracy: 'strict' });
        } catch {
          // Intersections and other newer constructs require the full engine.
        }
      }
      return defaultJavaScriptRegexConstructor(pattern);
    },
  });
  const instance = await createHighlighterCore({ engine, themes: [], langs: [] });
  // Use the scanner's existing string cache and the exact same compiler,
  // including the WebKit compatibility rules above.
  return { instance, prepareCpp: () => prepareCppPatterns(pattern => engine.createScanner([pattern])) };
}

function loadTheme(id: CodeThemeId): Promise<boolean> {
  const pending = themes.get(id);
  if (pending) return pending;
  const failed = failedThemes.get(id);
  const request = Promise.all([engine ??= createEngine(), THEME_LOADERS[id](failed?.attempts ?? 0)])
    .then(([{ instance }, theme]) => {
      instance.loadThemeSync(theme.default);
      return instance.getLoadedThemes().includes(id);
    })
    .catch(() => false)
    .then((ready) => {
      if (!ready) {
        themes.delete(id);
        const retry = failed ?? { attempts: 0, waiting: new Set<() => void>() };
        retry.attempts++;
        failedThemes.set(id, retry);
      } else if (failed) {
        failedThemes.delete(id);
        for (const notify of failed.waiting) notify();
      }
      return ready;
    });
  themes.set(id, request);
  return request;
}

/** A later code block may recover a palette that an earlier one needed.
 * Never retain code or start another load from an error callback. */
export function onThemeRecovery(id: CodeThemeId, refresh: () => void) {
  const failed = failedThemes.get(id);
  if (!failed) return;
  failed.waiting.add(refresh);
  return () => { failed.waiting.delete(refresh); };
}

/** Never show a previous theme's colors while the active one is loading. */
export function isHighlighterReady(raw?: string, theme = currentShikiTheme()): boolean {
  return highlighter !== null && highlighter.getLoadedThemes().includes(theme) &&
    (raw === undefined || highlighter.getLoadedLanguages().includes(normalizeLanguage(raw)));
}

function loadLanguage(lang: Language): Promise<boolean> {
  const pending = languages.get(lang);
  if (pending) return pending;
  const request = Promise.all([engine ??= createEngine(), LANGUAGE_LOADERS[lang]()])
    .then(async ([{ instance, prepareCpp }, grammar]) => {
      if (lang === 'cpp') await prepareCpp();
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
    return (await Promise.all([...SHIKI_THEMES.map(loadTheme), ...all.map(loadLanguage)])).every(Boolean);
  }
  const lang = bundledLanguage(raw);
  if (!lang) return false;
  const theme = currentShikiTheme();
  // Another language may already have registered this grammar as an
  // embedded dependency, even when switching to a previously unused theme.
  if (highlighter?.getLoadedLanguages().includes(normalizeLanguage(raw))) return loadTheme(theme);
  const [grammar, palette] = await Promise.all([loadLanguage(lang), loadTheme(theme)]);
  return grammar && palette;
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
    const theme = currentShikiTheme();
    if (!isHighlighterReady(lang, theme)) return null;
    return highlighter.codeToHtml(code, { lang, theme });
  } catch (error) {
    console.warn(`TruongCode: could not highlight \`${lang}\` code; using plain text.`, error);
    return null;
  }
}

/** Continue a single grammar through successive groups of whole lines.
 * Keep only the grammar state. The caller owns the original selectable text. */
export function pageTokenizer(rawLang: string, theme: CodeThemeId) {
  const lang = normalizeLanguage(rawLang);
  let grammarState: GrammarState | undefined;
  return (code: string) => {
    if (!highlighter || !isHighlighterReady(lang, theme)) return null;
    try {
      const result = highlighter.codeToTokens(code, { lang, theme, grammarState });
      if (!result.grammarState) return null;
      grammarState = result.grammarState;
      return result;
    } catch {
      return null;
    }
  };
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
    const theme = themeOverride ?? currentShikiTheme();
    if (!isHighlighterReady(lang, theme)) return null;
    const result = highlighter.codeToTokens(code, { lang, theme });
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
