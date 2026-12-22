// T92 — syntax highlighting for the Review diff.
//
// Pure, DOM-safe helpers on top of the lazy Shiki highlighter (`highlight.ts`):
//   * detect a file's language from its path (extension map for the bundled
//     subset; unknown paths stay plain);
//   * cap the work for huge files (> 500 changed lines or > 1 MiB of diff text
//     stay plain — no chunked/diff-aware tokenization yet);
//   * tokenize each hunk's old side (context + removed lines) and new side
//     (context + added lines) separately, so removed lines are highlighted
//     with the same language/grammar without mixing old and new code;
//   * return plain token segments keyed by `fileIndex:hunkIndex:lineIndex`.
//
// Every highlighted line is verified: the concatenated token text must equal
// the parsed raw line text exactly. Any mismatch falls back to the plain text
// node, so selection quoting (T49), comment anchors (T77) and copy always see
// the exact raw line. Tokens are data, not HTML: the component renders them as
// React text children (never `dangerouslySetInnerHTML`), so file content such
// as `<script>alert(1)</script>`, `onerror=` or `&amp;` is escaped as text.

import { parseUnifiedDiff, type DiffFile } from './diff';
import {
  highlightTokens,
  isHighlighterReady,
  type HighlightToken,
} from './highlight';
import type { CodeThemeId } from './themes';

/** Files whose diff has more changed lines than this stay plain. */
export const REVIEW_HIGHLIGHT_MAX_CHANGED_LINES = 500;
/** Files whose diff text exceeds this many UTF-8 bytes stay plain (1 MiB). */
export const REVIEW_HIGHLIGHT_MAX_BYTES = 1024 * 1024;

/**
 * Extension → bundled Shiki language id. Deliberately explicit: anything not
 * in this table (or not loaded by `highlight.ts`) renders as plain text.
 */
const EXTENSION_LANGUAGES: Readonly<Record<string, string>> = {
  // TypeScript / JavaScript
  ts: 'typescript',
  mts: 'typescript',
  cts: 'typescript',
  tsx: 'tsx',
  js: 'javascript',
  mjs: 'javascript',
  cjs: 'javascript',
  jsx: 'jsx',
  // Data / config
  json: 'json',
  jsonc: 'json',
  yaml: 'yaml',
  yml: 'yaml',
  toml: 'toml',
  // Markup / styles
  md: 'markdown',
  markdown: 'markdown',
  mdx: 'markdown',
  css: 'css',
  scss: 'scss',
  html: 'html',
  htm: 'html',
  // Systems / backend
  rs: 'rust',
  go: 'go',
  py: 'python',
  pyi: 'python',
  java: 'java',
  c: 'c',
  h: 'c',
  cpp: 'cpp',
  cc: 'cpp',
  cxx: 'cpp',
  hpp: 'cpp',
  hh: 'cpp',
  hxx: 'cpp',
  // Shell / query / patch
  sh: 'bash',
  bash: 'bash',
  zsh: 'bash',
  ksh: 'bash',
  sql: 'sql',
  diff: 'diff',
  patch: 'diff',
};

/** Bundled Shiki language ids the Review size/language map can produce. */
export const REVIEW_HIGHLIGHT_LANGUAGES: readonly string[] = Array.from(
  new Set(Object.values(EXTENSION_LANGUAGES)),
);

/**
 * Detect the Shiki language for a review file path (new/current path).
 * Returns `null` when the extension is unknown/absent; callers render plain.
 * `.h` maps to C and `.hpp`/`.hh`/`.hxx` to C++ (documented best effort).
 */
export function reviewLanguageForPath(path: string | null | undefined): string | null {
  if (typeof path !== 'string') return null;
  const clean = path.replace(/\\/g, '/').trim();
  if (clean.length === 0) return null;
  const base = clean.slice(clean.lastIndexOf('/') + 1);
  const dot = base.lastIndexOf('.');
  // Dotfiles (`.bashrc`) and a trailing dot have no extension.
  if (dot <= 0 || dot === base.length - 1) return null;
  const extension = base.slice(dot + 1).toLowerCase();
  return EXTENSION_LANGUAGES[extension] ?? null;
}

