// Setup-required view shown inside the regular workbench shell when
// `bootstrap()` reports an actionable startup problem. The sidebar, header and
// Settings stay reachable; retrying updates this view in place.
import { useState } from 'react';
import type { FormEvent } from 'react';
import {
  CircleAlert,
  FolderOpen,
  KeyRound,
  RefreshCw,
  SlidersHorizontal,
} from 'lucide-react';
import { Spinner, ViewHeader } from './ui';

export function SetupView({
  error,
  busy,
  onRetry,
  onOpenWorkspace,
}: {
  error: string;
  busy: boolean;
  onRetry: () => Promise<void> | void;
  onOpenWorkspace: (path: string) => Promise<void> | void;
}) {
  const [path, setPath] = useState('');
  const [validation, setValidation] = useState<string | null>(null);

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    const value = path.trim();
    if (value.length === 0) {
      setValidation('Enter an absolute directory path first.');
      return;
    }
    setValidation(null);
    void onOpenWorkspace(value);
  }

  return (
    <div className="view-content setup-view">
      <ViewHeader
        title="Setup required"
        subtitle="TruongCode could not start its local runtime. Fix the issue below, then retry — the window stays open and nothing is lost."
      />

      <div className="error-banner setup-error" role="alert" aria-label="Startup error">
        <CircleAlert size={15} aria-hidden="true" />
        <pre>{error || 'Unknown startup error.'}</pre>
      </div>

      <div className="card">
        <div className="card-body stack-md">
          <form onSubmit={submit} noValidate>
            <label className="settings-field" htmlFor="setup-workspace">
              <span>Workspace path</span>
            </label>
            <div className="row setup-path-row">
              <input
                id="setup-workspace"
                className="text-input"
                type="text"
                value={path}
                onChange={(event) => setPath(event.target.value)}
                placeholder="/absolute/path/to/project"
                spellCheck={false}
                autoComplete="off"
                autoCapitalize="off"
                disabled={busy}
                aria-invalid={validation ? 'true' : undefined}
                aria-describedby="setup-workspace-hint"
              />
              <button type="submit" className="button" disabled={busy}>
                <FolderOpen size={14} aria-hidden="true" />
                {busy ? 'Working…' : 'Open workspace'}
              </button>
            </div>
            <p id="setup-workspace-hint" className="muted setup-field-hint">
              An absolute directory path on this machine. Sessions, snapshots and agent files stay
              local to that folder.
            </p>
            {validation && (
              <div className="error-banner setup-inline-error" role="alert">
                {validation}
              </div>
            )}
          </form>

          <div className="row-between setup-retry-row">
            <span className="muted">
              Fixed the config, workspace or provider key named above? Retry without restarting.
            </span>
            <button
              type="button"
              className="button button-primary"
              onClick={() => void onRetry()}
              disabled={busy}
            >
              {busy ? <Spinner size={14} /> : <RefreshCw size={14} aria-hidden="true" />}
              {busy ? 'Retrying…' : 'Retry startup'}
            </button>
          </div>
        </div>
      </div>

      <div className="section-title">Before you retry</div>
      <div className="card">
        <div className="card-body stack-md setup-tips">
          <div className="setup-tip">
            <KeyRound size={15} aria-hidden="true" />
            <div>
              <strong>Provider key</strong>
              <div className="muted">
                Run <code className="mono">opencode-rs auth set anthropic</code> (or your provider),
                or export <code className="mono">ANTHROPIC_API_KEY</code> in the environment that
                launches the app.
              </div>
            </div>
          </div>
          <div className="setup-tip">
            <SlidersHorizontal size={15} aria-hidden="true" />
            <div>
              <strong>Default model</strong>
              <div className="muted">
                Set <code className="mono">default_model = "claude-sonnet-4-5"</code> in the
                workspace&apos;s <code className="mono">opencode.toml</code> or in{' '}
                <code className="mono">~/.config/opencode-rs/config.toml</code>.
              </div>
            </div>
          </div>
          <div className="setup-tip">
            <FolderOpen size={15} aria-hidden="true" />
            <div>
              <strong>Workspace</strong>
              <div className="muted">
                Pick a directory that exists and is readable, then open it above. Setup can also be
                retried with the same path once the config is fixed.
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
