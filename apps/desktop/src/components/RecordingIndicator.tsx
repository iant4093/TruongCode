import { useRef, useSyncExternalStore } from 'react';
import { Pause, Square } from 'lucide-react';
import type { DiagnosticHistory } from '../lib/diagnosticHistory';

// Pause and Stop must stay available even if the replay viewer cannot load.
export function recordingTime(offset: number) {
  return (offset / 1000).toFixed(2) + ' s';
}

export function RecordingIndicator({ history, onReview, blocked }: {
  history: DiagnosticHistory;
  onReview: (anchor: HTMLButtonElement) => void;
  blocked: boolean;
}) {
  const { status, frames } = useSyncExternalStore(history.subscribe, history.snapshot);
  const review = useRef<HTMLButtonElement>(null);
  if (status === 'empty') return null;
  function change(action: 'pause' | 'stop') {
    // The activated control disappears. Keep focus in the same group.
    review.current?.focus({ preventScroll: true });
    if (action === 'pause') history.pause();
    else history.stop();
  }
  return <div className="diagnostic-recording-bar" role="group" aria-label="Diagnostic recording">
    <span role="status">
      {status === 'recording' ? 'Recording diagnostics' : status === 'paused' ? 'Diagnostics paused' : 'Recording stopped'}
    </span>
    <span className="muted">{recordingTime(frames.at(-1)?.offsetMs ?? 0)}</span>
    <button type="button" className="button" disabled={blocked} ref={review}
      onClick={(event) => onReview(event.currentTarget)}>Review</button>
    {status === 'recording' && <button type="button" className="button" onClick={() => change('pause')}
      aria-label="Pause recording"><Pause size={13} aria-hidden /> Pause</button>}
    {status !== 'stopped'
      ? <button type="button" className="button" onClick={() => change('stop')}
          aria-label="Stop recording"><Square size={12} aria-hidden /> Stop</button>
      : <button type="button" className="button" onClick={() => history.clear()}
          aria-label="Clear recording">Clear</button>}
  </div>;
}
