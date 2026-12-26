import { useLayoutEffect, useMemo, useReducer, useRef, useState, useSyncExternalStore, type KeyboardEvent, type MouseEvent } from 'react';
import { createPortal } from 'react-dom';
import { FileAudio, FileVideo, Loader2 } from 'lucide-react';
import { videoKey, videoRates, videoSeek, watchNativeVideo } from '../lib/fileVideo';
import { clipSession, type ReplyClip, type ReplyMediaSlot, type replyClipIndex } from '../lib/replyMedia';

interface Playback {
  slot: ReplyMediaSlot;
  onResize?: () => void;
}

function Clip({ item, slot, onResize }: Playback & { item: ReplyClip }) {
  const row = useRef<HTMLSpanElement>(null);
  const [speed, setSpeed] = useState(1);
  const [warning, setWarning] = useState('');
  const [, refresh] = useReducer(count => count + 1, 0);
  const session = useMemo(() => clipSession(slot, item, refresh), [slot, item]);
  const { state, blob } = session;
  const video = item.mime.startsWith('video/');
  const kind = video ? 'video' : 'audio';
  const label = state === 'loading' ? 'Loading…' : blob ? 'Hide ' + kind :
    (state === 'error' ? 'Retry ' : 'Load ') + kind;
  const Icon = state === 'loading' ? Loader2 : video ? FileVideo : FileAudio;

  useLayoutEffect(() => session.dispose, [session]);
  useLayoutEffect(() => {
    if (!row.current || (state !== 'loading' && !blob)) return;
    const events = new AbortController();
    const options = { signal: events.signal };
    const player = row.current.querySelector<HTMLMediaElement>('video, audio');
    if (player instanceof HTMLVideoElement) watchNativeVideo(player, events.signal);
    // Keep the controls above Jump to latest. The transcript can be much
    // shorter than the window when a draft is open or text is zoomed.
    const viewport = row.current.closest<HTMLElement>('.workbench-scroll');
    const fit = () => {
      if (!player || !viewport) return;
      const room = viewport.clientHeight - 56;
      player.style.maxHeight = Math.min(360, Math.max(86, room)) + 'px';
      player.style.scrollMarginBottom = '56px';
    };
    const resize = player && viewport && typeof ResizeObserver !== 'undefined'
      ? new ResizeObserver(fit) : undefined;
    if (viewport) resize?.observe(viewport);
    fit();
    // Recalculate follow mode before the parent's resize observer can pin
    // the transcript to the end and scroll this newly added player away.
    if (player) onResize?.();
    // The transcript settles its follow-latest position after measuring the
    // first frame. Reveal only the clip just requested, once layout settles.
    let frame = 0;
    const reveal = () => {
      frame = requestAnimationFrame(() => {
        frame = requestAnimationFrame(() => {
          if (blob && session.blob === blob && row.current && session.valid(row.current)) {
            player?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
            if (document.activeElement === row.current.querySelector('[data-clip-load]')) {
              player?.focus({ preventScroll: true });
            }
          }
        });
      });
    };
    if (player?.readyState) reveal();
    else player?.addEventListener('loadedmetadata', reveal, { ...options, once: true });
    // Blur, occlusion and scroll must retire even a still-pending read.
    window.addEventListener('blur', session.close, options);
    window.addEventListener('pagehide', session.close, options);
    document.addEventListener('visibilitychange', session.verify, options);
    document.addEventListener('focusin', session.verify, options);
    const observer = typeof IntersectionObserver !== 'undefined'
      ? new IntersectionObserver(session.verify) : undefined;
    observer?.observe(row.current);
    if (!observer) document.addEventListener('scroll', session.verify, { ...options, capture: true });
    session.verify();
    return () => {
      events.abort();
      if (frame) cancelAnimationFrame(frame);
      resize?.disconnect();
      observer?.disconnect();
    };
  }, [session, state, blob, onResize]);

  function act(event: MouseEvent<HTMLButtonElement>, open: boolean) {
    event.preventDefault();
    event.stopPropagation();
    const button = event.currentTarget;
    if (!event.isTrusted || event.button || event.detail > 1 || event.ctrlKey || event.metaKey ||
        event.altKey || event.shiftKey || !row.current?.contains(button) || state !== session.state) return;
    if (!open && blob) return session.close();
    if (state === 'loading' || !session.valid(button)) return;
    if (open) item.owner.open(item.path, button);
    else {
      setSpeed(1);
      setWarning('');
      void session.load(button, row.current);
    }
  }

  function playKey(event: KeyboardEvent<HTMLMediaElement>) {
    const media = event.currentTarget;
    const key = videoKey(event.nativeEvent);
    if (document.activeElement !== media || !key || key === 'expand') return;
    // Native controls differ between WebViews. Consume both phases so a
    // focused Space or seek runs exactly once, including on WebKit audio.
    event.preventDefault();
    event.stopPropagation();
    if (!event.isTrusted || event.type === 'keyup' || !blob ||
        (event.repeat && key !== 'back' && key !== 'forward') ||
        session.blob !== blob || !session.bound(media) || !session.valid(media)) return;
    if (key === 'mute') media.muted = !media.muted;
    else if (key === 'play') {
      if (!media.paused) media.pause();
      else void media.play().catch(error => {
        if (error?.name !== 'AbortError') session.fail(blob);
      });
    } else {
      const target = videoSeek(media.currentTime, media.duration, key);
      if (target !== null) media.currentTime = target;
    }
  }

  function changeSpeed(select: HTMLSelectElement) {
    const media = row.current?.querySelector<HTMLMediaElement>('video, audio');
    const rate = Number(select.value);
    if (!media || !blob || blob !== session.blob || !session.bound(media) ||
        !session.valid(select) || !videoRates.includes(rate)) return;
    try {
      media.playbackRate = rate;
      setSpeed(media.playbackRate);
      setWarning('');
    } catch {
      setWarning('This playback speed is unavailable.');
    }
  }

  const controls = blob && {
    controls: true, preload: 'metadata', tabIndex: 0, disableRemotePlayback: true,
    controlsList: 'nofullscreen noremoteplayback nodownload',
    'aria-label': kind + ' preview of ' + item.path,
    title: 'Space to play or pause · M to mute · ← → to seek 5s',
    'aria-keyshortcuts': 'Space M ArrowLeft ArrowRight', onKeyDownCapture: playKey, onKeyUpCapture: playKey,
    onRateChange: (event: { currentTarget: HTMLMediaElement }) => {
      if (session.bound(event.currentTarget)) setSpeed(event.currentTarget.playbackRate);
    },
    onPlay: session.verify, onError: () => session.fail(blob), ref: session.bind,
  };
  return (
    <span className="reply-clip" ref={row} data-reply-clip={kind}>
      <span className="reply-clip-header">
        <button className="button" type="button" data-clip-load data-label={label}
          aria-label={label + ' · ' + item.path} aria-disabled={state === 'loading' || undefined}
          onClick={event => act(event, false)}>
          <Icon className={state === 'loading' ? 'spin' : undefined} size={14} aria-hidden />
        </button>
        <button className="reply-clip-path mono" type="button" dir="ltr" data-label={item.path}
          title={'Open ' + item.path} aria-label={'Open ' + item.path}
          onClick={event => act(event, true)} aria-disabled={state === 'loading' || undefined} />
        {blob && <select className="settings-select file-video-speed" value={speed}
          aria-label="Playback speed" title="Playback speed" onChange={event => changeSpeed(event.currentTarget)}>
          {!videoRates.includes(speed) && <option value={speed}>{speed}×</option>}
          {videoRates.map(rate => <option key={rate} value={rate}>{rate}×</option>)}
        </select>}
      </span>
      {blob && warning && <span role="status">{warning}</span>}
      {state === 'error' && <span role="status">Preview unavailable. Retry or open the file.</span>}
      {controls && (video ?
        <video {...controls} playsInline disablePictureInPicture onDoubleClick={event => event.preventDefault()} /> :
        <audio {...controls} />)}
    </span>
  );
}

export function ReplyMedia({ index, slot, onResize }: Playback & { index: ReturnType<typeof replyClipIndex> }) {
  const items = useSyncExternalStore(index.subscribe, index.snapshot, index.snapshot);
  if (!items.length) return null;
  const trailing = items.filter(item => !item.linked);
  const clip = (item: ReplyClip) => <Clip key={item.path} item={item} slot={slot} onResize={onResize} />;
  return <>
    {items.filter(item => item.linked).map(item => createPortal(
      <span className="reply-clips" role="group" aria-label={'Local media · ' + item.path}>{clip(item)}</span>,
      item.source, item.path,
    ))}
    {!!trailing.length && <div className="reply-clips" data-quote-ignore="true" role="group" aria-label="Local media in this reply">
      {trailing.map(clip)}
    </div>}
  </>;
}
