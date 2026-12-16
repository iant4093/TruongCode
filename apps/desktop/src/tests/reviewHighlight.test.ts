// T92 — unit tests for the Review diff syntax-highlighting layer:
// path→language detection, the bundled-language guard, size/line caps and
// plain fallbacks, per-hunk old/new side tokenization + line mapping, exact
// raw-text verification, XSS-safe token content (`<script>`, `onerror`, `&`),
// theme awareness (dark vs light), and same-style segment merging.
import { beforeAll, describe, expect, it } from 'vitest';
import { parseUnifiedDiff } from '../lib/diff';
import {
  ensureHighlighter,
  highlightTokens,
  isHighlighterReady,
} from '../lib/highlight';
import {
  buildReviewHighlight,
  countReviewChangedLines,
  mergeHighlightSegments,
  REVIEW_HIGHLIGHT_LANGUAGES,
  REVIEW_HIGHLIGHT_MAX_BYTES,
  REVIEW_HIGHLIGHT_MAX_CHANGED_LINES,
  reviewDiffByteLength,
  reviewHighlightFallbackReason,
  reviewHighlightKey,
  reviewLanguageForPath,
} from '../lib/reviewHighlight';

const APP_DIFF = [
  '--- a/src/app.ts',
  '+++ b/src/app.ts',
  '@@ -1,3 +1,4 @@',
  ' const keep = 1;',
  '-const oldValue = 1;',
  '+const newValue = 2;',
  '+const extra = oldValue;',
  ' export default keep;',
  '',
].join('\n');

const HUNK_LINES = [
  'const keep = 1;',
  'const oldValue = 1;',
  'const newValue = 2;',
  'const extra = oldValue;',
  'export default keep;',
];

function addedDiff(lines: number, path = 'src/big.ts'): string {
  return [
    `--- /dev/null`,
    `+++ b/${path}`,
    `@@ -0,0 +1,${lines} @@`,
    ...Array.from({ length: lines }, (_, index) => `+const n${index} = ${index};`),
    '',
  ].join('\n');
}

beforeAll(async () => {
  const ok = await ensureHighlighter();
  expect(ok).toBe(true);
  expect(isHighlighterReady()).toBe(true);
});

describe('reviewLanguageForPath — path/extension → bundled Shiki language', () => {
  it.each([
    ['src/app.ts', 'typescript'],
    ['src/app.mts', 'typescript'],
    ['src/app.cts', 'typescript'],
    ['src/App.tsx', 'tsx'],
    ['src/app.js', 'javascript'],
    ['src/app.mjs', 'javascript'],
    ['src/app.cjs', 'javascript'],
    ['src/App.jsx', 'jsx'],
    ['package.json', 'json'],
    ['tsconfig.jsonc', 'json'],
    ['README.md', 'markdown'],
    ['docs/page.mdx', 'markdown'],
    ['src/styles.css', 'css'],
    ['src/styles.scss', 'scss'],
    ['public/index.html', 'html'],
    ['public/index.htm', 'html'],
    ['crates/core/src/lib.rs', 'rust'],
    ['scripts/tool.py', 'python'],
    ['types.pyi', 'python'],
    ['cmd/server/main.go', 'go'],
    ['scripts/deploy.sh', 'bash'],
    ['scripts/deploy.bash', 'bash'],
    ['scripts/deploy.zsh', 'bash'],
    ['scripts/deploy.ksh', 'bash'],
    ['config/models.yaml', 'yaml'],
    ['config/models.yml', 'yaml'],
    ['config/models.toml', 'toml'],
    ['migrations/001.sql', 'sql'],
    ['src/Main.java', 'java'],
    ['src/main.c', 'c'],
    ['include/header.h', 'c'],
    ['src/main.cpp', 'cpp'],
    ['src/main.cc', 'cpp'],
    ['src/main.cxx', 'cpp'],
    ['include/header.hpp', 'cpp'],
    ['include/header.hh', 'cpp'],
    ['include/header.hxx', 'cpp'],
    ['changes.diff', 'diff'],
    ['changes.patch', 'diff'],
  ])('%s → %s', (path, language) => {
    expect(reviewLanguageForPath(path)).toBe(language);
  });

  it('is case-insensitive on the extension and handles Windows separators', () => {
    expect(reviewLanguageForPath('src/App.TSX')).toBe('tsx');
    expect(reviewLanguageForPath('C:\\repo\\src\\main.RS')).toBe('rust');
    expect(reviewLanguageForPath('src/app.test.ts')).toBe('typescript');
  });

  it('returns null for unknown/no extension, dotfiles and empty paths', () => {
    for (const path of [
      'notes.txt',
      'Makefile',
      'Dockerfile',
      '.bashrc',
      'src/component.vue',
      'src/component.svelte',
      'src/logo.png',
      'src/file.',
      '',
      '   ',
      null,
      undefined,
    ]) {
      expect(reviewLanguageForPath(path)).toBeNull();
    }
  });

  it('maps only languages the lazy highlighter actually bundles', () => {
    expect(REVIEW_HIGHLIGHT_LANGUAGES).toEqual(
      expect.arrayContaining([
        'typescript',
        'tsx',
        'javascript',
        'jsx',
        'json',
        'markdown',
        'css',
        'html',
        'rust',
        'python',
        'go',
        'bash',
        'yaml',
        'toml',
        'sql',
        'java',
        'c',
        'cpp',
        'diff',
      ]),
    );
    for (const language of REVIEW_HIGHLIGHT_LANGUAGES) {
      const tokens = highlightTokens('x', language, 'houston');
      expect(tokens, `language ${language} should be loaded`).not.toBeNull();
      expect(tokens?.[0]?.map((token) => token.content).join('')).toBe('x');
    }
  });
});

