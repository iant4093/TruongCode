import { useLayoutEffect, useRef, type MouseEvent } from 'react';

export interface TabRenameAction {
  activate: (mayFocus: () => boolean) => Promise<void>;
  rename: () => void;
}

export type PrepareTabRename = (id: string) => TabRenameAction | null;

const OVERLAY = '[role="menu"], [aria-modal="true"], .composer-popup, .dropdown-menu';

export type DismissRow = (row: { workspace: string } & (
  { id: string; createdAt: number } | { id: null }
)) => void;

type MiddlePress = { owner: string; cancel: () => void };
const middlePresses = new WeakMap<HTMLElement, MiddlePress | null>();

function visibleRow(row: HTMLElement) {
  return row.isConnected && !row.closest('[hidden],[inert]') &&
    !row.ownerDocument.hidden && !row.ownerDocument.querySelector(OVERLAY);
}

// The release may still reach the same row after Escape or a window switch.
// Keep a cancelled press distinct from an assistive, standalone auxclick.
function armMiddleClose(row: HTMLElement, owner: string): MiddlePress | null {
  const doc = row.ownerDocument;
  const view = doc.defaultView;
  if (!view) return null;
  const control = new view.AbortController();
  const options = { capture: true, signal: control.signal };
  const cancel = () => {
    control.abort();
    middlePresses.set(row, null);
  };
  view.addEventListener('keydown', event => {
    cancel();
    // The first plain Escape belongs to the press, before the shell
    // can use it to stop work in another chat.
    if (event.key !== 'Escape' || event.defaultPrevented || event.repeat ||
        event.ctrlKey || event.metaKey || event.altKey || event.shiftKey ||
        event.isComposing || event.keyCode === 229 || !visibleRow(row)) return;
    event.preventDefault();
    event.stopPropagation();
  }, options);
  for (const type of ['pointerdown', 'mousedown', 'pointercancel', 'contextmenu', 'dragstart', 'focusin', 'compositionstart']) {
    view.addEventListener(type, cancel, options);
  }
  view.addEventListener('blur', cancel, { signal: control.signal });
  view.addEventListener('pagehide', cancel, options);
  doc.addEventListener('visibilitychange', cancel, options);
  // A release outside may have no auxclick at all. Also bound a lost
  // release if the row was removed while its button was held.
  let timer = view.setTimeout(cancel, 30_000);
  control.signal.addEventListener('abort', () => view.clearTimeout(timer));
  view.addEventListener('mouseup', event => {
    if (event.button !== 1 || !(event.target instanceof view.Node) || !row.contains(event.target)) {
      cancel();
      return;
    }
    view.clearTimeout(timer);
    timer = view.setTimeout(cancel, 0);
  }, options);
  return { owner, cancel };
}

/** Cancel middle-down before autoscroll or a native focus change. Only
 * release can close a view. Preserve a blocked press across rerenders,
 * including a menu closing or a different draft taking over the row. */
export function middleClose(owner: string, close?: () => void) {
  function eligible(event: MouseEvent<HTMLElement>) {
    const row = event.currentTarget;
    return !!close && !event.defaultPrevented && !event.ctrlKey && !event.metaKey && !event.altKey &&
      !event.shiftKey && event.detail < 2 && visibleRow(row);
  }
  return {
    onMouseDown(event: MouseEvent<HTMLElement>) {
      if (event.button !== 1) return;
      const row = event.currentTarget;
      middlePresses.set(row, eligible(event) ? armMiddleClose(row, owner) : null);
      event.preventDefault();
      event.stopPropagation();
    },
    onAuxClick(event: MouseEvent<HTMLElement>) {
      if (event.button !== 1) return;
      const prior = middlePresses.get(event.currentTarget);
      prior?.cancel();
      middlePresses.delete(event.currentTarget);
      const activate = eligible(event) && (prior?.owner === owner || (prior === undefined && !event.detail));
      event.preventDefault();
      event.stopPropagation();
      if (activate) close?.();
    },
  };
}

function plain(event: MouseEvent<HTMLElement>) {
  return !event.defaultPrevented && event.button === 0 &&
    !event.ctrlKey && !event.metaKey && !event.shiftKey && !event.altKey &&
    !(event.target as Element).closest('button, a, input, select, textarea, [contenteditable], [data-tauri-drag-region]');
}

/** Observe the original selection, even if the native session load finishes
 * after the double-click. No second activation or delayed synthetic click. */
