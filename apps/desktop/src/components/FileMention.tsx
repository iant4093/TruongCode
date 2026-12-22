import { useCallback, useLayoutEffect, useMemo, useRef } from 'react';
import type { KeyboardEvent, MouseEvent, PointerEvent as ReactPointerEvent } from 'react';
import { AtSign } from 'lucide-react';
import { WORKSPACE_DOCK_OVERLAY_BREAKPOINT } from '../lib/workspaceDock';
import { mentionablePath, type FileMentionTarget, type PrepareFileMention } from '../lib/fileMention';
import { getContextMenuRequest, type ContextMenuItem } from './ContextMenu';

type Press = { current(): boolean; cancel(): void };

function visible(row: HTMLElement) {
  return row.isConnected && !document.hidden &&
    !row.closest('[hidden],[inert],[aria-disabled="true"],[aria-busy="true"]');
}

// Use pointer events only. Neither filenames nor a transferable capability
// leave the window. The operating system's file-drop route stays separate.
export function useFileMention(
  prepare: PrepareFileMention | undefined, source: 'files' | 'review', workspace: string, inventory: unknown,
) {
  const generation = useRef(0);
  const press = useRef<Press | null>(null);
  const suppress = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => () => {
    generation.current++;
    press.current?.cancel();
  }, [inventory, prepare, source, workspace]);
  useLayoutEffect(() => {
    if (press.current && !press.current.current()) press.current.cancel();
  });

  const offer = useCallback((row: HTMLElement, path: string): FileMentionTarget | null => {
    if (!prepare || !visible(row) || !mentionablePath(path)) return null;
    const target = prepare(source, workspace, path);
    if (!target) return null;
    const ticket = generation.current;
    let used = false;
    const current = () => !used && generation.current === ticket && visible(row) && target.current();
    return {
      card: target.card,
      current,
      insert() {
        if (!current() || getContextMenuRequest()) return;
        used = true;
        target.insert();
      },
    };
  }, [prepare, source, workspace]);

  return useMemo(() => ({
    item(row: HTMLElement, path: string): ContextMenuItem | null {
      if (!prepare || !mentionablePath(path)) return null;
      const target = offer(row, path);
      return {
        id: 'file-mention', label: 'Add to prompt', icon: AtSign, shortcut: 'Shift+Enter',
        enabled: !!target, onSelect: () => target?.insert(),
      };
    },

    key(event: KeyboardEvent<HTMLElement>, path: string) {
      if (event.defaultPrevented || event.key !== 'Enter' || !event.shiftKey ||
          event.altKey || event.ctrlKey || event.metaKey) return false;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat && !event.nativeEvent.isComposing && event.nativeEvent.keyCode !== 229 &&
          event.currentTarget.contains(document.activeElement)) offer(event.currentTarget, path)?.insert();
      return true;
    },

    click(event: MouseEvent<HTMLElement>) {
      if (!suppress.current || event.detail === 0 || !suppress.current.contains(event.target as Node)) return;
      suppress.current = null;
      event.preventDefault();
      event.stopPropagation();
    },

    start(event: ReactPointerEvent<HTMLElement>, path: string) {
      press.current?.cancel();
      suppress.current = null;
      if (!prepare || event.defaultPrevented || event.button !== 0 || event.isPrimary === false ||
          event.pointerType === 'touch' || event.altKey || event.shiftKey || event.ctrlKey || event.metaKey ||
          getContextMenuRequest() || window.matchMedia?.('(max-width: ' + WORKSPACE_DOCK_OVERLAY_BREAKPOINT + 'px)').matches) return;
      const { currentTarget: row, clientX, clientY, pointerId } = event;
      const target = offer(row, path);
      if (!target) return;
      const { card } = target;
      const listeners = new AbortController();
      const options = { capture: true, signal: listeners.signal };
      let dragging = false;
      let timeout = 0;
      event.preventDefault();

      function finish(cancelled: boolean) {
        listeners.abort();
        window.clearTimeout(timeout);
        press.current = null;
        suppress.current = cancelled || dragging ? row : null;
        if (dragging) {
          delete card.dataset.fileMentionTarget;
          delete row.dataset.fileMentionSource;
          if (row.hasPointerCapture?.(pointerId)) row.releasePointerCapture(pointerId);
        }
      }
      function cancel() { finish(true); }
      function move(e: PointerEvent) {
        if (e.pointerId !== pointerId) return;
        const up = e.type === 'pointerup';
        if (e.altKey || e.shiftKey || e.ctrlKey || e.metaKey || (up ? e.button !== 0 : !(e.buttons & 1))) {
          return cancel();
        }
        if (!dragging && Math.hypot(e.clientX - clientX, e.clientY - clientY) >= 5) {
          dragging = true;
          row.dataset.fileMentionSource = 'true';
          if (!up) {
            try { row.setPointerCapture?.(pointerId); } catch { return cancel(); }
          }
        }
        const hit = dragging && card.contains(document.elementFromPoint(e.clientX, e.clientY));
        if (!up) {
          if (dragging) {
            const state = hit ? 'over' : 'ready';
            if (card.dataset.fileMentionTarget !== state) card.dataset.fileMentionTarget = state;
          }
          return;
        }
        finish(false);
        if (hit) target?.insert();
        else if (!dragging && row.contains(e.target as Node) && row.hasAttribute('tabindex')) {
          row.focus({ preventScroll: true });
        }
      }
      const lost = (e: PointerEvent) => { if (e.pointerId === pointerId) cancel(); };
      press.current = { current: target.current, cancel };
      timeout = window.setTimeout(cancel, 30_000);
      window.addEventListener('pointermove', move, options);
      window.addEventListener('pointerup', move, options);
      window.addEventListener('pointercancel', lost, options);
      row.addEventListener('lostpointercapture', lost, options);
      window.addEventListener('pointerdown', cancel, options);
      window.addEventListener('blur', cancel, { signal: listeners.signal });
      window.addEventListener('focusin', cancel, options);
      window.addEventListener('resize', cancel, options);
      window.addEventListener('contextmenu', cancel, options);
      document.addEventListener('visibilitychange', cancel, options);
      window.addEventListener('keydown', (e) => {
        if (e.key === 'Escape') {
          e.preventDefault();
          e.stopPropagation();
        }
        cancel();
      }, options);
    },
  }), [prepare, offer]);
}
