// T78: pure helpers for background Stop pending state and race handling.
//
// Stop turn targets one session id directly. The UI marks that session as
// "Stopping…" optimistically; the marker clears when `turn_finished` or a
// resync drops the session from the running set. A Stop that loses the race
// against a turn finish gets the host's clean `No turn is running in this
// session.` rejection — that is not an error to scare the user with, just a
// silent refresh. No React/DOM/Tauri here so the rules stay unit-testable.

/** A native button can gain focus after Enter or Space was pressed on a
 * different control. Cancel the browser's default activation on that repeat
 * or on an input-method confirmation. Leave clicks and fresh keys alone. */
export function guardStopKey(event: {
  key: string;
  repeat: boolean;
  nativeEvent: { isComposing: boolean; keyCode: number };
  preventDefault(): void;
}) {
  if ((event.key === 'Enter' || event.key === ' ') &&
      (event.repeat || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229)) {
    event.preventDefault();
  }
}

/** The host's clean targeted-cancel error when the target session is idle. */
export const STOP_IDLE_ERROR = 'No turn is running in this session.';

/** Historical displayed-session idle steer/stop copy (also a finish race). */
const STOP_IDLE_LEGACY = 'No turn is running.';

/** Quiet alert shown when a targeted Stop raced an already-finished turn. */
export const STOP_ALREADY_FINISHED_ALERT =
  'The turn had already finished; the workbench is being refreshed.';

/** Whether a targeted Stop rejection just means the turn finished first. */
export function isStopAlreadyFinished(reason: string): boolean {
  const message = reason.trim();
  return message === STOP_IDLE_ERROR || message === STOP_IDLE_LEGACY;
}

/**
 * Keep only stopping markers whose session is still reported as running.
 * Called after a resync so a finish (or a failed refresh) never leaves a
 * permanent "Stopping…" label behind.
 */
export function reconcileStoppingSessions(
  stopping: readonly string[],
  running: readonly string[],
): string[] {
  if (stopping.length === 0) return [];
  const runningSet = new Set(running);
  const next = stopping.filter((id) => runningSet.has(id));
  return next.length === stopping.length ? [...stopping] : next;
}

/** Trim a stopping marker for one session (turn_finished / error cleanup). */
export function withoutStoppingSession(
  stopping: readonly string[],
  sessionId: string,
): string[] {
  return stopping.includes(sessionId) ? stopping.filter((id) => id !== sessionId) : [...stopping];
}

/** Add one session to the optimistic stopping set without duplicates. */
export function withStoppingSession(stopping: readonly string[], sessionId: string): string[] {
  return stopping.includes(sessionId) ? [...stopping] : [...stopping, sessionId];
}

/** Whether a row/tab/menu should show the "Stopping…" pending state. */
export function isSessionStopping(
  sessionId: string,
  running: readonly string[],
  stopping: readonly string[],
): boolean {
  return running.includes(sessionId) && stopping.includes(sessionId);
}

/** Error copy for a failed targeted Stop (not a finish race). */
export function stopTurnFailureMessage(reason: string): string {
  const trimmed = reason.trim();
  return trimmed.length > 0 ? `Could not stop the turn: ${trimmed}` : 'Could not stop the turn.';
}

/**
 * Copy for a stopping row/tab tooltip/accessible label. `null` when the
 * session is not running, so callers can keep their existing running labels.
 */
export function stopControlLabel(stopping: boolean): string {
  return stopping ? 'Stopping…' : 'Stop turn';
}
