// T27 right-click context menus: one reusable, portal-rendered menu + a tiny
// external store so every surface (session rows via the existing SessionMenu,
// tabs, transcript messages, editable fields, links, project rows, generic
// text) shares a single global menu at a time. The menu is positioned at the
// pointer with viewport clamping/flipping (lib/contextMenu.ts), supports
// Escape/Tab/ArrowUp/Down/Home/End/Enter/Space with roving focus, closes on
// click-away/scroll/resize/blur, and restores focus to its trigger.
//
// `ContextMenuHost` also owns the document-level fallback for editable fields
// (Cut/Copy/Paste/Select all), external links (Copy link / Open link) and
// generic selected text (Copy / Select all). Components with richer context
// (session rows, tabs, messages, project rows) handle their own `contextmenu`
// first and call `event.preventDefault()`, so the fallback skips them.
import {
  Fragment,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import type {
  ComponentType,
  CSSProperties,
  KeyboardEvent as ReactKeyboardEvent,
} from 'react';
import { createPortal } from 'react-dom';
import {
  ClipboardPaste,
  Copy,
  ExternalLink,
  Link as LinkIcon,
  Scissors,
  TextSelect,
  Undo2,
  Redo2,
} from 'lucide-react';
import {
  editMenuSections,
  estimateContextMenuHeight,
  genericMenuSections,
  isMacPlatform,
  linkMenuSections,
  placeContextMenu,
  type ContextMenuPoint,
  type MenuItemSpec,
  type MenuSectionSpec,
} from '../lib/contextMenu';
import {
  composerFallback,
  copyFieldSelection,
  cutFieldSelection,
  fieldLabel,
  fieldSelectionCheck,
  fieldHistoryOption,
  applyFieldHistory,
  findExternalLink,
  isMaskedField,
  isOwnMenuSurface,
  isTerminalTarget,
  isTextField,
  pasteIntoField,
  plainPasteOption,
  pointFromElement,
  readFieldSelection,
  selectAllField,
  selectElementText,
  selectPageText,
  type EditableField,
} from '../lib/fieldEdit';
import { copyToClipboard } from '../lib/clipboard';
import { dialogText, focusedDialogText, type DialogText } from '../lib/dialogText';
import { renderedCopy } from '../lib/markdownQuote';
import { prepareFindSelection } from '../lib/findSelection';
import { keyboardMessageMenuTrigger } from '../lib/messageQuotesDom';
import { guardStopKey } from '../lib/sessionStop';
import { openExternalUrl } from '../lib/tauri';
import { emitToast } from '../lib/toastBus';
import { validSequenceStroke } from '../lib/keymap';
import { shortcutStroke } from '../lib/shortcutSequence';
import { windowVisible } from '../lib/visibility';

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

export type ContextMenuIcon = ComponentType<{
  size?: number;
  strokeWidth?: number;
  'aria-hidden'?: boolean | 'true' | 'false';
}>;

export interface ContextMenuItem {
  id: string;
  label: string;
  description?: string;
  /** Shortcut hint rendered on the right (e.g. ⌘C / Ctrl+C). */
  shortcut?: string;
  icon?: ContextMenuIcon;
  enabled?: boolean;
  danger?: boolean;
  /** Restore focus to the trigger after the action (Copy/Select), not for modals. */
  restoreFocusOnSelect?: boolean;
  onSelect: () => void | Promise<void>;
}

export interface ContextMenuSection {
  id: string;
  label?: string;
  items: ContextMenuItem[];
}

export interface ContextMenuHeader {
  title: string;
  meta?: string;
  badges?: string[];
}

export interface ContextMenuRequest {
  id: number;
  x: number;
  y: number;
  /** Accessible name of the menu (e.g. "Session actions for …"). */
  label: string;
  sections: ContextMenuSection[];
  header?: ContextMenuHeader;
  width?: number;
  minWidth?: number;
  maxWidth?: number;
  maxHeight?: number;
  estimatedHeight?: number;
  /** Element that opened the menu; focus returns here when focusable. */
  anchor?: HTMLElement | null;
  /** Fallback focus target (composer) when the anchor is not focusable. */
  fallbackFocus?: HTMLElement | null;
  /** Read-only previews can preserve a selection during synchronous menu focus. */
  focusItem?: (item: HTMLElement, options?: FocusOptions) => void;
  /** Only a menu with an explicit text owner may take over Select All and
   * Copy while one of its items has focus. Native Copy needs text now, so
   * the owner rechecks its selection synchronously after dismissal. */
  textActions?: {
    selectAll: string;
    copy: string;
    nativeCopy: () => string | undefined;
    /** A shortcut must not follow a field that changed during focus. */
    currentField?: () => boolean;
  };
  /** A pending formula decision must not fall through to page selection. */
  suppressTextActions?: boolean;
  /** A Find jump can queue its scroll event until after a cell menu opens. */
  sameTablePosition?: (scroller: HTMLElement, anchor: HTMLElement) => boolean;
  /** The panel scroll that revealed a preview can arrive after its menu opened. */
  samePreviewPosition?: (scroller: HTMLElement, anchor: HTMLElement) => boolean;
  /** A keyboard reveal can deliver its list scroll after menu focus. */
  sameFilePosition?: (scroller: HTMLElement, anchor: HTMLElement) => boolean;
  /** Custom focus restore (editable fields restore their selection range). */
  restoreFocus?: () => void;
  /** Extra data attribute for QA (`data-context-menu`). */
  testId?: string;
  /** DOM id for aria-controls / tests. */
  menuId?: string;
  /** The application menu handles its own trigger and lone Alt release. */
  applicationMenu?: boolean;
  /** A menu button handles a second click itself, after pointerdown. */
  toggleAnchor?: boolean;
  /** An opted-in header button may have folded or disappeared on resize. */
  returnOnResize?: () => void;
  className?: string;
  /** Captured at open time (internal). */
  previousFocus?: HTMLElement | null;
}

/** Convert pure spec sections (lib/contextMenu) into rich component items. */
export function toContextSections(
  specs: readonly MenuSectionSpec[],
  icons: Record<string, ContextMenuIcon | undefined>,
  handlers: Record<
    string,
    {
      onSelect: () => void | Promise<void>;
      restoreFocusOnSelect?: boolean;
      danger?: boolean;
    }
  >,
): ContextMenuSection[] {
  return specs.map((entry) => ({
    id: entry.id,
    ...(entry.label ? { label: entry.label } : {}),
    items: entry.items.map((item: MenuItemSpec) => ({
      id: item.id,
      label: item.label,
      ...(item.description ? { description: item.description } : {}),
      ...(item.shortcut ? { shortcut: item.shortcut } : {}),
      icon: icons[item.id],
      enabled: item.enabled,
      ...(item.danger ? { danger: true } : {}),
      restoreFocusOnSelect: handlers[item.id]?.restoreFocusOnSelect,
      onSelect: handlers[item.id]?.onSelect ?? (() => undefined),
    })),
  }));
}

// ---------------------------------------------------------------------------
// Single global menu store (one menu at a time)
// ---------------------------------------------------------------------------

let currentRequest: ContextMenuRequest | null = null;
let nextRequestId = 0;
const listeners = new Set<() => void>();

function emitChange(): void {
  for (const listener of [...listeners]) listener();
}

/** Open the global context menu (replacing any menu already open). */
export function showContextMenu(request: Omit<ContextMenuRequest, 'id'>): number {
  const id = (nextRequestId += 1);
  const previousFocus =
    typeof document !== 'undefined' && document.activeElement instanceof HTMLElement
      ? document.activeElement
      : null;
  currentRequest = { ...request, id, previousFocus };
  emitChange();
  return id;
}

/** Close the global context menu if one is open. */
export function hideContextMenu(): void {
  if (currentRequest === null) return;
  currentRequest = null;
  emitChange();
}

/** Patch the open menu (used when the clipboard read resolves after opening). */
export function updateContextMenu(
  id: number,
  update: (request: ContextMenuRequest) => ContextMenuRequest,
): void {
  if (currentRequest === null || currentRequest.id !== id) return;
  currentRequest = update(currentRequest);
  emitChange();
}

export function getContextMenuRequest(): ContextMenuRequest | null {
  return currentRequest;
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function useActiveContextMenu(): ContextMenuRequest | null {
  return useSyncExternalStore(subscribe, getContextMenuRequest, () => null);
}

// ---------------------------------------------------------------------------
// Menu chrome
// ---------------------------------------------------------------------------

function sameStyle(left: CSSProperties, right: CSSProperties): boolean {
  return (
    left.left === right.left &&
    left.top === right.top &&
    left.width === right.width &&
    left.maxHeight === right.maxHeight &&
    left.visibility === right.visibility
  );
}

// A right click can move the reading viewport before opening a menu.
// Chromium queues the corresponding scroll event until the next frame.
// Capture the position once per menu, before transferring keyboard focus.
function transcriptAnchor(anchor?: HTMLElement | null) {
  const scroller = anchor?.closest<HTMLElement>('.workbench-scroll');
  if (!anchor?.isConnected || !scroller || anchor === scroller) return null;
  const { left, top, width, height } = anchor.getBoundingClientRect();
  if (width <= 0 || height <= 0) return null;
  const turn = anchor.closest<HTMLElement>('[data-turn-id]');
  return {
    anchor, scroller, turn, id: turn?.dataset.turnId, left, top, width, height,
    scrollTop: scroller.scrollTop, scrollLeft: scroller.scrollLeft,
  };
}

function sameTranscriptPosition(
  opening: NonNullable<ReturnType<typeof transcriptAnchor>>,
  anchor: HTMLElement | null | undefined, menu: HTMLElement | null,
) {
  if (anchor !== opening.anchor || !anchor.isConnected || !menu?.contains(document.activeElement) ||
      anchor.closest('[hidden], [inert], [aria-hidden="true"]') ||
      document.querySelector('[aria-modal="true"], dialog[open]') ||
      anchor.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) === false ||
      getComputedStyle(anchor).visibility !== 'visible') return false;
  const now = transcriptAnchor(anchor);
  return now && now.scroller === opening.scroller && now.turn === opening.turn && now.id === opening.id &&
    now.scrollTop === opening.scrollTop && now.scrollLeft === opening.scrollLeft &&
    now.left === opening.left && now.top === opening.top && now.width === opening.width && now.height === opening.height;
}

// Keyboard navigation scrolls a file row into view synchronously. The browser
// can dispatch that scroll after Shift+F10 or the context menu key. Ignore
// only an unchanged position of the original, still selected row and owner.
export function fileMenuPosition(row: HTMLElement, opener: HTMLElement | null, current: () => boolean) {
  const view = row.parentElement;
  if (!view || !opener || opener !== document.activeElement || !current()) return;
  const field = opener instanceof HTMLInputElement ? opener : null;
  const modal = '[aria-modal="true"],dialog[open]';
  const dialog = opener.closest(modal);
  const hidden = '[hidden],[inert],[aria-hidden="true"]';
  const unavailable = hidden + ',[aria-disabled="true"],[aria-busy="true"],:disabled';
  const selected = () => field
    ? !field.readOnly && field.getAttribute('aria-controls') === view.id &&
      field.getAttribute('aria-activedescendant') === row.id && row.getAttribute('aria-selected') === 'true'
    : row === opener && row.tabIndex === 0;
  const visible = (node: HTMLElement) => node.isConnected && !node.closest(unavailable) &&
    node.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) !== false &&
    getComputedStyle(node).visibility === 'visible';
  const { scrollTop, scrollLeft } = view;
  const item = row.getBoundingClientRect();
  const list = view.getBoundingClientRect();
  const input = field?.getBoundingClientRect();
  if (!selected() || item.height <= 0 || item.width <= 0 || list.width <= 0 || list.height <= 0 ||
      item.top < Math.max(0, list.top) - 1 || item.bottom > Math.min(window.innerHeight, list.bottom) + 1 ||
      item.right <= Math.max(0, list.left) || item.left >= Math.min(window.innerWidth, list.right) ||
      (input && (input.width <= 0 || input.height <= 0))) return;
  const unchanged = (node: HTMLElement, start: DOMRect) => {
    const now = node.getBoundingClientRect();
    return now.left === start.left && now.top === start.top && now.width === start.width && now.height === start.height;
  };
  return (scroller: HTMLElement, anchor: HTMLElement) => scroller === view && anchor === opener &&
    view.scrollTop === scrollTop && view.scrollLeft === scrollLeft && row.parentElement === view &&
    document.hasFocus() && windowVisible() && current() && selected() && visible(row) &&
    row.closest(modal) === dialog && anchor.closest(modal) === dialog &&
    ![...document.querySelectorAll(modal)].some(node => node !== dialog && !node.closest(hidden)) &&
    unchanged(view, list) && unchanged(row, item) && (!input || (visible(anchor) && unchanged(anchor, input)));
}

