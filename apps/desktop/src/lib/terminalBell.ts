import type { Terminal } from '@xterm/xterm';

// A BEL burst gets a single, brief, stationary indicator. Never extend its
// lifetime on repeat or queue notifications for hidden panels.
const VISIBLE_MS = 700;
const COOLDOWN_MS = 1800;

/** Each subscription belongs to exactly one PTY, even when a tab restarts. */
export function terminalBell(
  term: Pick<Terminal, 'write' | 'onBell'>,
  visible: () => boolean,
  update: (ringing: boolean) => void,
) {
  if (!term.onBell) return;
  let disposed = false;
  let listener: { dispose(): void } | undefined;
  let timer: number | undefined;
  let next = 0;

  // xterm reset preserves queued writes. Start listening after the previous
  // shell's pending output and before the new PTY attaches.
  term.write('', () => {
    if (disposed) return;
    listener = term.onBell(() => {
      if (disposed || timer !== undefined || performance.now() < next || !visible()) return;
      next = performance.now() + COOLDOWN_MS;
      update(true);
      timer = window.setTimeout(() => {
        timer = undefined;
        update(false);
      }, VISIBLE_MS);
    });
  });

  return {
    dispose() {
      disposed = true;
      listener?.dispose();
      if (timer !== undefined) {
        window.clearTimeout(timer);
        timer = undefined;
        update(false);
      }
    },
  };
}
