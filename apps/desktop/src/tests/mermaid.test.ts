// @vitest-environment jsdom
// T104 Mermaid helper tests: pure config/theme helpers (strict security,
// pinned limits, Dark/Light + preset palettes), unique render ids, friendly
// error copy, SVG sanitization, the lazy single-flight loader and the
// renderMermaidDiagram pipeline (initialize → render → sanitize, serialized
// queue). File-preview kind/model helpers for `.mmd`/`.mermaid` live here too.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  MERMAID_FONT_FAMILY,
  MERMAID_MAX_EDGES,
  MERMAID_MAX_TEXT_SIZE,
  MERMAID_SECURE_KEYS,
  MERMAID_SVG_SANITIZE_CONFIG,
  MermaidLoadError,
  applyInlineSvgStyles,
  ensureMermaid,
  friendlyMermaidError,
  isMermaidReady,
  isMermaidTooLargeError,
  mermaidConfigFor,
  mermaidStyleNonce,
  mermaidThemeFor,
  mermaidTooLargeMessage,
  nextMermaidRenderId,
  parseMermaidInlineStyle,
  prepareMermaidSvgForInsertion,
  sanitizeMermaidSvg,
} from '../lib/mermaid';
import {
  MERMAID_TRUNCATED_NOTICE,
  autoRefreshAllowed,
  defaultFileViewMode,
  isMediaPreviewKind,
  markdownMermaidAllowed,
  mermaidPreviewModel,
  previewKindForFile,
  previewKindLabel,
  previewToggleVisible,
} from '../lib/filePreview';
import { viewerLanguageLabel } from '../lib/files';
import type { WorkspaceFileContent } from '../contract';
import { currentResolvedScheme, currentThemePreset, themePreset } from '../lib/themes';

// Mock the actual `mermaid` package for the lazy-import/render pipeline tests.
// The factory increments an import counter so tests can prove nothing loads
// until the first render.
const mermaidMock = vi.hoisted(() => ({
  imports: 0,
  initializeCalls: [] as unknown[],
  renderCalls: [] as { id: string; code: string }[],
  svg:
    '<svg id="mermaid" role="graphics-document document" aria-label="Flow" viewBox="0 0 10 10">' +
    '<style>.node rect{fill:#242424}</style>' +
    '<text x="1" y="5">Hello</text>' +
    '<path d="M0 0L5 5" marker-end="url(#arrow)"></path>' +
    '</svg>',
  failOn: null as string | null,
}));

vi.mock('mermaid', () => {
  mermaidMock.imports += 1;
  return {
    default: {
      mermaidAPI: {},
      initialize(config: unknown) {
        mermaidMock.initializeCalls.push(config);
      },
      async render(id: string, code: string) {
        mermaidMock.renderCalls.push({ id, code });
        if (mermaidMock.failOn !== null && code.includes(mermaidMock.failOn)) {
          throw new Error('Parse error on line 1: bad syntax');
        }
        return {
          svg: mermaidMock.svg,
          diagramType: 'flowchart-v2',
          bindFunctions: () => undefined,
        };
      },
      async parse() {
        return { diagramType: 'flowchart-v2' };
      },
    },
  };
});

const file = (overrides: Partial<WorkspaceFileContent> = {}): WorkspaceFileContent => ({
  path: 'docs/flow.mmd',
  name: 'flow.mmd',
  dir: 'docs',
  extension: 'mmd',
  language: null,
  size: 40,
  mtime_ms: 1_700_000_000_000,
  truncated: false,
  binary: false,
  content: 'flowchart TD\n  A --> B\n',
  ...overrides,
});

beforeEach(() => {
  mermaidMock.failOn = null;
  mermaidMock.svg =
    '<svg id="mermaid" role="graphics-document document" aria-label="Flow" viewBox="0 0 10 10">' +
    '<style>.node rect{fill:#242424}</style>' +
    '<text x="1" y="5">Hello</text>' +
    '<path d="M0 0L5 5" marker-end="url(#arrow)"></path>' +
    '</svg>';
  mermaidMock.initializeCalls.length = 0;
  mermaidMock.renderCalls.length = 0;
  delete document.documentElement.dataset.resolvedScheme;
  delete document.documentElement.dataset.themePreset;
});

afterEach(() => {
  vi.restoreAllMocks();
});

// ---------------------------------------------------------------------------
// Kind detection / preview model / language label (T104)
// ---------------------------------------------------------------------------

