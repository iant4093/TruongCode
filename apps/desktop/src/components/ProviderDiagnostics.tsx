import { RefreshCw } from 'lucide-react';
import type { ProviderReport } from '../lib/providerDiagnostics';

interface Props {
  report: ProviderReport | null;
  onRefresh: () => void;
}

const keyLabels = {
  environment: 'Environment',
  stored: 'Saved locally',
  missing: 'None detected',
};

const tokens = new Intl.NumberFormat('en-US');

function guidance(report: Extract<ProviderReport, { status: 'ready' }>) {
  if (report.key === 'environment') {
    return 'Environment keys take priority over saved keys. Restart the app after changing the environment.';
  }
  if (report.key === 'stored') {
    return 'If requests fail, verify model access and review the saved key in Settings → Providers.';
  }
  return report.required
    ? 'The system keychain is not checked. If needed, add a key in Settings → Providers.'
    : 'The system keychain is not checked. Check that the server is running and whether it requires a key.';
}

export function ProviderDiagnostics({ report, onRefresh }: Props) {
  const features = report?.status === 'ready' && [
    report.thinking && 'Thinking', report.caching && 'Caching', report.fast && 'Fast mode',
  ].filter(Boolean).join(', ');
  return <section className="provider-diagnostics" aria-label="Selected model">
    <div className="provider-diagnostics-status">
      <span role="status">
        {!report ? 'Reading local settings…' : report.status === 'ready'
          ? 'Local settings loaded' : 'Check unavailable'}
      </span>
      <button className="button" type="button" tabIndex={0}
        aria-disabled={!report} onClick={() => report && onRefresh()}>
        <RefreshCw size={14} aria-hidden="true" /> Refresh
      </button>
    </div>
    {report?.status === 'ready' && <>
      <dl className="diagnostics-summary">
        <dt>Provider</dt><dd>{report.custom ? 'Custom' : 'Built in'}</dd>
        <dt>API key</dt><dd>{keyLabels[report.key]} · {report.required ? 'Required' : 'Optional'}</dd>
      </dl>
      <p>{guidance(report)}</p>
      <h4>Advertised for the selected model</h4>
      <dl className="diagnostics-summary">
        {report.limits && <><dt>Input limit</dt><dd>{tokens.format(report.limits.input)} tokens</dd></>}
        {report.limits?.output && <><dt>Output limit</dt><dd>{tokens.format(report.limits.output)} tokens</dd></>}
        <dt>Tools</dt><dd>{report.tools === null ? 'Unspecified' : report.tools ? 'Supported' : 'Chat only'}</dd>
        <dt>Features</dt><dd>{features || 'None reported'}</dd>
        <dt>Images</dt><dd>{report.media.images || 'Unspecified'}</dd>
        <dt>PDF</dt><dd>{report.media.pdf || 'Unspecified'}</dd>
        <dt>Recordings</dt><dd>{report.media.recordings || 'Unavailable'}</dd>
      </dl>
      {report.tools === false && <p>Choose a model with tools to let the agent read files or run commands.</p>}
    </>}
    {report?.status === 'changed' && <p>
      The selection or catalog changed. Review the active model and refresh to check again.
    </p>}
    {report?.status === 'unavailable' && <p>
      Could not read local settings. Review Settings → Providers and try again.
    </p>}
  </section>;
}
