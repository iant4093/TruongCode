import { useLayoutEffect, useRef, type MouseEvent as ReactMouseEvent, type RefObject } from 'react';
import { Copy } from 'lucide-react';
import {
  captureMenuSelection, getContextMenuRequest, hideContextMenu, openGenericContextMenu, showContextMenu,
  type ContextMenuItem, type ContextMenuRequest,
} from '../components/ContextMenu';
import { copyToClipboard } from './clipboard';
import { pointFromElement, selectElementText } from './fieldEdit';
import { renderedCopy } from './markdownQuote';
import { emitToast } from './toastBus';
import { watchVisibility, windowVisible } from './visibility';

const editor = 'input,textarea,select,[contenteditable]:not([contenteditable="false"])';
type GridSelection = { text: string; confirm: boolean };

// Chromium may report a scroll from immediately before a right click.
// Only the outer panel can produce a harmless late event. A scroll
// inside the preview, such as moving a wide table, always dismisses.
function panelPosition(region: HTMLElement) {
  const body = region.closest<HTMLElement>('.aside-body');
  if (!body) return;
  const rect = region.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return;
  const { scrollTop, scrollLeft } = body;
  const top = region.scrollTop;
  const left = region.scrollLeft;
  return (scroller: HTMLElement) => {
    if (scroller !== body || !body.contains(region) || body.scrollTop !== scrollTop || body.scrollLeft !== scrollLeft ||
        region.scrollTop !== top || region.scrollLeft !== left) return false;
    const now = region.getBoundingClientRect();
    return now.top === rect.top && now.left === rect.left && now.width === rect.width && now.height === rect.height;
  };
}

