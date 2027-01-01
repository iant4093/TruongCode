// Settings → Server: opt-in remote control (T14, minimal copy T26).
//
// Desktop-only surface for the in-process remote server: enable/disable, port,
// pairing code + QR (generated Rust-side, never exposed over HTTP), copyable
// URLs, Tailscale HTTPS controls, paired-client count and one essential
// security line. The companion web app lives in apps/desktop/remote-web (served
// by the Rust server; T15 owns its UI).
import { useEffect, useState } from 'react';
import { Check, Copy, Loader2, RefreshCw, ShieldCheck } from 'lucide-react';
import type { RemoteStatus } from '../contract';
import {
  DEFAULT_REMOTE_PORT,
  parseRemotePort,
  qrDataUrl,
  remoteGuidance,
  remoteStateLabel,
  remoteUrlRows,
  tailscaleAction,
  tailscaleHint,
  tailscaleStateLabel,
} from '../lib/remote';
import type { ShellPhase } from './Sidebar';
import { ToggleSwitch, useSwitchFocusRestore } from './SettingsPages';

interface ServerPanelProps {
  phase: ShellPhase;
  status: RemoteStatus | null;
  loading: boolean;
  error: string | null;
  busy: boolean;
  onRefresh: () => void;
  onStart: (port: number) => void;
  onScreen: (revision: string, enable: boolean) => void;
  onStop: () => void;
  onRegeneratePin: () => void;
  onTailscaleEnable: () => void;
  onTailscaleDisable: () => void;
}

const SECURITY_TOOLTIP =
  'Paired devices can view Home and the active chat, send prompts, answer ordinary questions and review eligible permissions. Secret prompts stay on this computer. Regenerate the code or stop remote control to disconnect all paired devices.';

