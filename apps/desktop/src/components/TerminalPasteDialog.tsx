import { useLayoutEffect, useRef } from 'react';
import { createPortal } from 'react-dom';
import { TriangleAlert } from 'lucide-react';
import type { PasteReview } from '../lib/terminalPaste';

export interface PendingTerminalPaste {
  key: number;
  title: string;
  review: PasteReview;
  current: () => boolean;
}

/** Native modal inertness keeps xterm, panel shortcuts and the rest of the
 * workbench out of the decision. The safe default is always Cancel. */
export function TerminalPasteDialog({ pending, answer }: {
  pending: PendingTerminalPaste;
  answer: (request: PendingTerminalPaste, send: boolean) => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const { review } = pending;
  const dismiss = () => answer(pending, false);
  useLayoutEffect(() => {
    const node = dialog.current!;
    if (node.showModal) node.showModal();
    else node.setAttribute('open', '');
    cancel.current?.focus({ preventScroll: true });
    return () => { node.close?.(); };
  }, []);

  return createPortal(
    <dialog ref={dialog} className="panel confirm-dialog delete-dialog terminal-paste-dialog"
      role="alertdialog" aria-modal="true" aria-labelledby="terminal-paste-title"
      aria-describedby="terminal-paste-warning terminal-paste-info"
      onCancel={(event) => { event.preventDefault(); dismiss(); }}
      onMouseDown={(event) => {
        if (event.target !== event.currentTarget) return;
        const box = event.currentTarget.getBoundingClientRect();
        if (event.clientX < box.left || event.clientX > box.right ||
            event.clientY < box.top || event.clientY > box.bottom) dismiss();
      }}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
        if (event.key === 'Escape') {
          event.preventDefault();
          dismiss();
        } else if (event.key === 'Tab') {
          const items = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('pre,button'));
          const index = items.findIndex((node) => node === document.activeElement);
          event.preventDefault();
          items[(index + (event.shiftKey ? -1 : 1) + items.length) % items.length]?.focus();
        } else if ((event.key === 'Enter' || event.key === ' ') &&
            (event.repeat || event.metaKey || event.ctrlKey || event.altKey)) event.preventDefault();
      }}
    >
      <div className="delete-dialog-heading">
        <span className="delete-dialog-icon"><TriangleAlert size={16} aria-hidden="true" /></span>
        <h3 id="terminal-paste-title">Review terminal paste</h3>
      </div>
      <p id="terminal-paste-warning">
        {!review.bracketed && review.breaks > 0 && 'Line breaks can run commands immediately. '}
        {!review.bracketed && review.tabs && 'Tabs may trigger shell completion. '}
        {review.hidden && 'This text contains hidden characters. '}
        {review.removedBreak && 'The final line break was removed.'}
      </p>
      <p className="terminal-paste-destination">
        <bdi>{pending.title}</bdi><span>{review.bytes.toLocaleString()} bytes</span>
      </p>
      <pre dir="ltr" tabIndex={0} aria-label="Clipboard text for review">{review.preview}</pre>
      <p id="terminal-paste-info" className="delete-dialog-footnote">
        {review.breaks > 0 && '↵ marks a line break. '}
        {review.tabs && '⇥ marks a tab. '}
        {review.hidden && 'Hidden characters are shown as Unicode codes in brackets.'}
      </p>
      <div className="confirm-actions">
        <button ref={cancel} type="button" className="button" onClick={dismiss}>Cancel</button>
        <button type="button" className="button button-danger"
          onClick={() => answer(pending, true)}>Paste into terminal</button>
      </div>
    </dialog>,
    document.body,
  );
}