describe('T104 Mermaid file preview detection', () => {
  it('maps .mmd/.mermaid (any case) to the Mermaid preview kind', () => {
    for (const name of ['flow.mmd', 'diagram.mermaid', 'UPPER.MMD', 'Mixed.Mermaid']) {
      const extension = name.slice(name.lastIndexOf('.') + 1).toLowerCase();
      const detected = previewKindForFile(file({ name, path: name, extension }));
      expect(detected, name).toBe('mermaid');
    }
    expect(previewKindForFile(null)).toBe('none');
    expect(previewKindForFile(file({ name: 'flow.txt', extension: 'txt' }))).toBe('none');
  });

  it('falls back to Source when a .mmd file is binary or has no extension', () => {
    expect(previewKindForFile(file({ binary: true }))).toBe('none');
    expect(previewKindForFile(file({ name: 'flow', extension: null }))).toBe('none');
    expect(previewKindForFile(file({ name: 'flow.mmd', extension: null, binary: true }))).toBe(
      'none',
    );
  });

  it('treats Mermaid as a text preview: Preview default, toggle shown, auto-refresh allowed', () => {
    expect(previewKindLabel('mermaid')).toBe('Mermaid preview');
    expect(defaultFileViewMode('mermaid')).toBe('preview');
    expect(previewToggleVisible('mermaid')).toBe(true);
    expect(isMediaPreviewKind('mermaid')).toBe(false);
    expect(autoRefreshAllowed('mermaid', 'preview')).toBe(true);
    expect(autoRefreshAllowed('mermaid', 'source')).toBe(true);
    expect(viewerLanguageLabel(file())).toBe('Mermaid');
    expect(viewerLanguageLabel(file({ name: 'flow.mermaid', extension: 'mermaid' }))).toBe(
      'Mermaid',
    );
    // A Rust language hint still wins when present.
    expect(viewerLanguageLabel(file({ language: 'Mermaid' }))).toBe('Mermaid');
  });

  it('enables Markdown mermaid fences for .md/.markdown only (never .mdx)', () => {
    expect(markdownMermaidAllowed(file({ name: 'notes.md', extension: 'md' }))).toBe(true);
    expect(markdownMermaidAllowed(file({ name: 'notes.markdown', extension: 'markdown' }))).toBe(
      true,
    );
    expect(markdownMermaidAllowed(file({ name: 'notes.mdx', extension: 'mdx' }))).toBe(false);
    expect(markdownMermaidAllowed(file({ name: 'flow.mmd', extension: 'mmd' }))).toBe(false);
    expect(
      markdownMermaidAllowed({ name: 'UPPER.MD', extension: null }),
    ).toBe(true);
    expect(
      markdownMermaidAllowed({ name: 'PAGE.MDX', extension: null }),
    ).toBe(false);
  });

  it('builds the Mermaid preview model: empty, renderable and truncated raw fallback', () => {
    expect(mermaidPreviewModel('', false)).toEqual({
      content: '',
      truncated: false,
      empty: true,
      renderable: false,
      fallbackText: null,
      notices: [],
    });
    expect(mermaidPreviewModel('  \n\t', false)).toMatchObject({ empty: true, renderable: false });

    const ready = mermaidPreviewModel('flowchart TD\n A --> B', false);
    expect(ready).toMatchObject({
      empty: false,
      renderable: true,
      fallbackText: null,
      notices: [],
    });

    const truncated = mermaidPreviewModel('flowchart TD\n A -->', true);
    expect(truncated.empty).toBe(false);
    expect(truncated.renderable).toBe(false);
    expect(truncated.fallbackText).toBe('flowchart TD\n A -->');
    expect(truncated.notices).toEqual([MERMAID_TRUNCATED_NOTICE]);
    expect(MERMAID_TRUNCATED_NOTICE).toContain('raw source');

    const emptyTruncated = mermaidPreviewModel('', true);
    expect(emptyTruncated).toMatchObject({
      empty: true,
      renderable: false,
      fallbackText: null,
      notices: [MERMAID_TRUNCATED_NOTICE],
    });
  });
});

// ---------------------------------------------------------------------------
// Theme + config helpers
// ---------------------------------------------------------------------------

