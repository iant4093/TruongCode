// T72 — unified right-hand Workspace dock.
//
// Files, Review, Browser and Inspector share one primary tab strip.
// A lower Inspector or a retained source uses the same mounted component.
// App owns visibility and native Browser cleanup. The dock owns its chrome,
// persisted width and temporary split ratio.
//
// Resize: the separator on the dock's left edge uses pointer events (mouse,
// pen and touch), keyboard ArrowLeft/Right/Home/End and double-click reset.
// The width is persisted under `truongcode.ui.workspaceDockWidth.v1`.
import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  type RefObject,
} from 'react';
import {
  FileDiff, FolderTree, Globe2, MessageSquare, MessageSquareDot, MessageSquareExclamationPoint, Minimize2, Rows2, Wrench, X,
} from 'lucide-react';
import { watchVisibility, windowVisible } from '../lib/visibility';
import {
  DEFAULT_WORKSPACE_DOCK_WIDTH,
  MIN_WORKSPACE_DOCK_WIDTH,
  MIN_TREE_PREVIEW_WIDTH,
  WORKSPACE_DOCK_OVERLAY_BREAKPOINT,
  WORKSPACE_DOCK_TABS,
  WORKSPACE_DOCK_TAB_LABELS,
  WORKSPACE_DOCK_TAB_TITLES,
  clampWorkspaceDockWidth,
  dragWorkspaceDockWidth,
  maxWorkspaceDockWidth,
  readWorkspaceDockWidth,
  splitsWithInspector,
  stepWorkspaceDockWidth,
  writeWorkspaceDockWidth,
  type WorkspaceDockTab,
} from '../lib/workspaceDock';
import { useWorkspaceDockLayout } from '../lib/workspaceDockLayout';
import { splitSpace } from '../lib/dockSplit';
import { DockSplit } from './DockSplit';
import { getContextMenuRequest } from './ContextMenu';

const TAB_ICONS: Record<WorkspaceDockTab, typeof FolderTree> = {
  files: FolderTree,
  review: FileDiff,
  browser: Globe2,
  inspector: Wrench,
};

export interface WorkspaceDockProps {
  /** Whether the dock is on screen (driven by App's `workspaceDock.open`). */
  open: boolean;
  /** The tab showing (or the remembered last tab while closed). */
  tab: WorkspaceDockTab | null;
  /** T61: Review fills the whole workbench body. */
  expanded?: boolean;
  fullPanel?: {
    onExit: () => void;
    onEscape: () => void;
    shortcut: string;
    aria?: string;
    activity: ReactNode;
    chat?: {
      label: string; shown: boolean; disabled: boolean; onToggle: () => void;
      shortcut: string; aria?: string; reply?: 'unread' | 'failed';
    };
  };
  /** A recalled panel must not take focus from the destination chat. */
  chatScope?: string;
  /** Changed-file count shown as a quiet badge on the Review tab. */
  reviewCount?: number | null;
  /** A tool jump transfers focus directly to Review as its diff loads. */
  reviewHasFocusTarget?: boolean;
  /** Keeping a source snapshot transfers focus to the text. */
  filesHasFocusTarget?: boolean;
  /** The working plan takes focus directly, including on a cold open. */
  inspectorHasFocusTarget?: boolean;
  /** A tool/diff is selected and the Inspector tab is not the active one (dot). */
  inspectorReady?: boolean;
  inspectorPanel?: ReactNode;
  /** The tree can stay mounted across resizes without rerendering chat. */
  filesPanel?: (roomy: boolean) => ReactNode;
  sourcePanel?: ReactNode;
  sourceBelow?: boolean;
  onSourceClose?: () => void;
  split?: boolean;
  splitOwner?: string;
  splitDisabled?: boolean;
  onSplitChange?: (open: boolean) => void;
  /** Per-tab tooltip bodies (App appends the effective shortcut hints). */
  tabTitles?: Partial<Record<WorkspaceDockTab, string>>;
  /** Only a direct button activation (including Enter or Space) can park a note. */
  onTabChange: (tab: WorkspaceDockTab, gesture?: 'activate') => void;
  onClose: () => void;
  children: ReactNode;
}

