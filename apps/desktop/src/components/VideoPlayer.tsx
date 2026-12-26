import { useCallback, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type RefObject, type SyntheticEvent } from 'react';
import { Maximize2, Minimize2 } from 'lucide-react';
import { playbackBlocked, useFilePlayback, videoRates } from '../lib/fileVideo';
import type { ExpandedVideo } from '../lib/fileViewerKeys';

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
  const figure = useRef<HTMLElement>(null);
  const toggle = useRef<HTMLButtonElement>(null);
  const origin = useRef<HTMLElement | null>(null);
  const [requested, setRequested] = useState(false);
  const shortcuts = useId();
  const expanded = requested && !suspended;
  const interrupt = useCallback(() => {
    origin.current = null;
    setRequested(false);
  }, []);
  const { player, controls, handleKey, speed, changeSpeed, speedKey, warning } =
    useFilePlayback<HTMLVideoElement>(src, suspended, interrupt);

  useLayoutEffect(() => {
    const surface = figure.current;
    const video = player.current;
    if (!surface || !video) return;
    if (!expanded) {
      const target = origin.current;
      origin.current = null;
      if (target && !suspended && !playbackBlocked(target) && document.hasFocus() &&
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
    if (suspended || !from || playbackBlocked(from)) return;
    if (!expanded) origin.current = from;
    setRequested(!expanded);
  }

  function onKey(event: KeyboardEvent<HTMLVideoElement>) {
    handleKey(event, () => expand(player.current));
  }

  return (
    <figure className="file-preview-video-figure" ref={figure}
      data-video-fullscreen={expanded || undefined}
      role={expanded ? 'dialog' : undefined} aria-modal={expanded || undefined}
      aria-label={expanded ? 'Expanded video: ' + name : undefined}>
      <div className="file-preview-video-stage" data-video-stage>
        <video {...controls} className="file-preview-video" data-video-preview playsInline disablePictureInPicture
          aria-label={'Video preview: ' + name} aria-describedby={shortcuts}
          aria-keyshortcuts="Space F M ArrowLeft ArrowRight"
          onKeyDownCapture={onKey} onKeyUpCapture={onKey} onDoubleClick={event => event.preventDefault()}
          onLoadedMetadata={onLoadedMetadata} onError={onError} />
      </div>
      <figcaption className="file-preview-media-caption">
        <div className="file-preview-media-heading">
          <span className="file-preview-media-name" title={name}>{name}</span>
          <span className="file-preview-media-meta mono" data-video-meta>{meta}</span>
        </div>
        <select className="settings-select file-video-speed" data-video-speed tabIndex={0}
          aria-label="Playback speed" title="Playback speed" value={speed} disabled={suspended}
          onKeyDown={speedKey} onChange={event => changeSpeed(Number(event.currentTarget.value))}>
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
