// T104: lazy, strict-mode Mermaid renderer for the FileViewer and Markdown
// preview.
//
// Security model (diagram source is untrusted workspace data):
//  * the `mermaid` npm package is imported dynamically only when the first
//    diagram actually renders (it is a large chunk and must never sit in the
//    initial bundle);
//  * Mermaid 12 runs with `securityLevel: 'strict'`, `htmlLabels: false`.
//    Mermaid 13 renders SVG text natively and runs with `stricter`, image
//    labels disabled and no link schemes. Both use `startOnLoad: false` and
//    `suppressErrorRendering: true` (Mermaid must not inject its own error SVG
//    into `document.body`);
//  * the `secure` list keeps diagram directives/frontmatter from overriding
//    the security level, limits, HTML labels, theme/theme CSS or font
//    (Mermaid strips secure keys from directives before merging them);
//  * the rendered SVG is sanitized again with DOMPurify's SVG-only profile
//    before it reaches `dangerouslySetInnerHTML`: scripts, event handlers,
//    `foreignObject`/HTML elements, iframes and unsafe URLs are removed while
//    Mermaid's `<style>` and arrow markers survive;
//  * click callbacks and links are never bound (`bindFunctions` is not
//    called; strict mode disables `click` interactions); the diagram is a
//    passive `role="img"` figure;
//  * Mermaid's own `maxTextSize` (50 000 chars) and `maxEdges` (500) limits
//    are pinned and are also in `secure`, so a diagram cannot raise them;
//  * a syntax/runtime error throws from `renderMermaidDiagram` and the
//    component shows a friendly message with the exact raw source fallback.
//
// All Mermaid calls are serialized through one promise queue because
// `initialize` mutates Mermaid's global theme/config; that also gives each
// render a unique `truongcode-mermaid-<n>` id. DOMPurify and the theme helper
// are already loaded by the rest of the app; only `mermaid` itself is a lazy
// chunk.
import DOMPurify, { type Config } from 'dompurify';
import type { MermaidConfig } from 'mermaid';
import {
  currentResolvedScheme,
  currentThemePreset,
  themePreset,
  type ResolvedScheme,
} from './themes';

/** Mermaid's own default text limit; pinned and protected via `secure`. */
export const MERMAID_MAX_TEXT_SIZE = 50_000;
/** Keep the same edge limit even when a renderer has a higher default. */
export const MERMAID_MAX_EDGES = 500;
/** Sans stack matching the workbench UI (SVG text inherits no CSS font). */
export const MERMAID_FONT_FAMILY =
  'ui-sans-serif, system-ui, -apple-system, "Segoe UI", Helvetica, Arial, sans-serif';

/**
 * Config keys diagram directives/frontmatter may never override. Mermaid's
 * default `secure` list is kept verbatim; `htmlLabels`, theme/theme CSS/font
 * and the log level are added so an untrusted diagram cannot re-enable raw
 * HTML labels, inject global CSS via `themeCSS`/`themeVariables`, or silence
 * its own errors.
 */
export const MERMAID_SECURE_KEYS = [
  'secure',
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
  'darkMode',
  'fontFamily',
  'altFontFamily',
  'look',
  'layout',
  'logLevel',
] as const;

type MermaidApi = typeof import('mermaid').default;
/** Injectable loader used by tests to prove lazy + single-flight caching. */
export type MermaidModuleLoader = () => Promise<{ default: MermaidApi }>;

export interface MermaidTheme {
  /** Mermaid built-in theme name (`dark` for dark, `default` for Light). */
  theme: 'dark' | 'default';
  darkMode: boolean;
  /** TruongCode palette overrides passed as `themeVariables`. */
  themeVariables: Record<string, string>;
}

export interface RenderedMermaidDiagram {
  /** Sanitized `<svg>` markup (safe for `dangerouslySetInnerHTML`). */
  svg: string;
  /** Mermaid diagram type, e.g. `flowchart-v2`, `sequence`, `classDiagram`. */
  diagramType: string;
}

export interface MermaidRenderInput {
  code: string;
  /** Resolved colour scheme; defaults to the current `<html>` dataset. */
  scheme?: ResolvedScheme;
  /** T40 dark preset id; defaults to the current `<html>` dataset. */
  preset?: unknown;
  /** Explicit render id; defaults to a fresh, unique id. */
  id?: string;
}