describe('T104 Mermaid theme and strict config', () => {
  it('always configures strict mode, no HTML labels, no auto-run, no error rendering and pinned limits', () => {
    const config = mermaidConfigFor('dark', 'default');
    expect(config).toMatchObject({
      startOnLoad: false,
      securityLevel: 'strict',
      htmlLabels: false,
      suppressErrorRendering: true,
      maxTextSize: MERMAID_MAX_TEXT_SIZE,
      maxEdges: MERMAID_MAX_EDGES,
      logLevel: 'fatal',
      fontFamily: MERMAID_FONT_FAMILY,
      theme: 'dark',
      darkMode: true,
    });
    expect(MERMAID_MAX_TEXT_SIZE).toBe(50_000);
    expect(MERMAID_MAX_EDGES).toBe(500);
    const secure = config.secure as string[];
    for (const key of [
      'securityLevel',
      'startOnLoad',
      'maxTextSize',
      'maxEdges',
      'suppressErrorRendering',
      'htmlLabels',
      'dompurifyConfig',
      'arrowMarkerAbsolute',
      'theme',
      'themeVariables',
      'themeCSS',
      'fontFamily',
    ]) {
      expect(secure, key).toContain(key);
      expect(MERMAID_SECURE_KEYS, key).toContain(key);
    }
    // No click/loose configuration sneaks in.
    expect(config.securityLevel).not.toBe('loose');
    expect(config).not.toHaveProperty('click');
  });

  it('uses the dark preset tokens for the dark theme', () => {
    const config = mermaidConfigFor('dark', 'default');
    expect(config.theme).toBe('dark');
    expect(config.darkMode).toBe(true);
    expect(config.themeVariables).toMatchObject({
      background: '#171717',
      primaryColor: '#242424',
      primaryTextColor: '#ededed',
      lineColor: '#9a9a9a',
      textColor: '#ededed',
      nodeBorder: '#4a4a4a',
      edgeLabelBackground: '#171717',
    });
    const midnight = mermaidThemeFor('dark', 'midnight');
    const tokens = themePreset('midnight').tokens;
    expect(midnight.theme).toBe('dark');
    expect(midnight.themeVariables).toMatchObject({
      background: tokens.panel,
      primaryColor: tokens.card,
      primaryTextColor: tokens.textPrimary,
      lineColor: tokens.textMuted,
      clusterBkg: tokens.elevated,
      todayLineColor: tokens.accent,
    });
    expect(midnight.themeVariables.background).not.toBe('#171717');
    // Unknown presets fall back to Default.
    expect(mermaidThemeFor('dark', 'bogus')).toEqual(mermaidThemeFor('dark', 'default'));
  });

  it('uses Mermaid default theme + Daylight palette for Light and ignores the dark preset', () => {
    const light = mermaidThemeFor('light', 'midnight');
    expect(light.theme).toBe('default');
    expect(light.darkMode).toBe(false);
    expect(light.themeVariables).toMatchObject({
      background: '#fbfaf7',
      primaryColor: '#ffffff',
      primaryTextColor: '#1f1e1b',
      lineColor: '#736f66',
      clusterBkg: '#f1eee8',
      edgeLabelBackground: '#fbfaf7',
    });
    const config = mermaidConfigFor('light', 'warm');
    expect(config.theme).toBe('default');
    expect(config.darkMode).toBe(false);
    expect(config.themeVariables).toEqual(light.themeVariables);
    expect(mermaidThemeFor('light', 'default')).toEqual(light);
  });

  it('reads the current scheme/preset from the document dataset defaults', () => {
    expect(currentResolvedScheme()).toBe('dark');
    expect(currentThemePreset()).toBe('default');
    document.documentElement.dataset.resolvedScheme = 'light';
    document.documentElement.dataset.themePreset = 'graphite';
    expect(currentResolvedScheme()).toBe('light');
    expect(currentThemePreset()).toBe('graphite');
  });
});

// ---------------------------------------------------------------------------
// Render ids + error copy
// ---------------------------------------------------------------------------

describe('T104 Mermaid render ids and friendly errors', () => {
  it('generates unique, monotonically increasing render ids', () => {
    const ids = Array.from({ length: 25 }, () => nextMermaidRenderId());
    expect(new Set(ids).size).toBe(ids.length);
    expect(ids[0]).toMatch(/^truongcode-mermaid-\d+$/);
    const numeric = ids.map((id) => Number(id.split('-').pop()));
    for (let index = 1; index < numeric.length; index += 1) {
      expect(numeric[index]!).toBeGreaterThan(numeric[index - 1]!);
    }
  });

  it('keeps only the concise first line of a syntax error', () => {
    expect(
      friendlyMermaidError(
        new Error('Parse error on line 3:\nflowchart TD\n  A --> \n----^\nExpecting ...'),
      ),
    ).toBe('Parse error on line 3:');
    expect(friendlyMermaidError(new Error('Error: No diagram type detected matching given configuration'))).toBe(
      'No diagram type detected matching given configuration',
    );
    expect(friendlyMermaidError(new Error('   \n  '))).toContain('could not parse or render');
    expect(friendlyMermaidError('plain failure')).toBe('plain failure');
    expect(friendlyMermaidError(null)).toContain('could not parse or render');
    const long = friendlyMermaidError(new Error('x'.repeat(500)));
    expect(long.length).toBeLessThanOrEqual(240);
    expect(long.endsWith('…')).toBe(true);
  });

  it('maps oversized/edge-limit/load failures to dedicated friendly messages', () => {
    const tooLarge = friendlyMermaidError(new Error('Error: Maximum text size in diagram exceeded'));
    expect(tooLarge).toContain('too large to render');
    expect(tooLarge).toContain('50,000');
    expect(tooLarge).toBe(mermaidTooLargeMessage());
    expect(isMermaidTooLargeError('Maximum text size in diagram exceeded')).toBe(true);
    expect(isMermaidTooLargeError('Parse error on line 1')).toBe(false);
    expect(friendlyMermaidError(new Error('Too many edges: maximum edges exceeded'))).toContain(
      'too many edges',
    );
    expect(friendlyMermaidError(new MermaidLoadError())).toContain('could not be loaded');
    expect(friendlyMermaidError(new MermaidLoadError())).toContain('raw source');
  });

  it('maps structured source and edge limits to the pinned bounds', () => {
    const error = (limit: string) => Object.assign(new Error('Limit hit'), { code: 'LIMIT', limit });
    expect(friendlyMermaidError(error('maxSourceLength'))).toContain('50,000');
    expect(friendlyMermaidError(error('maxEdges'))).toContain('500');
    expect(friendlyMermaidError(error('maxNodes'))).toBe('Limit hit');
  });
});

