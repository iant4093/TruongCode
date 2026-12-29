import { useLayoutEffect, useRef, useState, type KeyboardEvent as PlayerKey, type SyntheticEvent } from 'react';
import { watchVisibility, windowVisible } from './visibility';

/** Match the file panel's keyboard controls without taking editor or IME
 * chords. Seeking and volume adjustments are repeatable. */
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
    case 'ArrowUp': return 'louder';
    case 'ArrowDown': return 'quieter';
    default: return null;
  }
}

export const playerShortcuts = 'Space M ArrowLeft ArrowRight ArrowUp ArrowDown';
export const playerHint = 'Space to play or pause · M to mute · ← → to seek 5s · ↑ ↓ to adjust volume by 5%';

export const videoRates = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 1.75, 2];

export function videoSeek(current: number, duration: number, direction: 'back' | 'forward') {
  if (!Number.isFinite(current) || !Number.isFinite(duration) || duration <= 0) return null;
  return Math.max(0, Math.min(duration, current + (direction === 'back' ? -5 : 5)));
}

/** Chromium handles arrows at the target and Space on release. Consume
 * both phases so the focused audio or video element acts exactly once. */
export function playerKey(event: PlayerKey<HTMLMediaElement>, actions: {
  failed: () => void;
  expand?: () => void;
  allowed?: () => boolean;
}) {
  const media = event.currentTarget;
  const key = videoKey(event.nativeEvent);
  if (document.activeElement !== media || !key || event.defaultPrevented || (key === 'expand' && !actions.expand)) return;
  event.preventDefault();
  event.stopPropagation();
  if (event.type === 'keyup' || (actions.allowed && !actions.allowed())) return;
  if (key === 'louder' || key === 'quieter') {
    // Volume and mute are independent. Leave an explicit mute in place
    // even when adjusting the level for the next unmute.
    const percent = media.volume * 100 + (key === 'louder' ? 5 : -5);
    media.volume = Math.max(0, Math.min(100, percent)) / 100;
    return;
  }
  if (event.repeat && key !== 'back' && key !== 'forward') return;
  if (key === 'expand') return actions.expand?.();
  if (key === 'mute') media.muted = !media.muted;
  else if (key === 'play') {
    if (!media.paused) media.pause();
    else if (event.isTrusted) void media.play().catch(error => {
      if (error?.name !== 'AbortError') actions.failed();
    });
  } else {
    const target = videoSeek(media.currentTime, media.duration, key);
    if (target !== null) media.currentTime = target;
  }
}

export function playbackBlocked(surface: HTMLElement) {
  const dialog = document.activeElement?.closest('[aria-modal="true"],dialog[open]');
  return !surface.isConnected || !windowVisible() ||
    !!surface.closest('[inert], [hidden], [aria-hidden="true"]') || (!!dialog && !dialog.contains(surface));
}

/** A file retains its player, position and speed through interruptions.
 * Only an explicit new play action may resume after the owner returns. */
export function useFilePlayback<T extends HTMLMediaElement>(src: string, suspended: boolean, interrupt?: () => void) {
  const player = useRef<T>(null);
  const blurred = useRef(false);
  const [speed, setSpeed] = useState(1);
  const [warning, setWarning] = useState('');
  useLayoutEffect(() => {
    const media = player.current;
    if (!media) return;
    const pause = () => {
      if (!media.paused) media.pause();
      if (media instanceof HTMLVideoElement) leaveNativeVideo(media);
    };
    const verify = () => {
      if (blurred.current || suspended || playbackBlocked(media)) {
        interrupt?.();
        pause();
      }
    };
    const away = () => { blurred.current = true; verify(); };
    const back = () => { blurred.current = false; verify(); };
    const events = new AbortController();
    const options = { signal: events.signal };
    const unwatch = watchVisibility(verify);
    document.addEventListener('focusin', verify, options);
    window.addEventListener('pagehide', away, options);
    window.addEventListener('pageshow', back, options);
    window.addEventListener('blur', away, options);
    window.addEventListener('focus', back, options);
    if (media instanceof HTMLVideoElement) watchNativeVideo(media, events.signal);
    media.addEventListener('play', verify, options);
    verify();
    return () => {
      unwatch();
      events.abort();
      pause();
    };
  }, [src, suspended, interrupt]);

  function handleKey(event: PlayerKey<T>, expand?: () => void) {
    const media = event.currentTarget;
    playerKey(event, {
      expand,
      allowed: () => !suspended && !blurred.current && player.current === media &&
        media.getAttribute('src') === src && !playbackBlocked(media),
      failed: () => {
        if (player.current === media) setWarning('Use the player controls to start playback.');
      },
    });
  }

  function changeSpeed(rate: number) {
    const media = player.current;
    if (!media || suspended || playbackBlocked(media) || !videoRates.includes(rate)) return;
    try {
      media.playbackRate = rate;
      setSpeed(media.playbackRate);
      setWarning('');
    } catch {
      setWarning('This playback speed is unavailable.');
    }
  }

  // Reverse Tab would otherwise land on Chromium's shadow-DOM overflow
  // menu. Focus the named player so Space matches its advertised shortcut.
  // Forward Tab still visits the native seek, volume and playback controls.
  function speedKey(event: PlayerKey<HTMLSelectElement>) {
    const media = player.current;
    if (event.key !== 'Tab' || !event.shiftKey || event.defaultPrevented || event.metaKey || event.ctrlKey ||
        event.altKey || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 ||
        document.activeElement !== event.currentTarget || !media || suspended || playbackBlocked(media)) return;
    event.preventDefault();
    event.stopPropagation();
    media.focus();
  }

  const controls = {
    ref: player, src, controls: true, tabIndex: 0, preload: 'metadata',
    disableRemotePlayback: true, controlsList: 'nofullscreen noremoteplayback nodownload',
    onRateChange: (event: SyntheticEvent<T>) => setSpeed(event.currentTarget.playbackRate),
    onPlay: () => setWarning(''),
  };
  return { player, controls, handleKey, speed, changeSpeed, speedKey, warning };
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