export function beginRename(anchor: HTMLElement, action: TabRenameAction, from: 'tab' | 'menu' | 'recent') {
  const control = new AbortController();
  const options = { capture: true, signal: control.signal };
  const recent = from === 'recent';
  let second = from === 'menu';
  let confirmed = false;
  const cancel = () => control.abort();
  const live = () => !control.signal.aborted && anchor.isConnected &&
    !anchor.closest('[hidden], [inert]') && !document.hidden;

  const outside = (event: Event) => {
    if (second || !(event.target instanceof Node) || !anchor.contains(event.target)) cancel();
  };
  window.addEventListener('pointerdown', outside, options);
  window.addEventListener('focusin', (event) => {
    if (event.target === anchor || (recent && event.target === anchor.querySelector('.session-row'))) return;
    // A single click may normally focus the composer as its chat loads.
    if (!second && event.target instanceof Element && event.target.matches('.composer-input')) return;
    cancel();
  }, options);
  for (const type of ['keydown', 'input', 'compositionstart', 'contextmenu', 'pointercancel']) {
    window.addEventListener(type, cancel, options);
  }
  window.addEventListener('blur', cancel, { signal: control.signal });
  document.addEventListener('visibilitychange', cancel, options);
  // The browser decides whether this is a double-click. Bound how long a
  // lone click retains the captured view and listeners on an idle strip.
  const timer = window.setTimeout(cancel, 4_000);
  control.signal.addEventListener('abort', () => window.clearTimeout(timer));
  // Recent keeps its native button disabled throughout a load. Only this
  // wrapper can receive the rest of the original browser double-click.
  if (recent) {
    anchor.setAttribute('data-rename-press', '');
    window.addEventListener('dragstart', cancel, options);
    window.addEventListener('wheel', cancel, { ...options, passive: true });
    control.signal.addEventListener('abort', () => anchor.removeAttribute('data-rename-press'));
  }
  const activation = action.activate(() => !second && live() && (recent || document.activeElement === anchor));
  return {
    anchor, cancel, signal: control.signal,
    repeat() { second = true; },
    async open() {
      if (!second || confirmed || !live()) return;
      confirmed = true;
      window.clearTimeout(timer);
      try {
        await activation;
        // WebKit leaves focus on the document for a clicked native button.
        const active = document.activeElement;
        const ownsFocus = active === anchor || (recent &&
          (active === document.body || active === anchor.querySelector('.session-row')));
        if (live() && ownsFocus && !document.querySelector(OVERLAY)) action.rename();
      } finally {
        cancel();
      }
    },
  };
}

export function renameFromTabMenu(anchor: HTMLElement, action: TabRenameAction) {
  if (!anchor.isConnected || anchor.closest('[hidden], [inert]')) return;
  anchor.focus({ preventScroll: true });
  void beginRename(anchor, action, 'menu').open();
}

// Keep only the pending gesture in the unmount handler, never the first
// render's activation and rename callbacks.
export function usePendingRename() {
  const pending = useRef<ReturnType<typeof beginRename> | null>(null);
  useLayoutEffect(() => () => pending.current?.cancel(), []);
  return pending;
}

export function useTabRename(prepare: PrepareTabRename | undefined, disabled: boolean) {
  const pending = usePendingRename();
  useLayoutEffect(() => {
    if (pending.current && (disabled || !prepare || !pending.current.anchor.isConnected ||
        document.querySelector(OVERLAY))) pending.current.cancel();
  });

  function select(event: MouseEvent<HTMLDivElement>, id: string) {
    pending.current?.cancel();
    if (!prepare || disabled || event.detail !== 1 || !plain(event)) return false;
    const action = prepare(id);
    if (!action) return false;
    const attempt = beginRename(event.currentTarget, action, 'tab');
    pending.current = attempt;
    attempt.signal.addEventListener('abort', () => {
      if (pending.current === attempt) pending.current = null;
    });
    return true;
  }

  function onClickCapture(event: MouseEvent<HTMLDivElement>) {
    if (!prepare || event.button !== 0) return;
    const attempt = pending.current;
    if (event.currentTarget.closest('[hidden], [inert]') || document.querySelector(OVERLAY)) {
      attempt?.cancel();
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (event.detail < 2) return;
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) {
      attempt?.cancel();
      return;
    }
    if (event.detail === 2 && !disabled && plain(event) && attempt?.anchor === event.currentTarget) {
      attempt.repeat();
    } else {
      attempt?.cancel();
    }
    // A second click must not re-run selection or close a neighboring
    // button that slid under the pointer after the first click.
    event.preventDefault();
    event.stopPropagation();
  }

  function onDoubleClick(event: MouseEvent<HTMLDivElement>) {
    const attempt = pending.current;
    const eligible = !disabled && event.detail === 2 && plain(event) && attempt?.anchor === event.currentTarget;
    event.preventDefault();
    event.stopPropagation();
    if (eligible) void attempt.open();
    else attempt?.cancel();
  }

  return { select, props: { onClickCapture, onDoubleClick } };
}

export type CloseSessionTab = (id: string, focusNeighbor?: () => void) => void;

/** Move through the visible close buttons without activating another chat.
 * The caller runs the handoff just before removing a successfully closed view. */
export function tabCloseButton(id: string, close: CloseSessionTab) {
  return {
    'data-tab-close': id,
    onKeyDown(event: React.KeyboardEvent<HTMLButtonElement>) {
      if ((event.key === 'Enter' || event.key === ' ') &&
          (event.repeat || event.nativeEvent.isComposing || event.keyCode === 229)) {
        event.preventDefault();
        event.stopPropagation();
      }
    },
    onClick(event: MouseEvent<HTMLButtonElement>) {
      event.stopPropagation();
      const button = event.currentTarget;
      const doc = button.ownerDocument;
      if (event.detail || doc.activeElement !== button) return close(id);
      const strip = button.closest('[role="tablist"]');
      close(id, () => {
        if (!strip || !button.isConnected || doc.activeElement !== button || doc.hidden ||
            button.closest('[hidden], [inert]') || doc.querySelector(OVERLAY)) return;
        const controls = Array.from(strip.querySelectorAll<HTMLButtonElement>('[data-tab-close]'));
        const index = controls.indexOf(button);
        if (index >= 0) (controls[index + 1] ?? controls[index - 1])?.focus();
      });
    },
  };
}