// ---------------------------------------------------------------------------
// SVG sanitization
// ---------------------------------------------------------------------------

const DIRTY_SVG = [
  '<svg id="mermaid-1" width="100%" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 50" role="graphics-document document" aria-roledescription="flowchart-v2" aria-label="Flow">',
  '<style>#mermaid-1 .node rect{fill:#242424;stroke:#4a4a4a}</style>',
  '<script>window.__xss=1</script>',
  '<g class="node" onclick="alert(1)">',
  '<rect x="0" y="0" width="50" height="20" onload="alert(2)" style="fill:#242424"></rect>',
  '<text x="10" y="14" dominant-baseline="middle">Hello &lt;b&gt;world&lt;/b&gt;</text>',
  '</g>',
  '<path d="M0 0L10 10" marker-end="url(#arrow)"></path>',
  '<a href="javascript:alert(3)"><text>bad link</text></a>',
  '<a href="https://example.com/ok">safe link</a>',
  '<foreignObject><div xmlns="http://www.w3.org/1999/xhtml">raw html</div></foreignObject>',
  '<iframe src="https://evil.test"></iframe>',
  '<image href="data:image/svg+xml;base64,PHN2Zy8+"></image>',
  '</svg>',
].join('');

describe('T104 Mermaid SVG sanitization', () => {
  it('keeps Mermaid SVG structure, style, markers, text and accessibility attributes', () => {
    const clean = sanitizeMermaidSvg(DIRTY_SVG);
    expect(clean).toContain('<svg');
    expect(clean).toContain('viewBox="0 0 100 50"');
    expect(clean).toContain('role="graphics-document document"');
    expect(clean).toContain('aria-roledescription="flowchart-v2"');
    expect(clean).toContain('aria-label="Flow"');
    expect(clean).toContain('<style>');
    expect(clean).toContain('.node rect{fill:#242424;stroke:#4a4a4a}');
    expect(clean).toContain('marker-end="url(#arrow)"');
    expect(clean).toContain('Hello &lt;b&gt;world&lt;/b&gt;');
    expect(clean).toContain('dominant-baseline="middle"');
    expect(clean).toContain('style="fill:#242424"');
    expect(clean).toContain('data:image/svg+xml');
  });

  it('strips scripts, event handlers, javascript: URLs, foreignObject and embedded HTML', () => {
    const clean = sanitizeMermaidSvg(DIRTY_SVG);
    expect(clean).not.toMatch(/<script/i);
    expect(clean).not.toMatch(/window\.__xss/);
    expect(clean).not.toMatch(/\son\w+\s*=/i);
    expect(clean).not.toMatch(/javascript:/i);
    expect(clean).not.toContain('foreignObject');
    expect(clean).not.toContain('raw html');
    expect(clean).not.toContain('<iframe');
    expect(clean).not.toContain('evil.test');
    // The safe http(s) link text survives (Mermaid strict normally emits none).
    expect(clean).toContain('safe link');
    // A `javascript:` anchor is stripped to an inert tag (href removed).
    expect(clean).toMatch(/<a><text>bad link<\/text><\/a>|<a[^>]*><text>bad link<\/text><\/a>/);
  });

  it('keeps labels inert and removes remote, local-file and relative resources', () => {
    const clean = sanitizeMermaidSvg([
      '<svg xmlns:xlink="http://www.w3.org/1999/xlink">',
      '<a href="#diagram" tabindex="0"><text>Local</text></a>',
      '<a xlink:href="https://example.invalid/" target="_blank"><text>External</text></a>',
      '<a href="mailto:user@example.invalid"><text>Email</text></a>',
      '<a href="data:image/png;base64,Zm9v"><text>Data</text></a>',
      '<image href="https://example.invalid/p.png"/>',
      '<image xlink:href="file:///temp/p.png"/>',
      '<image href="relative.png"/>',
      '<set attributeName="href" to="https://example.invalid/"/>',
      '<animateTransform attributeName="transform"/>',
      '</svg>',
    ].join(''));
    for (const label of ['Local', 'External', 'Email', 'Data']) expect(clean).toContain(label);
    expect(clean).not.toMatch(/href|tabindex|target|example\.invalid|\.png|<set|<animate/i);
    expect(sanitizeMermaidSvg('<svg></svg><svg></svg>')).toBe('');
  });

  it('only allows local SVG paint URLs before style nonce and CSSOM handling', () => {
    const clean = sanitizeMermaidSvg([
      '<svg><defs><marker id="arrow"/></defs>',
      '<style>path{marker-end:url("#arrow")}</style>',
      '<style>@import "untrusted.css"</style>',
      '<style>.node{background:image-set("remote.png" 1x)}</style>',
      '<style>text{fill:u\\72l(//example.invalid/brush)}</style>',
      '<path marker-start="url(#arrow)" marker-end="URL(//example.invalid/arrow)"/>',
      '<rect style="fill:url(#gradient); stroke:url(remote.svg)" filter="url(relative.svg#f)"/>',
      '<text data-mermaid-style="background:url(leak.png)">Rendered</text></svg>',
    ].join(''));
    expect(clean).toContain('Rendered');
    expect(clean).toContain('path{marker-end:url("#arrow")}');
    expect(clean).toContain('marker-start="url(#arrow)"');
    expect(clean).not.toMatch(/\.css|\.png|\.svg|example\.invalid|@import|data-mermaid-style/);
  });

  it('forbids raw-HTML/script elements in the sanitizer config and returns empty for unusable input', () => {
    expect(MERMAID_SVG_SANITIZE_CONFIG.FORBID_TAGS).toEqual(
      expect.arrayContaining(['script', 'foreignobject', 'iframe', 'object', 'embed', 'input']),
    );
    expect(sanitizeMermaidSvg('')).toBe('');
    expect(sanitizeMermaidSvg('<div onclick="alert(1)">not svg</div>')).toBe('');
  });
});