// A rendered document is a separate selection surface. Never ask the page
// menu to guess which pane to select, or recover text from the raw file.
export function usePreviewSelection(
  root: RefObject<HTMLElement | null>, owner: object, ready: () => boolean,
  surface?: {
    read: (region: HTMLElement) => GridSelection | undefined;
    copied: (id: number) => void;
  } | {
    // Reading panels handle their own Cmd/Ctrl+A. Literal reviews own
    // the command here. With either option, the primary region can also
    // accept Edit commands while the surrounding panel itself has focus.
    keyboard: 'panel' | 'review';
    focusContainer?: string;
  },
) {
  const grid = surface && 'read' in surface ? surface : undefined;
  const panel = surface && 'keyboard' in surface ? surface : undefined;
  const latest = useRef(ready);
  const live = useRef<object | null>(null);
  const menu = useRef(0);
  const changes = useRef<MutationObserver | null>(null);
  const version = useRef(0);
  useLayoutEffect(() => { latest.current = ready; });

  function mounted(region: HTMLElement) {
    return live.current === owner && root.current === region && region.isConnected && windowVisible() &&
      !region.closest('[hidden],[inert],[aria-hidden="true"]') &&
      region.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) !== false &&
      !Array.from(region.ownerDocument.querySelectorAll('dialog[open],[aria-modal="true"]'))
        .some(dialog => !dialog.contains(region));
  }
  function available(region: HTMLElement) {
    return mounted(region) && !getContextMenuRequest() && ready() && latest.current();
  }

  function selectAll(region: HTMLElement) {
    if (grid) region.setAttribute('data-grid-selected', '');
    if (!selectElementText(region, panel ? 'text' : 'contents') && grid) region.removeAttribute('data-grid-selected');
  }

  function capture(region: HTMLElement) {
    // A page can contain 25,000 cells. Validate the visible values once
    // per gesture, then reject DOM changes, including same-text replacements.
    const revision = version.current;
    const unchanged = () => {
      if (changes.current?.takeRecords().length) version.current++;
      return version.current === revision;
    };
    let value: GridSelection | undefined;
    const selection = captureMenuSelection(region, {
      read: () => {
        if (!grid) return renderedCopy(region);
        if (!unchanged()) return;
        value ??= grid.read(region);
        return value?.text;
      },
      current: () => mounted(region) && (getContextMenuRequest()?.id === menu.current || available(region)),
    });
    return selection && { ...selection, confirm: value?.confirm, unchanged };
  }

  function result(ok: boolean, id: number) {
    // The table has a status slot. A stack of success toasts can intercept
    // the next sort click in a compact preview.
    if (!ok) emitToast('error', 'Could not copy the selection.');
    else if (grid) grid.copied(id);
    else emitToast('success', 'Copied.');
  }

  function confirmGrid(region: HTMLElement, selection: NonNullable<ReturnType<typeof capture>>) {
    const doc = region.ownerDocument;
    let popup: HTMLElement | null = null;
    let used = false;
    const active = () => menu.current === id && available(region);
    const restore = () => {
      if (active() && selection.current()) selection.focusItem(region, { preventScroll: true });
    };
    const current = (area?: HTMLTextAreaElement) => active() && doc.activeElement === (area ?? region) &&
      (area ? selection.unchanged() : selection.current());
    const id: number = menu.current = showContextMenu({
      ...pointFromElement(region), anchor: region, width: 246, estimatedHeight: 138,
      menuId: 'table-selection-confirm', suppressTextActions: true, restoreFocus: restore,
      label: 'A spreadsheet may run a formula. Copy selected text?',
      header: { title: 'Spreadsheet formula risk', meta: 'Paste only into a plain text editor.' },
      focusItem(item, options) {
        popup = item.closest('[data-context-menu]');
        selection.focusItem(item, options);
      },
      sections: [{ id: 'confirm', items: [
        { id: 'cancel', label: 'Cancel', onSelect: restore },
        { id: 'confirm-copy-selection', label: 'Copy literal text', danger: true, icon: Copy, onSelect: async () => {
          if (used || !popup?.contains(doc.activeElement) || !doc.hasFocus() || !active() || !selection.current()) return;
          used = true;
          restore();
          if (!current()) return;
          const ok = await copyToClipboard(selection.text, current, region, { exact: true });
          if (current()) result(ok, id);
        } },
      ] }],
    });
  }

  function open(point: { x: number; y: number }, action?: ContextMenuItem,
    anchor?: HTMLElement, sameTablePosition?: ContextMenuRequest['sameTablePosition']) {
    const region = root.current;
    if (!region || !available(region)) return;
    const doc = region.ownerDocument;
    const original = doc.activeElement;
    let popup: HTMLElement | null = null;
    const active = () => menu.current === id && available(region);
    const dispatch = () => active() && (popup ? popup.contains(doc.activeElement) && doc.hasFocus()
      : doc.activeElement === original);
    const selection = capture(region);
    const focus = (item: HTMLElement, options?: FocusOptions) => {
      if (selection) selection.focusItem(item, options);
      else item.focus(options);
    };
    const current = (area?: HTMLTextAreaElement) => active() && doc.activeElement === (area ?? region) &&
      !!selection && (area ? selection.unchanged() : selection.current());
    const copy = (native = false) => {
      if (!dispatch() || !selection?.current()) return;
      focus(region, { preventScroll: true });
      if (!current()) return;
      if (!selection.confirm) return selection.text;
      // During native Edit > Copy the closing page menu can still own
      // focus events. Let it retire, then recheck the exact live request.
      if (native) queueMicrotask(() => {
        if (current()) confirmGrid(region, selection);
      });
      else confirmGrid(region, selection);
    };
    const position = panel && panelPosition(region);
    const id: number = menu.current = openGenericContextMenu(point, anchor ?? region, action, (item, options) => {
      popup = item.closest('[data-context-menu]');
      focus(item, options);
    }, sameTablePosition, {
      text: selection?.text ?? '',
      samePreviewPosition: position ? (scroller, anchor) => anchor === region && position(scroller) &&
        menu.current === id && getContextMenuRequest()?.id === id && mounted(region) && ready() && latest.current() : undefined,
      // Escape returns to the same panel through the range-preserving
      // focus path. Never restore after the menu or its owner changed.
      restoreFocus: panel ? () => {
        if (dispatch()) focus(region, { preventScroll: true });
      } : undefined,
      nativeCopy: () => copy(true),
      copy: async () => {
        const value = copy();
        if (!value) return;
        const ok = await copyToClipboard(value, current, region, { exact: true });
        if (current()) result(ok, id);
      },
      selectAll: () => {
        if (!dispatch()) return;
        region.focus({ preventScroll: true });
        if (doc.activeElement === region && active()) selectAll(region);
      },
    });
    return id;
  }

  useLayoutEffect(() => {
    const region = root.current;
    if (!region) return;
    live.current = owner;
    if (grid && region.firstElementChild) {
      changes.current = new MutationObserver(() => { version.current++; });
      changes.current.observe(region, { subtree: true, characterData: true, childList: true,
        attributeFilter: ['hidden', 'inert', 'aria-hidden', 'style', 'class'] });
    }
    const doc = region.ownerDocument;
    // The keyboard cell cursor and the Find match button are siblings
    // of the scrolling viewport. The filter stays a native text field.
    const host = (grid && region.closest<HTMLElement>('.file-preview-table-wrap')) || region;
    // The parent ref need not be attached when a new reply mounts.
    const keyboard = (panel?.focusContainer && region.closest<HTMLElement>(panel.focusContainer)) || host;
    const focused = () => (host.contains(doc.activeElement) || keyboard === doc.activeElement) &&
      !doc.activeElement?.closest(editor);
    const inside = () => {
      const range = doc.getSelection();
      return range && !range.isCollapsed && region.contains(range.anchorNode) && region.contains(range.focusNode);
    };
    const clear = () => {
      if (getContextMenuRequest()?.id === menu.current) hideContextMenu();
      menu.current = 0;
      if (grid) region.removeAttribute('data-grid-selected');
      if (inside()) doc.getSelection()?.removeAllRanges();
    };
    let pressed = false;
    const changed = () => {
      if (!region.hasAttribute('data-grid-selected')) return;
      const selection = doc.getSelection();
      const range = selection?.rangeCount === 1 && selection.getRangeAt(0);
      if (!range || range.startContainer !== region || range.startOffset || range.endContainer !== region ||
          range.endOffset !== region.childNodes.length) region.removeAttribute('data-grid-selected');
    };
    const down = (event: MouseEvent) => {
      pressed = true;
      if (grid && event.button === 0) region.removeAttribute('data-grid-selected');
      if (event.button === 2 && inside() && event.target instanceof Element &&
          !event.target.closest(editor + ',button,a[href]')) event.preventDefault();
    };
    const up = () => { pressed = false; };
    const blur = () => {
      up();
      if (panel) clear();
    };
    // A menu dismissed by a resize, scroll or window blur leaves BODY
    // focused. Remember only its live dialog region, never the range.
    // Refocus it on an explicit Select All unless another gesture took over.
    const dialog = panel && region.closest('[role="dialog"][aria-modal="true"]');
    let lostMenu = false;
    const remember = (event: FocusEvent) => {
      lostMenu = event.target instanceof Element && !!event.target.closest('[data-context-menu]') &&
        getContextMenuRequest()?.id === menu.current;
    };
    const pointer = () => {
      if (!lostMenu) return;
      if (getContextMenuRequest()?.id === menu.current) pressed = true;
      else lostMenu = false;
    };
    const resume = () => lostMenu && doc.activeElement === doc.body && doc.hasFocus() &&
      dialog?.contains(region) && available(region);
    const select = () => {
      if (resume()) region.focus({ preventScroll: true });
      if (focused() && doc.hasFocus() && available(region)) selectAll(region);
    };
    // Both desktop WebViews also deliver native Edit > Select All as a
    // cancelable selectstart on BODY, without a keyboard event.
    const native = (event: Event) => {
      if (pressed || !event.isTrusted || event.defaultPrevented || !event.cancelable ||
          event.target !== doc.body || (!focused() && !resume())) return;
      event.preventDefault();
      select();
    };
    const copy = (event: ClipboardEvent) => {
      if (!event.isTrusted || event.defaultPrevented || !event.cancelable || !inside()) return;
      const request = getContextMenuRequest();
      if (request || (!focused() && doc.activeElement !== doc.body)) {
        // A WebView can keep a table selection after focus moves to an
        // unrelated button. Never let its raw formula bypass the prompt.
        if (grid && !request?.textActions && !request?.suppressTextActions &&
            !doc.activeElement?.closest(editor)) event.preventDefault();
        return;
      }
      event.preventDefault();
      if (!doc.hasFocus() || !available(region)) return;
      const selection = grid ? capture(region) : undefined;
      if (selection?.confirm) return confirmGrid(region, selection);
      if (grid && !selection) {
        emitToast('error', 'Could not copy the grid. Try a smaller selection of valid cells.');
        return;
      }
      const text = grid ? selection?.text : renderedCopy(region);
      if (text) event.clipboardData?.setData('text/plain', text);
    };
    const key = (event: KeyboardEvent) => {
      const fromBody = event.target === doc.body && event.isTrusted && resume();
      if ((!focused() && !fromBody) || event.target !== doc.activeElement || !(event.target instanceof HTMLElement) ||
          event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
          event.altKey || event.getModifierState('AltGraph')) return;
      const selectAll = event.ctrlKey !== event.metaKey && !event.shiftKey && event.key.toLowerCase() === 'a';
      const actions = !event.ctrlKey && !event.metaKey && !event.target.closest('a[href],button') &&
        ((event.key === 'ContextMenu' && !event.shiftKey) || (event.key === 'F10' && event.shiftKey));
      if (panel?.keyboard === 'review' && !event.isTrusted) return;
      if (fromBody && !selectAll) return;
      if (!fromBody && selectAll && panel?.keyboard === 'panel') return;
      // Tables delegate the keyboard menu to the active Find result first.
      if (!selectAll && (!actions || grid)) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat || !event.isTrusted) return;
      if (selectAll) select();
      else open(pointFromElement(event.target));
    };
    const bodyKey = (event: KeyboardEvent) => { if (event.target === doc.body) key(event); };
    if (dialog) {
      doc.addEventListener('focusin', remember, true);
      doc.addEventListener('pointerdown', pointer, true);
      doc.body.addEventListener('keydown', bodyKey);
    }
    const stop = watchVisibility(clear);
    keyboard.addEventListener('keydown', key);
    region.addEventListener('mousedown', down);
    doc.addEventListener('mouseup', up, true);
    doc.addEventListener('selectstart', native, true);
    doc.addEventListener('copy', copy, true);
    if (grid) doc.addEventListener('selectionchange', changed);
    window.addEventListener('blur', blur);
    return () => {
      live.current = null;
      changes.current?.disconnect();
      changes.current = null;
      stop();
      if (dialog) {
        doc.removeEventListener('focusin', remember, true);
        doc.removeEventListener('pointerdown', pointer, true);
        doc.body.removeEventListener('keydown', bodyKey);
      }
      keyboard.removeEventListener('keydown', key);
      region.removeEventListener('mousedown', down);
      doc.removeEventListener('mouseup', up, true);
      doc.removeEventListener('selectstart', native, true);
      doc.removeEventListener('copy', copy, true);
      if (grid) doc.removeEventListener('selectionchange', changed);
      window.removeEventListener('blur', blur);
      clear();
    };
  }, [root, owner]);

  function context(event: ReactMouseEvent<HTMLElement>, action?: ContextMenuItem) {
    if (event.defaultPrevented || !(event.target instanceof Element) ||
        event.target.closest(editor + ',a[href]:not([data-inline-file])')) return;
    event.preventDefault();
    event.stopPropagation();
    open(event.clientX || event.clientY ? { x: event.clientX, y: event.clientY }
      : pointFromElement(event.currentTarget), action);
  }
  return { open, context };
}
