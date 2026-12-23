import { expect, it } from 'vitest';
import { diagramPan, diagramScales, diagramSize } from '../lib/mermaidView';

it('only expands finite view boxes within the existing rendering budget', () => {
  function size(width: number, height: number) {
    return diagramSize({ viewBox: { baseVal: { width, height } } } as SVGSVGElement);
  }
  expect(diagramSize(null)).toBeNull();
  expect(diagramSize({} as SVGSVGElement)).toBeNull();
  for (const dimension of [0, -1, NaN, Infinity, 32_769]) {
    expect(size(10, dimension)).toBeNull();
    expect(size(dimension, 10)).toBeNull();
  }
  expect(size(8192, 4097)).toBeNull();
  expect(size(3000.5, 65.5)).toEqual({ width: 3000.5, height: 65.5 });
});

it('fits either dimension without enlarging small diagrams and bounds zoomed drawing area', () => {
  const viewport = { width: 400, height: 300 };
  for (const [width, height, fit, max] of [
    [32_768, 70, 398 / 32_768, 1],
    [70, 20_000, 298 / 20_000, 32_768 / 20_000],
    [4096, 2048, 398 / 4096, 2],
    [100, 50, 1, 8],
  ] as const) {
    const scales = diagramScales({ width, height }, viewport);
    expect(scales.fit).toBeCloseTo(fit);
    expect(scales.minimum).toBe(Math.min(fit, 0.2));
    expect(scales.maximum).toBeCloseTo(max);
    expect(width * height * scales.maximum ** 2).toBeLessThanOrEqual(32 * 1024 * 1024);
  }
});

it('retains the viewport point when zooming from a scroll offset or centred Fit', () => {
  expect(diagramPan(100, 400, 200, 1000, 2000)).toBe(400);
  expect(diagramPan(0, 400, 270, 200, 1000)).toBe(580);
  expect(diagramPan(0, 400, 60, 200, 1000)).toBe(0);
  expect(diagramPan(0, 400, 340, 200, 1000)).toBe(600);
  expect(diagramPan(1234, 400, 250, 3000, 350)).toBe(0);
});