// ---------------------------------------------------------------------------
// CSP compatibility: Tauri nonce on the SVG <style> + CSSOM inline styles
// ---------------------------------------------------------------------------

describe('T104 Mermaid CSP compatibility helpers', () => {
  afterEach(() => {
    document.head.querySelectorAll('style[data-test-nonce]').forEach((node) => node.remove());
  });

  it('reads the page style nonce (including the hidden IDL property) and returns null without one', () => {
    expect(mermaidStyleNonce()).toBeNull();
    const style = document.createElement('style');
    style.dataset.testNonce = 'true';
    style.setAttribute('nonce', 'nonce-abc123');
    document.head.appendChild(style);
    expect(mermaidStyleNonce()).toBe('nonce-abc123');
    // A style without a nonce is ignored; an explicit alternate document works.
    expect(mermaidStyleNonce(document.implementation.createHTMLDocument('other'))).toBeNull();
    expect(mermaidStyleNonce(null)).toBeNull();
  });

  it('stamps the nonce only on <style> tags and leaves the rest of the SVG untouched', () => {
    const svg =
      '<svg viewBox="0 0 10 10"><style>#a .node{fill:#242424}</style>' +
      '<style type="text/css">#a text{fill:#ededed}</style>' +
      '<text>&lt;style&gt;literal&lt;/style&gt; keep style="label" text</text>' +
      '<rect style="fill: red; stroke: blue"></rect><stylex></stylex></svg>';
    expect(prepareMermaidSvgForInsertion(svg, null)).toBe(svg);
    expect(prepareMermaidSvgForInsertion(svg, '')).toBe(svg);
    const withNonce = prepareMermaidSvgForInsertion(svg, 'nonce-abc123');
    expect(withNonce).toContain('<style nonce="nonce-abc123">#a .node{fill:#242424}</style>');
    expect(withNonce).toContain('<style nonce="nonce-abc123" type="text/css">');
    expect(withNonce).toContain('&lt;style&gt;literal&lt;/style&gt;');
    // A label containing literal ` style="…"` text is not rewritten: only
    // attributes inside tags are moved.
    expect(withNonce).toContain('keep style="label" text');
    expect(withNonce).toContain('<stylex></stylex>');
    expect(withNonce.match(/nonce="nonce-abc123"/g)).toHaveLength(2);
    // Inline style attributes are parked in data-mermaid-style so insertion
    // never contains a CSP-blocked inline style; the layout effect re-applies
    // them through CSSOM.
    expect(withNonce).toContain('<rect data-mermaid-style="fill: red; stroke: blue"></rect>');
    expect(withNonce).not.toContain('<rect style=');
    // Without a nonce the SVG is returned byte-for-byte (inline styles are
    // already allowed there; applyInlineSvgStyles still upgrades them).
    expect(prepareMermaidSvgForInsertion(svg, null)).toContain('<rect style="fill: red; stroke: blue">');
    // The nonce is escaped when interpolated into the attribute.
    expect(prepareMermaidSvgForInsertion(svg, 'a"b<c>')).toContain('nonce="a&quot;b&lt;c&gt;"');
    expect(prepareMermaidSvgForInsertion(svg, 'a"b<c>')).not.toContain('nonce="a"b');
  });

  it('parses inline style declarations without splitting quoted or url() semicolons', () => {
    expect(parseMermaidInlineStyle('')).toEqual([]);
    expect(parseMermaidInlineStyle('; ;')).toEqual([]);
    expect(parseMermaidInlineStyle('max-width: 369.1px; stroke: none;')).toEqual([
      { property: 'max-width', value: '369.1px', important: false },
      { property: 'stroke', value: 'none', important: false },
    ]);
    expect(parseMermaidInlineStyle('fill: red !important; font-family: "Segoe UI", sans-serif;')).toEqual([
      { property: 'fill', value: 'red', important: true },
      { property: 'font-family', value: '"Segoe UI", sans-serif', important: false },
    ]);
    expect(
      parseMermaidInlineStyle(
        'background-image: url("data:image/svg+xml;base64,PHN2Zz4="); stroke-dasharray: 0 0 32 4;',
      ),
    ).toEqual([
      { property: 'background-image', value: 'url("data:image/svg+xml;base64,PHN2Zz4=")', important: false },
      { property: 'stroke-dasharray', value: '0 0 32 4', important: false },
    ]);
    expect(parseMermaidInlineStyle('broken; :x; okay: 1;')).toEqual([
      { property: 'okay', value: '1', important: false },
    ]);
  });

  it('moves inline style attributes into CSSOM, is idempotent and leaves no style attribute behind', () => {
    const host = document.createElement('div');
    host.innerHTML =
      '<svg viewBox="0 0 10 10" style="max-width: 369px; overflow: visible">' +
      '<rect style="fill: rgb(1, 2, 3); stroke-width: 2px !important"></rect>' +
      '<text style="font-family: &quot;Segoe UI&quot;, sans-serif; font-size: 14px">Label</text>' +
      '<circle data-mermaid-style="fill: rgb(9, 8, 7); stroke: none"></circle>' +
      '<g data-empty style=""></g></svg>';
    const processed = applyInlineSvgStyles(host);
    expect(processed).toBe(5);
    const svg = host.querySelector('svg')!;
    const rect = host.querySelector('rect')!;
    const text = host.querySelector('text')!;
    const circle = host.querySelector('circle')!;
    expect(svg.style.getPropertyValue('max-width')).toBe('369px');
    expect(svg.style.getPropertyValue('overflow')).toBe('visible');
    expect(rect.style.getPropertyValue('fill')).toBe('rgb(1, 2, 3)');
    expect(rect.style.getPropertyValue('stroke-width')).toBe('2px');
    expect(text.style.getPropertyValue('font-size')).toBe('14px');
    expect(circle.hasAttribute('data-mermaid-style')).toBe(false);
    expect(circle.style.getPropertyValue('fill')).toBe('rgb(9, 8, 7)');
    expect(circle.style.getPropertyValue('stroke')).toBe('none');
    // CSSOM reflects the declarations back onto the style attribute, which is
    // the CSP-safe path; a second pass skips already-processed elements.
    expect(rect.getAttribute('style')).toContain('fill');
    expect(applyInlineSvgStyles(host)).toBe(0);
    expect(applyInlineSvgStyles(null)).toBe(0);
  });
});

