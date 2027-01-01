import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { ChevronLeft, ChevronRight, ChevronsLeft, ChevronsRight, Pause, Play } from 'lucide-react';
import { useReplayFiles } from './DiagnosticReplayFiles';
import type { DiagnosticCapture } from '../lib/diagnostics';
import { MAX_RETRY_NOTICES, type DiagnosticHistory, type RecordedRetries } from '../lib/diagnosticHistory';
import { recordingTime } from './RecordingIndicator';

export { RecordingIndicator } from './RecordingIndicator';

function rows(data: DiagnosticCapture): Record<string, string> {
  const count = (n: number) => n === 65535 ? '65535+' : String(n);
  const platforms = { mac: 'macOS', windows: 'Windows', other: 'Other' };
  const activities = { running: 'Running', idle: 'Idle', cancelling: 'Stopping' };
  const capabilities = [
    data.thinking && 'Thinking', data.caching && 'Caching', data.fast && 'Fast mode',
  ].filter(Boolean).join(', ');
  return {
    'App version': data.version === 'unavailable' ? 'Unavailable' : data.version,
    Platform: platforms[data.platform] + ' · ' + (data.runtime === 'desktop' ? 'Desktop' : 'Preview'),
    Layout: data.layout === 'compact' ? 'Compact' : 'Regular',
    Activity: activities[data.activity] + ' · ' + count(data.running) + ' running',
    'Startup warnings': count(data.warnings),
    'Loaded models': count(data.models),
    'On at least one model': capabilities || 'None reported',
    'Custom agents': count(data.agents),
    'Language server': count(data.lsp_errors) + (data.lsp_errors === 1 ? ' error · ' : ' errors · ') +
      count(data.lsp_warnings) + (data.lsp_warnings === 1 ? ' warning' : ' warnings'),
  };
}

export function DiagnosticSummary({ data, previous }: { data: DiagnosticCapture; previous?: DiagnosticCapture }) {
  const prior = previous ? rows(previous) : null;
  const current = Object.entries(rows(data));
  // Keep differences in view above the fold, including in a narrow dialog.
  const changed = current.filter(([label, value]) => prior && prior[label] !== value);
  const unchanged = current.filter(([label, value]) => !prior || prior[label] === value);
  return <>
    {prior && <div className="diagnostic-comparison">
      {changed.length ? 'Previous → current' : 'No changes from the previous frame.'}
    </div>}
    <dl className="diagnostics-summary">
      {[...changed, ...unchanged].map(([label, value]) => {
        const before = prior?.[label];
        const different = before !== undefined && before !== value;
        return <Fragment key={label}>
          <dt>{label}</dt>
          <dd data-changed={different || undefined}>
            {different && <span className="diagnostic-before">
              <span className="sr-only">Previously </span>{before}
              <span aria-hidden="true"> → </span><span className="sr-only"> Now </span>
            </span>}{value}
          </dd>
        </Fragment>;
      })}
    </dl>
  </>;
}

const retryLabels = {
  network: 'Network', rateLimit: 'Rate limit', server: 'Server error', other: 'Other HTTP response',
};
const RETRIES_PER_PAGE = 5;

/** Notices are observations across the recording, independent of the
 * selected frame. A short retry may have no corresponding sample at all. */
function RetryNotices({ retries, live }: { retries: RecordedRetries; live: boolean }) {
  const [pageStart, setPageStart] = useState(0);
  const total = retries.notices.length;
  const start = pageStart < total ? pageStart : 0;
  const end = Math.min(start + RETRIES_PER_PAGE, total);
  return <section className="diagnostic-retries" aria-label="Provider retries">
    <div className="diagnostic-controls">
      <strong>Provider retries</strong>
      <span aria-live={live ? 'off' : 'polite'}>{total > RETRIES_PER_PAGE
        ? (start + 1) + '–' + end + ' of ' + total : total}</span>
    </div>
    {retries.truncated && <p>Only the latest {MAX_RETRY_NOTICES} retries are kept. Earlier notices were dropped.</p>}
    <p className="muted">Whole recording, newest first. Times exclude pauses.</p>
    <ol id="recorded-retry-list" role="list">
      {retries.notices.slice(start, end).map(({ offsetMs, category }, index) => (
        <li key={start + index}>
          <span>{(offsetMs / 1000).toFixed(3)} s</span><span>{retryLabels[category]}</span>
        </li>
      ))}
    </ol>
    {!live && total > RETRIES_PER_PAGE && <div className="diagnostic-controls">
      <button type="button" tabIndex={0} className="button" aria-controls="recorded-retry-list"
        aria-disabled={start === 0}
        onClick={() => start > 0 && setPageStart(start - RETRIES_PER_PAGE)}>Newer retries</button>
      <button type="button" tabIndex={0} className="button" aria-controls="recorded-retry-list"
        aria-disabled={end === total}
        onClick={() => end < total && setPageStart(end)}>Older retries</button>
    </div>}
  </section>;
}

