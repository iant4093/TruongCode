import { useEffect, useRef } from 'react';
import { Zap } from 'lucide-react';
import type { FastTarget } from '../contract';
import { getContextMenuRequest } from './ContextMenu';
import { useDialogKeyboard } from '../lib/dialogKeyboard';

export function FastModeDialog({ target, onCancel, onConfirm }: {
  target: FastTarget;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  useDialogKeyboard(panel, { blocked: () => getContextMenuRequest() !== null, onCancel });
  // Enter from the palette must never accept a higher price.
  useEffect(() => { cancel.current?.focus(); }, []);

  return <div className="modal-backdrop" onMouseDown={(event) => {
    if (event.target === event.currentTarget) onCancel();
  }}>
    <div className="panel confirm-dialog fast-confirm" ref={panel} role="alertdialog" aria-modal="true"
      aria-labelledby="fast-heading" aria-describedby="fast-cost fast-target fast-terms" tabIndex={-1}>
      <h3 id="fast-heading">Use Fast mode for one turn?</h3>
      <p id="fast-cost"><Zap size={16} aria-hidden="true" />
        <strong>Estimated cost is 2× the standard rate.</strong>
      </p>
      <p id="fast-target" className="mono">
        {target.provider} / {target.modelId} · {target.agent !== target.mode && target.agent + ' · '}{target.mode} mode
      </p>
      <p id="fast-terms">Only your next direct message and its tool steps use priority processing.
        Actual pricing depends on the provider. Commands, queued messages and later turns use standard speed.</p>
      <div className="confirm-actions">
        <button ref={cancel} type="button" className="button" onClick={onCancel}>Cancel</button>
        <button type="button" className="button button-primary" onClick={onConfirm}>Use Fast once</button>
      </div>
    </div>
  </div>;
}
