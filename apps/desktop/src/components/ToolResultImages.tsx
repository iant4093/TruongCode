// T75 — tool-result image thumbnails for transcript tool cards and the
// Inspector. Each thumbnail is a real button that opens the shared image
// lightbox; the preview is bounded (max 4 images, host-validated payloads) and
// the `data:` URL is only built for the four allowlisted image MIME types.
import { useRef, useState } from 'react';
import { ImageOff } from 'lucide-react';
import type { ToolResultImage } from '../contract';
import { toolResultImageAlt, toolResultImageUrl } from '../lib/attachments';
import { ImageLightbox, type PreviewImage } from './ImageLightbox';

function ToolResultImageThumb({
  image,
  onOpen,
  testIdPrefix,
}: {
  image: ToolResultImage;
  onOpen: (preview: PreviewImage, trigger: HTMLElement) => void;
  testIdPrefix: string;
}) {
  const [state, setState] = useState<'loading' | 'loaded' | 'error'>('loading');
  const alt = toolResultImageAlt(image.name);
  const src = toolResultImageUrl(image.media_type, image.data);
  if (src === null || state === 'error') {
    return (
      <span
        className="tool-result-image tool-result-image-fallback"
        role="img"
        aria-label={`${alt} — preview unavailable`}
        title={alt}
        data-testid={`${testIdPrefix}-fallback`}
      >
        <ImageOff size={14} aria-hidden="true" />
        <span className="tool-result-image-fallback-name">{alt}</span>
      </span>
    );
  }
  return (
    <button
      type="button"
      className={`tool-result-image${state === 'loading' ? ' is-loading' : ''}${
        state === 'loaded' ? ' is-loaded' : ''
      }`}
      aria-label={`Preview image: ${alt}`}
      title={`${alt} — click to preview`}
      data-testid={`${testIdPrefix}-thumb`}
      onClick={(event) => onOpen({ src, alt }, event.currentTarget)}
    >
      <img
        className="tool-result-image-img"
        src={src}
        alt={alt}
        draggable={false}
        onLoad={() => setState('loaded')}
        onError={() => setState('error')}
      />
      {state === 'loading' && <span className="tool-result-image-loading" aria-hidden="true" />}
    </button>
  );
}

/**
 * Thumbnails for one tool result's images plus a shared lightbox. Renders
 * nothing for an empty list, so text-only tool results keep their exact DOM.
 */
export function ToolResultImageGrid({
  images,
  testIdPrefix = 'tool-result-image',
  label,
}: {
  images: readonly ToolResultImage[];
  testIdPrefix?: string;
  label?: string;
}) {
  const [preview, setPreview] = useState<PreviewImage | null>(null);
  const triggerRef = useRef<HTMLElement | null>(null);
  if (images.length === 0) {
    return null;
  }
  const open = (next: PreviewImage, trigger: HTMLElement) => {
    triggerRef.current = trigger;
    setPreview(next);
  };
  const close = () => {
    setPreview(null);
    triggerRef.current?.focus();
  };
  return (
    <>
      <div
        className="tool-result-images"
        data-testid={testIdPrefix}
        role="group"
        aria-label={label ?? `Tool-result images (${images.length})`}
      >
        {images.map((image, index) => (
          <ToolResultImageThumb
            key={`${index}:${image.name ?? ''}:${image.data.slice(0, 16)}`}
            image={image}
            onOpen={open}
            testIdPrefix={testIdPrefix}
          />
        ))}
      </div>
      {preview !== null && <ImageLightbox preview={preview} onClose={close} />}
    </>
  );
}
