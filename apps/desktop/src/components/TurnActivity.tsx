import { memo, useEffect, useRef, useState } from 'react';
import { screenReaderActive } from '../contract';
import type { ScreenReaderPref } from '../lib/preferences';
import type { TurnStatus } from '../lib/ledger';

// A live region works without detecting a screen reader. The OS hint is
// only for protecting printable-key navigation outside the focused input.
export function useReadingKeys(mode: ScreenReaderPref): boolean {
  const [reported, setReported] = useState(false);
  useEffect(() => {
    if (mode !== 'auto') return;
    let serial = 0;
    const refresh = () => {
      const request = ++serial;
      if (document.hidden) return;
      void screenReaderActive().then((enabled) => {
        if (request === serial) setReported(enabled === true);
      }).catch(() => {
        // A missed refresh must not redirect a known reader's keystrokes.
      });
    };
    refresh();
    window.addEventListener('focus', refresh);
    document.addEventListener('visibilitychange', refresh);
    return () => {
      serial++;
      window.removeEventListener('focus', refresh);
      document.removeEventListener('visibilitychange', refresh);
    };
  }, [mode]);
  return mode === 'on' || (mode === 'auto' && reported);
}

type Activity = {
  owner: string | null;
  running: boolean;
  stopping: boolean;
  retry: boolean;
  status: string;
  result?: TurnStatus;
};

// No tool names, retry text, reasoning, paths or user input in live speech.
function phrase({ status, stopping, retry }: Activity): string {
  if (stopping) return 'Stopping';
  if (retry) return 'Retrying';
  switch (status) {
    case 'Thinking…': return 'Thinking';
    case 'Responding…': return 'Responding';
    case 'Running read…': return 'Reading a file';
    case 'Running edit…': case 'Running write…': case 'Running apply_patch…': return 'Editing files';
    case 'Running grep…': case 'Running glob…': return 'Searching files';
    case 'Running bash…': return 'Running a command';
    default: return status.startsWith('Running ') ? 'Using a tool' : 'Working';
  }
}

function finished(status: TurnStatus | undefined): string {
  switch (status) {
    case 'cancelled': return 'Stopped';
    case 'max_steps': return 'Step limit reached';
    case 'error': return 'Turn failed';
    case 'completed': return 'Response complete';
    default: return '';
  }
}

const MIN_GAP = 1800;

// Keep one stable live node. Neither re-rendering nor another token
// restarts a timer. Only the foreground chat can produce a completion.
export const TurnActivity = memo(function TurnActivity(props: Activity) {
  const [focused, setFocused] = useState(() => !document.hidden && document.hasFocus());
  const [announcement, setAnnouncement] = useState<{ owner: string; label: string } | null>(null);
  const last = useRef({ owner: null as string | null, running: false, at: 0, label: '' });
  const owner = focused ? props.owner : null;
  const { running, stopping } = props;
  const label = running ? phrase(props) : finished(props.result);
  useEffect(() => {
    const focus = () => setFocused(!document.hidden);
    const blur = () => setFocused(false);
    const visibility = () => setFocused(!document.hidden && document.hasFocus());
    window.addEventListener('focus', focus);
    window.addEventListener('blur', blur);
    document.addEventListener('visibilitychange', visibility);
    return () => {
      window.removeEventListener('focus', focus);
      window.removeEventListener('blur', blur);
      document.removeEventListener('visibilitychange', visibility);
    };
  }, []);
  useEffect(() => {
    if (!owner || last.current.owner !== owner) {
      last.current = { owner, running: false, at: 0, label: '' };
      setAnnouncement(null);
    }
    if (!owner) return;
    const prior = last.current;
    if (!running && !prior.running) return;
    prior.running = running;
    if (label === prior.label) return;
    const say = () => {
      if (document.hidden || !document.hasFocus() || last.current !== prior) return;
      prior.at = Date.now();
      prior.label = label;
      setAnnouncement({ owner, label });
    };
    if (!running || stopping) {
      say();
      return;
    }
    const delay = prior.label === '' ? 200 : Math.max(0, MIN_GAP - (Date.now() - prior.at));
    if (!delay) {
      say();
      return;
    }
    const timer = window.setTimeout(say, delay);
    return () => window.clearTimeout(timer);
  }, [owner, label, running, stopping]);
  return (
    <span className="sr-only" role="status" aria-live="polite" aria-atomic="true">
      {owner && announcement?.owner === owner ? announcement.label : ''}
    </span>
  );
});
