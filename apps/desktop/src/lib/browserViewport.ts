import type { BrowserViewportSize } from '../contract';

export const BROWSER_VIEWPORT_PRESETS = [
  { label: 'Phone', width: 390, height: 844 },
  { label: 'Tablet', width: 820, height: 1180 },
  { label: 'Laptop', width: 1280, height: 720 },
] as const;

export function viewportDimension(raw: string): number | null {
  if (!/^[0-9]{1,4}$/.test(raw)) return null;
  const size = Number(raw);
  return size >= 1 && size <= 4096 ? size : null;
}

export function viewportMatch(size: BrowserViewportSize, other: BrowserViewportSize): boolean {
  return size.width === other.width && size.height === other.height;
}