/** Programmatic transcript follow and resize anchoring must not close a
 * menu in the Files panel or sidebar. A wheel outside the menu, a detached
 * trigger, and movement of the trigger's own scroller still dismiss it. */
export function dismissOnMenuScroll(event: Event, menu: HTMLElement | null, anchor?: HTMLElement | null) {
  const target = event.target;
  if (!(target instanceof Element)) return true;
  if (menu?.contains(target)) return false;
  // In a compact window the notification stack can scroll as earlier
  // toasts expire. Its fixed overlay cannot move a separate menu or its
  // anchor. A wheel outside the menu still belongs to the user.
  if (event.type === 'scroll' && target.matches('.toast-stack[aria-live="polite"]') &&
      target.isConnected && menu?.isConnected && anchor?.isConnected && menu.contains(document.activeElement) &&
      !target.contains(menu) && !target.contains(anchor) && !anchor.contains(target) &&
      !anchor.closest('[hidden], [inert], [aria-hidden="true"]') &&
      anchor.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) !== false &&
      getComputedStyle(target).position === 'fixed') return false;
  // Chromium scrolls a long single-line input back to its start when the
  // edit menu takes focus. The field itself has not moved on screen.
  if (event.type === 'scroll' && target === anchor && anchor instanceof HTMLInputElement &&
      anchor.isConnected && menu?.isConnected && menu.contains(document.activeElement)) return false;
  return event.type !== 'scroll' || !target.classList.contains('workbench-scroll') ||
    !anchor?.isConnected || target.contains(anchor);
}

