// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { copyableRaster, copyImagePng } from '../lib/imageClipboard';

const src = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUg==';
const png = new Blob(['encoded'], { type: 'image/png' });

function fixture(width = 240, height = 120) {
  const image = document.createElement('img');
  image.src = src;
  document.body.append(image);
  Object.defineProperties(image, {
    currentSrc: { configurable: true, value: src },
    complete: { configurable: true, value: true },
    naturalWidth: { value: width },
    naturalHeight: { value: height },
  });
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  const drawImage = vi.fn();
  const context = vi.spyOn(HTMLCanvasElement.prototype, 'getContext')
    .mockReturnValue({ drawImage } as unknown as CanvasRenderingContext2D);
  const encode = vi.spyOn(HTMLCanvasElement.prototype, 'toBlob').mockImplementation(() => {});
  class Item {
    constructor(readonly data: Record<string, Promise<Blob>>) {}
  }
  const commit = vi.fn();
  const write = vi.fn(async (items: Item[]) => { commit(await items[0].data['image/png']); });
  const writeText = vi.fn();
  vi.stubGlobal('ClipboardItem', Item);
  vi.stubGlobal('navigator', { clipboard: { write, writeText } });
  const current = vi.fn(() => true);
  const copy = () => copyImagePng(image, src, current);
  return { image, context, drawImage, encode, write, writeText, commit, current, copy };
}

afterEach(() => {
  document.body.replaceChildren();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('Copy a preview as PNG', () => {
  it('accepts bounded local raster bytes with matching signatures only', () => {
    for (const value of [src, 'data:image/gif;base64,' + btoa('GIF89a'),
      'data:image/jpeg;base64,' + btoa('\xff\xd8\xffjpeg'),
      'data:image/webp;base64,' + btoa('RIFF____WEBP')]) {
      expect(copyableRaster(value)).toBe(true);
    }
    for (const value of ['', 'file:///Users/me/a.png', 'https://example.com/a.png', 'blob:local',
      'data:image/svg+xml;base64,' + btoa('<svg/>'), 'data:image/png;base64,' + btoa('<svg/>'),
      src.replace('png', 'gif'), src.slice(0, -1), src + '!!!!', src + 'a'.repeat(12 * 1024 * 1024)]) {
      expect(copyableRaster(value)).toBe(false);
    }
  });

  it('starts write synchronously with a promised PNG of the full original frame', async () => {
    const { image, copy, drawImage, encode, write, writeText, commit } = fixture();
    expect(write).not.toHaveBeenCalled();
    const result = copy();
    expect(drawImage).toHaveBeenCalledExactlyOnceWith(image, 0, 0, 240, 120);
    expect(encode).toHaveBeenCalledExactlyOnceWith(expect.any(Function), 'image/png');
    expect(write).toHaveBeenCalledOnce();
    expect(write.mock.calls[0][0]).toHaveLength(1);
    expect(Object.keys(write.mock.calls[0][0][0].data)).toEqual(['image/png']);
    expect(commit).not.toHaveBeenCalled();
    encode.mock.calls[0][0](png);
    expect(await result).toBe('copied');
    expect(commit).toHaveBeenCalledExactlyOnceWith(png);
    expect(writeText).not.toHaveBeenCalled();
    expect(encode.mock.contexts[0]).toMatchObject({ width: 0, height: 0 });
  });

  it.each([[8193, 8], [8, 8193], [4097, 4096]])('rejects %i × %i before allocating pixels', async (w, h) => {
    const { copy, context, write } = fixture(w, h);
    expect(await copy()).toBe('large');
    expect(context).not.toHaveBeenCalled();
    expect(write).not.toHaveBeenCalled();
  });

  it('never samples hidden, unloaded, replaced or detached images', async () => {
    const { image, copy, context, write } = fixture();
    image.setAttribute('inert', '');
    expect(await copy()).toBe('stale');
    image.removeAttribute('inert');
    Object.defineProperty(image, 'complete', { value: false });
    expect(await copy()).toBe('stale');
    Object.defineProperty(image, 'complete', { value: true });
    Object.defineProperty(image, 'currentSrc', { value: 'https://example.com/img.png' });
    expect(await copy()).toBe('stale');
    Object.defineProperty(image, 'currentSrc', { value: src });
    image.remove();
    expect(await copy()).toBe('stale');
    expect(context).not.toHaveBeenCalled();
    expect(write).not.toHaveBeenCalled();
  });

  it.each(['blur', 'visibilitychange', 'replaced', 'hidden', 'unmounted', 'owner'])(
    'rejects a pending payload after %s', async change => {
      const { copy, image, encode, current, commit } = fixture();
      const result = copy();
      if (change === 'blur') window.dispatchEvent(new Event('blur'));
      if (change === 'visibilitychange') document.dispatchEvent(new Event('visibilitychange'));
      if (change === 'replaced') image.src = src.replace('png', 'gif');
      if (change === 'hidden') image.hidden = true;
      if (change === 'unmounted') image.remove();
      if (change === 'owner') current.mockReturnValue(false);
      encode.mock.calls[0][0](png);
      expect(await result).toBe('stale');
      expect(commit).not.toHaveBeenCalled();
    },
  );

  it('does not fall back to text when access is denied, encoding fails or the API is absent', async () => {
    const { copy, encode, write, writeText, commit } = fixture();
    write.mockRejectedValueOnce(new DOMException('private detail', 'NotAllowedError'));
    expect(await copy()).toBe('blocked');
    encode.mock.calls[0][0](png);
    const result = copy();
    encode.mock.calls[1][0](null);
    expect(await result).toBe('failed');
    vi.stubGlobal('ClipboardItem', undefined);
    expect(await copy()).toBe('unavailable');
    expect(commit).not.toHaveBeenCalled();
    expect(writeText).not.toHaveBeenCalled();
    expect(write).toHaveBeenCalledTimes(2);
  });
});
