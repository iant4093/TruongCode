import { ProjectIcon } from './ProjectIcon';
import { Fragment, useId, useLayoutEffect, useRef, useState, type HTMLAttributes, type KeyboardEvent,
  type PointerEvent as ReactPointerEvent } from 'react';
import { createPortal } from 'react-dom';
import type { HomeSession, SessionDto } from '../contract';
import { tabTitleAttribute, type TabView } from '../lib/tabs';
import { workspaceBasename } from '../lib/view';

export interface SessionPreviewTab extends TabView {
  /** Only the owning workspace from already loaded session metadata. */
  workspacePath?: string;
  /** An explicit re-selection can touch the active tab without changing its id. */
  lastUsedAt?: number;
}

type LocalRow = Pick<SessionDto, 'id' | 'title'>;
type OverviewRow = Pick<HomeSession, 'id' | 'title' | 'workspace_path'>;
type Details = Pick<SessionPreviewTab, 'title' | 'workspacePath'>;

/** Index each snapshot once. Keep the first match in each list, with local
 * rows taking precedence even when untitled. The active title can change
 * independently of those lists, so resolve it at lookup time. */
export function indexSessionTabs(
  workspacePath: string,
  local: readonly LocalRow[],
  overview: readonly OverviewRow[] = [],
) {
  const rows = new Map<string, Details>();
  const tidy = (value: unknown) => typeof value === 'string' ? value.trim() : '';
  function add(row: LocalRow, path: string) {
    if (!rows.has(row.id)) rows.set(row.id, { title: tidy(row.title) || 'New thread', workspacePath: path });
  }
  for (const row of local) add(row, workspacePath);
  for (const row of overview) add(row, row.workspace_path);
  return (id: string, active: LocalRow | null): Details => {
    const row = rows.get(id);
    if (active?.id !== id) return row ?? { title: 'New thread' };
    return { title: tidy(active.title) || row?.title || 'New thread', workspacePath };
  };
}

interface Target {
  id: string;
  sessionId: string;
  anchor: HTMLElement;
  keyboard: boolean;
  shown: boolean;
}

const DELAY_MS = 750;
const SWITCH_MS = 500;

function blocked(anchor: HTMLElement): boolean {
  return document.hidden || !anchor.isConnected || !!anchor.closest('[inert], [hidden]') ||
    !!document.querySelector('[role="menu"], [aria-modal="true"]');
}

// Bounds include shell zoom. scrollLeft is in the strip's own CSS pixels,
// and scrolling a parent would move unrelated workbench content.
function revealTab(strip: HTMLElement | null, preferFocus = false) {
  if (!strip || strip.hasAttribute('data-tab-dragging') || !strip.clientWidth ||
      strip.scrollWidth <= strip.clientWidth) return;
  const focused = preferFocus && strip.contains(document.activeElement)
    ? document.activeElement?.closest<HTMLElement>('[role="tab"]') : null;
  const tab = focused ?? strip.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]');
  if (!tab) return;
  revealBounds(strip, strip.getBoundingClientRect(), tab.getBoundingClientRect());
}

function revealBounds(strip: HTMLElement, bounds: DOMRect, row: DOMRect) {
  const zoom = strip.currentCSSZoom || (strip.offsetWidth && bounds.width / strip.offsetWidth);
  if (!zoom) return;
  if (row.left < bounds.left) strip.scrollLeft -= Math.ceil((bounds.left - row.left) / zoom);
  else if (row.right > bounds.right) strip.scrollLeft += Math.ceil((row.right - bounds.right) / zoom);
}