export function ServerPanel({
  phase,
  status,
  loading,
  error,
  busy,
  onRefresh,
  onStart,
  onScreen,
  onStop,
  onRegeneratePin,
  onTailscaleEnable,
  onTailscaleDisable,
}: ServerPanelProps) {
  const runtimeReady = phase === 'ready';
  const running = status?.running === true;
  const screenRevision = running && status.screenRevision;
  const screenLocked = !runtimeReady || !screenRevision || loading;
  const saveScreenFocus = useSwitchFocusRestore(busy, screenLocked);
  const [portInput, setPortInput] = useState(String(status?.port ?? DEFAULT_REMOTE_PORT));
  const [portError, setPortError] = useState<string | null>(null);
  const [copied, setCopied] = useState<string | null>(null);

  useEffect(() => {
    if (!running && status?.port) setPortInput(String(status.port));
  }, [running, status?.port]);

  // Re-detect the LAN IPv4 / self-check when the window regains focus, so a
  // Wi-Fi switch or firewall change shows up without reopening Settings.
  useEffect(() => {
    if (!running) return;
    const refresh = () => {
      if (document.visibilityState === 'visible') onRefresh();
    };
    window.addEventListener('focus', refresh);
    document.addEventListener('visibilitychange', refresh);
    return () => {
      window.removeEventListener('focus', refresh);
      document.removeEventListener('visibilitychange', refresh);
    };
  }, [running, onRefresh]);

  async function copy(key: string, value: string) {
    try {
      await navigator.clipboard.writeText(value);
      setCopied(key);
      window.setTimeout(() => setCopied((current) => (current === key ? null : current)), 1600);
    } catch {
      setCopied(null);
    }
  }

  function copyButton(key: string, label: string, value: string, disabled = false) {
    const isCopied = copied === key;
    return (
      <button
        type="button"
        className="button button-quiet remote-copy"
        aria-label={`Copy ${label}`}
        title={isCopied ? 'Copied' : `Copy ${label}`}
        data-copied={isCopied ? 'true' : undefined}
        onClick={() => void copy(key, value)}
        disabled={disabled}
      >
        {isCopied ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
      </button>
    );
  }

  function handleStart() {
    const parsed = parseRemotePort(portInput);
    if (!parsed.ok) {
      setPortError(parsed.message);
      return;
    }
    setPortError(null);
    onStart(parsed.port);
  }

  const tailscale = status?.tailscale ?? null;
  const urls = status?.urls;
  const busySpinner = <Loader2 size={13} className="spin" aria-hidden="true" />;
  const urlRows = urls ? remoteUrlRows(urls, status?.mdns ?? { active: false, warning: null }) : [];
  const guidance = urls
    ? remoteGuidance({
        running,
        urls,
        lan: status?.lan ?? { state: 'unavailable', url: null },
      })
    : { sameNetwork: null, warning: null };
  const action = running ? tailscaleAction(tailscale) : null;
  const hint = tailscale && action === 'enable' ? tailscaleHint(tailscale) : null;

  return (
    <section aria-labelledby="settings-server-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-server-title" className="settings-page-title">
            Remote access
          </h3>
          <p className="muted settings-page-sub">Control this session from your phone.</p>
        </div>
        {status && (
          <div className="settings-page-actions">
            <span className={`badge remote-state-badge${running ? ' is-on' : ''}`} role="status">
              {remoteStateLabel(running)}
            </span>
            <button
              type="button"
              className="button button-quiet remote-refresh"
              onClick={onRefresh}
              disabled={loading || busy}
              aria-label="Refresh remote status"
              title="Refresh remote status"
            >
              <RefreshCw size={13} className={loading ? 'spin' : undefined} aria-hidden="true" />
            </button>
          </div>
        )}
      </div>

      {!runtimeReady && (
        <div className="settings-inline-note remote-note" role="status">
          Available when the runtime is ready.
        </div>
      )}

      {error && (
        <div className="error-banner remote-error" role="alert">
          <span>{error}</span>
          <button type="button" className="button button-quiet" onClick={onRefresh}>
            <RefreshCw size={13} aria-hidden="true" /> Retry
          </button>
        </div>
      )}

      {loading && !status ? (
        <div className="card remote-loading" role="status">
          <Loader2 size={15} className="spin" aria-hidden="true" /> Checking status…
        </div>
      ) : (
        <>
          <div
            className="card settings-pref-card remote-control-card"
            role="group"
            aria-label="Remote control"
          >
            <div className="settings-pref-row remote-control-row">
              <div className="settings-pref-copy">
                <div className="settings-pref-title">Remote control</div>
                {running && status && (
                  <div className="settings-pref-desc">Port {status.port}</div>
                )}
              </div>
              <div className="remote-control-actions">
                {running ? (
                  <button
                    type="button"
                    className="button remote-stop-button"
                    onClick={onStop}
                    disabled={busy}
                    aria-label="Disable remote control"
                  >
                    {busy && busySpinner} Disable
                  </button>
                ) : (
                  <>
                    <label className="remote-port-label" htmlFor="remote-port-input">
                      Port
                    </label>
                    <input
                      id="remote-port-input"
                      className="text-input remote-port-input"
                      type="number"
                      min={1024}
                      max={65535}
                      step={1}
                      value={portInput}
                      aria-label="Remote control port"
                      aria-invalid={portError !== null}
                      disabled={busy || !runtimeReady}
                      onChange={(event) => {
                        setPortInput(event.target.value);
                        setPortError(null);
                      }}
                    />
                    <button
                      type="button"
                      className="button button-primary remote-start-button"
                      onClick={handleStart}
                      disabled={busy || !runtimeReady}
                      aria-label="Enable remote control"
                    >
                      {busy && busySpinner} Enable
                    </button>
                  </>
                )}
              </div>
            </div>
            {running && status && (
              <div className="settings-pref-row">
                <div className="settings-pref-copy">
                  <div className="settings-pref-title">Keep screen active</div>
                  <div className="settings-pref-desc" id="remote-screen-hint">
                    Keeps this computer’s display on until you stop remote control. Uses more battery.
                  </div>
                </div>
                <ToggleSwitch
                  label="Keep screen active"
                  descriptionId="remote-screen-hint"
                  checked={status.keepScreenActive}
                  disabled={busy || screenLocked}
                  onChange={(enable) => {
                    if (!screenRevision || busy || screenLocked) return;
                    saveScreenFocus('remote-screen-hint');
                    onScreen(screenRevision, enable);
                  }}
                />
              </div>
            )}
            {portError && (
              <div className="remote-port-error" role="alert">
                {portError}
              </div>
            )}
          </div>

          {running && status && urls && (
            <>
              <h4 className="settings-section-heading">Pairing</h4>
              <div className="card remote-pairing-card">
                <div className="remote-pairing-main">
                  <div className="remote-label">Pairing code</div>
                  <div className="remote-pairing-code" data-pairing-code>
                    {status.pairingCode}
                  </div>
                  <p className="remote-hint">Scan the QR or enter the code.</p>
                  <div className="remote-pairing-actions">
                    {status.pairingCode && copyButton('pin', 'pairing code', status.pairingCode)}
                    <button
                      type="button"
                      className="button"
                      onClick={onRegeneratePin}
                      disabled={busy}
                      aria-label="Regenerate pairing code"
                    >
                      <RefreshCw size={13} aria-hidden="true" /> Regenerate
                    </button>
                  </div>
                </div>
                {status.qrSvg && (
                  <figure className="remote-qr">
                    <div className="remote-qr-frame">
                      <img
                        src={qrDataUrl(status.qrSvg)}
                        width={176}
                        height={176}
                        alt="QR code to open the Remote app with the pairing code prefilled"
                      />
                    </div>
                  </figure>
                )}
              </div>
              <div className="remote-pairing-meta">
                <span>
                  <ShieldCheck size={13} aria-hidden="true" /> {status.pairedClients} paired{' '}
                  {status.pairedClients === 1 ? 'client' : 'clients'}
                </span>
                {urls.preferredPairingUrl && (
                  <span className="remote-pairing-link">
                    Pairing link
                    {copyButton('pair-url', 'pairing link', urls.preferredPairingUrl)}
                  </span>
                )}
              </div>

              <h4 className="settings-section-heading">URLs</h4>
              <div className="card remote-urls-card" role="group" aria-label="Connection URLs">
                {urlRows.map((row) => (
                  <div
                    key={row.key}
                    className={`remote-url-row${row.primary ? ' is-primary' : ''}`}
                    data-url-kind={row.key}
                    title={row.title}
                  >
                    <div className="remote-url-copy">
                      <span className="remote-url-label">{row.label}</span>
                      <code>{row.value}</code>
                    </div>
                    {copyButton(`url-${row.key}`, row.copyLabel, row.value, row.disabled)}
                  </div>
                ))}
              </div>
              {guidance.sameNetwork && <p className="remote-troubleshoot">{guidance.sameNetwork}</p>}
              {guidance.warning && (
                <p className="remote-troubleshoot remote-troubleshoot-warn" role="status">
                  {guidance.warning}
                </p>
              )}

              <h4 className="settings-section-heading">Tailscale</h4>
              <div className="card remote-tailscale-card" role="group" aria-label="Tailscale">
                <div className="remote-tailscale-head">
                  <div className="remote-tailscale-title">
                    <span
                      className={`remote-dot${tailscale?.connected ? ' is-on' : ''}`}
                      aria-hidden="true"
                    />
                    Tailscale{' '}
                    <span className="remote-tailscale-state">
                      {tailscale ? tailscaleStateLabel(tailscale) : 'Checking…'}
                    </span>
                  </div>
                  <div className="remote-tailscale-actions">
                    {action &&
                      (action === 'disable' ? (
                        <button
                          type="button"
                          className="button"
                          onClick={onTailscaleDisable}
                          disabled={busy}
                        >
                          {busy && busySpinner} Disable HTTPS
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="button button-primary"
                          onClick={onTailscaleEnable}
                          disabled={busy}
                        >
                          {busy && busySpinner} Enable HTTPS
                        </button>
                      ))}
                  </div>
                </div>
                {hint && <p className="remote-hint">{hint}</p>}
                {tailscale?.error && (
                  <div className="remote-tailscale-error" role="alert">
                    {tailscale.error}
                  </div>
                )}
                {tailscale?.guidance && <div className="remote-guidance">{tailscale.guidance}</div>}
              </div>
            </>
          )}

          {status?.lastError && !error && (
            <div className="remote-guidance" role="status">
              Last action: {status.lastError}
            </div>
          )}

          <p className="remote-security-line" title={SECURITY_TOOLTIP}>
            <ShieldCheck size={13} aria-hidden="true" /> LAN is unencrypted. Anyone with the code
            can control sessions.
          </p>
        </>
      )}
    </section>
  );
}