function focusItem(request: ContextMenuRequest, item: HTMLElement, options?: FocusOptions) {
  if (request.focusItem) request.focusItem(item, options);
  else item.focus(options);
}

/** A rendered selection belongs to one region. Moving focus to a menu
 * item may collapse it in WebKit. Restore only during that focus call,
 * never if the reader changed it or its endpoints have been replaced. */
export function captureMenuSelection(region: HTMLElement | null, preview?: {
  read: () => string | undefined;
  current: () => boolean;
}) {
  if (!region?.isConnected) return;
  const doc = region.ownerDocument;
  const range = doc.getSelection();
  if (!range || range.isCollapsed || range.rangeCount !== 1 || isTextField(doc.activeElement)) return;
  const { anchorNode, anchorOffset, focusNode, focusOffset } = range;
  if (!anchorNode || !focusNode) return;
  const inside = (node: Node) => {
    const el = node instanceof Element ? node : node.parentElement;
    return !!el && region.contains(node) &&
      !el.closest('input, textarea, select, [contenteditable="true"], [hidden], [inert], [aria-hidden="true"]');
  };
  if (!inside(anchorNode) || !inside(focusNode)) return;
  const read = () => preview ? preview.read() : range.toString();
  const text = read();
  if (!text) return;
  const current = () => region.isConnected && range.anchorNode === anchorNode && range.anchorOffset === anchorOffset &&
    range.focusNode === focusNode && range.focusOffset === focusOffset && inside(anchorNode) && inside(focusNode) &&
    !isTextField(doc.activeElement) && read() === text;
  return {
    text, current,
    focusItem(item: HTMLElement, options?: FocusOptions) {
      const opening = getContextMenuRequest();
      const keep = current() && (!preview || preview.current());
      // A preview can rerender links, code and Find decorations during
      // focus. Never transfer an old range to the replacement content.
      const changes = keep && preview ? new MutationObserver(() => {}) : null;
      changes?.observe(region, { subtree: true, attributes: true, childList: true, characterData: true });
      item.focus(options);
      const changed = changes?.takeRecords().length;
      changes?.disconnect();
      // A WebView can leave a zero-width caret at the newly focused
      // element instead of removing all ranges.
      const focusCaret = range.isCollapsed && range.anchorNode === item && range.anchorOffset === 0;
      if (changed || (preview && ((range.rangeCount && !focusCaret) ||
          opening !== getContextMenuRequest() || !preview.current()))) return;
      if (!keep || !range.isCollapsed || doc.activeElement !== item || !inside(anchorNode) || !inside(focusNode)) return;
      try { range.setBaseAndExtent(anchorNode, anchorOffset, focusNode, focusOffset); }
      catch { /* The owner changed while focusing the menu. */ }
    },
  };
}

// The two search pickers own their shortcuts. Files is part of the
// workbench, so its shortcuts still belong to the shell after dismissal.
function searchMenuOwner(request: ContextMenuRequest) {
  const field = request.anchor;
  if (request.menuId !== 'edit-context-menu' || !(field instanceof HTMLInputElement)) return null;
  const list = field.getAttribute('aria-controls');
  const filter = '.files-filter > input.search-field-input[type="search"][role="combobox"]';
  const files = field.matches(filter);
  if (!files && list !== 'quick-open-list' && list !== 'command-palette-listbox') return null;
  const region = files ? '[data-files-panel="open"][data-files-workspace]'
    : '.palette-panel[role="dialog"][aria-modal="true"]';
  const panel = field.closest<HTMLElement>(region);
  if (!panel) return null;
  const workspace = panel.dataset.filesWorkspace;
  const parent = field.parentElement;
  const label = field.getAttribute('aria-label');
  const direction = field.selectionDirection;
  // The edit request itself rechecks the exact node, owner, range, value
  // and visibility synchronously. Also reject a covered or repurposed panel.
  const current = () => document.hasFocus() && !field.readOnly && field.closest(region) === panel &&
    (!files || (field.parentElement === parent && field.matches(filter) && panel.dataset.filesWorkspace === workspace)) &&
    field.getAttribute('aria-controls') === list && field.getAttribute('aria-label') === label &&
    field.selectionDirection === direction &&
    ![...document.querySelectorAll('[aria-modal="true"],dialog[open]')].some(node =>
      node !== panel && !node.closest('[inert],[hidden],[aria-hidden="true"]'));
  return { field, files, current };
}

