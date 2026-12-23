import { useLayoutEffect, useRef, useSyncExternalStore } from 'react';
import { WORKSPACE_DOCK_OVERLAY_BREAKPOINT, type WorkspaceDockState } from './workspaceDock';

const narrowDock = '(max-width: ' + WORKSPACE_DOCK_OVERLAY_BREAKPOINT + 'px)';

function narrow() {
  return typeof window !== 'undefined' && !!window.matchMedia?.(narrowDock).matches;
}

function watch(listener: () => void) {
  window.addEventListener('resize', listener);
  return () => window.removeEventListener('resize', listener);
}

export function dockCoversWorkbench(dock: WorkspaceDockState, compact = narrow()) {
  return dock.open && (dock.expanded || compact);
}

/** Only the dock itself may obscure an otherwise usable chat during an
 * explicit handoff. Never bypass a hidden tab, a dialog or any other lock. */
export function availableBehindDock(element: HTMLElement) {
  return !element.closest('[hidden], [inert]:not(.workbench-viewport[data-dock-covered])');
}

export function useCoveredWorkbench(dock: WorkspaceDockState, targeted: boolean) {
  const covered = dockCoversWorkbench(dock, useSyncExternalStore(watch, narrow, () => false));
  const previous = useRef<WorkspaceDockState | null>(null);
  useLayoutEffect(() => {
    // A resize can cover a focused editor without opening or switching a
    // panel. Keep independent controls and deliberate jumps in charge.
    const opening = previous.current !== dock;
    previous.current = dock;
    if (!covered || !dock.tab || (opening && targeted) || document.hidden ||
        !document.activeElement?.closest('.workbench-viewport[data-dock-covered]')) return;
    document.getElementById('dock-tab-' + dock.tab)?.focus({ preventScroll: true });
  }, [covered, dock, targeted]);
  return covered;
}