// Horizontal scrolling leaves keyboard focus in place. The first action on
// an unseen tab or its Close button reveals that exact control. A click with
// detail zero may come from assistive input, or from Space released later.
function guardTabAction(event: globalThis.KeyboardEvent | MouseEvent) {
  const strip = event.currentTarget;
  if (!(strip instanceof HTMLElement) || !(event.target instanceof Element) || event.defaultPrevented) return;
  const tab = event.target.closest<HTMLElement>('[role="tab"]');
  if (tab?.parentElement !== strip) return;
  const key = 'key' in event;
  if (key ? !['Enter', ' ', 'ContextMenu'].includes(event.key) && !(event.shiftKey && event.key === 'F10')
    : event.detail !== 0) return;
  if (!(key && (event.repeat || event.isComposing || event.keyCode === 229))) {
    if (!strip.clientWidth || strip.scrollWidth <= strip.clientWidth) return;
    const bounds = strip.getBoundingClientRect();
    const row = tab.getBoundingClientRect();
    const close = event.target.closest('[data-tab-close]')?.getBoundingClientRect();
    const control = close?.width ? close : row;
    if (control.right > bounds.left && control.left < bounds.right) return;
    revealBounds(strip, bounds, row.width <= bounds.width ? row : control);
  }
  event.preventDefault();
  event.stopPropagation();
}

/** Follow selection and reordering. Ordinary chat updates and manual browsing
 * leave the scroll position alone, even when the active tab is out of view. */
export function useSessionTabReveal(tabs: readonly SessionPreviewTab[]) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const index = tabs.findIndex((tab) => tab.active);
  const activeTab = index < 0 ? null : tabs[index];
  const id = activeTab?.id, used = activeTab?.lastUsedAt, count = tabs.length;
  const previous = useRef({ id, used, count });
  useLayoutEffect(() => {
    const strip = scrollRef.current;
    const prior = previous.current;
    const selected = id !== prior.id || used !== prior.used;
    // An inactive close can shift the active index while someone is
    // browsing the other end of the strip. Keep that position intact.
    if (selected || count === prior.count || strip?.contains(document.activeElement)) {
      revealTab(strip, !selected);
    }
    previous.current = { id, used, count };
  }, [id, used, index, count]);

  const hasTabs = tabs.length > 0;
  useLayoutEffect(() => {
    const strip = scrollRef.current;
    if (!strip || !hasTabs) return;
    const cancel = new AbortController();
    for (const name of ['keydown', 'click', 'contextmenu', 'auxclick'] as const) {
      strip.addEventListener(name, guardTabAction, { capture: true, signal: cancel.signal });
    }
    return () => cancel.abort();
  }, [hasTabs]);

  useLayoutEffect(() => {
    const strip = scrollRef.current;
    if (!strip || !hasTabs) return;
    let width = strip.clientWidth;
    const resize = () => {
      if (width === strip.clientWidth) return;
      width = strip.clientWidth;
      revealTab(strip, true);
    };
    if (typeof ResizeObserver === 'undefined') {
      window.addEventListener('resize', resize);
      return () => window.removeEventListener('resize', resize);
    }
    const observer = new ResizeObserver(resize);
    observer.observe(strip);
    return () => observer.disconnect();
  }, [hasTabs]);
  return { activeTab, scrollRef };
}

// The active tab is the normal Tab stop. Let keyboard users inspect the other
// titles without opening those sessions or moving focus out of the strip.
function focusNeighbor(event: KeyboardEvent<HTMLDivElement>) {
  if (event.target !== event.currentTarget || event.defaultPrevented ||
      event.altKey || event.metaKey || event.ctrlKey || event.shiftKey ||
      event.nativeEvent.isComposing) return;
  const { key, currentTarget } = event;
  if (!['ArrowRight', 'ArrowLeft', 'Home', 'End'].includes(key)) return;
  const tabs = Array.from(currentTarget.parentElement!.querySelectorAll<HTMLElement>('[role="tab"]'));
  const offset = key === 'ArrowRight' ? 1 : -1;
  const index = key === 'Home' ? 0 : key === 'End' ? tabs.length - 1 :
    (tabs.indexOf(currentTarget) + offset + tabs.length) % tabs.length;
  event.preventDefault();
  tabs[index]?.focus();
}

