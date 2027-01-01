import { useLayoutEffect, useRef, useState } from 'react';
import { getFormatterStatus, type FormatterStatus } from '../contract';

type Check = FormatterStatus | 'checking' | 'failed';

function summary(check: Check): string {
  if (check === 'checking') return 'Checking for formatter programs…';
  if (check === 'failed') return 'Could not check formatters. Try again.';
  const shown = check.entries.length;
  const found = check.entries.filter((entry) => entry.found).length;
  const scope = shown < check.total ? ' Showing the first ' + shown + ' of ' + check.total + ' rules.' : '';
  return 'Found ' + found + ' of ' + shown + ' programs.' + scope;
}

// Recreated when the workspace, active rule count or saved preference changes.
// A lookup is a snapshot, never permission to run the program.
export function FormatterStatusPanel({ workspace, count }: { workspace: string; count: number }) {
  const [check, setCheck] = useState<Check>('checking');
  const ticket = useRef(0);
  const pending = useRef(false);
  const reset = () => {
    ticket.current += 1;
    pending.current = false;
  };
  useLayoutEffect(() => reset, []);

  async function inspect() {
    if (pending.current) return;
    const request = ++ticket.current;
    pending.current = true;
    setCheck('checking');
    try {
      const result = await getFormatterStatus(workspace);
      if (ticket.current === request) setCheck(result.total === count ? result : 'failed');
    } catch {
      if (ticket.current === request) setCheck('failed');
    } finally {
      if (ticket.current === request) pending.current = false;
    }
  }

  return (
    <details className="settings-formatters" onToggle={(event) => {
      if (event.currentTarget.open) {
        void inspect();
      } else {
        reset();
        setCheck('checking');
      }
    }}>
      <summary>Check formatters for this project ({count})</summary>
      <p className="muted">Looks for programs outside this workspace without running them. Shell permissions still apply.</p>
      <div className="formatter-status-line">
        <span role="status">{summary(check)}</span>
        <button type="button" className="button button-quiet" aria-disabled={check === 'checking'}
          onClick={() => { void inspect(); }}>
          Check again
        </button>
      </div>
      {typeof check === 'object' && (
        <ul aria-label="Formatter programs">
          {check.entries.map(({ name, found, extensions, extension_count }) => (
            <li key={name}>
              <bdi>{name}</bdi>
              <span>{found ? 'Found' : 'Not found'}</span>
              <span className="muted">
                {extensions.map((extension) => '.' + extension).join(', ')}
                {extension_count > extensions.length && ' and ' + (extension_count - extensions.length) + ' more'}
              </span>
            </li>
          ))}
        </ul>
      )}
    </details>
  );
}
