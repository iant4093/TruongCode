import { useLayoutEffect, useRef, useState } from 'react';
import { FileDown, FolderOpen } from 'lucide-react';
import { openDiagnosticReplay, saveDiagnosticReplay } from '../contract';
import type { DiagnosticFrame, DiagnosticHistory } from '../lib/diagnosticHistory';
import { recordingTime } from './RecordingIndicator';

type Local = ReturnType<DiagnosticHistory['snapshot']>;
type Operation = 'open' | 'save';
type Visit = {
  history: DiagnosticHistory;
  local: Local;
  pending?: Operation;
  opened?: readonly DiagnosticFrame[];
  notice?: string;
  failed?: boolean;
};

/** File playback is a temporary view. The original history (including its
 * local-only retry notices) never receives imported samples or playback events. */
export function useReplayFiles(history: DiagnosticHistory, local: Local, desktop: boolean) {
  const allowed = desktop && (local.status === 'empty' || local.status === 'stopped');
  const [visit, setVisit] = useState<Visit | null>(null);
  const current = allowed && visit?.history === history && visit.local === local ? visit : null;
  const owner = useRef<object | null>(null);
  const inFlight = useRef(false);
  const focus = useRef<'open' | 'save' | 'frame' | null>(null);
  const open = useRef<HTMLButtonElement>(null);
  const save = useRef<HTMLButtonElement>(null);
  const dismiss = useRef<HTMLButtonElement>(null);
  const opened = current?.opened;
  const picking = !!current?.pending;

  useLayoutEffect(() => {
    if (!allowed) return;
    // A start and clear can both happen before React paints, leaving the
    // same empty snapshot. Invalidate the visit on every publication.
    const invalidate = () => {
      owner.current = {};
      inFlight.current = false;
      focus.current = null;
      setVisit(null);
    };
    invalidate();
    const unsubscribe = history.subscribe(invalidate);
    return () => {
      unsubscribe();
      owner.current = null;
      inFlight.current = false;
      focus.current = null;
    };
  }, [history, allowed]);

  useLayoutEffect(() => {
    const next = focus.current;
    if (!next || picking) return;
    focus.current = null;
    if (next === 'frame') {
      const slider = dismiss.current?.closest('.diagnostic-replay')?.querySelector<HTMLInputElement>('input[type="range"]');
      (slider ?? dismiss.current)?.focus();
    } else (next === 'save' ? save : open).current?.focus();
  }, [current, picking]);

  if (!allowed) return { picking: false, opened: undefined, controls: null };

  const last = local.frames.at(-1);
  const canSave = local.status === 'stopped' && !!last && local.reason !== 'invalid';

  async function pick(operation: Operation) {
    const ticket = owner.current;
    if (!ticket || opened || inFlight.current || history.snapshot() !== local ||
        (operation === 'save' && !canSave)) return;
    inFlight.current = true;
    setVisit({ history, local, pending: operation });
    const result: Visit = { history, local };
    try {
      if (operation === 'open') {
        const frames = await openDiagnosticReplay();
        if (frames) result.opened = frames;
      } else if (await saveDiagnosticReplay(local.frames)) {
        result.notice = 'Replay saved.';
      }
    } catch {
      result.failed = true;
      result.notice = operation === 'open'
        ? 'Choose a valid TruongCode v1 .tcreplay file up to 128 KB.'
        : 'Choose a new .tcreplay file in a writable folder. Existing files are kept.';
    }
    if (ticket !== owner.current || local !== history.snapshot()) return;
    inFlight.current = false;
    focus.current = result.opened ? 'frame' : operation;
    setVisit(result);
  }

  const controls = opened ? (
    <button ref={dismiss} type="button" className="button" onClick={() => {
      focus.current = 'open';
      setVisit(null);
    }}>Close file</button>
  ) : <>
    <button ref={open} className="button" type="button" disabled={picking}
      onClick={() => void pick('open')}><FolderOpen size={14} aria-hidden /> Open replay…</button>
    {canSave && <button ref={save} className="button" type="button" disabled={picking}
      aria-describedby="replay-export" onClick={() => void pick('save')}>
      <FileDown size={14} aria-hidden /> Save replay…
    </button>}
    {canSave && last && <span className="muted replay-detail" id="replay-export">
      Saves {local.frames.length} {local.frames.length === 1 ? 'snapshot' : 'snapshots'} with elapsed times
      ({recordingTime(last.offsetMs)}). Retry notices stay in memory.
    </span>}
    {(current?.notice || picking) && <span className="replay-detail" role={current?.failed ? 'alert' : 'status'}>
      {current?.notice ?? (current?.pending === 'save' ? 'Saving…' : 'Opening…')}
    </span>}
  </>;
  return { opened, controls, picking };
}
