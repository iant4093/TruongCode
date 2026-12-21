import { placePopover, type PopoverOptions } from './popover';

/** Keep keyboard menus clear of the native titlebar. getBoundingClientRect
 * reports viewport pixels. A menu inside the frame inherits interface zoom,
 * whereas a menu portaled to document.body uses plain viewport coordinates. */
export function placeComposerMenu(anchor: HTMLElement, options: PopoverOptions, parent: 'frame' | 'body') {
  const zoom = parent === 'frame' ? Number(getComputedStyle(anchor).getPropertyValue('--ui-zoom')) : 1;
  const scale = zoom > 0 && Number.isFinite(zoom) ? zoom : 1;
  const rect = anchor.getBoundingClientRect();
  const top = Math.max(0, anchor.closest('.workspace.panel-shell')?.getBoundingClientRect().top ?? 0);
  const menu = placePopover({
    left: rect.left / scale,
    right: rect.right / scale,
    top: (rect.top - top) / scale,
    bottom: (rect.bottom - top) / scale,
    width: rect.width / scale,
    height: rect.height / scale,
  }, { width: window.innerWidth / scale, height: (window.innerHeight - top) / scale }, options);
  return {
    left: menu.left,
    width: menu.width,
    maxHeight: menu.maxHeight,
    ...(menu.top === undefined ? { bottom: menu.bottom } : { top: menu.top + top / scale }),
  };
}