/** The visual menu: portal, pointer placement, roving focus + dismissals. */
export function ContextMenu({
  request,
  onDismiss,
}: {
  request: ContextMenuRequest;
  onDismiss: () => void;
}) {
  const menuRef = useRef<HTMLDivElement>(null);
  const opening = useRef<ReturnType<typeof transcriptAnchor>>(null);
  useLayoutEffect(() => {
    opening.current = request.applicationMenu ? null : transcriptAnchor(request.anchor);
    // Updating an open menu must not adopt a replacement anchor.
  }, [request.id]);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const callbacksRef = useRef({ onDismiss, restoreFocus: () => undefined as void });
  const [position, setPosition] = useState<CSSProperties>(() => ({
    left: 8,
    top: 8,
    width: request.width ?? 236,
    maxHeight: request.maxHeight ?? 420,
    visibility: 'hidden',
  }));

  const enabledItems = useCallback(
    (): HTMLButtonElement[] =>
      itemRefs.current.filter(
        (item): item is HTMLButtonElement => item !== null && !item.disabled,
      ),
    [],
  );

  const computeStyle = useCallback((): CSSProperties => {
    const measured = menuRef.current?.getBoundingClientRect().height ?? 0;
    const estimatedHeight =
      measured > 0
        ? measured
        : (request.estimatedHeight ??
          estimateContextMenuHeight(request.sections, { header: Boolean(request.header) }));
    const placement = placeContextMenu(
      { x: request.x, y: request.y },
      { width: window.innerWidth, height: window.innerHeight },
      {
        width: request.width ?? 236,
        minWidth: request.minWidth,
        maxWidth: request.maxWidth,
        maxHeight: request.maxHeight ?? 420,
        estimatedHeight,
      },
    );
    return {
      left: placement.left,
      top: placement.top,
      width: placement.width,
      maxHeight: placement.maxHeight,
    };
  }, [request]);

  // Layout effect measures the real height and places the menu before the
  // first paint (the initial style is hidden to avoid any flicker at 8,8).
  useLayoutEffect(() => {
    const next = computeStyle();
    setPosition((prev) => (sameStyle(prev, next) ? prev : next));
  }, [computeStyle]);

  // Keep focus inside the menu when items change (Paste disables after the
  // async clipboard read) and when the menu first mounts. The menu starts
  // `visibility: hidden` until the layout effect has measured/placed it, and a
  // hidden element cannot take focus: wait for the visible placement so
  // keyboard users land on the first item as soon as the menu opens (T36 QA).
  useEffect(() => {
    const menu = menuRef.current;
    if (!menu || position.visibility === 'hidden') return;
    const active = document.activeElement;
    const activeDisabled =
      active instanceof HTMLButtonElement && active.disabled && menu.contains(active);
    if (menu.contains(active) && !activeDisabled) return;
    focusItem(request, enabledItems()[0] ?? menu, { preventScroll: true });
  }, [request, enabledItems, position]);

  const restoreFocus = useCallback(() => {
    const anchor = request.anchor;
    if (anchor && anchor.isConnected) {
      anchor.focus({ preventScroll: true });
      if (document.activeElement === anchor) return;
    }
    const fallback = request.fallbackFocus;
    if (fallback && fallback.isConnected) {
      fallback.focus({ preventScroll: true });
      return;
    }
    const previous = request.previousFocus;
    if (previous && previous.isConnected && previous !== document.body) {
      previous.focus({ preventScroll: true });
    }
  }, [request]);

  callbacksRef.current = {
    onDismiss,
    restoreFocus: request.restoreFocus
      ? () => {
          request.restoreFocus?.();
        }
      : restoreFocus,
  };

  const dismiss = useCallback((restore: boolean) => {
    callbacksRef.current.onDismiss();
    // Restore synchronously: a pending animation frame could otherwise fire
    // after the user already opened the next menu and yank focus away from it
    // (the new menu's focus-out listener would then dismiss it).
    if (restore) callbacksRef.current.restoreFocus();
  }, []);

  // Dismissals: click-away, focus-out, Escape, scroll (outside the menu),
  // window resize and window blur. The menu owns only its own listeners while
  // mounted, so there is never a duplicate listener across re-opens.
  useEffect(() => {
    const isInside = (target: EventTarget | null): boolean =>
      target instanceof Node && Boolean(menuRef.current?.contains(target) ||
        ((request.applicationMenu || request.toggleAnchor) && request.anchor?.contains(target)));
    const onPointerDown = (event: PointerEvent) => {
      if (!isInside(event.target)) dismiss(false);
    };
    const onFocusIn = (event: FocusEvent) => {
      if (!isInside(event.target)) dismiss(false);
    };
    const search = searchMenuOwner(request);
    const ownsText = request.textActions || request.suppressTextActions;
    const textMenu = () => ownsText && getContextMenuRequest() === request &&
      menuRef.current?.contains(document.activeElement);
    const runTextAction = (command: 'selectAll' | 'copy', clipboard?: ClipboardEvent) => {
      const actions = request.textActions;
      if (!actions || !textMenu()) return;
      const item = request.sections.flatMap(section => section.items).find(row => row.id === actions[command]);
      if (!item || item.enabled === false) return;
      if (!clipboard) {
        void activate(item);
        return;
      }
      dismiss(false);
      const text = actions.nativeCopy();
      if (text) clipboard.clipboardData?.setData('text/plain', text);
    };
    const onSelectStart = (event: Event) => {
      if (event.target !== document.body || !event.isTrusted || event.defaultPrevented ||
          !event.cancelable || !textMenu()) return;
      event.preventDefault();
      runTextAction('selectAll');
    };
    const onCopy = (event: ClipboardEvent) => {
      if (!event.isTrusted || event.defaultPrevented || !event.cancelable || !textMenu()) return;
      event.preventDefault();
      runTextAction('copy', event);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (textMenu() && event.target === document.activeElement) {
        if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
        if (search) {
          if (event.getModifierState('AltGraph') || /^(AltGraph|Compose|Dead|Process|Unidentified)$/.test(event.key)) return;
          if (!event.altKey && (event.ctrlKey !== event.metaKey ||
              (search.files && !event.ctrlKey && /^F\d+$/.test(event.key)))) {
            // Keep ownership through the modifier presses in Mod+Shift+K.
            if (event.key === 'Meta' || event.key === 'Control' || event.key === 'Shift') return;
            const mac = isMacPlatform();
            const stroke = shortcutStroke(event, mac);
            // Use the existing allowlist to leave native editing and system
            // shortcuts alone. A fresh press can switch modes after dismissal.
            if (stroke && validSequenceStroke(stroke, mac) && !/^[acvxyz]$/i.test(event.key)) {
              const restore = search.current();
              dismiss(restore);
              // Shell shortcuts capture document.activeElement as their return
              // target. Bubble the original key only after a verified handoff.
              if (search.files && restore && document.activeElement === search.field &&
                  search.current() && request.textActions?.currentField?.() && !getContextMenuRequest()) return;
              event.preventDefault();
              event.stopPropagation();
              return;
            }
          }
        }
        if (!event.shiftKey && !event.altKey && !event.getModifierState('AltGraph') &&
            event.metaKey !== event.ctrlKey) {
          // The bare modifier precedes the letter. Dismissing here gives
          // BODY focus and the WebView selects everything on the page.
          if (event.key === 'Meta' || event.key === 'Control') return;
          const key = event.key.toLowerCase();
          if (key === 'a' || key === 'c') {
            event.preventDefault();
            event.stopPropagation();
            if (event.isTrusted && !event.repeat) runTextAction(key === 'a' ? 'selectAll' : 'copy');
            return;
          }
        }
      }
      if (event.key === 'Escape' && !event.defaultPrevented) {
        event.preventDefault();
        event.stopPropagation();
        dismiss(true);
        return;
      }
      // Any shell shortcut (⌘/Ctrl/Alt combo) dismisses the menu first and is
      // allowed to continue to the app's global keydown handler.
      if (request.applicationMenu && event.key === 'Alt' && !event.ctrlKey && !event.metaKey && !event.shiftKey) return;
      if (event.metaKey || event.ctrlKey || event.altKey) {
        dismiss(false);
      }
    };
    const onResize = () => {
      const owned = request.toggleAnchor && menuRef.current?.contains(document.activeElement);
      dismiss(false);
      if (owned) request.returnOnResize?.();
    };
    const onScroll = (event: Event) => {
      const start = opening.current;
      if (event.type === 'scroll' && start && event.target === start.scroller && !request.applicationMenu) {
        if (!sameTranscriptPosition(start, request.anchor, menuRef.current)) dismiss(false);
        return;
      }
      if (event.type === 'scroll' && request.sameTablePosition && request.anchor &&
          event.target instanceof HTMLElement && event.target.classList.contains('file-preview-table-scroll') &&
          menuRef.current?.contains(document.activeElement) &&
          request.sameTablePosition(event.target, request.anchor)) return;
      if (event.type === 'scroll' && request.samePreviewPosition && request.anchor &&
          event.target instanceof HTMLElement && menuRef.current?.contains(document.activeElement) &&
          request.samePreviewPosition(event.target, request.anchor)) return;
      if (event.type === 'scroll' && request.sameFilePosition && request.anchor &&
          event.target instanceof HTMLElement && getContextMenuRequest() === request &&
          menuRef.current?.contains(document.activeElement) && request.sameFilePosition(event.target, request.anchor)) return;
      if (dismissOnMenuScroll(event, menuRef.current, request.anchor)) dismiss(false);
    };
    const onBlur = () => dismiss(false);
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('focusin', onFocusIn, true);
    document.addEventListener('keydown', onKeyDown, true);
    if (ownsText) {
      document.addEventListener('selectstart', onSelectStart, true);
      document.addEventListener('copy', onCopy, true);
    }
    window.addEventListener('resize', onResize);
    window.addEventListener('scroll', onScroll, true);
    window.addEventListener('wheel', onScroll, { capture: true, passive: true });
    window.addEventListener('blur', onBlur);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('focusin', onFocusIn, true);
      document.removeEventListener('keydown', onKeyDown, true);
      if (ownsText) {
        document.removeEventListener('selectstart', onSelectStart, true);
        document.removeEventListener('copy', onCopy, true);
      }
      window.removeEventListener('resize', onResize);
      window.removeEventListener('scroll', onScroll, true);
      window.removeEventListener('wheel', onScroll, true);
      window.removeEventListener('blur', onBlur);
    };
  }, [dismiss, request]);

  async function activate(item: ContextMenuItem) {
    if (item.enabled === false) return;
    dismiss(false);
    if (item.restoreFocusOnSelect) {
      // Keep a reference to the restore callback before the menu unmounts.
      const restore = callbacksRef.current.restoreFocus;
      try {
        await item.onSelect();
      } finally {
        restore();
      }
      return;
    }
    try {
      await item.onSelect();
    } catch {
      // Handlers report their own failures (toast); never leave an unhandled
      // rejection from a context-menu action.
    }
  }

  function handleMenuKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    if (event.defaultPrevented || ((request.textActions || request.suppressTextActions) &&
        (event.nativeEvent.isComposing || event.keyCode === 229))) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      dismiss(true);
      return;
    }
    if (event.key === 'Tab') {
      event.preventDefault();
      event.stopPropagation();
      dismiss(true);
      return;
    }
    if (event.key === 'ArrowLeft') {
      event.preventDefault();
      event.stopPropagation();
      dismiss(true);
      return;
    }
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      event.stopPropagation();
      const items = enabledItems();
      if (items.length === 0) return;
      const active =
        document.activeElement instanceof HTMLButtonElement
          ? items.indexOf(document.activeElement)
          : -1;
      const step = event.key === 'ArrowDown' ? 1 : -1;
      const next = active < 0 ? (step === 1 ? 0 : items.length - 1) : (active + step + items.length) % items.length;
      focusItem(request, items[next]);
      return;
    }
    if (event.key === 'Home' || event.key === 'End') {
      event.preventDefault();
      event.stopPropagation();
      const items = enabledItems();
      if (items.length === 0) return;
      focusItem(request, event.key === 'Home' ? items[0] : items[items.length - 1]);
    }
  }

  let flatIndex = 0;
  return createPortal(
    <div
      ref={menuRef}
      id={request.menuId}
      className={`project-menu context-menu${request.className ? ` ${request.className}` : ''}`}
      role="menu"
      aria-label={request.label}
      tabIndex={-1}
      style={position}
      data-context-menu={request.testId ?? 'context-menu'}
      onKeyDown={handleMenuKeyDown}
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
      }}
    >
      {request.header && (
        <div className="context-menu-head" role="presentation">
          <span className="context-menu-title-row">
            <span className="context-menu-title">{request.header.title}</span>
            {request.header.badges?.map((badge) => (
              <span key={badge} className="context-menu-badge">
                {badge}
              </span>
            ))}
          </span>
          {request.header.meta && (
            <span className="context-menu-meta">{request.header.meta}</span>
          )}
        </div>
      )}
      {request.sections.map((section, sectionIndex) => (
        <Fragment key={section.id}>
          {sectionIndex > 0 && <div className="project-menu-separator" role="separator" />}
          {section.label && (
            <div className="project-menu-label context-menu-label" role="presentation">
              {section.label}
            </div>
          )}
          {section.items.map((item) => {
            const index = flatIndex;
            flatIndex += 1;
            const Icon = item.icon;
            return (
              <button
                key={item.id}
                ref={(node) => {
                  itemRefs.current[index] = node;
                }}
                type="button"
                role="menuitem"
                className={`project-menu-item context-menu-item${
                  item.danger ? ' is-danger' : ''
                }`}
                data-menu-item={item.id}
                onKeyDown={item.id === 'tab-stop' ? guardStopKey : undefined}
                title={item.description}
                disabled={item.enabled === false}
                tabIndex={-1}
                onClick={() => void activate(item)}
              >
                {Icon ? (
                  <span className="project-menu-item-icon" aria-hidden="true">
                    <Icon size={15} strokeWidth={1.7} />
                  </span>
                ) : (
                  <span className="context-menu-item-spacer" aria-hidden="true" />
                )}
                <span className="project-menu-name">{item.label}</span>
                {item.shortcut && (
                  <span className="context-menu-shortcut" aria-hidden="true">
                    {item.shortcut}
                  </span>
                )}
              </button>
            );
          })}
        </Fragment>
      ))}
    </div>,
    document.body,
  );
}

