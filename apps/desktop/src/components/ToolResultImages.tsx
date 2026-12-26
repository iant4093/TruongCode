// T75 — tool-result image thumbnails for transcript tool cards and the
// Inspector. Each thumbnail is a real button that opens the shared image
// lightbox; the preview is bounded (max 4 images, host-validated payloads) and
// the `data:` URL is only built for the four allowlisted image MIME types.
import { ImageThumbnail } from './ImageThumbnail';
import type { ToolResultImage } from '../contract';
import { ImageGallery } from './ImageLightbox';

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
  if (images.length === 0) {
    return null;
  }
  return (
    <ImageGallery owner={images}>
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
            testIdPrefix={testIdPrefix}
          />
        ))}
      </div>
    </ImageGallery>
  );
}
