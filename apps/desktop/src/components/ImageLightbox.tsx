import {
  createContext, useCallback, useContext, useLayoutEffect, useMemo, useRef, useState, type ReactNode,
} from 'react';
import { createPortal } from 'react-dom';
import { ChevronLeft, ChevronRight, X } from 'lucide-react';
import { initialImageZoom, type ImageSize } from '../lib/imageViewer';
import type { ImageAttachmentInput } from '../contract';
import { liveReplyPicture, type LoadedPicture } from '../lib/markdownImage';
import { ChatImageContext, saveOriginalAction, type SaveOriginal } from '../lib/chatImage';
import { ImageZoomViewer } from './ImageZoomViewer';

export interface PreviewImage {
  src: string;
  alt: string;
}

type Thumbnail = {
  button: HTMLButtonElement;
  preview: () => PreviewImage;
} & ({ image: ImageAttachmentInput; picture?: never } | { picture: LoadedPicture; image?: never });
export interface Gallery {
  register: (item: Thumbnail) => () => void;
  open: (button: HTMLButtonElement) => void;
}
interface Selection {
  owner: unknown;
  items: Thumbnail[];
  origin: Thumbnail;
}
export const ImageGalleryContext = createContext<Gallery | null>(null);

function visible({ button, picture }: Thumbnail) {
  return button.isConnected && !button.disabled &&
    (!picture || liveReplyPicture(picture, picture.url)) &&
    !button.closest('[hidden], [inert], [aria-hidden="true"], details:not([open])') &&
    button.checkVisibility?.({ visibilityProperty: true }) !== false;
}

/** Register only mounted, previewable thumbnails. A prompt, a reply and the
 * Inspector each have their own scope. Tool grids inside a reply share it.
 * Opening snapshots the order, never any unrendered model data or file paths. */
export function ImageGallery({ owner, children, fallback }: {
  owner: unknown;
  children: ReactNode;
  fallback?: () => HTMLElement | null;
}) {
  const outer = useContext(ImageGalleryContext);
  const members = useRef(new Set<Thumbnail>());
  const [selection, select] = useState<Selection | null>(null);
  const register = useCallback((item: Thumbnail) => {
    members.current.add(item);
    return () => {
      members.current.delete(item);
      // A thumbnail can disappear or be replaced under the same DOM key
      // during streaming, scrolling, decoding or an Inspector selection.
      select(old => old?.items.includes(item) ? null : old);
    };
  }, []);
  const gallery = useMemo<Gallery>(() => ({
    register,
    open(button) {
      if (document.hidden || document.querySelector('.image-lightbox[role=dialog]')) return;
      const items = [...members.current].filter(visible).sort((a, b) =>
        a === b ? 0 : a.button.compareDocumentPosition(b.button) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1);
      const origin = items.find(item => item.button === button);
      if (origin) select({ owner, items, origin });
    },
  }), [owner, register]);
  useLayoutEffect(() => {
    if (selection && (selection.owner !== owner || !selection.items.every(visible))) select(null);
  });
  useLayoutEffect(() => {
    if (!selection || selection.owner !== owner) return;
    // A permission prompt can make the whole workbench inert without a
    // rerender of this memoized turn. Yield the portal and leave focus on
    // the prompt, never on an action hidden behind the gallery.
    function focus(event: FocusEvent) {
      const target = event.target instanceof Element && event.target.closest('[aria-modal="true"], dialog[open]');
      if (target && !target.matches('.image-lightbox')) select(null);
    }
    const { items } = selection;
    const observer = new MutationObserver(records => {
      if (records.some(({ target }) => items.some(item => target.contains(item.button) && !visible(item)))) {
        select(null);
      }
    });
    observer.observe(document.body, {
      subtree: true, attributes: true, attributeFilter: ['inert', 'hidden', 'aria-hidden', 'open', 'disabled'],
    });
    document.addEventListener('focusin', focus, true);
    return () => {
      observer.disconnect();
      document.removeEventListener('focusin', focus, true);
    };
  }, [selection, owner]);
  if (outer) return children;
  function close() {
    select(null);
    if (selection && visible(selection.origin)) selection.origin.button.focus({ preventScroll: true });
    else if (document.activeElement === document.body &&
        !document.querySelector('[aria-modal="true"]:not(.image-lightbox), dialog[open]')) {
      fallback?.()?.focus({ preventScroll: true });
    }
  }
  return (
    <ImageGalleryContext.Provider value={gallery}>
      {children}
      {selection && selection.owner === owner && <ImageLightbox selection={selection} onClose={close} />}
    </ImageGalleryContext.Provider>
  );
}

