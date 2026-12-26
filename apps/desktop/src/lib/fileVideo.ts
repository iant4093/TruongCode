/** Match the file panel's keyboard controls without taking editor or IME
 * chords. Only seek is repeatable. */
export function videoKey(event: Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'altKey' | 'shiftKey' |
  'isComposing' | 'keyCode' | 'defaultPrevented'>) {
  if (event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
      event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return null;
  switch (event.key) {
    case ' ': return 'play';
    case 'f': case 'F': return 'expand';
    case 'm': case 'M': return 'mute';
    case 'ArrowLeft': return 'back';
    case 'ArrowRight': return 'forward';
    default: return null;
  }
}

export const videoRates = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 1.75, 2];

export function videoSeek(current: number, duration: number, direction: 'back' | 'forward') {
  if (!Number.isFinite(current) || !Number.isFinite(duration) || duration <= 0) return null;
  return Math.max(0, Math.min(duration, current + (direction === 'back' ? -5 : 5)));
}

type WebKitVideo = HTMLVideoElement & {
  webkitDisplayingFullscreen?: boolean;
  webkitExitFullscreen?: () => void;
  webkitPresentationMode?: string;
  webkitSetPresentationMode?: (mode: 'inline') => void;
};
type WebKitDocument = Document & {
  webkitFullscreenElement?: Element | null;
  webkitExitFullscreen?: () => void;
};

/** Native fullscreen is above even a permission prompt. ControlsList is a
 * hint, so also handle keyboard, context-menu and WebKit presentation modes.
 * Restrict every exit to this player, never the application window. */
export function leaveNativeVideo(video: WebKitVideo) {
  const doc: WebKitDocument = video.ownerDocument;
  if (doc.fullscreenElement === video) {
    void doc.exitFullscreen().catch(() => {});
  }
  if (doc.pictureInPictureElement === video) void doc.exitPictureInPicture().catch(() => {});
  // WebKit may expose both APIs and reject the legacy one synchronously
  // during a transition. A later presentation change rechecks ownership.
  try {
    if (doc.webkitFullscreenElement === video && doc.fullscreenElement !== video) doc.webkitExitFullscreen?.();
    if (video.webkitDisplayingFullscreen) video.webkitExitFullscreen?.();
    else if (video.webkitPresentationMode && video.webkitPresentationMode !== 'inline') {
      video.webkitSetPresentationMode?.('inline');
    }
  } catch { video.pause(); }
}

export function watchNativeVideo(video: HTMLVideoElement, signal: AbortSignal) {
  const native = () => leaveNativeVideo(video);
  const options = { signal };
  video.ownerDocument.addEventListener('fullscreenchange', native, options);
  video.ownerDocument.addEventListener('webkitfullscreenchange', native, options);
  video.addEventListener('webkitbeginfullscreen', native, options);
  video.addEventListener('webkitpresentationmodechanged', native, options);
  video.addEventListener('enterpictureinpicture', native, options);
}
