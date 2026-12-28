import { useLayoutEffect, useRef } from 'react';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { guardStopKey } from '../lib/sessionStop';
import { getContextMenuRequest } from './ContextMenu';

/** Review only the choices here. Message data and destination selection stay native. */
export function SessionExportDialog({ recorded, saving, failed, onCancel, onSave }: {
  recorded: boolean;
  saving: boolean;
  failed: boolean;
  onCancel: () => void;
  onSave: (sanitize: boolean) => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  useDialogKeyboard(panel, { blocked: () => saving || !!getContextMenuRequest(), onCancel });
  // A held key from the menu must not confirm either option.
  useLayoutEffect(() => {
    (saving ? panel.current : cancel.current)?.focus({ preventScroll: true });
  }, [saving]);

  return <div className="modal-backdrop" onMouseDown={event => {
    if (!saving && event.target === event.currentTarget) onCancel();
  }}>
    <div ref={panel} className="panel confirm-dialog session-export-dialog" role="dialog" aria-modal="true"
      aria-labelledby="session-export-heading" aria-describedby="session-export-text session-export-redacted"
      tabIndex={-1} onKeyDown={event => {
        guardStopKey(event);
        // The shared trap wraps the ends. WebKit also skips buttons
        // between those ends when full keyboard access is off.
        if (event.key !== 'Tab' || event.defaultPrevented || getContextMenuRequest()) return;
        const buttons = [...event.currentTarget.querySelectorAll<HTMLButtonElement>('button:enabled')];
        const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
        const next = buttons[at + (event.shiftKey ? -1 : 1)];
        if (next) {
          event.preventDefault();
          next.focus();
        }
      }}>
      <h3 id="session-export-heading">Save OpenCode JSON</h3>
      <p id="session-export-text">{recorded
        ? 'This chat contains a recording. Only a redacted copy is available in OpenCode format.'
        : <><strong>Text only</strong> includes the saved title, IDs, dates, prompts and replies.
          It omits tool results, attachments, reasoning and rules. Chat text may contain private information.</>}
      </p>
      <p id="session-export-redacted"><strong>Redacted</strong> replaces all content with placeholders,
        uses a new title, IDs and dates, and keeps only message order, roles and part types.</p>
      {failed && <p role="alert">Could not save OpenCode JSON. Check the chat and destination.
        {!recorded && ' Recordings or sensitive text can prevent a text-only export.'}</p>}
      {saving && <p role="status">Saving OpenCode JSON…</p>}
      <div className="confirm-actions">
        <button ref={cancel} type="button" className="button" data-export-choice="cancel"
          disabled={saving} onClick={onCancel}>Cancel</button>
        <button type="button" className="button" data-export-choice="redacted" disabled={saving}
          aria-describedby="session-export-redacted" onClick={() => onSave(true)}>Save redacted…</button>
        {!recorded && <button type="button" className="button button-primary" data-export-choice="text"
          disabled={saving} aria-describedby="session-export-text" onClick={() => onSave(false)}>Save text only…</button>}
      </div>
    </div>
  </div>;
}
