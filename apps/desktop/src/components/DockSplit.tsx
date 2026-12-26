import { FileText, Wrench, X } from 'lucide-react';
import { useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from 'react';
import {
  DEFAULT_TOP_SHARE, DOCK_DIVIDER_HEIGHT, moveDivider, stepDivider, topPixels, type SplitSpace,
} from '../lib/dockSplit';
import { WORKSPACE_DOCK_TAB_LABELS } from '../lib/workspaceDock';
import { getContextMenuRequest } from './ContextMenu';

interface Props {
  primary: 'files' | 'review';
  source?: boolean;
  space: SplitSpace;
  scale: number;
  onClose: () => void;
}

function available(handle: HTMLElement) {
  return handle.isConnected && !document.hidden && !getContextMenuRequest() &&
    !handle.closest('[hidden], [inert], [aria-hidden="true"]') &&
    !document.querySelector('[aria-modal="true"], dialog[open]');
}

/** Resize locally so pointer movement never rerenders the conversation or
 * issues a panel action. Only a completed gesture updates the split ratio. */
export function DockSplit({ primary, space, scale, source = false, onClose }: Props) {
  const handle = useRef<HTMLDivElement>(null);
  const cancel = useRef<(() => void) | null>(null);
  const [share, setShare] = useState(DEFAULT_TOP_SHARE);
  const [preview, setPreview] = useState<number | null>(null);
  const top = topPixels(space, preview ?? share * space.available);
  const label = WORKSPACE_DOCK_TAB_LABELS[primary];
  const lower = source ? 'Source snapshot' : 'Inspector';
  const Icon = source ? FileText : Wrench;

  useLayoutEffect(() => {
    const host = handle.current?.closest<HTMLElement>('.workspace-dock-body');
    host?.style.setProperty('--dock-top-height', top + 'px');
    return () => { host?.style.removeProperty('--dock-top-height'); };
  }, [top]);
  useLayoutEffect(() => () => cancel.current?.(), [primary, space.available, scale]);

  function start(event: ReactPointerEvent<HTMLDivElement>) {
    const grip = event.currentTarget;
    if (cancel.current || event.button || event.isPrimary === false || event.ctrlKey || event.metaKey ||
        event.shiftKey || event.altKey || !available(grip)) return;
    event.preventDefault();
    event.stopPropagation();
    grip.focus({ preventScroll: true });
    const origin = event.clientY;
    const id = event.pointerId;
    let next = top;
    function finish() {
      if (cancel.current !== finish) return;
      cancel.current = null;
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', release);
      window.removeEventListener('pointercancel', release);
      window.removeEventListener('blur', finish);
      window.removeEventListener('keydown', escape, true);
      document.removeEventListener('visibilitychange', finish);
      grip.removeEventListener('lostpointercapture', release);
      try { grip.releasePointerCapture?.(id); } catch { /* Capture may already have ended. */ }
      setPreview(null);
    }
    function escape(e: KeyboardEvent) {
      if (e.key !== 'Escape') return;
      if (available(grip) && document.activeElement === grip) {
        e.preventDefault();
        e.stopPropagation();
      }
      finish();
    }
    function move(e: PointerEvent) {
      if (e.pointerId !== id) return;
      if (!available(grip) || document.activeElement !== grip) return finish();
      next = moveDivider(space, top, origin, e.clientY, scale);
      setPreview(next);
    }
    function release(e: PointerEvent) {
      if (e.pointerId !== id || cancel.current !== finish) return;
      if (e.type === 'pointerup' && available(grip) && document.activeElement === grip && next !== top) {
        setShare(next / space.available);
      }
      finish();
    }
    cancel.current = finish;
    try { grip.setPointerCapture?.(id); } catch { /* Window listeners cover unsupported capture. */ }
    grip.addEventListener('lostpointercapture', release);
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', release);
    window.addEventListener('pointercancel', release);
    window.addEventListener('blur', finish);
    window.addEventListener('keydown', escape, true);
    document.addEventListener('visibilitychange', finish);
  }

  return <div className="dock-split-head" data-dock-split-head style={{ height: DOCK_DIVIDER_HEIGHT }}>
    <div ref={handle} className="dock-split-grip" role="separator" tabIndex={0}
      aria-label={'Resize ' + label + ' and ' + lower} aria-controls={'dock-panel-' + primary}
      aria-orientation="horizontal" aria-valuemin={space.min} aria-valuemax={space.max}
      aria-valuenow={top} aria-valuetext={label + ' ' + top + ' pixels, ' + lower + ' ' + (space.available - top) + ' pixels'}
      title="Drag to resize · ↑/↓ resize, Home/End min/max · Enter or double-click to reset"
      data-dragging={preview !== null || undefined}
      onPointerDown={start} onBlur={() => cancel.current?.()}
      onDoubleClick={event => {
        if (!event.button && !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey &&
            available(event.currentTarget)) setShare(DEFAULT_TOP_SHARE);
      }}
      onKeyDown={event => {
        if (cancel.current || event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey ||
            event.getModifierState('AltGraph') || event.nativeEvent.isComposing || event.keyCode === 229 ||
            document.activeElement !== event.currentTarget || !available(event.currentTarget)) return;
        const next = stepDivider(space, top, event.key, event.shiftKey);
        if (next === null) return;
        event.preventDefault();
        event.stopPropagation();
        setShare(event.key === 'Enter' ? DEFAULT_TOP_SHARE : next / space.available);
      }}>
      <Icon size={13} aria-hidden="true" /> {lower}
    </div>
    <button type="button" className="icon-button" aria-label={'Close lower ' + lower} title={'Close lower ' + lower}
      onClick={onClose}><X size={14} aria-hidden="true" /></button>
  </div>;
}
