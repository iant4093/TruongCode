import { useEffect, useRef, useState } from 'react';
import { FileDown, RefreshCw } from 'lucide-react';
import { discardSupportLog, previewSupportLog, saveSupportLog } from '../contract';
import type { DiagnosticCapture } from '../lib/diagnostics';
import type { SupportLogPreview } from '../lib/supportLog';

function discard(preview: SupportLogPreview | null) {
  // The host also expires abandoned tickets and replaces them on refresh.
  if (preview) void discardSupportLog(preview.ticket).catch(() => {});
}

const messages = {
  loading: 'Preparing a local preview…',
  ready: 'Review the entire file below. The preview expires in five minutes.',
  saving: 'Saving…',
  saved: 'Support log saved. Refresh to export another file.',
  canceled: 'Save canceled. You can still save this preview.',
  unavailable: 'Could not prepare a support log. Try refreshing.',
  failed: 'Could not save. Refresh an expired preview or choose a new .json file in a writable folder.',
};

export function SupportLog({ captureNow }: { captureNow: () => DiagnosticCapture }) {
  const [preview, setPreview] = useState<SupportLogPreview | null>(null);
  const [status, setStatus] = useState<keyof typeof messages>('loading');
  const current = useRef<SupportLogPreview | null>(null);
  const active = useRef(false);
  const pending = useRef(false);

  async function refresh() {
    if (!active.current || pending.current) return;
    pending.current = true;
    discard(current.current);
    current.current = null;
    setPreview(null);
    setStatus('loading');
    try {
      const result = await previewSupportLog(captureNow());
      if (!active.current) {
        discard(result);
        return;
      }
      current.current = result;
      setPreview(result);
      setStatus('ready');
    } catch {
      if (active.current) setStatus('unavailable');
    } finally {
      pending.current = false;
    }
  }

  async function save() {
    if (!active.current || pending.current || !preview || preview !== current.current) return;
    pending.current = true;
    setStatus('saving');
    try {
      const saved = await saveSupportLog(preview.ticket);
      if (saved) current.current = null;
      if (active.current) setStatus(saved ? 'saved' : 'canceled');
    } catch {
      if (active.current) setStatus('failed');
    } finally {
      pending.current = false;
    }
  }

  useEffect(() => {
    let disposed = false;
    active.current = true;
    queueMicrotask(() => { if (!disposed) void refresh(); });
    return () => {
      disposed = true;
      active.current = false;
      discard(current.current);
      current.current = null;
    };
  }, []);

  const busy = status === 'saving' || status === 'loading';
  const counts = preview?.events;
  return <>
    {counts && <dl className="diagnostics-summary">
      <dt>Completed turns</dt><dd>{counts.turns_completed}</dd>
      <dt>Tool errors</dt><dd>{counts.tool_errors} of {counts.tool_results}</dd>
      {counts.tool_cancellations !== undefined &&
        <><dt>Cancelled tools</dt><dd>{counts.tool_cancellations}</dd></>}
      <dt>Provider retries</dt>
      <dd>{counts.retry_network + counts.retry_server + counts.retry_rate_limit + counts.retry_other}</dd>
    </dl>}
    <div className="diagnostics-notice muted" role={status === 'unavailable' || status === 'failed' ? 'alert' : 'status'}>
      {messages[status]}
    </div>
    {preview && <pre className="support-log-preview" role="region" aria-label="Exact support log contents"
      tabIndex={0}>{preview.contents}</pre>}
    <footer>
      <button className="button button-quiet" type="button" tabIndex={0} aria-disabled={busy} onClick={() => void refresh()}>
        <RefreshCw size={14} aria-hidden="true" /> Refresh
      </button>
      <button className="button button-primary" type="button" tabIndex={0} aria-disabled={busy || !preview || status === 'saved'}
        onClick={() => void save()}><FileDown size={14} aria-hidden="true" /> Save log…</button>
    </footer>
  </>;
}
