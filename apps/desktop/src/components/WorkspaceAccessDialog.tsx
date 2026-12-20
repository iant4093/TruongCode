import { useLayoutEffect, useRef, useState } from 'react';
import { Check, ShieldAlert } from 'lucide-react';
import { workspaceAccessLabel, type WorkspaceAccessTarget } from '../lib/workspaceAccess';
import { getContextMenuRequest } from './ContextMenu';
import { useDialogKeyboard } from '../lib/dialogKeyboard';

export function WorkspaceAccessDialog({ target, onCancel, onApply }: {
  target: WorkspaceAccessTarget;
  onCancel: () => void;
  onApply: (choice: boolean | null, confirmed: boolean) => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const [review, setReview] = useState<{ choice: boolean | null } | null>(null);
  useDialogKeyboard(panel, { blocked: () => getContextMenuRequest() !== null, onCancel });
  // Neither the palette's Enter nor the selection click can confirm access.
  useLayoutEffect(() => { cancel.current?.focus(); }, [review]);

  const choices = [null, false, true];
  return <div className="modal-backdrop" onMouseDown={(event) => {
    if (event.target === event.currentTarget) onCancel();
  }}>
    <div className="panel confirm-dialog workspace-access-dialog" ref={panel}
      role={review ? 'alertdialog' : 'dialog'} aria-modal="true" tabIndex={-1}
      aria-labelledby="workspace-access-title" aria-describedby="workspace-access-path workspace-access-terms"
      onKeyDown={(event) => {
        if ((event.key === 'Enter' || event.key === ' ') &&
            (event.repeat || event.nativeEvent.isComposing || event.keyCode === 229)) event.preventDefault();
      }}>
      <h3 id="workspace-access-title">{review ? 'Allow automatic approvals?' : 'Workspace auto-accept'}</h3>
      <p className="mono" id="workspace-access-path"><bdi dir="ltr">{target.workspace}</bdi></p>
      {review ? <>
        <div className="workspace-access-warning">
          <ShieldAlert size={16} aria-hidden="true" />
          <strong>{review.choice === null ? 'The global default is Accept all.' : 'Set this workspace to Accept all.'}</strong>
        </div>
        <p id="workspace-access-terms">
          Chats without a chosen mode, including background chats and their agents, can edit files,
          run shell commands and make network requests without asking. Deny rules, one-time
          approvals and existing chat choices still apply.
        </p>
        <p>{review.choice === null
          ? 'This removes the temporary choice. Future global changes will apply here.'
          : 'This choice ends when you leave this workspace or close the app. Change it from the access menu.'}</p>
      </> : <>
        <p id="workspace-access-terms">
          Choose a default for chats in this workspace while it stays open.
          A chat’s own access mode takes priority. Deny rules and one-time approvals still apply.
        </p>
        <div className="workspace-access-options">
          {choices.map((choice) => {
            const current = target.current === choice;
            return <button key={String(choice)} type="button" className="button" aria-pressed={current}
              disabled={current} onClick={() => {
                if (choice ?? target.global) setReview({ choice });
                else onApply(choice, false);
              }}>
              {workspaceAccessLabel(choice, target.global)}
              {current ? <Check size={15} aria-hidden="true" /> : (choice ?? target.global) ? '…' : null}
            </button>;
          })}
        </div>
      </>}
      <div className="confirm-actions">
        <button type="button" className="button" ref={cancel} onClick={onCancel}>Cancel</button>
        {review && <button type="button" className="button button-primary"
          onClick={() => onApply(review.choice, true)}>
          {review.choice === null ? 'Use global Accept all' : 'Enable for this workspace'}
        </button>}
      </div>
    </div>
  </div>;
}
