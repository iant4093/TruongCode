import { useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type RefObject } from 'react';
import type { InspectorTextActions } from '../components/InspectorFind';
import { findScale } from './findDom';
import type { InspectorPane } from './inspectorText';
import type { ToolStepView } from './ledger';
import { recordedToolFiles, type RecordedEdit } from './turnChanges';

export type InspectRecorded = (edit: RecordedEdit, anchor: HTMLButtonElement) => void;
export interface InspectorDiffJump {
  scope: string;
  edit: RecordedEdit;
  anchor: WeakRef<HTMLElement>;
  token: symbol;
}

export type InspectorPatch = NonNullable<ReturnType<typeof recordedToolFiles>>;

/** A path only distinguishes sections in this exact operation. A different
 * tool can reuse a call ID, a path and even the same patch text. */
export function inspectorFileIndex(patch: InspectorPatch, scope: string, jump: InspectorDiffJump) {
  if (jump.scope !== scope || jump.edit.tool !== patch.tool || !jump.edit.current() || !patch.current()) return -1;
  return patch.paths.indexOf(jump.edit.path);
}

function dockFor(node: HTMLElement | null) {
  return node?.closest<HTMLElement>('[data-dock-panel="inspector"]');
}

function visibleTop(dock: HTMLElement) {
  const bar = dock.querySelector<HTMLElement>('.inspector-find-bar, [data-inspector-files]');
  return dock.getBoundingClientRect().top + (bar?.getBoundingClientRect().height ?? 0) + 4;
}

// No scrollIntoView: only the dock may move. The origin and any adjacent
// panes must retain their scroll positions, including under interface zoom.
export function revealInspectorFile(body: HTMLElement, index: number, patch: InspectorPatch, focus: boolean) {
  const dock = dockFor(body);
  if (!dock || !patch.current() || !Number.isInteger(index) || index < 0 || index >= patch.paths.length) return false;
  const heading = body.querySelector<HTMLElement>('[data-inspector-file="' + index + '"]');
  if (!heading || heading.querySelector('.diff-path')?.textContent !== patch.paths[index] ||
      heading.closest('[inert], [hidden], [aria-hidden="true"]')) return false;
  if (focus) {
    heading.focus({ preventScroll: true });
    if (heading.ownerDocument.activeElement !== heading) return false;
  }
  const scale = findScale(dock, dock.getBoundingClientRect());
  dock.scrollTop += (heading.getBoundingClientRect().top - visibleTop(dock)) / scale;
  return true;
}

export function useInspectorFiles(tool: ToolStepView | null, actions: InspectorTextActions | undefined,
  body: RefObject<HTMLElement | null>, pane: InspectorPane, setPane: (pane: InspectorPane) => void,
  jump?: InspectorDiffJump) {
  const scope = actions?.scope;
  const workspace = actions?.workspace;
  const patch = useMemo(() => tool && workspace ? recordedToolFiles(tool, workspace) : null,
    [tool, tool?.diff, scope, workspace]);
  const [shown, setShown] = useState<{ token: symbol; index: number }>();
  const handled = useRef<symbol | undefined>(undefined);
  const active = patch && shown?.token === patch.token ? shown.index : 0;
  const count = patch?.paths.length ?? 0;

  function available() {
    return !!patch && !!actions && !!body.current?.isConnected && patch.current() && actions.current(patch.tool) &&
      !body.current.closest('[hidden], [inert], [aria-hidden="true"]') && !document.hidden && document.hasFocus() &&
      !document.querySelector('[aria-modal="true"], [data-context-menu]');
  }

  function move(index: number, focus: boolean) {
    if (patch && body.current && available() && revealInspectorFile(body.current, index, patch, focus)) {
      setShown({ token: patch.token, index });
    }
  }

  useLayoutEffect(() => {
    if (!jump || handled.current === jump.token) return;
    const anchor = jump.anchor.deref();
    const current = document.activeElement;
    const index = patch && scope ? inspectorFileIndex(patch, scope, jump) : -1;
    // A permission prompt, fresh selection or tab switch takes precedence.
    // A rejected reveal must never retry after the interruption has cleared.
    if (index < 0 || !anchor?.isConnected || !available() ||
        (current && current !== anchor && current !== document.body && current !== document.documentElement)) {
      handled.current = jump.token;
      return;
    }
    if (pane !== 'diff') {
      setPane('diff');
      return;
    }
    handled.current = jump.token;
    move(index, true);
  }, [jump, patch, scope, pane]);

  useLayoutEffect(() => {
    const panel = body.current;
    const dock = dockFor(panel);
    if (!panel || !dock || !patch || count < 2 || pane !== 'diff') return;
    const headings = panel.querySelectorAll<HTMLElement>('[data-inspector-file]');
    if (headings.length !== count) return;
    headings[active].setAttribute('aria-current', 'true');
    // Manual scrolling and Find can change which file is in view. Retain
    // an explicitly selected short file while it is visible near the end.
    function follow() {
      if (!dock || !patch || !dock.isConnected || dock.closest('[hidden], [inert]')) return;
      const bounds = dock.getBoundingClientRect();
      if (!bounds.height) return;
      const top = visibleTop(dock);
      const current = headings[active].parentElement?.getBoundingClientRect();
      if (current && current.bottom > top && current.top < bounds.bottom) return;
      let low = 0, high = headings.length;
      while (low < high) {
        const middle = (low + high) >>> 1;
        if (headings[middle].getBoundingClientRect().top <= top + 1) low = middle + 1;
        else high = middle;
      }
      const index = Math.max(0, low - 1);
      if (index !== active) setShown({ token: patch.token, index });
    }
    // Wait for any explicit jump in the same commit to settle before
    // deriving a default from scrollTop (notably near the last short file).
    const frame = typeof requestAnimationFrame === 'undefined' ? null : requestAnimationFrame(follow);
    dock.addEventListener('scroll', follow, { passive: true });
    return () => {
      if (frame !== null) cancelAnimationFrame(frame);
      headings[active].removeAttribute('aria-current');
      dock.removeEventListener('scroll', follow);
    };
  }, [active, count, patch, pane, body]);

  function step(direction: -1 | 1, from: HTMLElement) {
    if (count < 2 || pane !== 'diff' || !available()) return;
    const focus = from.hasAttribute('data-inspector-file');
    if (!focus) from.focus({ preventScroll: true });
    move((active + count + direction) % count, focus);
  }

  function key(event: KeyboardEvent) {
    if (count < 2 || pane !== 'diff' || event.defaultPrevented || event.nativeEvent.isComposing ||
        event.keyCode === 229 || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey ||
        !['[', ']'].includes(event.key) || !(event.target instanceof HTMLElement) ||
        !event.target.closest('[data-inspector-files], [data-inspector-file]') ||
        document.getSelection()?.isCollapsed === false || !available()) return;
    event.preventDefault();
    event.stopPropagation();
    step(event.key === '[' ? -1 : 1, event.target);
  }

  return { patch, active, count, step, key };
}
