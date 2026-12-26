import { useLayoutEffect, useRef, useState, type MouseEvent, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import { Maximize2, X } from 'lucide-react';
import { readReviewImage } from '../contract';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { imagePreviewMeta } from '../lib/filePreview';
import { initialImageZoom, type ImageSize } from '../lib/imageViewer';
import { reviewRaster, type ReviewImageTarget } from '../lib/reviewImage';
import { isTauri } from '../lib/tauri';
import { watchVisibility, windowVisible } from '../lib/visibility';
import { ImageZoomViewer } from './ImageZoomViewer';

interface Preview {
  url: string;
  meta: string;
  size: ImageSize;
}

function Zoom({ image, path, close }: { image: Preview; path: string; close: () => void }) {
  const panel = useRef<HTMLDivElement>(null);
  const dismiss = useRef<HTMLButtonElement>(null);
  const [zoom, setZoom] = useState(initialImageZoom);
  const [size, setSize] = useState(image.size);
  useDialogKeyboard(panel, { blocked: () => false, onCancel: close });
  useLayoutEffect(() => { dismiss.current?.focus({ preventScroll: true }); }, []);
  return createPortal(
    <div className="image-lightbox-backdrop" onClick={event => {
      if (event.target === event.currentTarget) close();
    }} onKeyDown={event => event.stopPropagation()}>
      <div className="image-lightbox" ref={panel} role="dialog" aria-modal="true" data-review-image-modal
        aria-label={'Current image ' + path}>
        <ImageZoomViewer src={image.url} alt={path} name={path} natural={size} onNaturalSize={setSize}
          zoom={zoom} onZoomChange={setZoom} galleryHeader={
            <div className="image-lightbox-head">
              <bdi className="image-lightbox-caption" title={path}>{path}</bdi>
              <span className="image-lightbox-count">Image 1 of 1</span>
              <button ref={dismiss} type="button" className="image-lightbox-close" aria-label="Close image preview"
                title="Close (Esc)" onClick={close}><X size={16} aria-hidden /></button>
            </div>
          } />
      </div>
    </div>, document.body,
  );
}

export function ReviewImage({ target, current, changed }: {
  target: ReviewImageTarget;
  current: () => boolean;
  changed: RefObject<(() => void) | null>;
}) {
  const anchor = useRef<HTMLButtonElement>(null);
  const thumbnail = useRef<HTMLButtonElement>(null);
  const request = useRef<{ url?: string } | null>(null);
  const [state, show] = useState<Preview | 'idle' | 'loading' | 'error' | 'stale'>('idle');
  const [large, enlarge] = useState(false);

  function live() {
    const button = anchor.current;
    const pane = button?.closest<HTMLElement>('[data-review-diff]');
    return !!button?.isConnected && isTauri() && document.hasFocus() && windowVisible() && current() &&
      !button.closest('[hidden], [inert], [aria-hidden="true"]') &&
      !document.querySelector('[aria-modal="true"]:not([data-review-image-modal]), dialog[open]') &&
      pane?.dataset.reviewPath === target.path &&
      pane.querySelector<HTMLElement>('[data-review-file-status]')?.dataset.reviewFileStatus === target.status &&
      button.checkVisibility?.({ visibilityProperty: true }) !== false;
  }
  function release() {
    if (request.current?.url) URL.revokeObjectURL(request.current.url);
    request.current = null;
  }
  function clear(failed = false) {
    release();
    enlarge(false);
    show(failed ? 'error' : 'idle');
  }
  useLayoutEffect(() => {
    clear();
    return release;
  }, [target]);
  useLayoutEffect(() => {
    const check = () => {
      if (current()) return;
      release();
      enlarge(false);
      show('stale');
    };
    changed.current = check;
    return () => { if (changed.current === check) changed.current = null; };
  }, [changed, current]);
  useLayoutEffect(() => {
    if (!request.current) return;
    const check = () => { if (request.current && !live()) clear(); };
    const blur = () => clear();
    const stop = watchVisibility(check);
    const observer = new MutationObserver(check);
    observer.observe(document.body, { subtree: true, childList: true, attributes: true,
      attributeFilter: ['inert', 'aria-hidden', 'hidden', 'aria-modal', 'open'] });
    window.addEventListener('blur', blur);
    check();
    return () => {
      observer.disconnect();
      stop();
      window.removeEventListener('blur', blur);
    };
  }, [target, current, state]);

  async function activate(event: MouseEvent<HTMLButtonElement>) {
    if (request.current) return clear();
    if (!event.isTrusted || event.button || event.detail > 1 || event.ctrlKey || event.shiftKey ||
        event.altKey || event.metaKey) return;
    if (!live()) return show('stale');
    const pending: { url?: string } = {};
    request.current = pending;
    show('loading');
    try {
      const media = await readReviewImage(target.ticket, target.path);
      if (request.current !== pending) return;
      if (!live()) return clear();
      const checked = reviewRaster(media, target);
      if (!checked) return clear(true);
      pending.url = URL.createObjectURL(checked.blob);
      const image = new Image();
      image.src = pending.url;
      await image.decode();
      if (request.current !== pending) return;
      if (!live()) return clear();
      const size = { width: image.naturalWidth, height: image.naturalHeight };
      const { width, height } = checked.size;
      if (!((size.width === width && size.height === height) ||
          (size.width === height && size.height === width))) return clear(true);
      show({ url: pending.url, size, meta: imagePreviewMeta(media, size) });
    } catch {
      if (request.current === pending) clear(live());
    }
  }

  const image = typeof state === 'object' ? state : null;
  return (
    <div className="review-image" data-quote-ignore onKeyDown={event => {
      if (event.nativeEvent.isComposing || event.keyCode === 229) return;
      if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
      if (event.key === 'Escape' && request.current) {
        event.stopPropagation();
        event.preventDefault();
        if (!event.repeat) {
          clear();
          anchor.current?.focus({ preventScroll: true });
        }
      }
    }}>
      <div>
        <span className="muted" role="status">{state === 'stale'
          ? 'Refresh Review to verify the current file.'
          : state === 'error' ? 'Current image unavailable. Refresh Review or try again.'
          : image ? 'Current working file · ' + image.meta : state === 'loading' ? 'Loading current image…' : 'Current working file'}</span>
        <button type="button" ref={anchor} className="button" onClick={activate} disabled={state === 'stale'}>
          {image ? 'Hide image' : state === 'loading' ? 'Cancel' : 'Load current image'}
        </button>
      </div>
      {image && (
        <button type="button" className="review-image-thumbnail" ref={thumbnail} aria-label={'Enlarge ' + target.path}
          onClick={() => { if (live()) enlarge(true); }}>
          <img src={image.url} alt={target.path} draggable={false} />
          <span><Maximize2 size={13} aria-hidden /> Click to enlarge</span>
        </button>
      )}
      {large && image && <Zoom image={image} path={target.path} close={() => {
        enlarge(false);
        if (live()) thumbnail.current?.focus({ preventScroll: true });
      }} />}
    </div>
  );
}
