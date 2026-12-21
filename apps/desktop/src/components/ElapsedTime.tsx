import { useSyncExternalStore } from 'react';
import { formatDuration } from '../lib/format';
import { watchVisibility, windowVisible } from '../lib/visibility';

// Subscribe only leaf labels. Streaming progress and open/closed groups can
// mount many of these, but they share one clock and one visibility listener.
const listeners = new Set<() => void>();
let now: number | null = null;
let timer: number | undefined;
let unwatch: (() => void) | undefined;

function stop() {
  if (timer !== undefined) window.clearInterval(timer);
  timer = undefined;
}

function tick() {
  if (!windowVisible()) return stop();
  now = Date.now();
  for (const changed of listeners) changed();
}

function visibilityChanged() {
  if (!windowVisible()) return stop();
  if (timer !== undefined) return;
  timer = window.setInterval(tick, 1000);
  tick();
}

function subscribe(changed: () => void) {
  listeners.add(changed);
  if (listeners.size === 1) {
    unwatch = watchVisibility(visibilityChanged);
    visibilityChanged();
  }
  return () => {
    listeners.delete(changed);
    if (!listeners.size) {
      stop();
      unwatch?.();
      unwatch = undefined;
      now = null;
    }
  };
}

const snapshot = () => now;

function ElapsedTime({ start }: { start: number }) {
  const current = useSyncExternalStore(subscribe, snapshot, () => null);
  const seconds = Math.max(0, Math.floor(((current ?? start) - start) / 1000));
  return <span className="tool-duration tool-elapsed tabular" role="timer" aria-live="off"
    title="Elapsed time">
    <span className="sr-only">Running for </span>{seconds === 0 ? '0s' : formatDuration(seconds * 1000)}
  </span>;
}

export function ToolElapsed({ start, collapsed = false }: { start: number | null; collapsed?: boolean }) {
  if (start === null || !Number.isSafeInteger(start) || start < 0) {
    return collapsed ? null : <span className="tool-duration tabular">running…</span>;
  }
  return <ElapsedTime start={start} />;
}
