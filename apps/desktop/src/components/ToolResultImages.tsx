// T75 — tool-result image thumbnails for transcript tool cards and the
// Inspector. Each thumbnail is a real button that opens the shared image
// lightbox; the preview is bounded (max 4 images, host-validated payloads) and
// the `data:` URL is only built for the four allowlisted image MIME types.
import { useRef, useState } from 'react';
import { ImageThumbnail } from './ImageThumbnail';
import type { ToolResultImage } from '../contract';
import { ImageLightbox, type PreviewImage } from './ImageLightbox';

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
          <ImageThumbnail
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