// These layout effects can outlive many chats. Keep their cleanups scoped
// to the host element and the gesture, outside the per-chat callbacks.
function useDockWidth(rootRef: RefObject<HTMLDivElement | null>, width: number, open: boolean) {
  const host = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    // The stylesheet covers a never-opened dock. Setting an inherited
    // property on startup invalidates every message in the workspace.
    // Once visible, retain the width through the hide transition.
    if (!open && !host.current) return;
    const root = rootRef.current;
    host.current ??= root?.closest<HTMLElement>('.workspace-body') ?? root?.parentElement ?? null;
    host.current?.style.setProperty('--workspace-dock-width', `${width}px`);
  }, [rootRef, width, open]);
  useLayoutEffect(() => () => {
    host.current?.style.removeProperty('--workspace-dock-width');
    host.current = null;
  }, [rootRef]);
}

function useResizeCleanup(open: boolean, expanded: boolean, viewport: number, room: number, scale: number) {
  const cleanup = useRef<(() => void) | null>(null);
  useLayoutEffect(() => () => cleanup.current?.(), [open, expanded, viewport, room, scale]);
  return cleanup;
}

// A completion can remain unread through a blur. Unlike a transient
// activity label, its indicator returns when the window is visible again.
function usePanelForeground(active: boolean) {
  const [foreground, setForeground] = useState(false);
  useLayoutEffect(() => {
    if (!active) return;
    const refresh = () => setForeground(windowVisible() && document.hasFocus());
    const blur = () => setForeground(false);
    refresh();
    const stop = watchVisibility(refresh);
    window.addEventListener('focus', refresh);
    window.addEventListener('blur', blur);
    return () => {
      stop();
      window.removeEventListener('focus', refresh);
      window.removeEventListener('blur', blur);
    };
  }, [active]);
  return foreground;
}