/** Thrown when the lazy `mermaid` chunk could not be loaded at all. */
export class MermaidLoadError extends Error {
  constructor() {
    super('The Mermaid renderer could not be loaded.');
    this.name = 'MermaidLoadError';
  }
}

/** Light (Daylight) palette — matches the workbench Light surfaces. */
const LIGHT_THEME_VARIABLES: Readonly<Record<string, string>> = {
  background: '#fbfaf7',
  primaryColor: '#ffffff',
  primaryTextColor: '#1f1e1b',
  primaryBorderColor: '#d8d4cb',
  secondaryColor: '#f1eee8',
  secondaryTextColor: '#1f1e1b',
  secondaryBorderColor: '#d8d4cb',
  tertiaryColor: '#efede8',
  tertiaryTextColor: '#1f1e1b',
  tertiaryBorderColor: '#bfbab0',
  mainBkg: '#ffffff',
  nodeBkg: '#ffffff',
  nodeBorder: '#bfbab0',
  nodeTextColor: '#1f1e1b',
  lineColor: '#736f66',
  defaultLinkColor: '#736f66',
  arrowheadColor: '#736f66',
  textColor: '#1f1e1b',
  labelTextColor: '#1f1e1b',
  clusterBkg: '#f1eee8',
  clusterBorder: '#d8d4cb',
  titleColor: '#1f1e1b',
  edgeLabelBackground: '#fbfaf7',
  actorBkg: '#ffffff',
  actorBorder: '#d8d4cb',
  actorTextColor: '#1f1e1b',
  actorLineColor: '#bfbab0',
  signalColor: '#504d46',
  signalTextColor: '#1f1e1b',
  labelBoxBkgColor: '#ffffff',
  labelBoxBorderColor: '#d8d4cb',
  loopTextColor: '#1f1e1b',
  noteBkgColor: '#f7eed7',
  noteBorderColor: '#d8c79a',
  noteTextColor: '#3d321a',
  activationBkgColor: '#efede8',
  activationBorderColor: '#bfbab0',
  sequenceNumberColor: '#1f1e1b',
  classText: '#1f1e1b',
  stateBkg: '#ffffff',
  stateLabelColor: '#1f1e1b',
  labelBackgroundColor: '#fbfaf7',
  transitionColor: '#736f66',
  transitionLabelColor: '#1f1e1b',
  compositeBackground: '#ffffff',
  compositeTitleBackground: '#efede8',
  compositeBorder: '#d8d4cb',
  altBackground: '#efede8',
  sectionBkgColor: '#f1eee8',
  altSectionBkgColor: '#fbfaf7',
  sectionBkgColor2: '#ffffff',
  taskBkgColor: '#ffffff',
  taskBorderColor: '#bfbab0',
  taskTextColor: '#1f1e1b',
  taskTextOutsideColor: '#1f1e1b',
  taskTextLightColor: '#1f1e1b',
  gridColor: '#e3dfd7',
  doneTaskBkgColor: '#efede8',
  doneTaskBorderColor: '#bfbab0',
  todayLineColor: '#2b2a25',
};

/**
 * Theme for one resolved scheme (+ presets in dark). Dark presets reuse the
 * same token table the workbench/Shiki/xterm use; Light always maps to
 * Mermaid's `default` theme with the Daylight palette.
 */
