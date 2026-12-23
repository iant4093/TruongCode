import { useEffect, useState } from 'react';
import { ArrowDownToLine } from 'lucide-react';

const DELAY = 1_000;

/** The toolbar action is immediate. Only advertise a shortcut beside Working
 * if the latest foreground launch lasts a second. The parent keys this
 * instance by exact launch set, so old timers cannot reveal a new action. */
export function BackgroundShellHint({
  launchedAt, pending, shortcut, onMove,
}: {
  launchedAt?: number | null;
  pending?: boolean;
  shortcut: boolean;
  onMove: () => void;
}) {
  const [ready, setReady] = useState(false);
  useEffect(() => {
    const elapsed = launchedAt == null ? 0 : Math.max(0, Date.now() - launchedAt);
    if (elapsed >= DELAY) {
      setReady(true);
      return;
    }
    const timer = window.setTimeout(() => setReady(true), DELAY - elapsed);
    return () => window.clearTimeout(timer);
  }, [launchedAt]);

  if (!ready) return null;
  return (
    <button type="button" className="background-shell-hint"
      aria-label="Move to background"
      aria-keyshortcuts={shortcut ? 'Control+B' : undefined}
      title="Keep commands running while the agent continues"
      disabled={pending} onClick={onMove}>
      <ArrowDownToLine size={13} aria-hidden="true" />
      <span>Move to background</span>
      {!shortcut && <span className="shell-hint-compact">Background</span>}
      {shortcut && <kbd>Ctrl+B</kbd>}
    </button>
  );
}
