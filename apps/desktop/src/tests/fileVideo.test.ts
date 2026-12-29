import { describe, expect, it, vi } from 'vitest';
import { leaveNativeVideo, videoKey, videoRates, videoSeek } from '../lib/fileVideo';

const key = {
  key: 'f', ctrlKey: false, metaKey: false, altKey: false, shiftKey: false,
  isComposing: false, keyCode: 0, defaultPrevented: false,
};

describe('File preview keyboard controls', () => {
  it('reserves only unmodified player actions outside IME and existing handlers', () => {
    for (const [input, action] of [
      [' ', 'play'], ['m', 'mute'], ['M', 'mute'], ['F', 'expand'],
      ['ArrowLeft', 'back'], ['ArrowRight', 'forward'],
      ['ArrowUp', 'louder'], ['ArrowDown', 'quieter'],
    ]) expect(videoKey({ ...key, key: input! })).toBe(action);
    for (const skip of [
      { ctrlKey: true }, { metaKey: true }, { altKey: true }, { shiftKey: true },
      { keyCode: 229 }, { isComposing: true }, { defaultPrevented: true }, { key: 'Tab' }, { key: 'Escape' },
    ]) {
      expect(videoKey({ ...key, ...skip })).toBeNull();
      expect(videoKey({ ...key, key: 'ArrowUp', ...skip })).toBeNull();
      expect(videoKey({ ...key, key: 'ArrowDown', ...skip })).toBeNull();
    }
  });

  it('keeps five-second seeks in bounds and leaves unknown or live timelines alone', () => {
    expect(videoSeek(6.25, 20, 'back')).toBe(1.25);
    expect(videoSeek(6.25, 20, 'forward')).toBe(11.25);
    expect(videoSeek(2, 2, 'back')).toBe(0);
    expect(videoSeek(2, 2, 'forward')).toBe(2);
    for (const duration of [NaN, Infinity, 0, -1]) expect(videoSeek(1, duration, 'forward')).toBeNull();
    expect(videoSeek(NaN, 20, 'back')).toBeNull();
    expect(videoRates).toEqual([0.25, 0.5, 0.75, 1, 1.25, 1.5, 1.75, 2]);
  });

  it('only exits fullscreen and picture-in-picture owned by this player', () => {
    const doc = {
      fullscreenElement: {}, pictureInPictureElement: {}, webkitFullscreenElement: {},
      exitFullscreen: vi.fn(async () => {}), exitPictureInPicture: vi.fn(async () => {}),
      webkitExitFullscreen: vi.fn(),
    };
    const video = {
      ownerDocument: doc, webkitDisplayingFullscreen: false, webkitPresentationMode: 'inline',
      webkitExitFullscreen: vi.fn(), webkitSetPresentationMode: vi.fn(), pause: vi.fn(),
    };
    const exit = () => leaveNativeVideo(video as unknown as HTMLVideoElement);
    exit();
    expect(doc.exitFullscreen).not.toHaveBeenCalled();
    expect(doc.exitPictureInPicture).not.toHaveBeenCalled();
    expect(doc.webkitExitFullscreen).not.toHaveBeenCalled();
    expect(video.webkitExitFullscreen).not.toHaveBeenCalled();
    expect(video.webkitSetPresentationMode).not.toHaveBeenCalled();
    doc.fullscreenElement = video;
    doc.pictureInPictureElement = video;
    exit();
    expect(doc.exitFullscreen).toHaveBeenCalledTimes(1);
    expect(doc.exitPictureInPicture).toHaveBeenCalledTimes(1);
    doc.fullscreenElement = {};
    doc.pictureInPictureElement = {};
    doc.webkitFullscreenElement = video;
    video.webkitDisplayingFullscreen = true;
    exit();
    expect(doc.webkitExitFullscreen).toHaveBeenCalledTimes(1);
    expect(video.webkitExitFullscreen).toHaveBeenCalledTimes(1);
    video.webkitDisplayingFullscreen = false;
    video.webkitPresentationMode = 'picture-in-picture';
    exit();
    expect(video.webkitSetPresentationMode).toHaveBeenCalledWith('inline');
    video.webkitSetPresentationMode.mockImplementation(() => { throw new Error('Mode is changing'); });
    expect(exit).not.toThrow();
    expect(video.pause).toHaveBeenCalledTimes(1);
  });
});