export function mermaidThemeFor(scheme: ResolvedScheme, preset?: unknown): MermaidTheme {
  const base = { fontFamily: MERMAID_FONT_FAMILY, fontSize: '14px' };
  if (scheme === 'light') {
    return {
      theme: 'default',
      darkMode: false,
      themeVariables: { ...LIGHT_THEME_VARIABLES, ...base },
    };
  }
  const tokens = themePreset(preset).tokens;
  return {
    theme: 'dark',
    darkMode: true,
    themeVariables: {
      ...base,
      background: tokens.panel,
      primaryColor: tokens.card,
      primaryTextColor: tokens.textPrimary,
      primaryBorderColor: tokens.border,
      secondaryColor: tokens.elevated,
      secondaryTextColor: tokens.textPrimary,
      secondaryBorderColor: tokens.border,
      tertiaryColor: tokens.active,
      tertiaryTextColor: tokens.textPrimary,
      tertiaryBorderColor: tokens.borderStrong,
      mainBkg: tokens.card,
      nodeBkg: tokens.card,
      nodeBorder: tokens.borderStrong,
      nodeTextColor: tokens.textPrimary,
      lineColor: tokens.textMuted,
      defaultLinkColor: tokens.textMuted,
      arrowheadColor: tokens.textMuted,
      textColor: tokens.textPrimary,
      labelTextColor: tokens.textPrimary,
      clusterBkg: tokens.elevated,
      clusterBorder: tokens.border,
      titleColor: tokens.textPrimary,
      edgeLabelBackground: tokens.panel,
      actorBkg: tokens.card,
      actorBorder: tokens.border,
      actorTextColor: tokens.textPrimary,
      actorLineColor: tokens.borderStrong,
      signalColor: tokens.textSecondary,
      signalTextColor: tokens.textPrimary,
      labelBoxBkgColor: tokens.card,
      labelBoxBorderColor: tokens.border,
      loopTextColor: tokens.textPrimary,
      noteBkgColor: tokens.elevated,
      noteBorderColor: tokens.border,
      noteTextColor: tokens.textPrimary,
      activationBkgColor: tokens.active,
      activationBorderColor: tokens.borderStrong,
      sequenceNumberColor: tokens.accentContrast,
      classText: tokens.textPrimary,
      stateBkg: tokens.card,
      stateLabelColor: tokens.textPrimary,
      labelBackgroundColor: tokens.panel,
      transitionColor: tokens.textMuted,
      transitionLabelColor: tokens.textPrimary,
      compositeBackground: tokens.card,
      compositeTitleBackground: tokens.elevated,
      compositeBorder: tokens.border,
      altBackground: tokens.elevated,
      sectionBkgColor: tokens.card,
      altSectionBkgColor: tokens.panel,
      sectionBkgColor2: tokens.elevated,
      taskBkgColor: tokens.card,
      taskBorderColor: tokens.borderStrong,
      taskTextColor: tokens.textPrimary,
      taskTextOutsideColor: tokens.textPrimary,
      taskTextLightColor: tokens.textPrimary,
      gridColor: tokens.borderSubtle,
      doneTaskBkgColor: tokens.active,
      doneTaskBorderColor: tokens.borderStrong,
      todayLineColor: tokens.accent,
    },
  };
}

type StrictConfig = MermaidConfig & { securityLevel: 'strict'; htmlLabels: false };
type SvgTextConfig = Omit<StrictConfig, 'securityLevel' | 'htmlLabels'> & {
  securityLevel: 'stricter';
  imageLabels: false;
  linkSchemes: [];
};

/** Strict Mermaid 12 config and shared theme, limits and protections. */
export function mermaidConfigFor(scheme: ResolvedScheme, preset?: unknown): StrictConfig {
  const theme = mermaidThemeFor(scheme, preset);
  return {
    startOnLoad: false,
    securityLevel: 'strict',
    theme: theme.theme,
    darkMode: theme.darkMode,
    // Root-level `htmlLabels` takes precedence over per-diagram settings.
    htmlLabels: false,
    suppressErrorRendering: true,
    arrowMarkerAbsolute: false,
    maxTextSize: MERMAID_MAX_TEXT_SIZE,
    maxEdges: MERMAID_MAX_EDGES,
    secure: [...MERMAID_SECURE_KEYS],
    logLevel: 'fatal',
    fontFamily: MERMAID_FONT_FAMILY,
    themeVariables: theme.themeVariables,
  };
}

// Mermaid 13 replaced the legacy mermaidAPI surface with renderSync and
// removed htmlLabels. Only accept a known API shape. We still render through
// the async API and never register an HTML-label plugin on either version.
type Renderer =
  | { mermaidAPI: object; initialize(config: StrictConfig): void }
  | { renderSync(text: string): unknown; initialize(config: SvgTextConfig): void };

