import { useLayoutEffect, useMemo, useReducer, useState, type MouseEvent, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import { Image, X, ZoomIn } from 'lucide-react';
import { imageSession, type ImageDocument, type markdownImagePlan } from '../lib/markdownImage';

type Pictures = ReturnType<typeof markdownImagePlan>['entries'];

/** Portals keep the sanitized Markdown immutable. No image source or target
 * path is read back from its markup, even after a syntax/theme repaint. */
export function MarkdownImages({ region, owner, pictures }: {
  region: RefObject<HTMLDivElement | null>;
  owner: ImageDocument;
  pictures: Pictures;
}) {
  const [, refresh] = useReducer(count => count + 1, 0);
  const session = useMemo(() => imageSession(owner, refresh), [owner]);
  useLayoutEffect(() => () => session.close(), [session]);
  const [bound, bind] = useState<{ pictures: Pictures; nodes: HTMLElement[] }>();
  useLayoutEffect(() => {
    const nodes = Array.from(region.current?.querySelectorAll<HTMLElement>('span[data-md-picture]') ?? []);
    if (nodes.length !== pictures.length || nodes.some((node, index) =>
      node.dataset.mdPicture !== String(index) || node.closest('a,button,pre,code,[data-md-mermaid]'))) return;
    bind({ pictures, nodes });
  }, [pictures, region]);

  if (bound?.pictures !== pictures) return null;
  return bound.nodes.map((node, index) => {
    const item = pictures[index];
    const cell = session.get(index);
    const loaded = typeof cell === 'object' ? cell : null;
    const label = loaded ? 'Open image' : cell === 'error' ? 'Preview unavailable · Retry'
      : cell === 'pending' ? 'Loading image…' : 'Load image';
    const disabled = !loaded && session.busy();
    function activate(event: MouseEvent<HTMLButtonElement>, hide = false) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.isTrusted || event.button || event.detail > 1 || event.ctrlKey || event.metaKey ||
          event.altKey || event.shiftKey || !node.isConnected || !region.current?.contains(node) ||
          node.closest('a,[hidden],[inert],[aria-hidden="true"]') || session.get(index) !== cell) return;
      const anchor = event.currentTarget;
      if (!hide && !owner.current(anchor)) return;
      if (loaded) {
        if (!hide) return owner.open(item.path, anchor);
        node.querySelector('button')?.focus({ preventScroll: true });
        session.hide(index);
      } else if (!disabled && !hide) {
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
        {loaded && <button type="button" className="icon-button md-picture-hide" tabIndex={0}
          aria-label={'Hide image · ' + item.path} title="Hide image" onClick={event => activate(event, true)}>
          <X size={14} aria-hidden />
        </button>}
      </span>,
      node, String(index),
    );
  });
}
