// Keep only the physical key and timestamp of the trusted shortcut. Focus
// moves from the prompt to Finish before the user releases the key.
type Stroke = Pick<KeyboardEvent, 'key' | 'code' | 'timeStamp' | 'isTrusted' | 'repeat'>;
const HOLD_MS = 300;

export function trackDictationHold(
  down: Stroke, finish: () => void, cancel: () => void,
): () => void {
  if (!down.isTrusted || down.repeat || down.key.toLowerCase() !== 'm') return () => {};
  const started = down.timeStamp;
  const code = down.code === 'Unidentified' ? '' : down.code;
  let active = true;
  function release(up: Stroke) {
    if (!active || !up.isTrusted || up.repeat) return;
    // Releasing a modifier first is fine. Prefer the physical key even
    // when changing modifiers changes the character on this keyboard.
    const physical = !!code && !!up.code && up.code !== 'Unidentified';
    if (physical ? code !== up.code : up.key.toLowerCase() !== 'm') return;
    detach();
    if (up.timeStamp - started >= HOLD_MS) finish();
  }
  function blur() {
    if (!active) return;
    // A permission prompt can take the key release with it. An unresolved
    // hold must never start listening after the user has left the app.
    detach();
    cancel();
  }
  function detach() {
    active = false;
    window.removeEventListener('keyup', release, true);
    window.removeEventListener('blur', blur);
  }
  window.addEventListener('keyup', release, true);
  window.addEventListener('blur', blur);
  return detach;
}