/** Shared by both horizontal strips. The card never owns focus or pointer input. */
export function useSessionTabPreview(tabs: readonly SessionPreviewTab[], disabled: boolean) {
  const id = useId();
  const pointer = useRef<{ x: number; y: number; deferred: boolean } | null>(null);
  const [escapes] = useState(() => new WeakSet<Event>());
  const [warmUntil, setWarmUntil] = useState(0);
  const [target, setTarget] = useState<Target | null>(null);
  const tab = target && !disabled
    ? tabs.find((entry) => entry.id === target.id && entry.sessionId === target.sessionId)
    : undefined;

  function dismiss() {
    setWarmUntil(0);
    setTarget(null);
  }

  // Capture dismisses the preview even when a local control consumes the key.
  // Only intercept an unhandled Escape on its way back to the shell. This
  // lets a tab group clear its selection, or a field dismiss its own popup.
  useLayoutEffect(() => {
    function finish(event: globalThis.KeyboardEvent) {
      if (!escapes.delete(event) || event.defaultPrevented) return;
      event.preventDefault();
      event.stopPropagation();
    }
    document.addEventListener('keydown', finish);
    return () => document.removeEventListener('keydown', finish);
  }, [escapes]);

  function leave(anchor: HTMLElement, keyboard: boolean) {
    if (target?.anchor !== anchor || target.keyboard !== keyboard) return;
    if (target.shown) setWarmUntil(Date.now() + SWITCH_MS);
    setTarget(null);
  }

  function enter(entry: SessionPreviewTab, anchor: HTMLElement, keyboard: boolean) {
    if (disabled || blocked(anchor)) return;
    setTarget({
      id: entry.id, sessionId: entry.sessionId, anchor, keyboard,
      shown: Date.now() < warmUntil || !!target?.shown,
    });
  }

  // A re-render may close, replace or disable the tab, or open an approval
  // without a pointer event. Resolve current metadata by both ids each time.
  useLayoutEffect(() => {
    if (target && (!tab || !target.anchor.isConnected || target.anchor.closest('[inert], [hidden]'))) dismiss();
    else if (disabled && warmUntil) dismiss();
  });

  useLayoutEffect(() => {
    if (!target && !warmUntil) return;
    let timer: number | undefined;
    if (!target) {
      // Keep listening between tabs. A click, blur or keystroke ends a streak.
      timer = window.setTimeout(dismiss, Math.max(0, warmUntil - Date.now()));
    } else if (!target.shown) {
      timer = window.setTimeout(() => {
        if (blocked(target.anchor)) dismiss();
        else setTarget((current) => current === target ? { ...target, shown: true } : current);
      }, DELAY_MS);
    }
    const cancel = new AbortController();
    const options = { capture: true, signal: cancel.signal };
    for (const name of [
      'pointerdown', 'pointercancel', 'dragstart', 'contextmenu', 'click',
      'beforeinput', 'compositionstart', 'paste', 'wheel', 'resize',
    ]) window.addEventListener(name, dismiss, options);
    window.addEventListener('keydown', event => {
      // Escape belongs to this preview, never to the running chat behind it.
      if (target && event.key === 'Escape' && !event.defaultPrevented && !event.repeat &&
          !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey &&
          !event.isComposing && event.keyCode !== 229 && !blocked(target.anchor)) escapes.add(event);
      dismiss();
    }, options);
    window.addEventListener('blur', dismiss, { signal: cancel.signal });
    document.addEventListener('visibilitychange', dismiss, options);
    // Automatic scrolling to a newly focused tab is expected. An unrelated
    // transcript scrolling as text streams in should not hide the preview.
    if (target && (!target.keyboard || target.shown)) {
      target.anchor.parentElement?.addEventListener('scroll', dismiss, options);
    }
    return () => {
      window.clearTimeout(timer);
      cancel.abort();
    };
  }, [target, warmUntil, escapes]);

  function tabProps(entry: SessionPreviewTab): HTMLAttributes<HTMLDivElement> {
    const current = tab === entry;
    const label = tabTitleAttribute(entry);
    function hover(event: ReactPointerEvent<HTMLDivElement>, resumed = false) {
      const anchor = event.currentTarget;
      if (event.buttons || event.pointerType === 'touch') return;
      // Native hints on Close and status markers take precedence.
      const ownHint = 'button, [role="tab"] [title]';
      if ((event.target as Element).closest(ownHint)) {
        if (target) leave(target.anchor, target.keyboard);
        return;
      }
      const from = event.relatedTarget;
      if (!resumed && from instanceof Element && anchor.contains(from) && !from.closest(ownHint)) return;
      enter(entry, anchor, false);
    }
    return {
      title: current ? undefined : label,
      'aria-label': label,
      'aria-description': entry.workspacePath,
      'aria-describedby': current && target?.shown ? id : undefined,
      onPointerOver(event) {
        // Browsers emit pointerover as a strip scrolls under a resting
        // mouse. WebKit can follow it with a stationary pointermove too.
        const last = pointer.current;
        if (last && last.x === event.clientX && last.y === event.clientY) {
          last.deferred = true;
          return;
        }
        const resumed = last?.deferred;
        if (last) last.deferred = false;
        hover(event, resumed);
      },
      onPointerMove(event) {
        if (event.buttons || event.pointerType === 'touch') return;
        const last = pointer.current;
        if (last && last.x === event.clientX && last.y === event.clientY) return;
        pointer.current = { x: event.clientX, y: event.clientY, deferred: false };
        if (last?.deferred) hover(event, true);
      },
      onPointerLeave(event) {
        const last = pointer.current;
        // A real exit and return can land on the exact same pixel.
        if (last && (last.x !== event.clientX || last.y !== event.clientY) &&
            !(event.relatedTarget instanceof Node && event.currentTarget.parentElement?.contains(event.relatedTarget))) {
          pointer.current = null;
        }
        leave(event.currentTarget, false);
      },
      onFocus(event) {
        if (!event.target.matches(':focus-visible')) return;
        revealTab(event.currentTarget.parentElement, true);
        if (event.currentTarget === event.target) enter(entry, event.currentTarget, true);
      },
      onBlur: (event) => leave(event.currentTarget, true),
      onKeyDownCapture: disabled ? undefined : focusNeighbor,
    };
  }

  return {
    tabProps,
    card: tab && target?.shown
      ? <SessionTabPreview id={id} tab={tab} anchor={target.anchor} />
      : null,
  };
}