// ---------------------------------------------------------------------------
// Lazy loader: single-flight, cached, retryable
// ---------------------------------------------------------------------------

describe('T104 lazy Mermaid loader', () => {
  it('imports lazily only when ensureMermaid is called and caches the module (single-flight)', async () => {
    vi.resetModules();
    const fresh = await import('../lib/mermaid');
    expect(fresh.isMermaidReady()).toBe(false);
    let loadCount = 0;
    const fakeApi = {
      initialize: () => undefined,
      render: async () => ({ svg: '<svg></svg>', diagramType: 'flowchart-v2' }),
    } as never;
    const loader = vi.fn(async () => {
      loadCount += 1;
      await Promise.resolve();
      return { default: fakeApi };
    });
    // Three concurrent callers share one in-flight import.
    const results = await Promise.all([
      fresh.ensureMermaid(loader),
      fresh.ensureMermaid(loader),
      fresh.ensureMermaid(loader),
    ]);
    expect(results).toEqual([true, true, true]);
    expect(loadCount).toBe(1);
    expect(loader).toHaveBeenCalledTimes(1);
    expect(fresh.isMermaidReady()).toBe(true);
    // Later calls use the cached module, never the loader again.
    expect(await fresh.ensureMermaid(loader)).toBe(true);
    expect(loadCount).toBe(1);
  });

  it('returns false on a failed import, warns, and lets a later Retry load again', async () => {
    vi.resetModules();
    const fresh = await import('../lib/mermaid');
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
    let calls = 0;
    const loader = vi.fn(async () => {
      calls += 1;
      if (calls === 1) throw new Error('chunk failed');
      return {
        default: {
          initialize: () => undefined,
          render: async () => ({ svg: '<svg></svg>', diagramType: 'flowchart-v2' }),
        },
      } as never;
    });
    expect(await fresh.ensureMermaid(loader)).toBe(false);
    expect(fresh.isMermaidReady()).toBe(false);
    expect(warn).toHaveBeenCalledTimes(1);
    expect(await fresh.ensureMermaid(loader)).toBe(true);
    expect(fresh.isMermaidReady()).toBe(true);
    expect(loader).toHaveBeenCalledTimes(2);
  });
});

