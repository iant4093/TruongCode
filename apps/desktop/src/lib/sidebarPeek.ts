import { useCallback, useLayoutEffect, useRef, useState, type PointerEvent } from 'react';

const edge = 6;
const belowChrome = 56;
const dwellMs = 80;
const graceMs = 140;
const panel = '[data-sidebar-preview]';
const trigger = '[data-sidebar-preview-trigger]';

interface Options {
  enabled: boolean;
  owner: number;
  view: string;
  held: boolean;
  onDismiss: () => void;
}

function popupOrDrag() {
  return document.querySelector(
    '[aria-modal="true"], [role="menu"], .dropdown-menu, .composer-popup, .plus-menu, ' +
    '.composer-access-menu, [data-tab-dragging], [data-pin-dragging]',
  ) !== null;
}

function inside(target: EventTarget | null) {
  return target instanceof Element && !!target.closest(panel + ', ' + trigger);
}

/** A temporary view of the same sidebar. Neither the saved layout nor the
 * workbench grid changes. The shell includes the 1px Windows frame border. */
export function useSidebarPeek(options: Options) {
  const [opened, setOpened] = useState<Pick<Options, 'owner' | 'view'> & { explicit: boolean } | null>(null);
  const visible = opened !== null && options.enabled &&
    opened.owner === options.owner && opened.view === options.view;
  const latest = useRef(options);
  useLayoutEffect(() => { latest.current = options; });
  const timer = useRef<number | null>(null);
  const armed = useRef(true);
  const cancelTimer = useCallback(() => {
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = null;
  }, []);
  const close = useCallback((restore = true) => {
    cancelTimer();
    latest.current.onDismiss();
    if (restore && inside(document.activeElement)) {
      document.querySelector<HTMLElement>(trigger)?.focus({ preventScroll: true });
    }
    setOpened(null);
  }, [cancelTimer]);

  // An admission belongs to the displayed project, chat and view. Never
  // resurrect it on a round trip through another owner or a blocking dialog.
  useLayoutEffect(() => {
    if (opened && !visible) close(false);
    return cancelTimer;
  }, [cancelTimer, close, opened, visible, options.enabled, options.held, options.owner, options.view]);

  useLayoutEffect(() => {
    if (!options.enabled) return;
    const blur = () => visible ? close(false) : cancelTimer();
    const hidden = () => { if (document.hidden) blur(); };
    window.addEventListener('blur', blur);
    document.addEventListener('visibilitychange', hidden);
    window.addEventListener('pointerdown', cancelTimer, true);
    window.addEventListener('keydown', cancelTimer, true);
    return () => {
      window.removeEventListener('blur', blur);
      document.removeEventListener('visibilitychange', hidden);
      window.removeEventListener('pointerdown', cancelTimer, true);
      window.removeEventListener('keydown', cancelTimer, true);
    };
  }, [cancelTimer, close, options.enabled, visible]);

  useLayoutEffect(() => {
    if (!opened || !visible) return;
    const panelElement = document.querySelector<HTMLElement>(panel);
    if (!panelElement) return;
    const root = panelElement;
    if (opened.explicit) {
      const target = root.querySelector<HTMLElement>('.session-row[aria-current]:not(:disabled)') ??
        root.querySelector<HTMLElement>('.sidebar-project-switcher:not(:disabled)') ??
        root.querySelector<HTMLElement>('button:not(:disabled)');
      target?.focus({ preventScroll: true });
    }
    const held = () => latest.current.held || popupOrDrag();
    const dismiss = () => {
      if (!held() && !inside(document.activeElement)) close(false);
    };
    const leave = () => {
      if (timer.current !== null || held() || inside(document.activeElement)) return;
      timer.current = window.setTimeout(() => {
        timer.current = null;
        dismiss();
      }, graceMs);
    };
    function move(event: globalThis.PointerEvent) {
      if (event.pointerType !== 'mouse' || event.buttons) return;
      const rect = root.getBoundingClientRect();
      if (inside(event.target) || (event.clientX >= 0 && event.clientX < rect.right + 15 &&
        event.clientY >= rect.top && event.clientY <= rect.bottom)) cancelTimer();
      else leave();
    }
    function outside(event: Event) {
      if (!inside(event.target) && !held()) close(false);
    }
    function escape(event: KeyboardEvent) {
      if (event.key !== 'Escape' || event.isComposing || event.keyCode === 229 ||
          event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey ||
          event.shiftKey || held()) return;
      // Escape dismisses this layer before it can stop a running turn.
      event.preventDefault();
      event.stopPropagation();
      close();
    }
    window.addEventListener('keydown', escape, true);
    window.addEventListener('pointerdown', outside, true);
    window.addEventListener('focusin', outside, true);
    window.addEventListener('pointermove', move, true);
    document.addEventListener('pointerleave', leave);
    return () => {
      window.removeEventListener('keydown', escape, true);
      window.removeEventListener('pointerdown', outside, true);
      window.removeEventListener('focusin', outside, true);
      window.removeEventListener('pointermove', move, true);
      document.removeEventListener('pointerleave', leave);
      cancelTimer();
    };
  }, [cancelTimer, close, opened, visible]);

  function open(explicit: boolean) {
    cancelTimer();
    const { enabled, held, owner, view } = latest.current;
    if (!enabled || held || document.hidden || popupOrDrag()) return;
    setOpened({ owner, view, explicit });
  }
  function onPointerLeave() {
    armed.current = true;
    if (!visible) cancelTimer();
  }
  function onPointerMove(event: PointerEvent<HTMLElement>) {
    if (event.clientX < 0 || event.clientX >= edge || event.pointerType !== 'mouse' ||
        event.isPrimary === false || event.buttons || event.metaKey || event.ctrlKey ||
        event.shiftKey || event.altKey) {
      onPointerLeave();
      return;
    }
    if (visible || !options.enabled || options.held) return;
    const rail = event.currentTarget.querySelector<HTMLElement>(':scope > .sidebar-rail');
    if (!rail || event.clientY < rail.getBoundingClientRect().top + belowChrome) {
      onPointerLeave();
      return;
    }
    if (!armed.current || timer.current !== null || popupOrDrag()) return;
    timer.current = window.setTimeout(() => {
      armed.current = false;
      open(false);
    }, dwellMs);
  }
  return {
    visible, enabled: options.enabled && (!options.held || visible), close,
    edgeEvents: { onPointerMove, onPointerLeave, onPointerCancel: onPointerLeave },
    toggle: () => visible ? close() : open(true),
  };
}
