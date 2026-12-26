import { useContext, useLayoutEffect, useMemo, useReducer, useRef, useState, type MouseEvent, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import { GalleryHorizontal, Image, X, ZoomIn } from 'lucide-react';
import { imageSession, liveReplyPicture, type ImageDocument, type LoadedPicture, type markdownImagePlan } from '../lib/markdownImage';
import { ImageGalleryContext, type Gallery } from './ImageLightbox';

type Pictures = ReturnType<typeof markdownImagePlan>['entries'];

/** Register the verified local object only once its thumbnail has decoded.
 * A failed or still-loading image cannot appear via a different tool tile. */
function GalleryButton({ gallery, picture, path, onClick }: {
  gallery: Gallery;
  picture: LoadedPicture;
  path: string;
  onClick: (event: MouseEvent<HTMLButtonElement>) => void;
}) {
  const ref = useRef<HTMLButtonElement>(null);
  const [ready, setReady] = useState(false);
  useLayoutEffect(() => {
    const button = ref.current;
    const img = button?.closest('.md-picture')?.querySelector<HTMLImageElement>('.md-picture-action img');
    if (!button || !img) return;
    let remove: (() => void) | undefined;
    const register = () => {
      if (remove || !img.complete || !img.naturalWidth || !img.naturalHeight ||
          img.currentSrc !== picture.url || !liveReplyPicture(picture, picture.url)) return;
      remove = gallery.register({ button, picture, preview: () => ({ src: picture.url, alt: path }) });
      setReady(true);
    };
    img.addEventListener('load', register);
    register();
    return () => {
      img.removeEventListener('load', register);
      remove?.();
    };
  }, [gallery, picture, path]);
  return (
    <button ref={ref} type="button" className="icon-button md-picture-gallery" tabIndex={0} disabled={!ready}
      aria-label={'View in gallery · ' + path} title="View in gallery" onClick={onClick}>
      <GalleryHorizontal size={14} aria-hidden />
    </button>
  );
}

/** Portals keep the sanitized Markdown immutable. No image source or target
 * path is read back from its markup, even after a syntax/theme repaint. */
export function MarkdownImages({ region, owner, pictures, inline = false }: {
  region: RefObject<HTMLElement | null>;
  owner: ImageDocument;
  pictures: Pictures;
  inline?: boolean;
}) {
  const [, refresh] = useReducer(count => count + 1, 0);
  const gallery = useContext(ImageGalleryContext);
  // A repaint can recreate the same plan, while an edit can reuse an
  // ordinal for an entirely different path. Retire only changed plans.
  const plan = useMemo(() => JSON.stringify(pictures), [pictures]);
  const session = useMemo(() => imageSession(owner, refresh), [owner, plan]);
  useLayoutEffect(() => () => session.close(), [session]);
  const [bound, bind] = useState<{ pictures: Pictures; nodes: HTMLElement[] }>();
  useLayoutEffect(() => {
    const selector = inline ? ':scope > span[data-reply-picture]' : 'span[data-md-picture]';
    const nodes = Array.from(region.current?.querySelectorAll<HTMLElement>(selector) ?? []);
    if (nodes.length !== pictures.length || nodes.some((node, index) =>
      (inline ? node.dataset.replyPicture : node.dataset.mdPicture) !== String(index) ||
      node.closest('a,button,pre,code,[data-md-mermaid]'))) return;
    bind({ pictures, nodes });
  }, [pictures, region, inline]);

  if (bound?.pictures !== pictures) return null;
  return bound.nodes.map((node, index) => {
    const item = pictures[index];
    const cell = session.get(index);
    const loaded = typeof cell === 'object' ? cell : null;
    const label = loaded ? 'Open image' : cell === 'error' ? 'Preview unavailable · Retry'
      : cell === 'pending' ? 'Loading image…' : 'Load image';
    const disabled = !loaded && session.busy();
    function activate(event: MouseEvent<HTMLButtonElement>, action: 'open' | 'hide' | 'gallery' = 'open') {
      event.preventDefault();
      event.stopPropagation();
      if (!event.isTrusted || event.button || event.detail > 1 || event.ctrlKey || event.metaKey ||
          event.altKey || event.shiftKey || !node.isConnected || !region.current?.contains(node) ||
          node.closest('a,[hidden],[inert],[aria-hidden="true"]') || session.get(index) !== cell) return;
      const anchor = event.currentTarget;
      if (!node.contains(anchor)) return;
      if (action !== 'hide' && !owner.current(anchor)) return;
      if (loaded) {
        if (action === 'gallery') return gallery?.open(anchor);
        if (action === 'open') return owner.open(item.path, anchor);
        node.querySelector('button')?.focus({ preventScroll: true });
        session.hide(index);
      } else if (!disabled && action === 'open') {
        void session.load(index, item, anchor).then(refresh);
      }
      refresh();
    }
    return createPortal(
      <span className="md-picture" data-loaded={!!loaded || undefined}
        onKeyDown={event => {
          if ((event.key === 'Enter' || event.key === ' ') && (event.repeat || event.nativeEvent.isComposing ||
            event.nativeEvent.keyCode === 229 || event.altKey || event.shiftKey || event.metaKey || event.ctrlKey)) {
            event.preventDefault();
          }
        }}>
        <button type="button" className="button button-quiet md-picture-action" tabIndex={0}
          aria-disabled={disabled || undefined} aria-busy={cell === 'pending' || undefined}
          aria-label={label + ' · ' + item.path} aria-description={item.alt || undefined}
          title={loaded ? 'Open in the image viewer to zoom' : item.path}
          onClick={event => activate(event)}>
          <span className="md-picture-label" aria-hidden="true">
            {loaded ? <ZoomIn size={14} /> : <Image size={14} />}
            <span data-label={label} />
            <bdi dir="ltr" data-label={item.path} />
          </span>
          {loaded && <img src={loaded.url} alt={item.alt} draggable={false} onError={() => {
            session.failed(index, loaded);
            refresh();
          }} onLoad={event => {
            const button = event.currentTarget.closest('button');
            if (!button?.matches(':focus-visible') || !owner.current(button)) return;
            const bounds = button.closest('.file-preview-scroll,.workbench-scroll')?.getBoundingClientRect();
            const top = button.getBoundingClientRect().top;
            if (bounds && top >= bounds.top && top < bounds.bottom) button.scrollIntoView({ block: 'nearest' });
          }} />}
        </button>
        {loaded && <span className="md-picture-actions">
          <button type="button" className="icon-button md-picture-hide" tabIndex={0}
            aria-label={'Hide image · ' + item.path} title="Hide image" onClick={event => activate(event, 'hide')}>
            <X size={14} aria-hidden />
          </button>
          {owner.path === null && gallery && <GalleryButton key={loaded.url} gallery={gallery} picture={loaded}
            path={item.path} onClick={event => activate(event, 'gallery')} />}
        </span>}
      </span>,
      node, String(index),
    );
  });
}
