// Use only the WebView's documented CSS properties. A saved choice may be
// unavailable after moving a profile to another platform or an older WebView.
import { isMacPlatform } from './contextMenu';

export const TEXT_RENDERING = [
  { id: 'default', label: 'Default', note: 'Use the app’s normal text rendering.' },
  { id: 'legibility', label: 'Legibility', note: 'Favor kerning and ligatures in interface text and prose.' },
  { id: 'precision', label: 'Geometric precision', note: 'Favor precise glyph positioning in interface text and prose.' },
  { id: 'system', label: 'System smoothing', note: 'Let macOS choose font smoothing.' },
] as const;

export type TextRendering = typeof TEXT_RENDERING[number]['id'];
type Supports = (property: string, value: string) => boolean;

export function normalizeTextRendering(value: unknown): TextRendering {
  return TEXT_RENDERING.find((choice) => choice.id === value)?.id ?? 'default';
}

function supported(property: string, value: string): boolean {
  return typeof CSS !== 'undefined' && typeof CSS.supports === 'function' && CSS.supports(property, value);
}

export function textRenderingOptions(isMac = isMacPlatform(), supports: Supports = supported) {
  return TEXT_RENDERING.map((choice) => {
    const available = choice.id === 'default' ||
      (choice.id === 'system' ? isMac && supports('-webkit-font-smoothing', 'auto')
        : supports('text-rendering', choice.id === 'legibility' ? 'optimizeLegibility' : 'geometricPrecision'));
    return { ...choice, available };
  });
}

export function resolveTextRendering(value: unknown, options = textRenderingOptions()) {
  const supported = options.filter((choice) => choice.available);
  const index = supported.findIndex((choice) => choice.id === value);
  const current = supported[Math.max(0, index)]!;
  const next = supported.length > 1 ? supported[(Math.max(0, index) + 1) % supported.length]! : null;
  return { current, next };
}
