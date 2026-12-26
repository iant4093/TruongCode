import { useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type RefObject, type SyntheticEvent } from 'react';
import { Maximize2, Minimize2 } from 'lucide-react';
import { leaveNativeVideo, videoKey, videoRates, videoSeek } from '../lib/fileVideo';
import type { ExpandedVideo } from '../lib/fileViewerKeys';

function blocked(surface: HTMLElement) {
  const dialog = document.activeElement?.closest('[aria-modal="true"],dialog[open]');
  return !surface.isConnected || document.hidden || document.visibilityState === 'hidden' ||
    !!surface.closest('[inert], [hidden], [aria-hidden="true"]') || (!!dialog && !dialog.contains(surface));
}

/** Keep a single native player and URL. Top-layer presentation moves the
 * surface visually without detaching the video, restarting it or re-reading
 * the file. A blocking dialog retires expansion and does not resume playback. */
export function VideoPlayer({ name, meta, src, suspended, expansion, onLoadedMetadata, onError }: {
  name: string;
  meta: string;
  src: string;
  suspended: boolean;
  expansion: RefObject<ExpandedVideo | null>;
  onLoadedMetadata: (event: SyntheticEvent<HTMLVideoElement>) => void;
  onError: () => void;
}) {
  const player = useRef<HTMLVideoElement>(null);
  const figure = useRef<HTMLElement>(null);
  const toggle = useRef<HTMLButtonElement>(null);
  const origin = useRef<HTMLElement | null>(null);
  const [requested, setRequested] = useState(false);
  const [speed, setSpeed] = useState(1);
  const [warning, setWarning] = useState('');
  const shortcuts = useId();
  const expanded = requested && !suspended;

  useLayoutEffect(() => {
    const video = player.current;
    if (!video) return;
    const pause = () => {
      if (!video.paused) video.pause();
      leaveNativeVideo(video);
    };
    function interrupt() {
      origin.current = null;
      setRequested(false);
      pause();
    }
    const visible = () => {
      if (suspended || blocked(video)) interrupt();
    };
    const native = () => leaveNativeVideo(video);
    const events = new AbortController();
    const options = { signal: events.signal };
    document.addEventListener('visibilitychange', visible, options);
    document.addEventListener('focusin', visible, options);
    window.addEventListener('pagehide', interrupt, options);
    window.addEventListener('blur', interrupt, options);
    document.addEventListener('fullscreenchange', native, options);
    document.addEventListener('webkitfullscreenchange', native, options);
    video.addEventListener('webkitbeginfullscreen', native, options);
    video.addEventListener('webkitpresentationmodechanged', native, options);
    video.addEventListener('enterpictureinpicture', native, options);
    video.addEventListener('play', visible, options);
    visible();
    return () => {
      events.abort();
      pause();
    };
  }, [src, suspended]);

  useLayoutEffect(() => {
    const surface = figure.current;
    const video = player.current;
    if (!surface || !video) return;
    if (!expanded) {
      const target = origin.current;
      origin.current = null;
      if (target && !suspended && !blocked(target) && document.hasFocus() &&
          (document.activeElement === document.body || surface.contains(document.activeElement))) {
        target.focus({ preventScroll: true });
      }
      return;
    }
    const entry = { surface, close: () => setRequested(false) };
    expansion.current = entry;
    // Older WebViews can still expand within the file panel.
    if (surface.showPopover) {
      surface.setAttribute('popover', 'manual');
      try { surface.showPopover(); } catch { surface.removeAttribute('popover'); }
    }
    video.focus({ preventScroll: true });
    return () => {
      if (expansion.current === entry) expansion.current = null;
      surface.removeAttribute('popover');
    };
  }, [expanded, expansion, suspended]);

  function expand(from: HTMLElement | null) {
    if (suspended || !from || blocked(from)) return;
    if (!expanded) origin.current = from;
    setRequested(!expanded);
  }

  function handleKey(event: KeyboardEvent<HTMLVideoElement>) {
    const video = event.currentTarget;
    const key = videoKey(event.nativeEvent);
    if (!key || event.defaultPrevented || suspended || document.activeElement !== video || blocked(video)) return;
    event.preventDefault();
    event.stopPropagation();
    // Chromium's native controls handle arrows at the target and Space on
    // key release. Consume both phases before either can run a second time.
    if (event.type === 'keyup' || (event.repeat && key !== 'back' && key !== 'forward')) return;
    if (key === 'expand') return expand(video);
    if (key === 'mute') {
      video.muted = !video.muted;
    } else if (key === 'play') {
      if (!video.paused) video.pause();
      else if (event.isTrusted) {
        void video.play().catch(error => {
          if (player.current === video && error?.name !== 'AbortError') setWarning('Use the player controls to start playback.');
        });
      }
    } else {
      const target = videoSeek(video.currentTime, video.duration, key);
      if (target !== null) video.currentTime = target;
    }
  }

  function changeSpeed(rate: number) {
    const video = player.current;
    if (!video || suspended || blocked(video) || !videoRates.includes(rate)) return;
    try {
      video.playbackRate = rate;
      setSpeed(video.playbackRate);
      setWarning('');
    } catch {
      setWarning('This playback speed is unavailable.');
    }
  }

  return (
    <figure className="file-preview-video-figure" ref={figure}
      data-video-fullscreen={expanded || undefined}
      role={expanded ? 'dialog' : undefined} aria-modal={expanded || undefined}
      aria-label={expanded ? 'Expanded video: ' + name : undefined}>
      <div className="file-preview-video-stage" data-video-stage>
        <video ref={player} className="file-preview-video" data-video-preview
          controls playsInline preload="metadata" src={src} tabIndex={0}
          controlsList="nofullscreen noremoteplayback nodownload" disablePictureInPicture disableRemotePlayback
          aria-label={'Video preview: ' + name} aria-describedby={shortcuts}
          aria-keyshortcuts="Space F M ArrowLeft ArrowRight"
          onKeyDownCapture={handleKey} onKeyUpCapture={handleKey} onDoubleClick={event => event.preventDefault()}
          onRateChange={event => setSpeed(event.currentTarget.playbackRate)}
          onPlay={() => setWarning('')} onLoadedMetadata={onLoadedMetadata} onError={onError} />
      </div>
      <figcaption className="file-preview-media-caption">
        <div className="file-preview-media-heading">
          <span className="file-preview-media-name" title={name}>{name}</span>
          <span className="file-preview-media-meta mono" data-video-meta>{meta}</span>
        </div>
        <select className="settings-select file-video-speed" data-video-speed tabIndex={0}
          aria-label="Playback speed" title="Playback speed" value={speed} disabled={suspended}
          onChange={event => changeSpeed(Number(event.currentTarget.value))}>
          {!videoRates.includes(speed) && <option value={speed}>{speed}×</option>}
          {videoRates.map(rate => <option key={rate} value={rate}>{rate}×</option>)}
        </select>
        <button type="button" ref={toggle} className="icon-button" data-video-expand tabIndex={0}
          disabled={suspended} onClick={() => expand(toggle.current)}
          aria-label={expanded ? 'Exit expanded video' : 'Expand video'}
          title={expanded ? 'Exit expanded video (Esc)' : 'Expand video (F)'}>
          {expanded ? <Minimize2 size={16} aria-hidden /> : <Maximize2 size={16} aria-hidden />}
        </button>
      </figcaption>
      <span id={shortcuts} className={expanded ? 'file-video-keys' : 'sr-only'}>
        Space to play or pause · M to mute · ← → to seek 5s · F to toggle expansion
      </span>
      {warning && <span className="file-video-keys" role="status">{warning}</span>}
    </figure>
  );
}