// ---------------------------------------------------------------------------
// renderMermaidDiagram: lazy import once + initialize → render → sanitize
// ---------------------------------------------------------------------------

describe('T104 renderMermaidDiagram pipeline', () => {
  it('does not load Mermaid until the first render, then reuses the lazy chunk', async () => {
    const importsBefore = mermaidMock.imports;
    vi.resetModules();
    const fresh = await import('../lib/mermaid');
    // Importing the helper must not import the mermaid package.
    expect(mermaidMock.imports).toBe(importsBefore);
    expect(fresh.isMermaidReady()).toBe(false);

    const code = 'flowchart TD\n  A[Start] --> B[End]';
    mermaidMock.initializeCalls.length = 0;
    mermaidMock.renderCalls.length = 0;
    mermaidMock.svg =
      '<svg viewBox="0 0 10 10" role="img" aria-label="Flow"><text>Hello</text>' +
      '<script>window.__xss=1</script><rect onload="alert(1)" width="5" height="5"></rect>' +
      '</svg>';
    const result = await fresh.renderMermaidDiagram({ code, scheme: 'dark', preset: 'midnight' });
    expect(mermaidMock.imports).toBe(importsBefore + 1);
    expect(mermaidMock.renderCalls).toEqual([{ id: 'truongcode-mermaid-1', code }]);
    expect(mermaidMock.initializeCalls).toHaveLength(1);
    expect(mermaidMock.initializeCalls[0]).toMatchObject({
      securityLevel: 'strict',
      startOnLoad: false,
      htmlLabels: false,
      suppressErrorRendering: true,
      theme: 'dark',
      darkMode: true,
      maxTextSize: MERMAID_MAX_TEXT_SIZE,
      maxEdges: MERMAID_MAX_EDGES,
      themeVariables: expect.objectContaining({ background: '#0e1422' }),
    });
    expect(result.diagramType).toBe('flowchart-v2');
    expect(result.svg).toContain('<svg');
    expect(result.svg).toContain('<text>Hello</text>');
    expect(result.svg).not.toContain('<script');
    expect(result.svg).not.toMatch(/onload/i);

    // Second render: no second import, fresh unique id, light theme config.
    const second = await fresh.renderMermaidDiagram({
      code: 'sequenceDiagram\n  Alice->>Bob: Hi',
      scheme: 'light',
    });
    expect(mermaidMock.imports).toBe(importsBefore + 1);
    expect(mermaidMock.renderCalls).toHaveLength(2);
    expect(mermaidMock.renderCalls[1]!.id).not.toBe(mermaidMock.renderCalls[0]!.id);
    expect(mermaidMock.renderCalls[1]!.id).toBe('truongcode-mermaid-2');
    expect(mermaidMock.initializeCalls[1]).toMatchObject({
      theme: 'default',
      darkMode: false,
      securityLevel: 'strict',
      themeVariables: expect.objectContaining({ background: '#fbfaf7' }),
    });
    expect(second.svg).toContain('<svg');
  });

  it('defaults the scheme/preset to the current document dataset and accepts explicit ids', async () => {
    vi.resetModules();
    const fresh = await import('../lib/mermaid');
    document.documentElement.dataset.resolvedScheme = 'light';
    document.documentElement.dataset.themePreset = 'warm';
    mermaidMock.initializeCalls.length = 0;
    mermaidMock.renderCalls.length = 0;
    await fresh.renderMermaidDiagram({ code: 'classDiagram\n  class A', id: 'custom-id' });
    expect(mermaidMock.renderCalls[0]!.id).toBe('custom-id');
    expect(mermaidMock.initializeCalls[0]).toMatchObject({ theme: 'default', darkMode: false });
  });

  it('rejects on a Mermaid error without poisoning the queue, and always yields unique ids', async () => {
    vi.resetModules();
    const fresh = await import('../lib/mermaid');
    mermaidMock.initializeCalls.length = 0;
    mermaidMock.renderCalls.length = 0;
    mermaidMock.failOn = 'BROKEN';
    await expect(
      fresh.renderMermaidDiagram({ code: 'BROKEN', scheme: 'dark' }),
    ).rejects.toThrow('Parse error on line 1: bad syntax');
    mermaidMock.failOn = null;
    const ok = await fresh.renderMermaidDiagram({ code: 'flowchart TD\n A-->B', scheme: 'dark' });
    expect(ok.svg).toContain('<svg');
    const ids = mermaidMock.renderCalls.map((call) => call.id);
    expect(ids).toHaveLength(2);
    expect(new Set(ids).size).toBe(2);
  });

  it('prevents Mermaid 12 from decoding image resources while measuring flowchart nodes', async () => {
    vi.resetModules();
    const fresh = await import('../lib/mermaid');
    for (const metadata of ['img: "/file.png"', '"img": "relative.png"', '"im\\u0067": "/image"']) {
      await expect(fresh.renderMermaidDiagram({ code: 'flowchart LR\n A@{ ' + metadata + ' }' }))
        .rejects.toThrow('may load an image');
    }
    expect(mermaidMock.initializeCalls).toHaveLength(0);
    expect(mermaidMock.renderCalls).toHaveLength(0);
    await fresh.renderMermaidDiagram({
      code: 'flowchart LR\n A@{ shape: rect, label: "It\'s OK" } --> B["C:\\img"]',
    });
    expect(mermaidMock.renderCalls).toHaveLength(1);
  });

  it('treats an empty/unsafe sanitized result as a render error', async () => {
    vi.resetModules();
    const fresh = await import('../lib/mermaid');
    mermaidMock.svg = '<script>only a script</script>';
    await expect(
      fresh.renderMermaidDiagram({ code: 'flowchart TD\n A-->B', scheme: 'dark' }),
    ).rejects.toThrow('no renderable SVG');
    mermaidMock.svg = '<svg viewBox="0 0 1 1"><text>ok</text></svg>';
    const ok = await fresh.renderMermaidDiagram({ code: 'flowchart TD\n A-->B', scheme: 'dark' });
    expect(ok.svg).toContain('ok');
  });

  it('reports a load failure as a MermaidLoadError when the lazy import rejects', async () => {
    vi.resetModules();
    vi.doMock('mermaid', () => {
      throw new Error('chunk load failed');
    });
    const fresh = await import('../lib/mermaid');
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
    await expect(
      fresh.renderMermaidDiagram({ code: 'flowchart TD\n A-->B', scheme: 'dark' }),
    ).rejects.toBeInstanceOf(fresh.MermaidLoadError);
    expect(warn).toHaveBeenCalled();
    vi.doUnmock('mermaid');
  });
});

