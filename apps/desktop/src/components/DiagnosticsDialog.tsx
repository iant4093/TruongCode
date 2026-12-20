import { useEffect, useRef, useState } from 'react';
import { Activity, Copy, FileDown, FolderOpen, RefreshCw, X } from 'lucide-react';
import { openDiagnosticsCapture, saveDiagnosticsCapture } from '../contract';
import { copyToClipboard } from '../lib/clipboard';
import { captureJson, type DiagnosticAction, type DiagnosticCapture } from '../lib/diagnostics';
import { getContextMenuRequest } from './ContextMenu';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { Badge } from './ui';

interface Props {
  action: DiagnosticAction;
  capture: DiagnosticCapture;
  onRefresh: () => DiagnosticCapture;
  onClose: () => void;
}

type Operation = 'open' | 'save' | 'copy';
const errors = {
  open: 'Could not open this capture. Choose a valid TruongCode v1 .tcdiag file up to 4 KB.',
  save: 'Could not save. Choose a new .tcdiag file in a writable folder. Existing files are kept.',
  copy: 'Could not copy to the clipboard. Try again or save a file.',
};
const pendingText = { open: 'Opening…', save: 'Saving…', copy: 'Copying…' };

function Summary({ data }: { data: DiagnosticCapture }) {
  const count = (n: number) => n === 65535 ? '65535+' : String(n);
  const platforms = { mac: 'macOS', windows: 'Windows', other: 'Other' };
  const activities = { running: 'Running', idle: 'Idle', cancelling: 'Stopping' };
  const capabilities = [
    data.thinking && 'Thinking', data.caching && 'Caching', data.fast && 'Fast mode',
  ].filter(Boolean).join(', ');
  return <dl className="diagnostics-summary">
    <dt>App version</dt><dd>{data.version === 'unavailable' ? 'Unavailable' : data.version}</dd>
    <dt>Platform</dt><dd>{platforms[data.platform]} · {data.runtime === 'desktop' ? 'Desktop' : 'Preview'}</dd>
    <dt>Layout</dt><dd>{data.layout === 'compact' ? 'Compact' : 'Regular'}</dd>
    <dt>Activity</dt><dd>{activities[data.activity]} · {count(data.running)} running</dd>
    <dt>Startup warnings</dt><dd>{count(data.warnings)}</dd>
    <dt>Loaded models</dt><dd>{count(data.models)}</dd>
    <dt>Model capabilities</dt><dd>{capabilities || 'None reported'}</dd>
    <dt>Custom agents</dt><dd>{count(data.agents)}</dd>
    <dt>Language server</dt><dd>{count(data.lsp_errors)} errors · {count(data.lsp_warnings)} warnings</dd>
  </dl>;
}

/** Local snapshots stay still while the user reviews them. Copy and Save
 * always use exactly the displayed capture, including after opening a file. */
export function DiagnosticsDialog({ action, capture, onRefresh, onClose }: Props) {
  const panel = useRef<HTMLDivElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const active = useRef(false);
  const inFlight = useRef(false);
  const [shown, setShown] = useState({ data: capture, fromFile: false });
  const [pending, setPending] = useState<Operation | null>(null);
  const [notice, setNotice] = useState<{ error: boolean; text: string } | null>(null);
  const files = capture.runtime === 'desktop';
  useDialogKeyboard(panel, { blocked: () => getContextMenuRequest() !== null, onCancel: onClose });

  async function perform(kind: Operation) {
    if (!active.current || inFlight.current || (!files && kind !== 'copy')) return;
    inFlight.current = true;
    setNotice(null);
    setPending(kind);
    try {
      let text: string;
      if (kind === 'open') {
        const data = await openDiagnosticsCapture();
        if (active.current && data) setShown({ data, fromFile: true });
        text = data ? 'Opened a saved capture.' : 'Open canceled.';
      } else if (kind === 'save') {
        const saved = await saveDiagnosticsCapture(shown.data);
        text = saved ? 'Saved diagnostics.' : 'Save canceled.';
      } else {
        if (!await copyToClipboard(captureJson(shown.data))) throw new Error();
        text = 'Copied diagnostics as JSON.';
      }
      if (active.current) setNotice({ error: false, text });
    } catch {
      if (active.current) setNotice({ error: true, text: errors[kind] });
    } finally {
      inFlight.current = false;
      if (active.current) setPending(null);
    }
  }

  useEffect(() => {
    active.current = true;
    close.current?.focus();
    // Only the explicit palette commands request a picker on entry. Defer
    // until the mount survives StrictMode's setup/cleanup rehearsal.
    let disposed = false;
    queueMicrotask(() => {
      if (!disposed && action !== 'inspect') void perform(action);
    });
    return () => { disposed = true; active.current = false; };
  }, []);

  return <div className="modal-backdrop" onMouseDown={(event) => {
    if (event.target === event.currentTarget) onClose();
  }}>
    <div className="panel confirm-dialog diagnostics-dialog" ref={panel} tabIndex={-1}
      role="dialog" aria-modal="true" aria-labelledby="diagnostics-title"
      aria-describedby="diagnostics-privacy">
      <header>
        <Activity size={17} aria-hidden="true" />
        <h3 id="diagnostics-title">Diagnostics</h3>
        <Badge tone="muted">{shown.fromFile ? 'Saved file' : 'This window'} · v1</Badge>
        <button ref={close} type="button" className="icon-button" aria-label="Close diagnostics"
          title="Close (Esc)" onClick={onClose}><X size={16} aria-hidden="true" /></button>
      </header>
      <p id="diagnostics-privacy">
        This snapshot excludes prompts, logs, paths, names and credentials. Nothing is uploaded.
      </p>
      <Summary data={shown.data} />
      <div className="diagnostics-notice muted" role={notice?.error ? 'alert' : 'status'}>
        {pending ? pendingText[pending] : notice?.text ?? (files
          ? 'Refresh to capture the current window again.' : 'Open and Save are available in the desktop app.')}
      </div>
      <footer>
        <button className="button button-quiet" type="button" disabled={!!pending} onClick={() => {
          setShown({ data: onRefresh(), fromFile: false });
          setNotice({ error: false, text: 'Captured the current window.' });
        }}>
          <RefreshCw size={14} aria-hidden="true" /> {shown.fromFile ? 'Show current' : 'Refresh'}
        </button>
        <button className="button" type="button" disabled={!!pending || !files} onClick={() => void perform('open')}>
          <FolderOpen size={14} aria-hidden="true" /> Open…
        </button>
        <button className="button" type="button" disabled={!!pending || !files} onClick={() => void perform('save')}>
          <FileDown size={14} aria-hidden="true" /> Save…
        </button>
        <button className="button button-primary" type="button" disabled={!!pending} onClick={() => void perform('copy')}>
          <Copy size={14} aria-hidden="true" /> Copy JSON
        </button>
      </footer>
    </div>
  </div>;
}