// ---------------------------------------------------------------------------
// Host + document-level fallback menus
// ---------------------------------------------------------------------------

const EDIT_ICONS: Record<string, ContextMenuIcon> = {
  cut: Scissors,
  copy: Copy,
  paste: ClipboardPaste,
  'paste-plain': ClipboardPaste,
  undo: Undo2,
  redo: Redo2,
  'select-all': TextSelect,
};

const LINK_ICONS: Record<string, ContextMenuIcon> = {
  'copy-link': LinkIcon,
  'open-link': ExternalLink,
};

const GENERIC_ICONS: Record<string, ContextMenuIcon> = {
  'generic-copy': Copy,
  'generic-select-all': TextSelect,
};

type MenuSelection = { start: number; end: number; direction?: 'forward' | 'backward' | 'none' };

function buildEditRequest(
  field: EditableField,
  range: MenuSelection,
  point: ContextMenuPoint,
): { requestId: number; restoreFocus: () => void } {
  const isMac = isMacPlatform();
  const readOnly = field.readOnly || field.disabled;
  const masked = isMaskedField(field);
  const plainPaste = masked ? undefined : plainPasteOption(field);
  const history = masked ? undefined : fieldHistoryOption(field);
  const selected = fieldSelectionCheck(field, range);
  let retired = false;
  let started = false;
  const pending = new AbortController();
  const options = { capture: true, signal: pending.signal };
  const changes = new MutationObserver(checkChanges);

  function checkChanges(records: MutationRecord[]) {
    // React rewrites the same input type when blur hides a picker or a
    // search finishes. Inspect every old value so a change and reversal
    // in the same batch still retire the original menu.
    if (records.some(record => record.attributeName !== 'type' ||
        record.oldValue !== field.getAttribute('type'))) retire();
  }

  function cleanup() {
    changes.disconnect();
    pending.abort();
  }

  function retire() {
    retired = true;
    cleanup();
  }

  function currentField() {
    checkChanges(changes.takeRecords());
    return !retired && requestId === nextRequestId && windowVisible() &&
      !field.closest('[aria-hidden="true"]') && selected() &&
      field.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) !== false;
  }

  function restoreFocus() {
    if (!currentField()) return;
    field.focus({ preventScroll: true });
    if (document.activeElement !== field || !currentField()) return;
    try {
      field.setSelectionRange(range.start, range.end, range.direction);
    } catch {
      // Some input types do not expose a selection.
    }
  }

  function selectField(copy: boolean) {
    if (started || (copy && masked) || !document.activeElement?.closest('#edit-context-menu')) return;
    if (!currentField()) return;
    started = true;
    try {
      field.focus({ preventScroll: true });
      // A focus handler can replace the owner or redirect to another editor.
      if (document.activeElement !== field || !currentField()) return;
      if (copy) return readFieldSelection(field).text;
      selectAllField(field);
    } finally {
      cleanup();
    }
  }

  function replay(redo: boolean) {
    if (started || !history?.[redo ? 'redo' : 'undo'] || !document.activeElement?.closest('#edit-context-menu')) return;
    const current = () => !field.readOnly && currentField();
    if (!current()) return;
    started = true;
    try {
      field.focus({ preventScroll: true });
      if (document.activeElement === field && current()) applyFieldHistory(field, redo);
    } finally {
      cleanup();
    }
  }

  async function transfer(action: 'cut' | 'copy' | 'paste', plain = false) {
    // The selected item keeps focus through dispatch. Dismissing the menu
    // then returns focus to the body while the native request is pending.
    const menu = document.activeElement?.closest('#edit-context-menu');
    if (!menu || started || (action !== 'paste' && masked)) return;
    const current = (fallback?: HTMLTextAreaElement) => {
      const active = document.activeElement;
      return currentField() && (action === 'copy' || !field.readOnly) &&
        (active === document.body || active === field || active === fallback || menu.contains(active));
    };
    if (!current()) return;
    started = true;
    const onFocus = (event: FocusEvent) => {
      const target = event.target;
      if (action !== 'paste' && target instanceof HTMLTextAreaElement && target !== field) {
        // A selection fallback is removed in this task. A persistent field
        // owns the next edit, even if the user then leaves it again.
        queueMicrotask(() => { if (target.isConnected) retire(); });
      } else retire();
    };
    document.addEventListener('focusin', onFocus, options);
    document.addEventListener('pointerdown', retire, options);
    document.addEventListener('keydown', retire, options);
    window.addEventListener('blur', retire, { signal: pending.signal });
    try {
      if (action === 'paste') {
        // Only an explicit activation reads the clipboard. Stop observing
        // external focus moves just before intentionally focusing the editor.
        const outcome = await pasteIntoField(field, range, null, { current, release: cleanup, plain });
        if (outcome === 'ok' || !current()) return;
        if (outcome === 'empty') emitToast('info', plain ? 'Clipboard contains no plain text.' : 'Clipboard is empty.');
        else emitToast('error', 'Could not paste from the clipboard.');
      } else {
        const cut = action === 'cut';
        const ok = await (cut ? cutFieldSelection : copyFieldSelection)(field, range, current);
        if ((cut && ok) || !current()) return;
        if (!ok) emitToast('error', cut ? 'Could not cut the selection.' : 'Could not copy the selection.');
      }
    } finally {
      cleanup();
    }
    restoreFocus();
  }

  const sections = toContextSections(
    editMenuSections({
      hasSelection: range.end > range.start,
      canEdit: !readOnly,
      canPaste: !readOnly,
      plainPaste,
      history,
      isMac,
    }),
    EDIT_ICONS,
    {
      undo: { onSelect: () => replay(false) },
      redo: { onSelect: () => replay(true) },
      cut: { onSelect: () => transfer('cut') },
      copy: { onSelect: () => transfer('copy') },
      paste: { onSelect: () => transfer('paste') },
      'paste-plain': { onSelect: () => transfer('paste', true) },
      'select-all': {
        restoreFocusOnSelect: false,
        onSelect: () => {
          selectField(false);
        },
      },
    },
  );
  const selectMatch = !masked && !readOnly && prepareFindSelection(field);
  if (selectMatch) sections.push({
    id: 'find-result',
    items: [{
      id: 'select-match', label: 'Select match in transcript', icon: TextSelect,
      onSelect() {
        if (started || !document.activeElement?.closest('#edit-context-menu') || !currentField()) return;
        started = true;
        try {
          restoreFocus();
          if (document.activeElement === field && currentField()) selectMatch();
        } finally {
          cleanup();
        }
      },
    }],
  });
  const fallbackFocus = composerFallback();
  const requestId = showContextMenu({
    x: point.x,
    y: point.y,
    label: `${fieldLabel(field)} actions`,
    menuId: 'edit-context-menu',
    testId: 'context-menu-edit',
    textActions: { selectAll: 'select-all', copy: 'copy', nativeCopy: () => selectField(true), currentField },
    width: plainPaste || selectMatch ? 284 : 228,
    estimatedHeight: (masked ? 88 : history ? 255 : plainPaste ? 180 : 150) + (selectMatch ? 40 : 0),
    anchor: field,
    fallbackFocus,
    restoreFocus,
    sections: masked ? sections.map((section) => ({
      ...section,
      items: section.items.filter((item) => item.id !== 'cut' && item.id !== 'copy'),
    })) : sections,
  });
  // Watch revisions from the moment the menu opens. Editing and undoing
  // can restore an identical value, selection and editor in the meantime.
  field.addEventListener('input', retire, options);
  field.addEventListener('compositionstart', retire, options);
  changes.observe(field, { attributeFilter: ['type', 'disabled', 'readonly'], attributeOldValue: true });
  const unsubscribe = subscribe(() => {
    if (currentRequest?.id === requestId) return;
    unsubscribe();
    // Activation dismisses the menu synchronously, then starts the action.
    queueMicrotask(() => { if (!started) retire(); });
  });
  return { requestId, restoreFocus };
}

