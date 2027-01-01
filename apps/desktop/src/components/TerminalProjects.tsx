import { useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import type { TerminalProjectChoice } from '../lib/terminalProjects';

/** This review must never contain an unverified shell title, path or output. */
export function TerminalProjects({ count, retry, close, unconfirmed }: {
  count: number;
  unconfirmed?: boolean;
  retry: () => void;
  close: () => void;
}) {
  const [confirming, setConfirming] = useState(false);
  const cancel = useRef<HTMLButtonElement>(null);
  const review = useRef<HTMLButtonElement>(null);
  const changed = useRef(false);
  const confirm = (next: boolean) => {
    changed.current = true;
    setConfirming(next);
  };
  useLayoutEffect(() => {
    if (changed.current) (confirming ? cancel : review).current?.focus({ preventScroll: true });
    changed.current = false;
  }, [confirming]);
  const terminals = count === 1 ? 'terminal' : 'terminals';
  return <div className="terminal-projects" role="group" aria-label="Unavailable terminals"
    onKeyDown={event => {
      const composing = event.nativeEvent.isComposing || event.keyCode === 229;
      if ((composing || event.repeat) && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
      if (composing) return;
      if (confirming && event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        confirm(false);
      }
    }}>
    {confirming ? <>
      <span>Close {count} unseen {terminals}? Running work may be lost.</span>
      <button type="button" className="button" ref={cancel} onClick={() => confirm(false)}>Cancel</button>
      <button type="button" className="button button-danger" onClick={close}>Close {count} {terminals}</button>
    </> : <>
      <span role="status">{unconfirmed
        ? 'Close unconfirmed. Retry checks which terminals are still running.'
        : 'Could not verify ' + count + ' ' + terminals + ' for this project.'}</span>
      <button type="button" className="button" onClick={retry}>Retry</button>
      <button type="button" className="button" ref={review} onClick={() => confirm(true)}>Close unavailable…</button>
    </>}
  </div>;
}

/** The panel owns the IDs and rechecks the captured project list on commit.
 * The native dialog isolates both shell input and workbench shortcuts. */
export function OtherTerminalProjects({ rows, dismiss, close }: {
  rows: TerminalProjectChoice[];
  dismiss: () => void;
  close: (slots: number[]) => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [selected, select] = useState<number[]>([]);
  const [confirming, confirm] = useState(false);
  const back = useRef<HTMLButtonElement>(null);
  const review = useRef<HTMLButtonElement>(null);
  const returning = useRef(false);
  const count = selected.length;
  const description = count + (count === 1 ? ' terminal' : ' terminals');
  const cancel = () => {
    if (!confirming) return dismiss();
    returning.current = true;
    confirm(false);
  };
  useLayoutEffect(() => {
    const node = dialog.current!;
    if (node.showModal) node.showModal();
    else node.setAttribute('open', '');
    return () => node.close?.();
  }, []);
  useLayoutEffect(() => {
    const target = confirming ? back.current : returning.current ? review.current :
      dialog.current?.querySelector<HTMLElement>('input:enabled, button:enabled');
    target?.focus({ preventScroll: true });
    returning.current = false;
  }, [confirming]);
  return createPortal(
    <dialog ref={dialog} className="panel confirm-dialog terminal-project-dialog"
      role={confirming ? 'alertdialog' : 'dialog'} aria-modal="true"
      aria-labelledby="terminal-project-title" aria-describedby="terminal-project-info"
      onCancel={event => { event.preventDefault(); cancel(); }}
      onMouseDown={event => {
        if (event.target !== event.currentTarget) return;
        const rect = event.currentTarget.getBoundingClientRect();
        if (event.clientX < rect.left || event.clientX > rect.right ||
            event.clientY < rect.top || event.clientY > rect.bottom) dismiss();
      }}
      onKeyDown={event => {
        event.stopPropagation();
        const composing = event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229;
        if ((event.key === 'Enter' || event.key === ' ') &&
            (composing || event.repeat || event.metaKey || event.ctrlKey || event.altKey)) event.preventDefault();
        if (composing) return;
        if (event.key === 'Escape') {
          event.preventDefault();
          if (!event.repeat) cancel();
        } else if (event.key === 'Tab') {
          event.preventDefault();
          const items = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('[tabindex="0"], input:enabled, button:enabled'));
          const index = items.indexOf(document.activeElement as HTMLElement);
          items[(index + (event.shiftKey ? -1 : 1) + items.length) % items.length]?.focus();
        }
      }}>
      <h3 id="terminal-project-title">{confirming ? 'Close ' + description + '?' : 'Terminals in other projects'}</h3>
      <p id="terminal-project-info">{confirming ?
        'Closing these terminals stops their running work and clears their scrollback. This cannot be undone.' :
        'Select the terminals to close. Numbers follow the live tab order in each project.'}</p>
      <div className="terminal-project-list" role="group" key={confirming ? 'review' : 'select'}
        aria-label={confirming ? 'Selected terminals' : 'Project terminals'}
        tabIndex={confirming || rows.some(row => row.ambiguous) ? 0 : undefined}>
        {rows.map(({ label, slots, ambiguous }) => {
          const positions = slots.flatMap((slot, i) => selected.includes(slot) ? [i + 1] : []);
          if (confirming && !positions.length) return null;
          return <fieldset key={slots[0]} className="terminal-project-group" disabled={ambiguous}>
            <legend><bdi>{label || 'Unnamed project'}</bdi></legend>
            {confirming ? <span>{positions.length === 1 ? 'Tab ' : 'Tabs '}{positions.join(', ')}</span> :
              ambiguous ? <span>{slots.length} {slots.length === 1 ? 'terminal' : 'terminals'} ·
                Give each project a distinct name in Settings to identify its terminals.</span> :
              slots.map((slot, index) => <label key={slot}>
                <input type="checkbox" checked={selected.includes(slot)} onChange={event => {
                  const checked = event.currentTarget.checked;
                  select(current => checked ? [...current, slot] : current.filter(item => item !== slot));
                }} />
                Tab {index + 1}
              </label>)}
          </fieldset>;
        })}
      </div>
      <div className="confirm-actions">
        {confirming ? <>
          <button type="button" key="back" className="button" ref={back} onClick={cancel}>Back</button>
          <button type="button" key="close" className="button button-danger"
            onClick={() => close(selected)}>Close {description}</button>
        </> : <>
          <button type="button" key="cancel" className="button" onClick={dismiss}>Cancel</button>
          <button type="button" key="review" className="button button-primary" disabled={!count}
            ref={review} onClick={() => confirm(true)}>Review{count ? ' (' + count + ')' : ''}</button>
        </>}
      </div>
    </dialog>, document.body);
}
