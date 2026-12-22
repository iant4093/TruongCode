// T72 — unified right-hand Workspace dock.
//
// One calm panel hosts the workbench tools as tabs: Files · Review · Browser ·
// Inspector. It replaces four independent right-side drawers (and the old
// left-hand Files slot) with a single right margin, a single header, a single
// close control and one persisted width.
//
// The dock owns only its chrome + width preference: App owns the open/tab/
// expanded state (and the native Browser webview's cleanup), and each tab
// component (`FilesPanel`, `ReviewPanel`, `BrowserPanel`, `Inspector`) renders
// a `role="tabpanel"` body. All four tab bodies stay mounted (hidden while
// inactive) so the Browser keeps receiving backend state and the panels keep
// their existing reset-on-close semantics driven by their `open` prop.
//
// Resize: the separator on the dock's left edge uses pointer events (mouse,
// pen and touch), keyboard ArrowLeft/Right/Home/End and double-click reset.
// The width is persisted under `truongcode.ui.workspaceDockWidth.v1`.
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from 'react';
import { FileDiff, FolderTree, Globe2, Wrench, X } from 'lucide-react';
import {
  DEFAULT_WORKSPACE_DOCK_WIDTH,
  MIN_WORKSPACE_DOCK_WIDTH,
  WORKSPACE_DOCK_TABS,
  WORKSPACE_DOCK_TAB_LABELS,
  WORKSPACE_DOCK_TAB_TITLES,
  clampWorkspaceDockWidth,
  dragWorkspaceDockWidth,
  maxWorkspaceDockWidth,
  readWorkspaceDockWidth,
  stepWorkspaceDockWidth,
  writeWorkspaceDockWidth,
  type WorkspaceDockTab,
} from '../lib/workspaceDock';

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
  /** A recalled panel must not take focus from the destination chat. */
  chatScope?: string;
  /** Changed-file count shown as a quiet badge on the Review tab. */
  reviewCount?: number | null;
  /** A tool jump transfers focus directly to Review as its diff loads. */
  reviewHasFocusTarget?: boolean;
  /** The working plan takes focus directly, including on a cold open. */
  inspectorHasFocusTarget?: boolean;
  /** A tool/diff is selected and the Inspector tab is not the active one (dot). */
  inspectorReady?: boolean;
  /** Per-tab tooltip bodies (App appends the effective shortcut hints). */
  tabTitles?: Partial<Record<WorkspaceDockTab, string>>;
  onTabChange: (tab: WorkspaceDockTab) => void;
  onClose: () => void;
  children: ReactNode;
}

function currentViewportWidth(): number {
  return typeof window === 'undefined' || !Number.isFinite(window.innerWidth)
    ? 1440
    : window.innerWidth;
}