/** Open the edit menu for a field (exported for tests / direct calls). */
export function openEditContextMenu(
  field: EditableField,
  point: ContextMenuPoint,
  remembered?: MenuSelection | null,
): void {
  let selection = readFieldSelection(field);
  if (remembered) {
    // Preserve the selection the field had before the right-click: some
    // WebViews move the caret when a context click lands inside a focused
    // field. The host only records this when the field was focused before the
    // right-click (a fresh right-click into an unfocused field keeps the caret
    // where the browser placed it).
    try {
      field.setSelectionRange(remembered.start, remembered.end, remembered.direction);
    } catch {
      // ignore
    }
    selection = readFieldSelection(field);
  }
  const range = { start: selection.start, end: selection.end, direction: field.selectionDirection ?? undefined };
  // Deliberately no clipboard read here: the menu opens without touching the
  // system clipboard, and Paste reads it only when clicked.
  buildEditRequest(field, range, point);
}

/** Open the editable-field menu for the field under `target` (test helper). */
export function openEditContextMenuForTarget(
  target: EventTarget | null,
  point: ContextMenuPoint,
): boolean {
  const el = target instanceof Element ? target.closest('input, textarea') : null;
  if (!isTextField(el)) return false;
  openEditContextMenu(el, point);
  return true;
}

