// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ImageThumbnail } from '../components/ImageThumbnail';
import type { ToolResultImage } from '../contract';
import { paintThumbnail } from '../lib/imageThumbnail';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

vi.mock('../lib/imageThumbnail', async (load) => ({
  ...await load<typeof import('../lib/imageThumbnail')>(),
  canScale: (source: { mime: string }) => source.mime === 'image/png',
  paintThumbnail: vi.fn(),
}));

const open = vi.fn();
const paint = vi.mocked(paintThumbnail);
const png = { name: 'canvas.png', media_type: 'image/png', data: 'AAAB' };
const gif = { name: 'moving.gif', media_type: 'image/gif', data: 'AAAA' };
let root: Root;
let host: HTMLDivElement;
let near: (visible: boolean) => void;
let resize: () => void;
let width: number;
const disconnect = vi.fn();
const stopSizing = vi.fn();

function render(image: ToolResultImage, testIdPrefix?: string) {
  act(() => root.render(createElement(ImageThumbnail, { image, testIdPrefix, onOpen: open })));
}

beforeEach(() => {
  vi.clearAllMocks();
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  width = 168;
  vi.spyOn(HTMLCanvasElement.prototype, 'getBoundingClientRect')
    .mockImplementation(() => ({ width, height: 112 }) as DOMRect);
  vi.stubGlobal('IntersectionObserver', class {
    constructor(cb: (entries: { isIntersecting: boolean }[]) => void) {
      near = (visible) => cb([{ isIntersecting: visible }]);
    }
    observe() {}
    disconnect = disconnect;
  });
  vi.stubGlobal('ResizeObserver', class {
    constructor(cb: () => void) { resize = cb; }
    observe() {}
    disconnect = stopSizing;
  });
  paint.mockImplementation(async (_source, canvas, target) => {
    canvas.width = target.width;
    canvas.height = target.height;
    return true;
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('viewport-aware transcript thumbnails', () => {
  it('keeps the keyboard button and original preview available before loading', async () => {
    render(png, 'tool-card-image');
    const button = host.querySelector('button')!;
    expect(button.dataset.testid).toBe('tool-card-image-thumb');
    expect(button.getAttribute('aria-label')).toBe('Preview image: Tool result image: canvas.png');
    button.focus();
    button.click();
    expect(open).toHaveBeenCalledWith({
      src: 'data:image/png;base64,AAAB', alt: 'Tool result image: canvas.png',
    }, button);
    expect(host.querySelector('img')).toBeNull();
    expect(paint).not.toHaveBeenCalled();

    await act(async () => near(true));
    const canvas = host.querySelector('canvas')!;
    expect([canvas.width, canvas.height]).toEqual([168, 112]);
    expect(button.classList.contains('is-loaded')).toBe(true);
    expect(canvas.getAttribute('aria-label')).toBe('Tool result image: canvas.png');
    expect(document.activeElement).toBe(button);
    await act(async () => resize());
    expect(paint).toHaveBeenCalledOnce();
    width = 122;
    await act(async () => resize());
    expect(canvas.width).toBe(122);
    expect(paint).toHaveBeenCalledTimes(2);
    act(() => near(false));
    expect([canvas.width, canvas.height]).toEqual([1, 1]);
    expect(stopSizing).toHaveBeenCalled();
    expect(document.activeElement).toBe(button);
  });

  it('keeps animation on the original path and handles a quick exit and cached return', () => {
    render(gif);
    expect(host.querySelector('img')).toBeNull();
    act(() => near(true));
    const image = host.querySelector('img')!;
    expect(image.src).toBe('data:image/gif;base64,AAAA');
    expect(image.alt).toBe('moving.gif');
    expect(host.querySelector('.is-loading')).not.toBeNull();
    act(() => { image.dispatchEvent(new Event('load')); });
    expect(host.querySelector('.is-loaded')).not.toBeNull();
    Object.defineProperties(image, { complete: { value: true }, naturalWidth: { value: 180 } });
    act(() => { near(false); near(true); });
    expect(host.querySelector('.is-loaded')).not.toBeNull();
    expect(host.querySelector('img')).toBe(image);
    act(() => near(false));
    expect(host.querySelector('img')).toBeNull();
    expect(paint).not.toHaveBeenCalled();
  });

  it('ignores an old observer and late decode when the body changes under the same filename', async () => {
    let finish!: () => void;
    let current!: () => boolean;
    paint.mockImplementationOnce((_source, _canvas, _size, valid) => {
      current = valid;
      return new Promise((resolve) => { finish = () => resolve(false); });
    });
    render(png);
    const first = near;
    act(() => first(true));
    expect(current()).toBe(true);
    render({ ...png, data: 'AAAC' });
    expect(disconnect).toHaveBeenCalledOnce();
    expect(current()).toBe(false);
    await act(async () => { first(false); first(true); finish(); });
    expect(host.querySelector('img')).toBeNull();
    expect(host.querySelector('.is-loading')).toBeNull();
    await act(async () => near(true));
    expect(host.querySelector('canvas')?.width).toBe(168);
    const button = host.querySelector('button')!;
    button.click();
    expect(open).toHaveBeenCalledWith({ src: 'data:image/png;base64,AAAC', alt: png.name }, button);
  });

  it('falls back to the original, then an accessible label, and recovers with a fresh source', async () => {
    paint.mockResolvedValueOnce(false);
    render(png);
    await act(async () => near(true));
    const image = host.querySelector('img')!;
    expect(image.src).toBe('data:image/png;base64,AAAB');
    act(() => { image.dispatchEvent(new Event('error')); });
    expect(host.querySelector('button')).toBeNull();
    expect(host.querySelector('[role=img]')?.getAttribute('aria-label')).toBe('canvas.png — preview unavailable');
    render({ ...png, data: 'AAAD' });
    await act(async () => near(true));
    expect(host.querySelector('.is-loaded')).not.toBeNull();
    expect(host.querySelector('img')).toBeNull();
  });

  it('never constructs a data URL from an invalid media type or empty body', () => {
    for (const image of [{ ...png, media_type: 'image/svg+xml' }, { ...png, data: '' },
      { ...png, media_type: 42 as unknown as string }]) {
      render(image, 'tool');
      expect(host.querySelector('button,img,canvas')).toBeNull();
      expect(host.querySelector('[data-testid=tool-fallback]')).not.toBeNull();
    }
    expect(paint).not.toHaveBeenCalled();
  });
});