// Mermaid 12 decodes flowchart images while measuring nodes, before we
// have an SVG to sanitize. Decline the image field and ambiguous metadata
// (escaped YAML keys, nested maps or braces inside quotes). Keep ordinary
// shapes and literal text outside metadata unaffected.
function legacyImageMetadata(code: string): boolean {
  for (const [, fields] of code.matchAll(/@\{([^}]*)/g)) {
    if (/[{\\]|\bimg\b/.test(fields)) return true;
    if (/["']/.test(fields.replace(/"[^"]*"|'[^']*'/g, ''))) return true;
  }
  return false;
}

function initializeMermaid(api: Renderer, config: StrictConfig, code: string): void {
  if (
    'mermaidAPI' in api &&
    !('renderSync' in api) &&
    typeof api.mermaidAPI === 'object' &&
    api.mermaidAPI !== null
  ) {
    if (legacyImageMetadata(code)) {
      throw new Error('This diagram may load an image. The raw source is shown below.');
    }
    api.initialize(config);
    return;
  }
  if ('renderSync' in api && !('mermaidAPI' in api) && typeof api.renderSync === 'function') {
    const { htmlLabels, ...shared } = config;
    api.initialize({
      ...shared,
      securityLevel: 'stricter',
      imageLabels: false,
      linkSchemes: [],
      secure: [...MERMAID_SECURE_KEYS, 'imageLabels', 'linkSchemes', 'limits'],
    });
    return;
  }
  throw new MermaidLoadError();
}

/**
 * DOMPurify config for Mermaid's rendered SVG. SVG-only profile + Mermaid's
 * `<style>` support; all HTML/script/embed elements and `foreignObject` are
 * forbidden so `htmlLabels: false` cannot be bypassed by a diagram's output.
 */
export const MERMAID_SVG_SANITIZE_CONFIG: Config = {
  USE_PROFILES: { svg: true, svgFilters: true },
  ADD_TAGS: ['style'],
  ADD_ATTR: [
    'role',
    'xmlns',
    'xmlns:xlink',
    'dominant-baseline',
    'text-anchor',
    'marker-end',
    'marker-start',
    'marker-mid',
    'aria-roledescription',
    'aria-label',
    'aria-labelledby',
    'aria-describedby',
  ],
  ALLOW_DATA_ATTR: true,
  ALLOW_ARIA_ATTR: true,
  FORBID_ATTR: ['target', 'ping', 'tabindex', 'focusable', 'src', 'xml:base', 'data-mermaid-style'],
  FORBID_TAGS: [
    'animate',
    'animatemotion',
    'animatetransform',
    'set',
    'script',
    'foreignobject',
    'iframe',
    'object',
    'embed',
    'form',
    'input',
    'button',
    'textarea',
    'select',
    'audio',
    'video',
    'canvas',
  ],
};

// DOMPurify allows ordinary links, resource URLs and CSS. A passive diagram
// should keep only local paint servers (markers, clips, gradients) and
// embedded image data. Check CSS before nonce stamping and CSSOM replay.
const localPaint = /url\(\s*(['"]?)#[\w.:-]+\1\s*\)/gi;
const externalPaint = /\\|@import|(?:image(?:-set)?|url|src)\s*\(/i;

function unsafePaint(value: string): boolean {
  return externalPaint.test(value.replace(localPaint, ''));
}

function passiveSvg(svg: Element): void {
  for (const element of [svg, ...svg.querySelectorAll('*')]) {
    if (element.localName === 'style' && unsafePaint(element.textContent ?? '')) {
      element.remove();
      continue;
    }
    for (const attribute of Array.from(element.attributes)) {
      const { name, value } = attribute;
      if (name === 'href' || name === 'xlink:href') {
        if (element.localName !== 'a' && /^#[\w.:-]+$/.test(value)) continue;
        if (
          element.localName === 'image' &&
          /^data:image\/(?:png|gif|jpeg|webp|svg\+xml);base64,[\da-z+/]+={0,2}$/i.test(value)
        ) {
          continue;
        }
        element.removeAttributeNode(attribute);
      } else if (!name.startsWith('aria-') && unsafePaint(value)) {
        element.removeAttributeNode(attribute);
      }
    }
  }
}

/**
 * Sanitize Mermaid's SVG output with DOMPurify's SVG profile. Returns `''`
 * when DOMPurify is unavailable (non-DOM environment) — callers must not
 * inject unsanitized SVG; the renderer treats an empty result as an error.
 */
export function sanitizeMermaidSvg(svg: string): string {
  if (svg.length === 0) return '';
  if (!DOMPurify.isSupported) return '';
  try {
    const clean = DOMPurify.sanitize(svg, {
      ...MERMAID_SVG_SANITIZE_CONFIG,
      RETURN_DOM_FRAGMENT: true,
    });
    if (!clean) return '';
    const diagram = clean.firstElementChild;
    if (diagram?.localName !== 'svg' || clean.childElementCount !== 1) return '';
    passiveSvg(diagram);
    return diagram.outerHTML;
  } catch {
    return '';
  }
}

// ---------------------------------------------------------------------------
// CSP compatibility for the rendered SVG (Tauri nonce + inline styles)
// ---------------------------------------------------------------------------
//
// Tauri's CSP pipeline injects a per-load nonce into every `<style>` in the
// built HTML and adds that nonce to `style-src` (leaving `'unsafe-inline'` in
// the policy). Per CSP, a nonce makes WebKit ignore `'unsafe-inline'`, so the
// Mermaid SVG's own `<style>` element **and** every inline `style="…"` attribute
// Mermaid emits (max-width, sequence text anchoring, edge dash arrays, …) are
// blocked in the real WKWebView — verified: the diagram renders unstyled
// (black shapes, no labels, scaled to the canvas). Plain Chromium mock QA has
// no CSP, so it never saw this. The two helpers below make the diagram work
// under both a nonce CSP and no CSP:
//  * `prepareMermaidSvgForInsertion` stamps the page's nonce on the SVG
//    `<style>` element(s) before `dangerouslySetInnerHTML` (a matching nonce
//    allows the stylesheet);
//  * `applyInlineSvgStyles` moves the blocked inline `style` attributes into
//    CSSOM (read the attribute, remove it, re-apply each declaration through
//    `element.style.setProperty`), which CSP does not block (also verified in
//    WebKit under a nonce CSP). It runs in a layout effect before paint.

/**
 * Read the Tauri-injected style nonce from the page (`<style nonce="…">`).
 * Browsers hide the nonce from `getAttribute()` on the element, so the `nonce`
 * IDL property is preferred. Returns `null` in a plain browser / dev server
 * without a nonce (where inline styles are already allowed).
 */
export function mermaidStyleNonce(
  doc: Document | null | undefined = typeof document === 'undefined' ? null : document,
): string | null {
  if (doc === null || doc === undefined) return null;
  let element: HTMLStyleElement | null = null;
  try {
    element = doc.querySelector<HTMLStyleElement>('style[nonce]');
  } catch {
    return null;
  }
  if (element === null) return null;
  const fromProperty = typeof element.nonce === 'string' ? element.nonce : '';
  if (fromProperty.length > 0) return fromProperty;
  const attribute = element.getAttribute('nonce');
  return attribute !== null && attribute.length > 0 ? attribute : null;
}

/**
 * Stamp the page's CSP nonce onto every `<style>` tag in a sanitized Mermaid
 * SVG so the stylesheet is allowed under a nonce `style-src`. No-op without a
 * nonce. The nonce is escaped before interpolation.
 */
export function prepareMermaidSvgForInsertion(
  svg: string,
  nonce: string | null = mermaidStyleNonce(),
): string {
  if (svg.length === 0 || nonce === null || nonce.length === 0) return svg;
  const safeNonce = nonce
    .replace(/&/g, '&amp;')
    .replace(/"/g, '&quot;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;');
  // Stamp the nonce on the SVG's <style> element(s) and move inline `style`
  // attributes to `data-mermaid-style` so the initial DOM insertion contains
  // no CSP-blocked inline styles at all; `applyInlineSvgStyles` re-applies the
  // declarations through CSSOM before paint. Only tags are rewritten (a label
  // may legitimately contain the literal text ` style="…"`), and attribute
  // values in the DOMPurify-serialized SVG are double-quoted and escaped.
  return svg
    .replace(/<style(?=[\s>])/gi, `<style nonce="${safeNonce}"`)
    .replace(/<[a-zA-Z][^>]*>/g, (tag) =>
      tag.replace(/\sstyle="([^"]*)"/g, (_match, value: string) => ` data-mermaid-style="${value}"`),
    );
}

export interface MermaidInlineStyleDeclaration {
  property: string;
  value: string;
  important: boolean;
}

/**
 * Parse one inline `style` attribute value into declarations. Semicolons and
 * colons inside quotes or `url(…)` are preserved; a trailing `!important` is
 * reported separately. Never throws.
 */
export function parseMermaidInlineStyle(raw: string): MermaidInlineStyleDeclaration[] {
  const parts: string[] = [];
  let current = '';
  let quote: '"' | "'" | null = null;
  let depth = 0;
  for (const character of raw) {
    if (quote !== null) {
      current += character;
      if (character === quote) quote = null;
      continue;
    }
    if (character === '"' || character === "'") {
      quote = character;
      current += character;
      continue;
    }
    if (character === '(') {
      depth += 1;
      current += character;
      continue;
    }
    if (character === ')') {
      depth = Math.max(0, depth - 1);
      current += character;
      continue;
    }
    if (character === ';' && depth === 0) {
      parts.push(current);
      current = '';
      continue;
    }
    current += character;
  }
  parts.push(current);

  const declarations: MermaidInlineStyleDeclaration[] = [];
  for (const part of parts) {
    const text = part.trim();
    if (text.length === 0) continue;
    const colon = text.indexOf(':');
    if (colon <= 0) continue;
    const property = text.slice(0, colon).trim();
    let value = text.slice(colon + 1).trim();
    if (property.length === 0 || value.length === 0) continue;
    let important = false;
    if (/!important\s*$/i.test(value)) {
      important = true;
      value = value.replace(/!important\s*$/i, '').trim();
    }
    if (value.length === 0) continue;
    declarations.push({ property, value, important });
  }
  return declarations;
}

/**
 * Re-apply Mermaid's inline `style` attributes through CSSOM so they survive a
 * nonce CSP (which blocks inline style attributes in WebKit). Each `[style]`
 * element inside `root` has its attribute removed and every declaration
 * applied with `element.style.setProperty` (CSSOM reflects that back into the
 * attribute, which browsers allow under CSP). Processed elements are tracked
 * in a WeakSet so repeated layout-effect runs are no-ops; React replacing the
 * SVG's innerHTML creates fresh elements that are processed again. Runs before
 * paint from a layout effect. In a plain browser the declarations are
 * equivalent to the attribute; invalid declarations are ignored. Returns the
 * number of elements processed on this call.
 */
const cssomProcessedElements = new WeakSet<Element>();

export function applyInlineSvgStyles(root: ParentNode | null): number {
  if (root === null) return 0;
  const elements: Element[] = [];
  if (
    root instanceof Element &&
    (root.hasAttribute('style') || root.hasAttribute('data-mermaid-style'))
  ) {
    elements.push(root);
  }
  elements.push(
    ...Array.from(root.querySelectorAll('[style], [data-mermaid-style]')),
  );
  let processed = 0;
  for (const element of elements) {
    if (cssomProcessedElements.has(element)) continue;
    const pending = element.getAttribute('data-mermaid-style');
    const inline = element.getAttribute('style');
    const raw = pending ?? inline;
    if (raw === null) continue;
    if (pending !== null) element.removeAttribute('data-mermaid-style');
    if (inline !== null) element.removeAttribute('style');
    const style = (element as SVGElement | HTMLElement).style;
    if (style === undefined || style === null) continue;
    for (const declaration of parseMermaidInlineStyle(raw)) {
      try {
        style.setProperty(
          declaration.property,
          declaration.value,
          declaration.important ? 'important' : '',
        );
      } catch {
        /* an unsupported/invalid declaration is simply skipped */
      }
    }
    cssomProcessedElements.add(element);
    processed += 1;
  }
  return processed;
}

let mermaidApi: MermaidApi | null = null;
let loadPromise: Promise<boolean> | null = null;
let renderSequence = 0;
let renderQueue: Promise<unknown> = Promise.resolve();

/** True once the lazy Mermaid module has loaded and can render synchronously. */
export function isMermaidReady(): boolean {
  return mermaidApi !== null;
}

/**
 * Lazy-load the pinned Mermaid package once. Concurrent callers share one
 * in-flight import; the loaded module (and the import promise) is cached. A
 * failed load returns `false` and clears the cache so a Retry can try again.
 * Never rejects.
 */
export async function ensureMermaid(
  loader: MermaidModuleLoader = () => import('mermaid'),
): Promise<boolean> {
  if (mermaidApi !== null) return true;
  if (loadPromise !== null) return loadPromise;
  loadPromise = (async () => {
    try {
      const module = await loader();
      mermaidApi = module.default;
      return true;
    } catch (error) {
      // Leave the cache empty so a later Retry / new diagram can re-attempt.
      loadPromise = null;
      console.warn('TruongCode: Mermaid renderer unavailable; diagrams stay as source.', error);
      return false;
    }
  })();
  return loadPromise;
}

/** Fresh unique Mermaid render id (`truongcode-mermaid-1`, `-2`, …). */
export function nextMermaidRenderId(): string {
  renderSequence += 1;
  return `truongcode-mermaid-${renderSequence}`;
}

/** Run one Mermaid render at a time (global theme/initialize ordering). */
function enqueueMermaidRender<T>(task: () => Promise<T>): Promise<T> {
  const run = renderQueue.then(task, task);
  renderQueue = run.then(
    () => undefined,
    () => undefined,
  );
  return run;
}

/** True for the exact "too large" Mermaid limit error. */
export function isMermaidTooLargeError(message: string): boolean {
  return /maximum text size|max ?text ?size|text size in diagram exceeded|character limit/i.test(
    message,
  );
}

/** Friendly message for a diagram that exceeds Mermaid's pinned text limit. */
export function mermaidTooLargeMessage(): string {
  const limit = MERMAID_MAX_TEXT_SIZE.toLocaleString('en-US');
  return `This diagram is too large to render (Mermaid's ${limit}-character limit). The raw source is shown below.`;
}

/**
 * Turn a thrown Mermaid error into a concise, friendly message. Syntax errors
 * keep their first line (`Parse error on line N: …`); oversized diagrams and
 * load failures get dedicated copy; long details are truncated.
 */
export function friendlyMermaidError(error: unknown): string {
  if (error instanceof MermaidLoadError) {
    return 'The Mermaid renderer could not be loaded. The raw source is shown below — Retry to try again.';
  }
  const limit =
    error instanceof Error && 'code' in error && error.code === 'LIMIT' && 'limit' in error
      ? error.limit
      : undefined;
  const raw = error instanceof Error ? error.message : String(error ?? '');
  const text = raw.trim();
  if (limit === 'maxSourceLength' || isMermaidTooLargeError(text)) return mermaidTooLargeMessage();
  if (limit === 'maxEdges' || /maximum edge|max ?edges|too many edges/i.test(text)) {
    return `This diagram has too many edges to render (Mermaid's ${MERMAID_MAX_EDGES}-edge limit). The raw source is shown below.`;
  }
  const firstLine =
    text
      .split(/\r?\n/)
      .map((line) => line.trim())
      .find((line) => line.length > 0) ?? '';
  if (firstLine.length === 0) {
    return 'Mermaid could not parse or render this diagram. The raw source is shown below.';
  }
  const concise = firstLine.replace(/^(?:Error|Mermaid\s+render\s+error)\s*:\s*/i, '');
  return concise.length > 240 ? `${concise.slice(0, 237)}…` : concise;
}

/**
 * Render one Mermaid diagram to sanitized SVG. Lazy-loads Mermaid on the first
 * call, applies the strict config for the resolved scheme (+ dark preset),
 * serializes renders and returns the sanitized SVG + diagram type. Rejects on
 * parse/render errors (the component shows the raw-source fallback).
 */
export async function renderMermaidDiagram(
  input: MermaidRenderInput,
): Promise<RenderedMermaidDiagram> {
  const scheme = input.scheme ?? currentResolvedScheme();
  const preset = input.preset ?? currentThemePreset();
  const config = mermaidConfigFor(scheme, preset);
  const id = input.id ?? nextMermaidRenderId();
  return enqueueMermaidRender(async () => {
    const loaded = await ensureMermaid();
    if (!loaded || mermaidApi === null) throw new MermaidLoadError();
    // `initialize` is global in Mermaid; running it immediately before each
    // serialized render keeps the theme/limits of this call authoritative.
    initializeMermaid(mermaidApi, config, input.code);
    const result = await mermaidApi.render(id, input.code);
    const svg = sanitizeMermaidSvg(result.svg);
    if (svg.length === 0) {
      throw new Error('Mermaid returned no renderable SVG.');
    }
    return {
      svg,
      diagramType: typeof result.diagramType === 'string' ? result.diagramType : '',
    };
  });
}