function SessionTabPreview({ id, tab, anchor }: {
  id: string; tab: SessionPreviewTab; anchor: HTMLElement;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const label = tabTitleAttribute(tab);
  // Escape the zoomed frame and its overflow scroller. Both rects are in
  // viewport coordinates, including on a secondary display with UI zoom.
  useLayoutEffect(() => {
    const card = ref.current;
    if (!card) return;
    const rect = anchor.getBoundingClientRect();
    const margin = 8;
    const gap = 6;
    const below = window.innerHeight - rect.bottom - gap - margin;
    const above = rect.top - gap - margin;
    const flip = card.scrollHeight > below && above > below;
    card.style.maxHeight = Math.max(0, flip ? above : below) + 'px';
    const { width, height } = card.getBoundingClientRect();
    card.style.left = Math.max(margin, Math.min(rect.left, window.innerWidth - width - margin)) + 'px';
    card.style.top = (flip ? rect.top - gap - height : rect.bottom + gap) + 'px';
  }, [anchor, label, tab.workspacePath]);
  return createPortal(
    <div ref={ref} id={id} className="session-tab-preview" role="tooltip">
      {tab.workspacePath && (
        <span className="session-tab-preview-project">
          <ProjectIcon path={tab.workspacePath} size={13} />
          <bdi>{workspaceBasename(tab.workspacePath)}</bdi>
        </span>
      )}
      <strong dir="auto">
        {tab.title}
        <span className="session-tab-preview-marks">{label.slice(tab.title.length)}</span>
      </strong>
      {tab.workspacePath && (
        <span className="session-tab-preview-path">
          {tab.workspacePath.split(/([/\\])/).map((part, index) => (
            <Fragment key={index}>{part}{index % 2 === 1 && <wbr />}</Fragment>
          ))}
        </span>
      )}
    </div>,
    document.body,
  );
}
