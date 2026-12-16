// Shared full-image lightbox (T34 user attachments, reused by T75 tool-result
// images in the transcript and Inspector). Backdrop click, the X button and
// Esc close it; focus moves to the close button on open and returns to the
// thumbnail that opened it on close. Only the close button is tabbable (Tab is
// trapped there), so keyboard focus cannot wander behind the overlay.
import { useEffect, useRef } from 'react';
import { createPortal } from 'react-dom';
import { X } from 'lucide-react';

export interface PreviewImage {
  src: string;
  alt: string;
}

export function ImageLightbox({
  preview,
  onClose,
}: {
  preview: PreviewImage;
  onClose: () => void;
}) {
  const closeRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    closeRef.current?.focus();
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        onClose();
        return;
      }
      if (event.key === 'Tab') {
        event.preventDefault();
        closeRef.current?.focus();
      }
    };
    document.addEventListener('keydown', onKeyDown, true);
    return () => document.removeEventListener('keydown', onKeyDown, true);
  }, [onClose]);

  return createPortal(
    <div
      className="image-lightbox-backdrop"
      data-testid="image-lightbox-backdrop"
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        className="image-lightbox"
        role="dialog"
        aria-modal="true"
        aria-label={`Image preview: ${preview.alt}`}
        data-testid="image-lightbox"
      >
        <button
          ref={closeRef}
          type="button"
          className="image-lightbox-close"
          aria-label="Close image preview"
          title="Close (Esc)"
          onClick={onClose}
        >
          <X size={16} strokeWidth={2} aria-hidden="true" />
        </button>
        <img
          className="image-lightbox-image"
          src={preview.src}
          alt={preview.alt}
          draggable={false}
        />
        <div className="image-lightbox-caption">{preview.alt}</div>
      </div>
    </div>,
    document.body,
  );
}