function openLinkContextMenu(
  link: { href: string; anchor: HTMLAnchorElement },
  point: ContextMenuPoint,
): void {
  const tauri =
    typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
  const sections = toContextSections(linkMenuSections({ url: link.href, tauri }), LINK_ICONS, {
    'copy-link': {
      restoreFocusOnSelect: true,
      onSelect: async () => {
        const ok = await copyToClipboard(link.href);
        emitToast(ok ? 'success' : 'error', ok ? 'Link copied.' : 'Could not copy the link.');
      },
    },
    'open-link': {
      onSelect: async () => {
        try {
          // Same helper the rest of the app uses for external links (shell
          // plugin inside Tauri, new tab in browser preview).
          await openExternalUrl(link.href);
        } catch {
          emitToast('error', 'Could not open the link.');
        }
      },
    },
  });
  showContextMenu({
    x: point.x,
    y: point.y,
    label: 'Link actions',
    menuId: 'link-context-menu',
    testId: 'context-menu-link',
    width: 200,
    estimatedHeight: 88,
    anchor: link.anchor,
    fallbackFocus: composerFallback(),
    sections,
  });
}

function openDialogTextMenu(point: ContextMenuPoint, owner: DialogText) {
  const { region, table } = owner;
  const doc = region.ownerDocument;
  let popup: HTMLElement | null = null;
  const selection = table ? undefined : captureMenuSelection(region, { read: () => renderedCopy(region), current: owner.current });
  const focus = (node: HTMLElement) => {
    if (selection) selection.focusItem(node, { preventScroll: true });
    else node.focus({ preventScroll: true });
  };
  const returned = () => nextRequestId === id && !getContextMenuRequest() && doc.hasFocus() && windowVisible();
  const restore = () => {
    if (!returned() || !popup?.contains(doc.activeElement)) return false;
    owner.focus(focus);
    return returned() && doc.activeElement === region && owner.current();
  };
  const current = (area?: HTMLTextAreaElement) => returned() && doc.activeElement === (area ?? region) &&
    owner.current() && (!!area || !!selection?.current());
  const copy = () => restore() && current() ? selection?.text : undefined;
  const focusItem = (item: HTMLElement) => {
    popup = item.closest('[data-context-menu]');
    focus(item);
  };
  const id: number = table ? showContextMenu({
    ...point, label: 'Table selection', anchor: region, focusItem, restoreFocus: restore, suppressTextActions: true,
    sections: [{ id: 'table', items: [
      { id: 'generic-copy', label: 'Copy', description: 'Copy from the table preview', icon: Copy,
        enabled: false, onSelect: () => undefined },
      { id: 'return-to-table', label: 'Return to table', onSelect: () => { if (restore()) table.focus({ preventScroll: true }); } },
    ] }],
  }) : openGenericContextMenu(point, region, undefined, focusItem, undefined, {
    dialog: true, text: selection?.text ?? '', nativeCopy: copy, restoreFocus: restore,
    copy: async () => {
      const text = copy();
      if (!text) return;
      const ok = await copyToClipboard(text, current, region, { exact: true });
      if (current()) emitToast(ok ? 'success' : 'error', ok ? 'Copied.' : 'Could not copy the selection.');
    },
    selectAll: () => { if (restore()) selectElementText(region, 'text'); },
  });
  const stop = owner.watch(() => {
    if (getContextMenuRequest()?.id !== id) return;
    hideContextMenu();
    restore();
  });
  const unsubscribe = subscribe(() => {
    if (getContextMenuRequest()?.id === id) return;
    stop();
    unsubscribe();
  });
}

export function openGenericContextMenu(
  point: ContextMenuPoint, target: Element, selectionAction?: ContextMenuItem,
  focusItem?: ContextMenuRequest['focusItem'], sameTablePosition?: ContextMenuRequest['sameTablePosition'],
  scope?: {
    text: string;
    copy: ContextMenuItem['onSelect'];
    nativeCopy: () => string | undefined;
    selectAll: () => void;
    restoreFocus?: () => void;
    dialog?: boolean;
    samePreviewPosition?: ContextMenuRequest['samePreviewPosition'];
  },
): number {
  // Some WebViews expose a focused input's selection even when the user
  // opens the page menu elsewhere. Recheck its type again on activation.
  const focus = document.activeElement;
  const visible = () => !isMaskedField(focus) && !isMaskedField(target);
  const selected = !scope && visible() ? window.getSelection() : null;
  // An unrelated page menu must not copy a lingering grid selection
  // outside the grid's own cell checks and formula confirmation.
  const inGrid = (node: Node | null) => (node instanceof Element ? node : node?.parentElement)
    ?.closest('.file-preview-table-scroll');
  const selectionText = scope ? scope.text : selected &&
    !inGrid(selected.anchorNode) && !inGrid(selected.focusNode) ? selected.toString() : '';
  const specs = genericMenuSections({ selectionText });
  const sections = toContextSections(specs, GENERIC_ICONS, {
    'generic-copy': scope ? { onSelect: scope.copy } : {
      restoreFocusOnSelect: true,
      onSelect: async () => {
        if (!selectionText || !visible()) return;
        const ok = isTextField(focus) || isTextField(target)
          ? await copyToClipboard(selectionText, visible) : await copyToClipboard(selectionText);
        emitToast(ok ? 'success' : 'error', ok ? 'Copied.' : 'Could not copy the selection.');
      },
    },
    'generic-select-all': { onSelect: scope?.selectAll ?? (() => { selectPageText(); }) },
  });
  if (scope?.dialog) {
    const all = sections.flatMap(section => section.items).find(item => item.id === 'generic-select-all');
    if (all) all.description = 'Select this text';
  }
  const anchor = target instanceof HTMLElement ? target : null;
  return showContextMenu({
    x: point.x,
    y: point.y,
    label: scope?.dialog ? 'Dialog actions' : scope ? 'Preview actions' : 'Page actions',
    menuId: 'page-context-menu',
    focusItem, sameTablePosition, restoreFocus: scope?.restoreFocus, samePreviewPosition: scope?.samePreviewPosition,
    textActions: scope ? { selectAll: 'generic-select-all', copy: 'generic-copy', nativeCopy: scope.nativeCopy } : undefined,
    testId: 'context-menu-page',
    width: selectionAction ? 250 : 190,
    estimatedHeight: selectionAction ? 132 : 88,
    anchor,
    fallbackFocus: composerFallback(),
    sections: selectionAction ? [{ id: 'selection', items: [selectionAction] }, ...sections] : sections,
  });
}

