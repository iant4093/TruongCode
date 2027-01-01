import { useEffect, useRef, useState } from 'react';
import { Activity, Copy, FileDown, FolderOpen, RefreshCw, X } from 'lucide-react';
import { openDiagnosticsCapture, saveDiagnosticsCapture } from '../contract';
import { copyToClipboard } from '../lib/clipboard';
import { captureJson, type DiagnosticAction, type DiagnosticCapture } from '../lib/diagnostics';
import type { DiagnosticHistory } from '../lib/diagnosticHistory';
import { DiagnosticSummary, DiagnosticsReplay } from './DiagnosticsReplay';
import { getContextMenuRequest } from './ContextMenu';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { Badge } from './ui';
import { SupportLog } from './SupportLog';
import { ProviderDiagnostics } from './ProviderDiagnostics';
import type { ProviderReport } from '../lib/providerDiagnostics';

interface Props {
  action: DiagnosticAction;
  capture: DiagnosticCapture;
  onRefresh: () => DiagnosticCapture;
  onClose: () => void;
  replay?: boolean;
  provider?: { owner: object; read: (owner: object) => Promise<ProviderReport> };
  recording?: { history: DiagnosticHistory; onRecord: (resume: boolean) => void };
}

type View = 'snapshot' | 'replay' | 'support' | { owner: object; report: ProviderReport | null };
type Operation = 'open' | 'save' | 'copy';
const errors = {
  open: 'Could not open this capture. Choose a valid TruongCode v1 .tcdiag file up to 4 KB.',
  save: 'Could not save. Choose a new .tcdiag file in a writable folder. Existing files are kept.',
  copy: 'Could not copy to the clipboard. Try again or save a file.',
};
const pendingText = { open: 'Opening…', save: 'Saving…', copy: 'Copying…' };

/** Local snapshots stay still while the user reviews them. Copy and Save
 * always use exactly the displayed capture, including after opening a file. */
export function DiagnosticsDialog({ action, capture, onRefresh, onClose, replay, recording, provider }: Props) {
  const files = capture.runtime === 'desktop';
  const [view, setView] = useState<View>(action === 'support' && files ? 'support'
    : recording && replay && action === 'inspect' ? 'replay' : 'snapshot');
  const support = view === 'support' && files;
  const review = view === 'replay';
  const panel = useRef<HTMLDivElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const active = useRef(false);
  const inFlight = useRef(false);
  const [shown, setShown] = useState({ data: capture, fromFile: false });
  const [pending, setPending] = useState<Operation | null>(null);
  const [notice, setNotice] = useState<{ error: boolean; text: string } | null>(null);
  const checking = typeof view === 'object' && files && !!provider;
  useDialogKeyboard(panel, { blocked: () => getContextMenuRequest() !== null, onCancel: onClose });

  async function inspectProvider() {
    if (!active.current || !files || !provider || inFlight.current ||
        (checking && view.owner === provider.owner && !view.report)) return;
    const request = { owner: provider.owner, report: null };
    setView(request);
    let report: ProviderReport;
    try {
      report = await provider.read(request.owner);
    } catch {
      report = { status: 'unavailable' };
    }
    // A new visit wins even if the same route has since been selected again.
    if (active.current) setView((prev) => prev === request ? { owner: request.owner, report } : prev);
  }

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
      if (!disposed && (action === 'open' || action === 'save')) void perform(action);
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
        <Badge tone="muted">{support ? 'Since launch' : checking ? 'Local check' : review ? 'Local replay' : (shown.fromFile ? 'Saved file' : 'This window') + ' · v1'}</Badge>
        <button ref={close} type="button" tabIndex={0} className="icon-button" aria-label="Close diagnostics"
          title="Close (Esc)" onClick={onClose}><X size={16} aria-hidden="true" /></button>
      </header>
      {(recording || files) && <div className="segmented-control" role="group" aria-label="Diagnostics view">
        <button type="button" className="button" tabIndex={0} disabled={!!pending} aria-pressed={!review && !checking && !support}
          onClick={() => setView('snapshot')}>Snapshot</button>
        {recording && <button type="button" className="button" tabIndex={0} disabled={!!pending} aria-pressed={review}
          onClick={() => setView('replay')}>Replay</button>}
        {files && provider && <button type="button" className="button" tabIndex={0} disabled={!!pending}
          aria-pressed={checking} onClick={() => !checking && void inspectProvider()}>Provider</button>}
        {files && <button type="button" className="button" tabIndex={0} disabled={!!pending} aria-pressed={support}
          onClick={() => setView('support')}>Support log</button>}
      </div>}
      <p id="diagnostics-privacy">
        {support
          ? 'Includes app details, a current window snapshot and event counts across chats since launch. No paths, prompts, keys or raw logs. Nothing is uploaded.'
          : checking
          ? 'Reads local settings for the selected model. No provider request or key test. Excluded from snapshots and replay.'
          : review ? 'Recordings stay in memory until you save a replay. No prompts, paths, keys or logs are stored. Nothing is uploaded.'
          : 'This snapshot excludes prompts, logs, paths, names and credentials. Nothing is uploaded.'}
      </p>
      {support ? <SupportLog captureNow={onRefresh} /> : checking ? <ProviderDiagnostics
        report={view.owner === provider.owner ? view.report : { status: 'changed' }}
        onRefresh={inspectProvider}
      /> : review && recording ? <DiagnosticsReplay {...recording} files={files} /> : <>
        <DiagnosticSummary data={shown.data} />
        <div className="diagnostics-notice muted" role={notice?.error ? 'alert' : 'status'}>
          {pending ? pendingText[pending] : notice?.text ?? (files
            ? 'Refresh to capture the current window again.' : 'Open and Save are available in the desktop app.')}
        </div>
        <footer>
          <button className="button button-quiet" type="button" tabIndex={0} disabled={!!pending} onClick={() => {
            setShown({ data: onRefresh(), fromFile: false });
            setNotice({ error: false, text: 'Captured the current window.' });
          }}>
            <RefreshCw size={14} aria-hidden="true" /> {shown.fromFile ? 'Show current' : 'Refresh'}
          </button>
          <button className="button" type="button" tabIndex={0} disabled={!!pending || !files} onClick={() => void perform('open')}>
            <FolderOpen size={14} aria-hidden="true" /> Open…
          </button>
          <button className="button" type="button" tabIndex={0} disabled={!!pending || !files} onClick={() => void perform('save')}>
            <FileDown size={14} aria-hidden="true" /> Save…
          </button>
          <button className="button button-primary" type="button" tabIndex={0} disabled={!!pending} onClick={() => void perform('copy')}>
            <Copy size={14} aria-hidden="true" /> Copy JSON
          </button>
        </footer>
      </>}
    </div>
  </div>;
}