describe('buildReviewHighlight — hunk tokenization and exact line mapping', () => {
  it('highlights add, context and removed lines while reproducing exact raw text', () => {
    const files = parseUnifiedDiff(APP_DIFF);
    const map = buildReviewHighlight(APP_DIFF, 'src/app.ts', {
      parsed: files,
      theme: 'houston',
      ready: true,
    });
    expect(map).not.toBeNull();
    for (let lineIndex = 0; lineIndex < HUNK_LINES.length; lineIndex += 1) {
      const segments = map?.get(reviewHighlightKey(0, 0, lineIndex));
      expect(segments, `line ${lineIndex}`).toBeDefined();
      expect(segments?.map((segment) => segment.text).join('')).toBe(HUNK_LINES[lineIndex]);
    }
    // The removed (old-side) line is highlighted with the same grammar: its
    // `const` token carries the theme keyword colour.
    const removed = map?.get(reviewHighlightKey(0, 0, 1)) ?? [];
    const added = map?.get(reviewHighlightKey(0, 0, 2)) ?? [];
    expect(removed[0]?.text).toBe('const');
    expect(added[0]?.text).toBe('const');
    expect(removed[0]?.color).toBe(added[0]?.color);
    expect(removed[0]?.color).toMatch(/^#[0-9a-fA-F]{6}$/);
    // `oldValue` vs `newValue` are distinct token/segment runs, not one text node.
    expect(removed.length).toBeGreaterThan(1);
    expect(added.length).toBeGreaterThan(1);
    expect(map?.size).toBe(HUNK_LINES.length);
  });

  it('tokenizes old side without added lines and new side without removed lines', () => {
    // A removed line opens a `/*` comment; the new side must not see it.
    const diff = [
      '--- a/src/app.ts',
      '+++ b/src/app.ts',
      '@@ -1,2 +1,2 @@',
      '-/* old comment',
      '-still old comment */',
      '+const fresh = 1;',
      ' export default fresh;',
      '',
    ].join('\n');
    const map = buildReviewHighlight(diff, 'src/app.ts', {
      theme: 'houston',
      ready: true,
    });
    expect(map).not.toBeNull();
    const addedLine = map?.get(reviewHighlightKey(0, 0, 2)) ?? [];
    const keyword = addedLine.find((segment) => segment.text === 'const');
    expect(keyword, 'new-side `const` must be highlighted as a keyword').toBeDefined();
    const expected = highlightTokens('const fresh = 1;', 'typescript', 'houston')?.[0]?.[0];
    expect(keyword?.color).toBe(expected?.color);
    // Removed comment lines keep their raw text.
    for (const [lineIndex, raw] of [
      [0, '/* old comment'],
      [1, 'still old comment */'],
      [2, 'const fresh = 1;'],
      [3, 'export default fresh;'],
    ] as const) {
      const segments = map?.get(reviewHighlightKey(0, 0, lineIndex)) ?? [];
      expect(segments.map((segment) => segment.text).join('')).toBe(raw);
    }
  });

  it('maps multiple hunks and multiple files by file/hunk/line key', () => {
    const diff = [
      'diff --git a/a.ts b/a.ts',
      '--- a/a.ts',
      '+++ b/a.ts',
      '@@ -1 +1 @@',
      '-const a = 1;',
      '+const a = 2;',
      '@@ -10 +10 @@',
      '-const b = 1;',
      '+const b = 2;',
      'diff --git a/b.ts b/b.ts',
      '--- a/b.ts',
      '+++ b/b.ts',
      '@@ -1 +1 @@',
      '-const c = 1;',
      '+const c = 2;',
      '',
    ].join('\n');
    const files = parseUnifiedDiff(diff);
    expect(files).toHaveLength(2);
    const map = buildReviewHighlight(diff, 'src/app.ts', {
      parsed: files,
      theme: 'houston',
      ready: true,
    });
    expect(map).not.toBeNull();
    for (const key of ['0:0:0', '0:0:1', '0:1:0', '0:1:1', '1:0:0', '1:0:1']) {
      expect(map?.has(key), key).toBe(true);
    }
    expect(map?.has('0:0:2')).toBe(false);
    expect(map?.get('1:0:1')?.map((segment) => segment.text).join('')).toBe('const c = 2;');
  });

  it('uses the theme for token colours (dark vs light)', () => {
    const dark = buildReviewHighlight(APP_DIFF, 'src/app.ts', {
      theme: 'houston',
      ready: true,
    });
    const light = buildReviewHighlight(APP_DIFF, 'src/app.ts', {
      theme: 'github-light-high-contrast',
      ready: true,
    });
    const darkConst = dark?.get(reviewHighlightKey(0, 0, 2))?.[0];
    const lightConst = light?.get(reviewHighlightKey(0, 0, 2))?.[0];
    expect(darkConst?.text).toBe('const');
    expect(lightConst?.text).toBe('const');
    expect(darkConst?.color).toMatch(/^#[0-9a-fA-F]{6}$/);
    expect(lightConst?.color).toMatch(/^#[0-9a-fA-F]{6}$/);
    expect(darkConst?.color).not.toBe(lightConst?.color);
    // Colours match a direct Shiki call with the same theme.
    expect(darkConst?.color).toBe(highlightTokens('const newValue = 2;', 'typescript', 'houston')?.[0]?.[0]?.color);
    expect(lightConst?.color).toBe(
      highlightTokens('const newValue = 2;', 'typescript', 'github-light-high-contrast')?.[0]?.[0]?.color,
    );
  });

  it('returns null when the highlighter is not ready or the language is unknown', () => {
    expect(
      buildReviewHighlight(APP_DIFF, 'src/app.ts', { ready: false }),
    ).toBeNull();
    expect(buildReviewHighlight(APP_DIFF, 'notes.txt')).toBeNull();
    expect(buildReviewHighlight('', 'src/app.ts')).toBeNull();
    expect(buildReviewHighlight('--- a/a.ts\n+++ b/a.ts\n', 'src/app.ts')).toBeNull();
  });

  it('falls back to plain for oversized or too-many-changed-lines diffs', () => {
    // Boundary: exactly the changed-line cap is still eligible.
    const atCap = addedDiff(REVIEW_HIGHLIGHT_MAX_CHANGED_LINES);
    expect(reviewHighlightFallbackReason(atCap, 'src/big.ts')).toBeNull();
    const overCap = addedDiff(REVIEW_HIGHLIGHT_MAX_CHANGED_LINES + 1);
    expect(reviewHighlightFallbackReason(overCap, 'src/big.ts')).toBe('too-many-changed-lines');
    expect(
      buildReviewHighlight(overCap, 'src/big.ts', { theme: 'houston', ready: true }),
    ).toBeNull();

    const huge = addedDiff(2) + 'x'.repeat(REVIEW_HIGHLIGHT_MAX_BYTES + 1);
    expect(reviewDiffByteLength(huge)).toBeGreaterThan(REVIEW_HIGHLIGHT_MAX_BYTES);
    expect(reviewHighlightFallbackReason(huge, 'src/big.ts')).toBe('too-large');
    expect(
      buildReviewHighlight(huge, 'src/big.ts', { theme: 'houston', ready: true }),
    ).toBeNull();

    // Unknown language wins before any size consideration.
    expect(reviewHighlightFallbackReason(huge, 'notes.txt')).toBe('unknown-language');
  });

  it('counts only added/removed lines (headers and context are free)', () => {
    const files = parseUnifiedDiff(APP_DIFF);
    expect(countReviewChangedLines(files)).toBe(3);
    expect(countReviewChangedLines(parseUnifiedDiff(addedDiff(12)))).toBe(12);
    expect(countReviewChangedLines([])).toBe(0);
  });
});

describe('XSS / escaping — untrusted diff text stays token text', () => {
  const XSS_DIFF = [
    '--- a/src/xss.ts',
    '+++ b/src/xss.ts',
    '@@ -1,2 +1,3 @@',
    ' const safe = "&amp;";',
    '+const evil = "<script>window.__xss = 1;<\/script>";',
    '+const img = \'<img src=x onerror="window.__xss = 2">\';',
    ' export default evil;',
    '',
  ].join('\n');
  const XSS_LINES = [
    'const safe = "&amp;";',
    'const evil = "<script>window.__xss = 1;</script>";',
    'const img = \'<img src=x onerror="window.__xss = 2">\';',
    'export default evil;',
  ];

  it('keeps HTML/JS payloads verbatim in token content (nothing is interpreted)', () => {
    const map = buildReviewHighlight(XSS_DIFF, 'src/xss.ts', {
      theme: 'houston',
      ready: true,
    });
    expect(map).not.toBeNull();
    XSS_LINES.forEach((raw, lineIndex) => {
      const segments = map?.get(reviewHighlightKey(0, 0, lineIndex)) ?? [];
      expect(segments.map((segment) => segment.text).join('')).toBe(raw);
      expect(segments.some((segment) => segment.text.includes('<script>'))).toBe(
        raw.includes('<script>'),
      );
    });
    const allText = Array.from(map?.values() ?? [])
      .flat()
      .map((segment) => segment.text)
      .join('');
    expect(allText).toContain('<script>');
    expect(allText).toContain('onerror="window.__xss = 2"');
    expect(allText).toContain('&amp;');
    // Tokens carry only text/colour/style fields — no HTML strings or attrs.
    for (const segment of map?.values() ?? []) {
      for (const token of segment) {
        expect(Object.keys(token).sort()).toEqual(
          expect.arrayContaining(['text']),
        );
        expect(Object.keys(token).every((key) =>
          ['text', 'color', 'italic', 'bold', 'underline', 'strike'].includes(key),
        )).toBe(true);
      }
    }
  });
});

describe('mergeHighlightSegments — fewer DOM spans, identical text', () => {
  it('merges adjacent same-style tokens and keeps styled runs separate', () => {
    const merged = mergeHighlightSegments([
      { text: 'const', color: '#111111' },
      { text: ' ', color: '#111111' },
      { text: 'x', color: '#222222' },
      { text: '', color: '#222222' },
      { text: ' = ', color: '#222222' },
      { text: '1', color: '#333333', bold: true },
      { text: ';', color: '#333333', bold: true },
    ]);
    expect(merged).toEqual([
      { text: 'const ', color: '#111111' },
      { text: 'x = ', color: '#222222' },
      { text: '1;', color: '#333333', bold: true },
    ]);
    expect(merged.map((segment) => segment.text).join('')).toBe('const x = 1;');
  });

  it('preserves every style flag and never mutates input segments', () => {
    const input = [
      { text: 'a', color: '#111111', italic: true },
      { text: 'b', color: '#111111', italic: true },
      { text: 'c', color: '#111111', underline: true, strike: true },
    ];
    const merged = mergeHighlightSegments(input);
    expect(merged).toEqual([
      { text: 'ab', color: '#111111', italic: true },
      { text: 'c', color: '#111111', underline: true, strike: true },
    ]);
    expect(input[0]).toEqual({ text: 'a', color: '#111111', italic: true });
  });
});