/** One rendered highlight segment: text plus the token's theme styling. */
export interface ReviewHighlightSegment {
  text: string;
  color?: string;
  italic?: boolean;
  bold?: boolean;
  underline?: boolean;
  strike?: boolean;
}

/** Highlight segments keyed by `fileIndex:hunkIndex:lineIndex`. */
export type ReviewHighlightMap = ReadonlyMap<string, readonly ReviewHighlightSegment[]>;

/** Key for one parsed diff line inside the map. */
export function reviewHighlightKey(
  fileIndex: number,
  hunkIndex: number,
  lineIndex: number,
): string {
  return `${fileIndex}:${hunkIndex}:${lineIndex}`;
}

/** UTF-8 byte length of the diff text (falls back to code units if unavailable). */
export function reviewDiffByteLength(diff: string): number {
  if (typeof TextEncoder !== 'undefined') {
    return new TextEncoder().encode(diff).length;
  }
  return diff.length;
}

/** Count added + removed lines across parsed diff files. */
export function countReviewChangedLines(files: readonly DiffFile[]): number {
  let changed = 0;
  for (const file of files) {
    for (const hunk of file.hunks) {
      for (const line of hunk.lines) {
        if (line.kind !== 'context') changed += 1;
      }
    }
  }
  return changed;
}

/** Why a review diff stays plain (or `null` when it is eligible). */
export type ReviewHighlightFallbackReason =
  | 'unknown-language'
  | 'too-large'
  | 'too-many-changed-lines';

/**
 * Pure eligibility check for highlighting one file's diff. Unknown paths,
 * >1 MiB of diff text and >500 changed lines all fall back to plain text.
 */
export function reviewHighlightFallbackReason(
  diff: string,
  path: string | null | undefined,
  parsed?: readonly DiffFile[],
): ReviewHighlightFallbackReason | null {
  if (reviewLanguageForPath(path) === null) return 'unknown-language';
  if (reviewDiffByteLength(diff) > REVIEW_HIGHLIGHT_MAX_BYTES) return 'too-large';
  const files = parsed ?? parseUnifiedDiff(diff);
  if (countReviewChangedLines(files) > REVIEW_HIGHLIGHT_MAX_CHANGED_LINES) {
    return 'too-many-changed-lines';
  }
  return null;
}

function tokenToSegment(token: HighlightToken): ReviewHighlightSegment {
  const fontStyle = token.fontStyle ?? 0;
  return {
    text: token.content,
    ...(token.color !== undefined ? { color: token.color } : {}),
    ...(fontStyle & 1 ? { italic: true } : {}),
    ...(fontStyle & 2 ? { bold: true } : {}),
    ...(fontStyle & 4 ? { underline: true } : {}),
    ...(fontStyle & 8 ? { strike: true } : {}),
  };
}

function segmentsForLine(
  tokens: readonly HighlightToken[] | undefined,
  raw: string,
): ReviewHighlightSegment[] | null {
  const lineTokens = tokens ?? [];
  const segments: ReviewHighlightSegment[] = [];
  for (const token of lineTokens) {
    if (token.content.length === 0) continue;
    segments.push(tokenToSegment(token));
  }
  // Exactness guard: highlighted text must reproduce the parsed raw line.
  // A mismatch means plain text is the honest fallback for this line.
  if (segments.map((segment) => segment.text).join('') !== raw) return null;
  return segments;
}

/** Keep multiline grammar state and verify exact text before rendering. */
export function tokenizeLines(
  lines: readonly string[],
  language: string,
  theme?: CodeThemeId,
): ReviewHighlightSegment[][] | null {
  if (lines.length === 0) return [];
  const tokens = highlightTokens(lines.join('\n'), language, theme);
  if (tokens === null || tokens.length !== lines.length) return null;
  const result: ReviewHighlightSegment[][] = [];
  for (let index = 0; index < lines.length; index += 1) {
    const segments = segmentsForLine(tokens[index], lines[index] ?? '');
    if (segments === null) return null;
    result.push(segments);
  }
  return result;
}

