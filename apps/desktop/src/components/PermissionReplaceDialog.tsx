import { useLayoutEffect, useRef } from 'react';
import type { PermissionEffect } from '../contract';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { permissionEffectLabel, permissionLabel } from '../lib/settings';
import { getContextMenuRequest } from './ContextMenu';

export interface PermissionReplacement {
  action: string;
  effect: PermissionEffect;
  revision: string;
  count: number;
  effects: string;
}

export function PermissionReplaceDialog({ review, onCancel, onConfirm }: {
  review: PermissionReplacement;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const answered = useRef(false);
  const label = permissionEffectLabel(review.effect);

  function respond(save: boolean) {
    if (answered.current || getContextMenuRequest()) return;
    answered.current = true;
    if (save) onConfirm();
    else onCancel();
  }
  useDialogKeyboard(panel, { blocked: () => getContextMenuRequest() !== null, onCancel: () => respond(false) });
  useLayoutEffect(() => { cancel.current?.focus(); }, []);

  return (
    <div className="modal-backdrop" onMouseDown={(event) => {
      if (event.target === event.currentTarget) respond(false);
    }}>
      <div ref={panel} className="panel confirm-dialog permission-replace" role="alertdialog"
        aria-modal="true" aria-labelledby="replace-permission-title"
        aria-describedby="replace-permission-counts replace-permission-effect" tabIndex={-1}
        onKeyDown={(event) => {
          event.stopPropagation();
          if ((event.repeat || event.nativeEvent.isComposing) && (event.key === 'Enter' || event.key === ' ')) {
            event.preventDefault();
          }
        }}>
        <h3 id="replace-permission-title">Use {label} for {permissionLabel(review.action)} across all projects?</h3>
        <p id="replace-permission-counts">
          {review.count === 0
            ? 'This replaces an empty pattern table with one global rule.'
            : <>This removes all {review.count} pattern {review.count === 1 ? 'rule' : 'rules'} for this action
              and sets one global rule. <strong>{review.effects}</strong></>}
        </p>
        <p id="replace-permission-effect">
          {review.effect === 'allow'
            ? 'Allow can run this action without asking. Project restrictions still apply.'
            : review.effect === 'deny' ? 'Deny blocks this action in every project.'
            : 'Ask requests approval by default. Saved approvals and chat access modes still apply.'}
        </p>
        <div className="confirm-actions">
          <button type="button" tabIndex={0} ref={cancel} className="button" onClick={() => respond(false)}>
            Cancel
          </button>
          <button type="button" tabIndex={0} className="button button-danger"
            onClick={(event) => { if (event.detail < 2) respond(true); }}>
            Replace with {label}
          </button>
        </div>
      </div>
    </div>
  );
}