describe('Mermaid renderer compatibility', () => {
  afterEach(() => {
    vi.doUnmock('mermaid');
  });

  it('uses SVG text, stricter security and the same limits with the Mermaid 13 API', async () => {
    vi.resetModules();
    const fresh = await import('../lib/mermaid');
    const bindFunctions = vi.fn();
    const api = {
      initialize: vi.fn(),
      renderSync: vi.fn(),
      render: vi.fn(async () => ({ svg: DIRTY_SVG, bindFunctions, diagramType: 'flowchart' })),
    };
    vi.doMock('mermaid', () => ({ default: api }));
    const code = 'flowchart LR\n A-->B';
    const result = await fresh.renderMermaidDiagram({ code, scheme: 'light' });
    expect(result.diagramType).toBe('flowchart');
    expect(result.svg).toContain('marker-end="url(#arrow)"');
    expect(result.svg).not.toMatch(/<script|href="https:|foreignObject/i);
    expect(api.initialize).toHaveBeenCalledTimes(1);
    const config = api.initialize.mock.calls[0]![0];
    expect(config).toMatchObject({
      securityLevel: 'stricter',
      imageLabels: false,
      linkSchemes: [],
      startOnLoad: false,
      suppressErrorRendering: true,
      theme: 'default',
      maxTextSize: 50_000,
      maxEdges: 500,
      secure: expect.arrayContaining([
        ...MERMAID_SECURE_KEYS,
        'limits',
        'imageLabels',
        'linkSchemes',
      ]),
    });
    expect(config).not.toHaveProperty('htmlLabels');
    expect(api.render).toHaveBeenCalledWith('truongcode-mermaid-1', code);
    expect(api.renderSync).not.toHaveBeenCalled();
    expect(bindFunctions).not.toHaveBeenCalled();
  });

  it('rejects unknown and ambiguous renderer APIs before initializing or rendering', async () => {
    const mixed = { renderSync: vi.fn(), mermaidAPI: {} };
    for (const shape of [{}, { renderSync: true }, { mermaidAPI: 'unknown' }, mixed]) {
      vi.resetModules();
      const fresh = await import('../lib/mermaid');
      const api = { ...shape, initialize: vi.fn(), render: vi.fn() };
      vi.doMock('mermaid', () => ({ default: api }));
      await expect(
        fresh.renderMermaidDiagram({ code: 'flowchart LR\n A-->B' }),
      ).rejects.toBeInstanceOf(fresh.MermaidLoadError);
      expect(api.initialize).not.toHaveBeenCalled();
      expect(api.render).not.toHaveBeenCalled();
    }
  });
});

// Keep the static import used in this file (the loader state is per-module).
describe('T104 static helper import stays side-effect free', () => {
  it('does not load Mermaid through the statically imported helper', () => {
    expect(typeof ensureMermaid).toBe('function');
    expect(typeof isMermaidReady).toBe('function');
  });
});