export interface BuildReviewHighlightOptions {
  /** Parsed diff (`parseUnifiedDiff(diff)`) when the caller already has it. */
  parsed?: readonly DiffFile[];
  /** Override the Shiki theme (tests/diagnostics); defaults to the live theme. */
  theme?: CodeThemeId;
  /** Readiness override for tests; defaults to checking this grammar and theme. */
  ready?: boolean;
}

/**
 * Tokenize one file's diff for syntax highlighting.
 *
 * Returns `null` (render plain) when the highlighter is not ready, the path
 * has no bundled language, the size/line caps are exceeded, or tokenization
 * fails / does not reproduce the raw line text exactly.
 *
 * Old side = context + removed lines; new side = context + added lines. Each
 * side of each hunk is tokenized in one Shiki call (O(hunks) calls, O(lines)
 * work), then mapped back to the parsed line indices. Context rows take the
 * new-side tokens. Highlighting is derived only: the parsed diff stays the
 * single source of truth for line text, anchors and copy.
 */
export function buildReviewHighlight(
  diff: string,
  path: string | null | undefined,
  options: BuildReviewHighlightOptions = {},
): ReviewHighlightMap | null {
  const language = reviewLanguageForPath(path);
  if (language === null) return null;
  if ((options.ready ?? isHighlighterReady(language, options.theme)) !== true) return null;
  const files = options.parsed ?? parseUnifiedDiff(diff);
  if (reviewHighlightFallbackReason(diff, path, files) !== null) return null;
  const map = new Map<string, readonly ReviewHighlightSegment[]>();
  try {
    for (let fileIndex = 0; fileIndex < files.length; fileIndex += 1) {
      const file = files[fileIndex];
      if (!file) continue;
      for (let hunkIndex = 0; hunkIndex < file.hunks.length; hunkIndex += 1) {
        const hunk = file.hunks[hunkIndex];
        if (!hunk) continue;
        const oldLines: string[] = [];
        const oldOrder: number[] = [];
        const newLines: string[] = [];
        const newOrder: number[] = [];
        hunk.lines.forEach((line, lineIndex) => {
          if (line.kind !== 'add') {
            oldLines.push(line.text);
            oldOrder.push(lineIndex);
          }
          if (line.kind !== 'remove') {
            newLines.push(line.text);
            newOrder.push(lineIndex);
          }
        });
        const oldTokens = tokenizeLines(oldLines, language, options.theme);
        const newTokens = tokenizeLines(newLines, language, options.theme);
        if (oldTokens === null || newTokens === null) return null;
        oldOrder.forEach((lineIndex, order) => {
          const segments = oldTokens[order];
          if (segments !== undefined) {
            map.set(reviewHighlightKey(fileIndex, hunkIndex, lineIndex), segments);
          }
        });
        // Context rows exist on both sides; the new side wins (same text).
        newOrder.forEach((lineIndex, order) => {
          const segments = newTokens[order];
          if (segments !== undefined) {
            map.set(reviewHighlightKey(fileIndex, hunkIndex, lineIndex), segments);
          }
        });
      }
    }
  } catch {
    return null;
  }
  return map.size > 0 ? map : null;
}

/**
 * Split a highlight segment list into runs that share the same style. Shiki
 * emits many tiny tokens (punctuation/whitespace) — merging adjacent tokens
 * with identical styling keeps the DOM light without changing textContent.
 */
export function mergeHighlightSegments(
  segments: readonly ReviewHighlightSegment[],
): ReviewHighlightSegment[] {
  const merged: ReviewHighlightSegment[] = [];
  for (const segment of segments) {
    if (segment.text.length === 0) continue;
    const previous = merged[merged.length - 1];
    if (
      previous !== undefined &&
      previous.color === segment.color &&
      previous.italic === segment.italic &&
      previous.bold === segment.bold &&
      previous.underline === segment.underline &&
      previous.strike === segment.strike
    ) {
      merged[merged.length - 1] = { ...previous, text: previous.text + segment.text };
    } else {
      merged.push({ ...segment });
    }
  }
  return merged;
}