export function WorkspaceDock({
  open,
  tab,
  expanded = false,
  fullPanel,
  chatScope,
  reviewCount = null,
  reviewHasFocusTarget = false,
  filesHasFocusTarget = false,
  inspectorHasFocusTarget = false,
  inspectorReady = false,
  inspectorPanel,
  filesPanel,
  sourcePanel,
  sourceBelow = false,
  onSourceClose,
  split = false,
  splitOwner,
  splitDisabled,
  onSplitChange,
  tabTitles,
  onTabChange,
  onClose,
  children,
}: WorkspaceDockProps) {
  // Width lives here (not in App state) so a pointer drag re-renders only the
  // dock chrome and updates the shared CSS var directly — the transcript never
  // re-renders while the user resizes. The value is persisted on commit.
  const [width, setWidth] = useState<number>(() => readWorkspaceDockWidth());
  const [dragWidth, setDragWidth] = useState<number | null>(null);
  const foreground = usePanelForeground(!!fullPanel);
  const reply = foreground && !fullPanel?.chat?.shown ? fullPanel?.chat?.reply : undefined;
  const note = reply === 'failed' ? 'Turn failed · Unread' : reply === 'unread' ? 'Unread response' : undefined;
  const ChatIcon = reply === 'failed' ? MessageSquareExclamationPoint : reply === 'unread' ? MessageSquareDot : MessageSquare;
  const rootRef = useRef<HTMLDivElement | null>(null);
  const { viewport, room, scale, height } = useWorkspaceDockLayout(rootRef, 'dock', open);
  const effectiveWidth = clampWorkspaceDockWidth(dragWidth ?? width, viewport, room);
  const tabRefs = useRef(new Map<WorkspaceDockTab, HTMLButtonElement>());
  const splitToggle = useRef<HTMLButtonElement>(null);
  const splitFocus = useRef(false);
  const space = splitSpace(viewport, height, sourceBelow);
  const primary = open && !expanded && onSplitChange && splitsWithInspector(tab) ? tab : null;
  const canShowSplit = !!primary && !!space;
  const source = !!sourcePanel && sourceBelow && primary === 'review' && !!space;
  const below = canShowSplit && split && !sourceBelow;
  const lower = source || below;
  const roomyFiles = open && tab === 'files' && !expanded && !split &&
    viewport > WORKSPACE_DOCK_OVERLAY_BREAKPOINT && (fullPanel && !fullPanel.chat?.shown ? room : effectiveWidth) >= MIN_TREE_PREVIEW_WIDTH;
  const lowerSelector = source
    ? '[data-source-snapshot], [data-dock-split-head]'
    : '[data-dock-panel="inspector"], [data-dock-split-head]';
  const priorSplit = useRef({ lower, source, canShowSplit, owner: splitOwner });

  useLayoutEffect(() => {
    const previous = priorSplit.current;
    priorSplit.current = { lower, source, canShowSplit, owner: splitOwner };
    if (split && !below) onSplitChange?.(false);
    if (sourceBelow && !source) onSourceClose?.();
    const root = rootRef.current;
    if (!root || (previous.lower === lower && previous.canShowSplit === canShowSplit) ||
        previous.owner !== splitOwner || !open || !tab ||
        document.hidden || root.closest('[hidden], [inert]') || getContextMenuRequest() ||
        document.querySelector('[aria-modal="true"], dialog[open]')) return;
    const active = document.activeElement;
    if (below && active === splitToggle.current) {
      root.querySelector<HTMLElement>('.dock-split-grip')?.focus({ preventScroll: true });
    } else if (!lower && (previous.lower || !canShowSplit) && splitFocus.current && (active === document.body ||
        active?.closest('[data-dock-panel="inspector"], [data-dock-split-head]') ||
        (sourceBelow && active?.closest('[data-source-snapshot]')))) {
      const target = previous.source ? tabRefs.current.get(tab) : splitToggle.current ?? tabRefs.current.get(tab);
      target?.focus({ preventScroll: true });
    }
  }, [split, below, sourceBelow, source, lower, splitOwner, canShowSplit, open, tab, onSplitChange, onSourceClose]);

  function commitWidth(next: number) {
    setWidth(next);
    writeWorkspaceDockWidth(next);
  }

  // A shortcut can remove a focused tree row before the next layout.
  // Only that keystroke may reclaim focus from the document body.
  const panelKey = useRef<KeyboardEvent | null>(null);
  // Compact CSS hides the width controls. Browsers may blur the current
  // control to BODY before the resize observer runs.
  const widthControl = useRef<HTMLElement | null>(null);
  const compact = viewport <= WORKSPACE_DOCK_OVERLAY_BREAKPOINT;
  const priorSelection = useRef({ open, tab, chatScope, splitOwner, compact });
  const targeted = (tab === 'files' && filesHasFocusTarget) || (tab === 'review' && reviewHasFocusTarget) ||
    (tab === 'inspector' && inspectorHasFocusTarget);
  useLayoutEffect(() => {
    const previous = priorSelection.current;
    priorSelection.current = { open, tab, chatScope, splitOwner, compact };
    const control = widthControl.current;
    widthControl.current = null;
    const key = panelKey.current;
    panelKey.current = null;
    if (!open || !previous.open || !tab || !previous.tab ||
        previous.chatScope !== chatScope || previous.splitOwner !== splitOwner || targeted) return;
    const active = document.activeElement;
    const origin = key?.target;
    const hidden = key?.defaultPrevented && origin instanceof HTMLElement &&
      (active === origin || active === document.body) &&
      (!origin.isConnected || origin.closest('[hidden], [inert]'));
    if (tab === previous.tab) {
      if (!compact || previous.compact || !control || !rootRef.current?.contains(control) ||
          (active !== control && active !== document.body)) return;
    } else if (active !== tabRefs.current.get(previous.tab) && !hidden) return;
    const target = tabRefs.current.get(tab);
    if (target?.isConnected && !target.closest('[hidden], [inert]') && !document.hidden && !getContextMenuRequest() &&
        !document.querySelector('[aria-modal="true"], dialog[open], [role="menu"]')) {
      target.focus({ preventScroll: true });
    }
  }, [open, tab, chatScope, splitOwner, targeted, compact]);

  // Opening the dock from outside (top-right trigger / shortcut / palette /
  // dock toggle) moves keyboard focus onto the active tab: ←/→ then switch
  // tabs, Tab enters the panel and Esc closes the dock. In-dock tab changes
  // never move focus out of the tab strip (the panels do not auto-focus), so
  // arrow navigation keeps working.
  const wasOpenRef = useRef(open);
  const previousScope = useRef(chatScope);
  useEffect(() => {
    const wasOpen = wasOpenRef.current;
    wasOpenRef.current = open;
    const recalled = previousScope.current !== chatScope;
    previousScope.current = chatScope;
    if (!open || wasOpen || tab === null || recalled || targeted) return undefined;
    const origin = document.activeElement;
    const timer = window.setTimeout(() => {
      if (document.activeElement === origin) tabRefs.current.get(tab)?.focus();
    }, 0);
    return () => window.clearTimeout(timer);
  }, [open, tab, chatScope, targeted]);

  // The workbench shell's `margin-right` reads `--workspace-dock-width` from
  // `.workspace-body`, so the single dock margin follows the same variable as
  // the dock width. Written on the host element (not via App state) to keep
  // the drag smooth.
  useDockWidth(rootRef, effectiveWidth, open);
  const dragCleanupRef = useResizeCleanup(open, expanded, viewport, room, scale);

  const beginResize = (event: ReactPointerEvent<HTMLDivElement>) => {
    if ((event.button !== undefined && event.button !== 0) || dragCleanupRef.current || event.isPrimary === false) return;
    event.preventDefault();
    event.stopPropagation();
    const root = rootRef.current;
    const host = root?.closest<HTMLElement>('.workspace-body') ?? root?.parentElement ?? null;
    const handle = event.currentTarget;
    const pointerId = event.pointerId;
    const startX = event.clientX;
    const startWidth = effectiveWidth;
    let currentWidth = startWidth;
    host?.classList.add('is-dock-resizing');
    try {
      handle.setPointerCapture?.(pointerId);
    } catch {
      // Pointer capture is an enhancement; the window listeners below still work.
    }
    const cleanup = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', finish);
      window.removeEventListener('pointercancel', finish);
      handle.removeEventListener('lostpointercapture', finish);
      host?.classList.remove('is-dock-resizing');
      try {
        if (pointerId !== undefined) handle.releasePointerCapture?.(pointerId);
      } catch {
        // Already released / not captured.
      }
      dragCleanupRef.current = null;
      setDragWidth(null);
    };
    const onMove = (moveEvent: PointerEvent) => {
      if (moveEvent.pointerId !== pointerId) return;
      const next = dragWorkspaceDockWidth(
        startWidth,
        startX,
        moveEvent.clientX,
        viewport, room, scale,
      );
      currentWidth = next;
      setDragWidth(next);
      // Zero-latency feedback: the var is what moves both the dock and the
      // workbench margin, before React commits the new state.
      host?.style.setProperty('--workspace-dock-width', `${next}px`);
    };
    const finish = (event: PointerEvent) => {
      if (event.pointerId !== pointerId) return;
      cleanup();
      if (event.type === 'pointerup' && currentWidth !== startWidth) commitWidth(currentWidth);
      else host?.style.setProperty('--workspace-dock-width', `${startWidth}px`);
    };
    dragCleanupRef.current = cleanup;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', finish);
    window.addEventListener('pointercancel', finish);
    handle.addEventListener('lostpointercapture', finish);
  };

  const onResizerKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.metaKey || event.ctrlKey || event.altKey || dragCleanupRef.current) return;
    const next = stepWorkspaceDockWidth(
      effectiveWidth,
      event.key,
      viewport,
      event.shiftKey,
      room,
    );
    if (next === null) return;
    event.preventDefault();
    event.stopPropagation();
    if (next !== effectiveWidth) commitWidth(next);
  };

  const activeTab = open ? tab : null;
  const maxWidth = maxWorkspaceDockWidth(viewport, room);

  const onTabKeyDown = (event: ReactKeyboardEvent<HTMLButtonElement>, current: WorkspaceDockTab) => {
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    const index = WORKSPACE_DOCK_TABS.indexOf(current);
    const count = WORKSPACE_DOCK_TABS.length;
    let nextIndex: number | null = null;
    if (event.key === 'ArrowRight') nextIndex = (index + 1) % count;
    else if (event.key === 'ArrowLeft') nextIndex = (index - 1 + count) % count;
    else if (event.key === 'Home') nextIndex = 0;
    else if (event.key === 'End') nextIndex = count - 1;
    if (nextIndex === null) return;
    event.preventDefault();
    event.stopPropagation();
    const next = WORKSPACE_DOCK_TABS[nextIndex];
    if (next === undefined) return;
    // App may reject a switch until an in-progress Review note is safe.
    // Move from the current tab only when the new selection commits.
    if (document.activeElement !== event.currentTarget) event.currentTarget.focus({ preventScroll: true });
    if (next !== current || activeTab !== next) onTabChange(next);
  };

  return (
    <div
      ref={rootRef}
      className={`workspace-dock${open ? ' is-open' : ''}${expanded ? ' is-expanded' : ''}`}
      data-workspace-dock={open ? 'open' : 'closed'}
      data-dock-tab={tab ?? ''}
      data-dock-expanded={expanded ? 'true' : 'false'}
      role="complementary"
      aria-label="Workspace dock"
      aria-hidden={!open}
      inert={!open}
      onKeyDownCapture={event => {
        const key = event.nativeEvent;
        const origin = event.target;
        if (!open || !tab || key.isComposing || key.repeat ||
            (!key.ctrlKey && !key.altKey && !key.metaKey && !/^F\d+$/.test(key.key)) || !(origin instanceof HTMLElement) ||
            origin !== document.activeElement || origin.closest<HTMLElement>('[data-dock-panel]')?.dataset.dockPanel !== tab ||
            !event.currentTarget.contains(origin)) return;
        panelKey.current = key;
        window.setTimeout(() => { if (panelKey.current === key) panelKey.current = null; }, 0);
      }}
      onBlurCapture={event => {
        if (event.target === widthControl.current && (event.relatedTarget || window.innerWidth > WORKSPACE_DOCK_OVERLAY_BREAKPOINT)) {
          widthControl.current = null;
        }
      }}
      onFocusCapture={event => {
        widthControl.current = event.target.matches('.review-expand-action, [data-dock-resizer]') ? event.target : null;
        splitFocus.current = event.target.matches('.dock-split-toggle') ||
          (lower && !!event.target.closest(lowerSelector));
      }}
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || event.defaultPrevented || !open) return;
        if (fullPanel && (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey ||
            event.nativeEvent.isComposing || event.keyCode === 229 || getContextMenuRequest())) return;
        const target = event.target instanceof HTMLElement ? event.target : null;
        if (
          target &&
          (target.tagName === 'INPUT' ||
            target.tagName === 'TEXTAREA' ||
            target.tagName === 'SELECT' ||
            target.isContentEditable)
        ) {
          return;
        }
        // App restores a wide Review first. A compact overlay has only one
        // width, so Escape closes it directly.
        if (!compact && expanded && tab === 'review' && target?.closest('.workspace-dock-tabs') &&
            !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey) return;
        event.preventDefault();
        event.stopPropagation();
        if (event.repeat) return;
        if (lower && target?.closest(lowerSelector)) {
          if (source) onSourceClose?.();
          else onSplitChange?.(false);
          return;
        }
        if (fullPanel) fullPanel.onEscape();
        else onClose();
      }}
    >
      <div
        className="workspace-dock-resizer"
        role="separator"
        aria-orientation="vertical"
        aria-label="Resize workspace dock"
        aria-valuemin={MIN_WORKSPACE_DOCK_WIDTH}
        aria-valuemax={maxWidth}
        aria-valuenow={effectiveWidth}
        aria-valuetext={`${effectiveWidth} pixels`}
        tabIndex={open ? 0 : -1}
        title="Drag to resize · double-click to reset · ←/→ resize, Home/End min/max"
        data-dock-resizer
        onPointerDown={beginResize}
        onDoubleClick={(event) => {
          event.preventDefault();
          commitWidth(DEFAULT_WORKSPACE_DOCK_WIDTH);
        }}
        onKeyDown={onResizerKeyDown}
      >
        <span className="workspace-dock-resizer-grip" aria-hidden="true" />
      </div>

      <div className="workspace-dock-frame">
        <header className="workspace-dock-head">
          <div className="workspace-dock-tabs" role="tablist" aria-label="Workspace dock tabs">
            {WORKSPACE_DOCK_TABS.map((tabId) => {
              const Icon = TAB_ICONS[tabId];
              const active = activeTab === tabId;
              const count = tabId === 'review' ? reviewCount : null;
              const dot = tabId === 'inspector' && inspectorReady && !active && !below;
              const baseTitle = tabTitles?.[tabId] ?? WORKSPACE_DOCK_TAB_TITLES[tabId];
              const title = dot ? `${baseTitle} — selected tool ready` : baseTitle;
              return (
                <button
                  key={tabId}
                  ref={(node) => {
                    if (node) tabRefs.current.set(tabId, node);
                    else tabRefs.current.delete(tabId);
                  }}
                  type="button"
                  role="tab"
                  id={`dock-tab-${tabId}`}
                  className={`dock-tab${active ? ' is-active' : ''}`}
                  aria-selected={active}
                  aria-controls={`dock-panel-${tabId}`}
                  tabIndex={active || (activeTab === null && tabId === 'files') ? 0 : -1}
                  title={title}
                  data-dock-tab-button={tabId}
                  onClick={() => {
                    if (!active) onTabChange(tabId, 'activate');
                  }}
                  onKeyDown={(event) => onTabKeyDown(event, tabId)}
                >
                  <Icon size={14} strokeWidth={1.8} aria-hidden="true" />
                  <span className="dock-tab-label">{WORKSPACE_DOCK_TAB_LABELS[tabId]}</span>
                  {count !== null && count > 0 && (
                    <span className="dock-tab-count tabular" data-dock-tab-count>
                      {count}
                    </span>
                  )}
                  {dot && <span className="dock-tab-dot" aria-hidden="true" data-dock-tab-dot />}
                </button>
              );
            })}
          </div>
          <div className="workspace-dock-head-actions">
            {fullPanel && <>
              {fullPanel.activity}
              {fullPanel.chat && (
                <button type="button" className="button button-quiet dock-chat-toggle"
                  aria-label={fullPanel.chat.label} aria-expanded={fullPanel.chat.shown} aria-controls="workspace-transcript"
                  aria-keyshortcuts={fullPanel.chat.aria} disabled={fullPanel.chat.disabled}
                  aria-description={note} data-panel-reply={reply}
                  title={fullPanel.chat.label + (note ? ' · ' + note : '') +
                    (fullPanel.chat.shortcut ? ' (' + fullPanel.chat.shortcut + ')' : '')}
                  onClick={event => {
                    if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey ||
                        !event.currentTarget.isConnected || event.currentTarget.closest('[hidden], [inert]')) return;
                    event.currentTarget.focus({ preventScroll: true });
                    fullPanel.chat?.onToggle();
                  }}>
                  <ChatIcon size={14} aria-hidden="true" />
                  <span>{fullPanel.chat.label}</span>
                </button>
              )}
              <button type="button" className="button button-quiet dock-exit-full"
                aria-label="Exit full panel" aria-keyshortcuts={fullPanel.aria}
                title={fullPanel.shortcut ? 'Exit full panel (' + fullPanel.shortcut + ')' : fullPanel.chat?.shown ? 'Exit full panel' : 'Exit full panel (Esc)'}
                onClick={fullPanel.onExit}>
                <Minimize2 size={14} aria-hidden="true" />
                <span>Exit full panel</span>
              </button>
            </>}
            {primary && space && !sourceBelow && <button key={splitOwner} ref={splitToggle} type="button"
              className="icon-button dock-split-toggle" disabled={!below && splitDisabled}
              aria-label="Show Inspector below" aria-pressed={below} aria-controls="dock-panel-inspector"
              title={below ? 'Hide lower Inspector' : 'Show Inspector below ' + WORKSPACE_DOCK_TAB_LABELS[primary]}
              onClick={event => {
                if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey ||
                    !event.currentTarget.isConnected || event.currentTarget.closest('[hidden], [inert]') ||
                    getContextMenuRequest() || document.querySelector('[aria-modal="true"], dialog[open]')) return;
                event.currentTarget.focus({ preventScroll: true });
                onSplitChange?.(!below);
              }}>
              <Rows2 size={15} aria-hidden="true" />
            </button>}
            <button
              type="button"
              className="icon-button dock-close"
              aria-label="Close dock"
              title={fullPanel ? "Close workspace dock" : "Close workspace dock (Esc)"}
              data-dock-close
              onClick={onClose}
            >
              <X size={15} strokeWidth={1.7} aria-hidden="true" />
            </button>
          </div>
        </header>
        <div className="workspace-dock-body" data-inspector-below={below || undefined}
          data-source-below={source || undefined}>
          {filesPanel?.(roomyFiles)}
          {children}
          {source && space && <DockSplit key={'source-' + splitOwner} primary="review" source space={space} scale={scale}
            onClose={() => onSourceClose?.()} />}
          {sourcePanel}
          {below && space && primary && <DockSplit key={splitOwner} primary={primary} space={space} scale={scale}
            onClose={() => onSplitChange?.(false)} />}
          {inspectorPanel}
        </div>
      </div>
    </div>
  );
}