interface ReplayProps {
  history: DiagnosticHistory;
  files?: boolean;
  onRecord: (resume: boolean) => void;
}

export function DiagnosticsReplay({ history, onRecord, files = false }: ReplayProps) {
  const current = useSyncExternalStore(history.subscribe, history.snapshot);
  const { opened, controls, picking } = useReplayFiles(history, current, files);
  const status = opened ? 'stopped' : current.status;
  const frames = opened ?? current.frames;
  const reason = opened ? undefined : current.reason;
  const retries = opened ? undefined : current.retries;
  const [cursor, setCursor] = useState<number | null>(null);
  const [playing, setPlaying] = useState(false);
  const panel = useRef<HTMLDivElement>(null);
  const advanceFocus = useRef(false);
  const last = frames.length - 1;
  const live = status === 'recording';
  const index = live || cursor === null ? last : Math.min(cursor, last);
  const frame = frames[index];
  const changes = useMemo(() => {
    const result: number[] = [];
    if (!live) {
      for (let i = 1; i < frames.length; i++) {
        const before = frames[i - 1].capture;
        const after = frames[i].capture;
        const keys = Object.keys(before) as (keyof DiagnosticCapture)[];
        if (keys.some((key) => before[key] !== after[key])) result.push(i);
      }
    }
    return result;
  }, [frames, live]);
  const earlier = changes.filter((i) => i < index).at(-1);
  const later = changes.find((i) => i > index);

  useLayoutEffect(() => {
    if (!advanceFocus.current) return;
    advanceFocus.current = false;
    panel.current?.querySelector<HTMLElement>('[data-replay-focus]:not([disabled])')?.focus();
  }, [status, opened]);

  useLayoutEffect(() => {
    setPlaying(false);
    setCursor(null);
  }, [opened]);

  useEffect(() => {
    if (picking) {
      setPlaying(false);
      return;
    }
    if (!playing || live || !frame || index >= last) return;
    const delay = frames[index + 1].offsetMs - frame.offsetMs;
    const timer = window.setTimeout(() => {
      setCursor(index + 1);
      if (index + 1 === last) setPlaying(false);
    }, delay);
    return () => window.clearTimeout(timer);
  }, [playing, live, frame, frames, index, last, picking]);

  function seek(value: number) {
    if (live || !Number.isFinite(value)) return;
    setPlaying(false);
    setCursor(Math.max(0, Math.min(last, Math.trunc(value))));
  }

  function togglePlayback() {
    if (live || picking || last < 1) return;
    if (!playing && index === last) setCursor(0);
    setPlaying(!playing);
  }

  function transition(action: () => void) {
    setPlaying(false);
    setCursor(null);
    advanceFocus.current = true;
    action();
  }

  const position = frame ? 'Frame ' + (index + 1) + ' of ' + frames.length + ' · ' + recordingTime(frame.offsetMs) : '';
  return <div className="diagnostic-replay" ref={panel}>
    {status === 'empty' ? <>
      <p>
        Sample this window’s status, counts and model capabilities four times per second for up to a minute.
        Recording continues when you close Diagnostics. Approvals pause it. Switching projects clears it.
      </p>
      <p>
        For the chat in focus, Replay also keeps the latest {MAX_RETRY_NOTICES} provider retry notices.
        Only elapsed times and reason categories are kept. Background chats are excluded.
      </p>
      <div className="diagnostic-controls">
        <button type="button" className="button button-primary" data-replay-focus disabled={picking}
          onClick={() => transition(() => onRecord(false))}>Start recording</button>
        {controls}
      </div>
    </> : <>
      <div className="diagnostic-controls">
        <strong role="status">
          {opened ? 'Saved replay' : live ? 'Recording' : status === 'paused' ? 'Paused' : 'Stopped'}
        </strong>
        {live && <button type="button" className="button" data-replay-focus
          onClick={() => transition(() => history.pause())}>Pause recording</button>}
        {status === 'paused' && <button type="button" className="button"
          onClick={() => transition(() => onRecord(true))}>Resume recording</button>}
        {status !== 'stopped' && <button type="button" className="button"
          onClick={() => transition(() => history.stop())}>Stop recording</button>}
        {!live && !opened && <button type="button" className="button button-quiet" disabled={picking}
          data-replay-focus={last < 1 || undefined}
          onClick={() => transition(() => history.clear())}>Clear recording</button>}
        {controls}
      </div>
      {reason === 'invalid' && <p role="alert">Recording stopped. A snapshot could not be validated.</p>}
      {reason === 'interrupted' && <p>Recording paused automatically. Resume when you’re ready.</p>}
      {reason === 'limit' && <p>Recording reached its limit.</p>}
      {frame && <>
        <div className="diagnostic-transport">
          <span>{position}</span>
          {!live && last > 0 && <>
            <button type="button" className="icon-button" disabled={earlier === undefined}
              onClick={() => earlier !== undefined && seek(earlier)} aria-label="Previous change"
              title="Previous change (Shift+Left)"><ChevronsLeft size={16} aria-hidden /></button>
            <button type="button" className="icon-button" disabled={index <= 0} onClick={() => seek(index - 1)}
              aria-label="Previous frame" title="Previous frame"><ChevronLeft size={16} aria-hidden /></button>
            <button type="button" className="icon-button" onClick={togglePlayback}
              aria-label={playing ? 'Pause replay' : 'Play replay'} title={playing ? 'Pause replay' : 'Play replay'}>
              {playing ? <Pause size={14} aria-hidden /> : <Play size={14} aria-hidden />}
            </button>
            <button type="button" className="icon-button" disabled={index >= last} onClick={() => seek(index + 1)}
              aria-label="Next frame" title="Next frame"><ChevronRight size={16} aria-hidden /></button>
            <button type="button" className="icon-button" disabled={later === undefined}
              onClick={() => later !== undefined && seek(later)} aria-label="Next change"
              title="Next change (Shift+Right)"><ChevronsRight size={16} aria-hidden /></button>
          </>}
        </div>
        {!live && last > 0 && <input type="range" aria-label="Replay frame" aria-valuetext={position}
          aria-keyshortcuts="ArrowLeft ArrowRight Shift+ArrowLeft Shift+ArrowRight Home End Space"
          data-replay-focus min={0} max={last} step={1} value={index}
          onChange={(event) => seek(event.currentTarget.valueAsNumber)}
          onKeyDown={(event) => {
            if (event.defaultPrevented || event.nativeEvent.isComposing ||
                event.altKey || event.ctrlKey || event.metaKey) return;
            if (event.shiftKey) {
              if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
              const next = event.key === 'ArrowLeft' ? earlier : later;
              if (next !== undefined) seek(next);
            } else switch (event.key) {
              case 'ArrowLeft': case 'ArrowDown': seek(index - 1); break;
              case 'ArrowRight': case 'ArrowUp': seek(index + 1); break;
              case 'Home': seek(0); break;
              case 'End': seek(last); break;
              case ' ': if (!event.repeat) togglePlayback(); break;
              default: return;
            }
            event.preventDefault();
            event.stopPropagation();
          }} />}
        {live && <span className="muted">Pause or stop to replay. Close Diagnostics to keep working.</span>}
        <DiagnosticSummary data={frame.capture} previous={frames[index - 1]?.capture} />
        {retries && <RetryNotices key={live ? 'live' : 'review'} retries={retries} live={live} />}
      </>}
    </>}
  </div>;
}