function pointFromEvent(event: MouseEvent, target: Element): ContextMenuPoint {
  // Shift+F10 / the ContextMenu key dispatch a contextmenu event at (0, 0):
  // anchor it to the target element instead of the viewport's top-left corner.
  if (event.clientX === 0 && event.clientY === 0) {
    const rect = target.getBoundingClientRect();
    return { x: Math.round(rect.left + 16), y: Math.round(rect.bottom) };
  }
  return { x: Math.round(event.clientX), y: Math.round(event.clientY) };
}

/** Mount once near the app root: renders the single active context menu and
 *  installs the document-level fallback for editables/links/generic text. */
export function ContextMenuHost({ onOpen }: { onOpen?: () => void }) {
  const request = useActiveContextMenu();
  const lastOpenedId = useRef<number | null>(null);
  const onOpenRef = useRef(onOpen);
  onOpenRef.current = onOpen;

  useEffect(() => {
    if (request !== null && request.id !== lastOpenedId.current) {
      lastOpenedId.current = request.id;
      onOpenRef.current?.();
    }
    if (request === null) lastOpenedId.current = null;
  }, [request]);

  useEffect(() => {
    let remembered: (MenuSelection & { el: EditableField; type: string }) | null = null;

    const onPointerDown = (event: PointerEvent) => {
      if (event.button !== 2) {
        remembered = null;
        return;
      }
      const target = event.target instanceof Element ? event.target : null;
      const field = target?.closest('input, textarea');
      if (isTextField(field) && document.activeElement === field) {
        const selection = readFieldSelection(field);
        remembered = { el: field, type: field.type, start: selection.start, end: selection.end,
          direction: field.selectionDirection ?? undefined };
      } else {
        remembered = null;
      }
    };

    const onContextMenu = (event: MouseEvent) => {
      if (event.defaultPrevented) return;
      const target = event.target instanceof Element ? event.target : null;
      if (!target) return;
      if (!target.isConnected) {
        event.preventDefault();
        return;
      }
      // Terminal panel owns its right-click menu (T28).
      if (isTerminalTarget(target)) return;
      const point = pointFromEvent(event, target);

      // 1. Editable fields: Cut / Copy / Paste / Select all.
      const field = target.closest('input, textarea');
      if (isTextField(field)) {
        event.preventDefault();
        event.stopPropagation();
        const gesture = remembered;
        remembered = null;
        if (gesture && (gesture.el !== field || gesture.type !== field.type)) return;
        openEditContextMenu(field, point, gesture);
        return;
      }

      // 2. External links: Copy link (+ Open link when allowed).
      const link = findExternalLink(target);
      if (link) {
        event.preventDefault();
        event.stopPropagation();
        openLinkContextMenu(link, point);
        remembered = null;
        return;
      }

      // 3. Menus/popups own their surface: suppress the native menu but do
      //    not stack a second context menu on top of an open menu.
      if (isOwnMenuSurface(target)) {
        event.preventDefault();
        remembered = null;
        return;
      }

      // 4. A modal label owns only its displayed text. Never pass a
      //    click on a dialog control or backdrop to the transcript.
      event.preventDefault();
      event.stopPropagation();
      const owner = dialogText(target);
      if (owner === 'page') openGenericContextMenu(point, target);
      else if (owner) openDialogTextMenu(point, owner);
      remembered = null;
    };

    const selectDialog = (event: Event) => {
      const owner = focusedDialogText();
      if (!owner || event.defaultPrevented || !event.isTrusted || !event.cancelable || getContextMenuRequest()) return;
      event.preventDefault();
      event.stopPropagation();
      selectElementText(owner.region, 'text');
    };
    const nativeSelect = (event: Event) => {
      if (event.target === document.body) selectDialog(event);
    };

    // Keyboard-triggered edit menu: Shift+F10 / the ContextMenu key on a
    // focused text field opens the same Cut/Copy/Paste/Select all menu.
    // T46: the same keys with a transcript selection (or focus inside a
    // message) synthesise the message `contextmenu` event, so Quote selection /
    // Quote message are reachable without a pointer.
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented) return;
      const target = event.target instanceof Element ? event.target : null;
      const owner = target && target === document.activeElement && focusedDialogText();
      if (owner && event.isTrusted && !event.isComposing && event.keyCode !== 229 &&
          !event.altKey && !event.getModifierState('AltGraph') && !getContextMenuRequest()) {
        if (event.metaKey !== event.ctrlKey && !event.shiftKey && event.key.toLowerCase() === 'a') {
          selectDialog(event);
          return;
        }
        if (!event.ctrlKey && !event.metaKey &&
            ((event.key === 'ContextMenu' && !event.shiftKey) || (event.key === 'F10' && event.shiftKey))) {
          event.preventDefault();
          event.stopPropagation();
          if (!event.repeat) openDialogTextMenu(pointFromElement(owner.region), owner);
          return;
        }
      }
      if (event.key !== 'ContextMenu' && !(event.shiftKey && event.key === 'F10')) return;
      if (target && isTerminalTarget(target)) return;
      const field = target?.closest('input, textarea') ?? null;
      if (isTextField(field)) {
        // A picker can leave modified shortcuts and composition to the host.
        // They are not a request for a second menu on its input.
        if (event.ctrlKey || event.metaKey || event.altKey || event.getModifierState('AltGraph') ||
            (event.key === 'ContextMenu' && event.shiftKey) || event.isComposing || event.keyCode === 229 ||
            field.dataset.composing || target !== field || field !== document.activeElement ||
            !field.isConnected || !document.hasFocus() || !windowVisible() || getContextMenuRequest() ||
            field.closest('[hidden],[inert],[aria-hidden="true"],[aria-disabled="true"],:disabled') ||
            field.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) === false) return;
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) openEditContextMenu(field, pointFromElement(field), null);
        return;
      }
      const messageTrigger = keyboardMessageMenuTrigger(target);
      if (messageTrigger === null) return;
      event.preventDefault();
      event.stopPropagation();
      messageTrigger.target.dispatchEvent(
        new MouseEvent('contextmenu', {
          bubbles: true,
          cancelable: true,
          clientX: messageTrigger.x,
          clientY: messageTrigger.y,
        }),
      );
    };

    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('selectstart', nativeSelect, true);
    document.addEventListener('contextmenu', onContextMenu);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('selectstart', nativeSelect, true);
      document.removeEventListener('contextmenu', onContextMenu);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, []);

  if (request === null) return null;
  return createPortal(
    <ContextMenu key={request.id} request={request} onDismiss={() => hideContextMenu()} />,
    document.body,
  );
}
