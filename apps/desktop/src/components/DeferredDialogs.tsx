import { useLayoutEffect, useRef, type ComponentType } from 'react';
import { panel } from '../lib/deferredPanel';
import { useLocalFeature } from '../lib/localFeature';
import { getContextMenuRequest } from './ContextMenu';

const dialogs = panel(
  () => import('./WorkspaceDialogs'),
  '__packaged_panel__/WorkspaceDialogs',
  'WorkspaceDialogs',
);

// Warm only packaged code on hover or focus. Native requests still
// require the original user action and the workbench's ownership checks.
export const prepareWorkspaceDialogs = dialogs.preload;

type Dialogs = typeof import('./WorkspaceDialogs').WorkspaceDialogs;
type Close = { onClose: () => void };

function DialogStatus({ name, failed, retry, onClose }: Close & {
  name: string;
  failed: boolean;
  retry: () => void;
}) {
  const cancel = useRef<HTMLButtonElement>(null);
  const retryButton = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    function handle(event: KeyboardEvent) {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
          getContextMenuRequest()) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) onClose();
      } else if (event.key === 'Tab') {
        // WebKit can skip buttons in the default tab order. These are the
        // only controls until the requested dialog has loaded.
        event.preventDefault();
        event.stopPropagation();
        const next = document.activeElement === cancel.current ? retryButton.current : cancel.current;
        (next ?? cancel.current)?.focus({ preventScroll: true });
      }
    }
    window.addEventListener('keydown', handle, true);
    return () => window.removeEventListener('keydown', handle, true);
  }, [onClose]);
  useLayoutEffect(() => { cancel.current?.focus({ preventScroll: true }); }, [failed]);
  return <div className="modal-backdrop" onMouseDown={(event) => {
    if (event.target === event.currentTarget) onClose();
  }}>
    <div className="panel confirm-dialog" role="dialog" aria-modal="true"
      aria-label={name} data-dialog-status={failed ? 'failed' : 'loading'}>
      <h3>{name}</h3>
      {failed
        ? <p role="alert">Could not load this dialog.</p>
        : <p role="status">Opening…</p>}
      <div className="confirm-actions">
        <button type="button" className="button" ref={cancel} onClick={onClose}>Cancel</button>
        {failed && <button type="button" className="button" ref={retryButton} onClick={retry}>Retry</button>}
      </div>
    </div>
  </div>;
}

// App controls the lifetime of each dialog and keeps the workbench inert.
// Share only the code. A delayed import always uses the current mount's props.
function deferred<Props extends Close>(name: string, pick: (tools: Dialogs) => ComponentType<Props>) {
  return function DeferredDialog(props: Props) {
    const { Component: tools, ...loading } = useLocalFeature(dialogs);
    if (!tools) return <DialogStatus name={name} onClose={props.onClose} {...loading} />;
    const Dialog = pick(tools);
    return <Dialog {...props} />;
  };
}

export const DiagnosticsDialog = deferred('Diagnostics', (tools) => tools.DiagnosticsDialog);
export const SessionJobsDialog = deferred('Background jobs', (tools) => tools.SessionJobsDialog);
export const WorkerActivityDialog = deferred('Active workers', (tools) => tools.WorkerActivityDialog);