function ImageLightbox({ selection, onClose }: { selection: Selection; onClose: () => void }) {
  const { items, origin } = selection;
  const [index, setIndex] = useState(() => items.indexOf(origin));
  const preview = useMemo(() => items[index].preview(), [items, index]);
  const scope = useContext(ChatImageContext);
  const save = useMemo(() => {
    const item = items[index];
    return scope && item.image ? saveOriginalAction(scope, item.image, preview.src, item.button, () => visible(item)) : null;
  }, [scope, items, index, preview]);
  const dialog = useRef<HTMLDivElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const restore = useRef('');
  const multiple = items.length > 1;
  function step(delta: number) {
    const next = index + delta;
    if (!items[next] || document.hidden) return;
    if (!items.every(visible)) return onClose();
    const focus = document.activeElement;
    restore.current = focus?.matches('[data-gallery-previous]') ? '[data-gallery-previous]' :
      focus?.matches('[data-gallery-next]') ? '[data-gallery-next]' :
        focus?.matches('[data-image-stage]') ? '[data-image-stage]' : '';
    setIndex(next);
  }
  useLayoutEffect(() => {
    const target = restore.current && dialog.current?.querySelector<HTMLElement>(restore.current + ':not(:disabled)');
    (target || close.current)?.focus({ preventScroll: true });
  }, [index]);
  useLayoutEffect(() => {
    function key(event: KeyboardEvent) {
      const root = dialog.current;
      if (!root || event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
          (document.activeElement !== document.body && !root.contains(document.activeElement))) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) onClose();
      } else if (event.key === 'Tab') {
        event.preventDefault();
        event.stopPropagation();
        const controls = Array.from(root.querySelectorAll<HTMLElement>('button:enabled, [tabindex="0"]'));
        const i = controls.indexOf(document.activeElement as HTMLElement);
        controls[(i + controls.length + (event.shiftKey ? -1 : 1)) % controls.length]?.focus();
      } else if ((event.key === 'ArrowLeft' || event.key === 'ArrowRight') &&
          !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey &&
          !root.querySelector('[data-image-pannable="true"]')) {
        // The shared stage owns arrow-key panning when the image overflows.
        event.preventDefault();
        event.stopPropagation();
        if (multiple) step(event.key === 'ArrowLeft' ? -1 : 1);
      }
    }
    document.addEventListener('keydown', key, true);
    return () => document.removeEventListener('keydown', key, true);
  });

  const header = (
    <div className="image-lightbox-head">
      <bdi className="image-lightbox-caption" title={preview.alt}>{preview.alt}</bdi>
      {multiple && <>
        <button type="button" className="icon-button" aria-label="Previous image" data-gallery-previous
          disabled={!index} onClick={() => step(-1)} title="Previous image (← when fitted)">
          <ChevronLeft size={16} aria-hidden="true" />
        </button>
        <span className="image-lightbox-count" role="status" aria-atomic="true">{index + 1} of {items.length}</span>
        <button type="button" className="icon-button" aria-label="Next image" data-gallery-next
          disabled={index === items.length - 1} onClick={() => step(1)} title="Next image (→ when fitted)">
          <ChevronRight size={16} aria-hidden="true" />
        </button>
      </>}
      <button ref={close} type="button" className="image-lightbox-close"
        aria-label="Close image preview" title="Close (Esc)" onClick={onClose}>
        <X size={16} strokeWidth={2} aria-hidden="true" />
      </button>
    </div>
  );

  return createPortal(
    <div className="image-lightbox-backdrop" data-testid="image-lightbox-backdrop"
      onClick={event => { if (event.target === event.currentTarget) onClose(); }}>
      <div ref={dialog} className="image-lightbox" role="dialog" aria-modal="true"
        aria-label={'Image preview: ' + preview.alt} data-testid="image-lightbox">
        <GalleryImage key={index} preview={preview} header={header} save={save} picture={items[index].picture} />
      </div>
    </div>,
    document.body,
  );
}

/** Each item gets a fresh fitted stage, its own decode and no pending gesture
 * from the previous image, including when two items share identical pixels. */
function GalleryImage({ preview, header, save, picture }: {
  preview: PreviewImage; header: ReactNode; save: SaveOriginal | null; picture?: LoadedPicture;
}) {
  const [zoom, setZoom] = useState(initialImageZoom);
  const [natural, setNatural] = useState<ImageSize | null>(null);
  return (
    <ImageZoomViewer src={preview.src} alt={preview.alt} name={preview.alt} galleryHeader={header} saveOriginal={save}
      picture={picture} natural={natural} onNaturalSize={setNatural} zoom={zoom} onZoomChange={setZoom}
    />
  );
}