export function WorkspaceDock({
  open,
  tab,
  expanded = false,
  chatScope,
  reviewCount = null,
  reviewHasFocusTarget = false,
  inspectorHasFocusTarget = false,
  inspectorReady = false,
  tabTitles,
  onTabChange,
  onClose,
  children,
}: WorkspaceDockProps) {
  // Width lives here (not in App state) so a pointer drag re-renders only the
  // dock chrome and updates the shared CSS var directly — the transcript never
  // re-renders while the user resizes. The value is persisted on commit.
  const [width, setWidth] = useState<number>(() => readWorkspaceDockWidth());
  const [viewportWidth, setViewportWidth] = useState<number>(() => currentViewportWidth());
  const rootRef = useRef<HTMLDivElement | null>(null);
  const widthRef = useRef(width);
  const effectiveWidth = clampWorkspaceDockWidth(width, viewportWidth);
  const effectiveWidthRef = useRef(effectiveWidth);
  effectiveWidthRef.current = effectiveWidth;
  const viewportWidthRef = useRef(viewportWidth);
  viewportWidthRef.current = viewportWidth;
  const dragCleanupRef = useRef<(() => void) | null>(null);
  const tabRefs = useRef(new Map<WorkspaceDockTab, HTMLButtonElement>());

  const commitWidth = useCallback((next: number) => {
    const clamped = clampWorkspaceDockWidth(next, viewportWidthRef.current);
    widthRef.current = clamped;
    setWidth(clamped);
    writeWorkspaceDockWidth(clamped);
  }, []);

  // Track the viewport so the effective width (and the separator's max) stays
  // inside the window; a stored preference is never overwritten just because
  // the window got smaller — it comes back when there is room again.
  useEffect(() => {
    if (typeof window === 'undefined') return undefined;
    const onResize = () => setViewportWidth(currentViewportWidth());
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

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
    if (!open || wasOpen || tab === null || recalled) return undefined;
    if ((tab === 'review' && reviewHasFocusTarget) ||
        (tab === 'inspector' && inspectorHasFocusTarget)) return undefined;
    const origin = document.activeElement;
    const timer = window.setTimeout(() => {
      if (document.activeElement === origin) tabRefs.current.get(tab)?.focus();
    }, 0);
    return () => window.clearTimeout(timer);
  }, [open, tab, chatScope, reviewHasFocusTarget, inspectorHasFocusTarget]);

  // The workbench shell's `margin-right` reads `--workspace-dock-width` from
  // `.workspace-body`, so the single dock margin follows the same variable as
  // the dock width. Written on the host element (not via App state) to keep
  // the drag smooth.
  useLayoutEffect(() => {
    const root = rootRef.current;
    const host = root?.closest<HTMLElement>('.workspace-body') ?? root?.parentElement ?? null;
    if (host === null) return undefined;
    host.style.setProperty('--workspace-dock-width', `${effectiveWidth}px`);
    return () => {
      host.style.removeProperty('--workspace-dock-width');
    };
  }, [effectiveWidth]);

  // Abort a drag if the dock unmounts mid-pointer (e.g. leaving the workbench).
  useEffect(() => () => dragCleanupRef.current?.(), []);

  const beginResize = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== undefined && event.button !== 0) return;
    event.preventDefault();
    event.stopPropagation();
    dragCleanupRef.current?.();
    const root = rootRef.current;
    const host = root?.closest<HTMLElement>('.workspace-body') ?? root?.parentElement ?? null;
    const handle = event.currentTarget;
    const pointerId = event.pointerId;
    const startX = event.clientX;
    const startWidth = effectiveWidthRef.current;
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
      host?.classList.remove('is-dock-resizing');
      try {
        if (pointerId !== undefined) handle.releasePointerCapture?.(pointerId);
      } catch {
        // Already released / not captured.
      }
      dragCleanupRef.current = null;
    };
    const onMove = (moveEvent: PointerEvent) => {
      const next = dragWorkspaceDockWidth(
        startWidth,
        startX,
        moveEvent.clientX,
        viewportWidthRef.current,
      );
      widthRef.current = next;
      setWidth((current) => (current === next ? current : next));
      // Zero-latency feedback: the var is what moves both the dock and the
      // workbench margin, before React commits the new state.
      host?.style.setProperty('--workspace-dock-width', `${next}px`);
    };
    const finish = () => {
      cleanup();
      host?.style.setProperty('--workspace-dock-width', `${widthRef.current}px`);
      writeWorkspaceDockWidth(widthRef.current);
    };
    dragCleanupRef.current = cleanup;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', finish);
    window.addEventListener('pointercancel', finish);
  };

  const onResizerKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    const next = stepWorkspaceDockWidth(
      effectiveWidthRef.current,
      event.key,
      viewportWidthRef.current,
      event.shiftKey,
    );
    if (next === null) return;
    event.preventDefault();
    event.stopPropagation();
    commitWidth(next);
  };

  const activeTab = open ? tab : null;
  const maxWidth = maxWorkspaceDockWidth(viewportWidth);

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
    if (next !== current || activeTab !== next) onTabChange(next);
    tabRefs.current.get(next)?.focus();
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
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || event.defaultPrevented || !open) return;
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
        event.preventDefault();
        event.stopPropagation();
        onClose();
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
              const dot = tabId === 'inspector' && inspectorReady && !active;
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
                    if (!active) onTabChange(tabId);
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
            <button
              type="button"
              className="icon-button dock-close"
              aria-label="Close dock"
              title="Close workspace dock (Esc)"
              data-dock-close
              onClick={onClose}
            >
              <X size={15} strokeWidth={1.7} aria-hidden="true" />
            </button>
          </div>
        </header>
        <div className="workspace-dock-body">{children}</div>
      </div>
    </div>
  );
}
