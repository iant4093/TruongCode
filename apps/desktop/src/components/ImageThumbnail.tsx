import { memo, useContext, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ImageOff } from 'lucide-react';
import type { ImageAttachmentInput, ToolResultImage } from '../contract';
import { imageAltText, imageDataUrl, TOOL_RESULT_IMAGE_TYPES, toolResultImageAlt } from '../lib/attachments';
import { canScale, paintThumbnail, thumbnailTarget, type ImageSource } from '../lib/imageThumbnail';
import { ImageGalleryContext, type PreviewImage } from './ImageLightbox';

type Phase = 'waiting' | 'drawing' | 'drawn' | 'original' | 'loaded' | 'error';
interface Tile { source: ImageSource; phase: Phase }

/** Keep the button, name and geometry available for keyboard navigation,
 * but acquire image pixels only near the viewport. The lightbox always
 * receives the original, even if the thumbnail is still being prepared. */
export const ImageThumbnail = memo(function ImageThumbnail({
  image, onOpen, testIdPrefix,
}: {
  image: ImageAttachmentInput | ToolResultImage;
  onOpen?: (preview: PreviewImage, trigger: HTMLElement) => void;
  /** Tool grids use their own selectors and alt text in both surfaces. */
  testIdPrefix?: string;
}) {
  const tool = testIdPrefix !== undefined;
  const base = tool ? 'tool-result-image' : 'turn-attachment';
  const pixels = tool ? 'tool-result-image-img' : 'turn-attachment-image';
  const alt = tool ? toolResultImageAlt(image.name) : imageAltText(image.name);
  const source = useMemo(() => {
    const mime = typeof image.media_type === 'string' ? image.media_type.trim().toLowerCase() : '';
    if (!TOOL_RESULT_IMAGE_TYPES.some((type) => type === mime) || typeof image.data !== 'string' || !image.data) return null;
    return { mime, data: image.data };
  }, [image.media_type, image.data]);

  const trigger = useRef<HTMLButtonElement>(null);
  const surface = useRef<HTMLCanvasElement>(null);
  const originalImage = useRef<HTMLImageElement>(null);
  const [tile, setTile] = useState<Tile | null>(null);
  const observe = typeof IntersectionObserver === 'function';
  const phase = tile?.source === source ? tile.phase : observe ? 'waiting' : 'original';
  const failed = !source || phase === 'error';
  const gallery = useContext(ImageGalleryContext);
  const register = gallery?.register;
  useLayoutEffect(() => {
    const button = trigger.current;
    if (!register || !button || failed || !source || onOpen) return;
    return register({ button, image, preview: () => ({ src: imageDataUrl(source.mime, source.data), alt }) });
  }, [register, onOpen, source, failed, alt, image]);

  useLayoutEffect(() => {
    const button = trigger.current;
    if (!observe || !source || failed || !button) return;
    let alive = true;
    let visible = false;
    let revision = 0;
    let width = 0;
    let height = 0;
    let resize: ResizeObserver | undefined;
    const mark = (next: Phase) => {
      if (alive) setTile({ source, phase: next });
    };
    const stopSizing = () => {
      resize?.disconnect();
      window.removeEventListener('resize', draw);
    };
    const original = () => {
      stopSizing();
      mark('original');
    };
    function draw() {
      if (!alive || !visible || !source) return;
      const canvas = surface.current;
      if (!canvas) return;
      const target = thumbnailTarget(canvas.getBoundingClientRect(), window.devicePixelRatio);
      if (!target.width || !target.height) return original();
      if (target.width === width && target.height === height) return;
      width = target.width;
      height = target.height;
      const ticket = ++revision;
      const current = () => alive && visible && revision === ticket && surface.current === canvas;
      mark('drawing');
      void paintThumbnail(source, canvas, target, current).then((ok) => {
        if (!current()) return;
        if (ok) mark('drawn');
        else original();
      });
    }
    const clear = () => {
      revision++;
      stopSizing();
      width = height = 0;
      const canvas = surface.current;
      if (canvas) canvas.width = canvas.height = 1;
    };
    let observer: IntersectionObserver | undefined;
    try {
      observer = new IntersectionObserver((entries) => {
        const near = entries.at(-1)?.isIntersecting === true;
        if (!alive || near === visible) return;
        visible = near;
        if (!near) {
          clear();
          mark('waiting');
          return;
        }
        if (!canScale(source) || !surface.current) return original();
        if (typeof ResizeObserver === 'function') {
          resize ??= new ResizeObserver(draw);
          resize.observe(button);
        }
        window.addEventListener('resize', draw);
        draw();
      }, { rootMargin: '240px 0px' });
      observer.observe(button);
    } catch {
      original();
    }
    return () => {
      alive = false;
      observer?.disconnect();
      clear();
    };
  }, [failed, observe, source]);

  // A quick exit and return can reuse a cached <img> without another load
  // event. Only the current source can complete the original-image path.
  useLayoutEffect(() => {
    const image = originalImage.current;
    if (!source || phase !== 'original' || !image) return;
    const finish = (next: 'loaded' | 'error') => {
      setTile((prev) => {
        if (prev?.source === source && prev.phase !== 'original') return prev;
        return { source, phase: next };
      });
    };
    const loaded = () => finish('loaded');
    const error = () => finish('error');
    image.addEventListener('load', loaded);
    image.addEventListener('error', error);
    if (image.complete) finish(image.naturalWidth ? 'loaded' : 'error');
    return () => {
      image.removeEventListener('load', loaded);
      image.removeEventListener('error', error);
    };
  }, [source, phase]);

  if (!source || failed) return (
    <span className={base + ' ' + base + '-fallback'} role="img"
      aria-label={alt + ' — preview unavailable'} title={alt}
      data-testid={tool ? testIdPrefix + '-fallback' : undefined}>
      <ImageOff size={tool ? 14 : 16} aria-hidden="true" />
      <span className={base + '-fallback-name'}>{alt}</span>
    </span>
  );
  const loading = phase === 'drawing' || phase === 'original';
  const original = phase === 'original' || phase === 'loaded';
  return (
    <button type="button" ref={trigger}
      className={base + (loading ? ' is-loading' : phase === 'waiting' ? '' : ' is-loaded')}
      aria-label={'Preview image: ' + alt} title={alt + ' — click to preview'}
      data-testid={tool ? testIdPrefix + '-thumb' : 'turn-attachment'}
      onClick={event => {
        if (onOpen) onOpen({ src: imageDataUrl(source.mime, source.data), alt }, event.currentTarget);
        else gallery?.open(event.currentTarget);
      }}
    >
      {original ? (
        <img ref={originalImage} className={pixels} src={imageDataUrl(source.mime, source.data)} alt={alt}
          decoding="async" draggable={false}
        />
      ) : (
        <canvas ref={surface} width={1} height={1} className={pixels} role="img" aria-label={alt} />
      )}
      {loading && <span className={base + '-loading'} aria-hidden="true" />}
    </button>
  );
});
