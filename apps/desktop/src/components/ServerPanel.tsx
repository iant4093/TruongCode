// Settings → Server: opt-in remote control (T14).
//
// Desktop-only surface for the in-process remote server: enable/disable, port,
// pairing code + QR (generated Rust-side, never exposed over HTTP), copyable
// URLs, Tailscale HTTPS controls, paired-client count and the security notes.
// The companion web app lives in apps/desktop/remote-web (served by the Rust
// server; T15 owns its UI).
import { useEffect, useState } from 'react';
import {
  Check,
  Copy,
  Loader2,
  QrCode,
  RefreshCw,
  ShieldCheck,
  Wifi,
} from 'lucide-react';
import type { RemoteStatus } from '../contract';
import { DEFAULT_REMOTE_PORT, parseRemotePort, qrDataUrl, tailscaleStateLabel } from '../lib/remote';
import type { ShellPhase } from './Sidebar';

interface ServerPanelProps {
  phase: ShellPhase;
  status: RemoteStatus | null;
  loading: boolean;
  error: string | null;
  busy: boolean;
  onRefresh: () => void;
  onStart: (port: number) => void;
  onStop: () => void;
  onRegeneratePin: () => void;
  onTailscaleEnable: () => void;
  onTailscaleDisable: () => void;
  onTailscaleRefresh: () => void;
}

export function ServerPanel({
  phase,
  status,
  loading,
  error,
  busy,
  onRefresh,
  onStart,
  onStop,
  onRegeneratePin,
  onTailscaleEnable,
  onTailscaleDisable,
  onTailscaleRefresh,
}: ServerPanelProps) {
  const runtimeReady = phase === 'ready';
  const running = status?.running === true;
  const [portInput, setPortInput] = useState(String(status?.port ?? DEFAULT_REMOTE_PORT));
  const [portError, setPortError] = useState<string | null>(null);
  const [copied, setCopied] = useState<string | null>(null);

  useEffect(() => {
    if (!running && status?.port) setPortInput(String(status.port));
  }, [running, status?.port]);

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
        onClick={() => void copy(key, value)}
        disabled={disabled}
      >
        {isCopied ? <Check size={13} aria-hidden="true" /> : <Copy size={13} aria-hidden="true" />}
        <span>{isCopied ? 'Copied' : 'Copy'}</span>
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

  return (
    <section aria-labelledby="settings-server-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-server-title" className="settings-page-title">
            Remote access
          </h3>
          <p className="muted settings-page-sub">Share this session on your network.</p>
        </div>
        {status && (
          <div className="settings-page-actions">
            <span className={`badge remote-state-badge${running ? ' is-on' : ''}`} role="status">
              {running ? 'Running' : 'Off'}
            </span>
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
          <div className="card settings-pref-card remote-control-card" role="group" aria-label="Remote control">
            <div className="settings-pref-row remote-control-row">
              <div className="settings-pref-copy">
                <div className="settings-pref-title">Remote control</div>
                <div className="settings-pref-desc">
                  Shares this session on your network. LAN HTTP is unencrypted.
                </div>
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
            {portError && (
              <div className="remote-port-error" role="alert">
                {portError}
              </div>
            )}
            {!running && (
              <div className="remote-off-note">
                <Wifi size={13} aria-hidden="true" /> Default port {DEFAULT_REMOTE_PORT}. LAN HTTP is
                unencrypted.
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
                  <p className="remote-hint">
                    Enter this code in the Remote app or scan the QR. Treat it like a password.
                  </p>
                  <div className="remote-pairing-actions">
                    {status.pairingCode && copyButton('pin', 'pairing code', status.pairingCode)}
                    <button
                      type="button"
                      className="button"
                      onClick={onRegeneratePin}
                      disabled={busy}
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
                        alt="QR code to open the Remote web app with the pairing code prefilled"
                      />
                    </div>
                    <figcaption>
                      <QrCode size={12} aria-hidden="true" /> Scan to open with the code prefilled
                    </figcaption>
                  </figure>
                )}
              </div>
              <div className="remote-pairing-meta">
                <span>
                  <ShieldCheck size={13} aria-hidden="true" /> {status.pairedClients} paired{' '}
                  {status.pairedClients === 1 ? 'client' : 'clients'}
                </span>
                <span className="mono remote-pairing-url">
                  {urls.preferredPairingUrl ?? '—'}
                </span>
                {urls.preferredPairingUrl && copyButton('pair-url', 'pairing URL', urls.preferredPairingUrl)}
              </div>

              <h4 className="settings-section-heading">URLs</h4>
              <div className="card remote-urls-card" role="group" aria-label="Connection URLs">
                {urls.tailscale && (
                  <div className="remote-url-row remote-url-tailscale">
                    <div className="remote-url-copy">
                      <span className="remote-url-label">Tailscale HTTPS</span>
                      <code>{urls.tailscale}</code>
                      <span className="remote-url-note">Encrypted via Tailscale Serve.</span>
                    </div>
                    {copyButton('url-tailscale', 'Tailscale URL', urls.tailscale)}
                  </div>
                )}
                {urls.mdns && (
                  <div className="remote-url-row">
                    <div className="remote-url-copy">
                      <span className="remote-url-label">Local name</span>
                      <code>{urls.mdns}</code>
                      <span className="remote-url-note">
                        {status.mdns.active
                          ? `Advertising ${status.mdns.hostname}.`
                          : status.mdns.warning ?? 'mDNS inactive — use LAN or Tailscale.'}
                      </span>
                    </div>
                    {copyButton('url-mdns', 'mDNS URL', urls.mdns, !status.mdns.active)}
                  </div>
                )}
                <div className="remote-url-row">
                  <div className="remote-url-copy">
                    <span className="remote-url-label">LAN</span>
                    <code>{urls.lan ?? 'No LAN address'}</code>
                    <span className="remote-url-note">
                      Unencrypted — anyone with the code can control sessions. Use Tailscale off-LAN.
                    </span>
                  </div>
                  {urls.lan && copyButton('url-lan', 'LAN URL', urls.lan)}
                </div>
                {urls.directTailscale && (
                  <div className="remote-url-row">
                    <div className="remote-url-copy">
                      <span className="remote-url-label">Tailscale HTTP</span>
                      <code>{urls.directTailscale}</code>
                      <span className="remote-url-note">Tailnet-only; unencrypted.</span>
                    </div>
                    {copyButton('url-tailscale-direct', 'Tailscale direct URL', urls.directTailscale)}
                  </div>
                )}
                <div className="remote-url-row">
                  <div className="remote-url-copy">
                    <span className="remote-url-label">This computer</span>
                    <code>{urls.loopback}</code>
                    <span className="remote-url-note">Local only.</span>
                  </div>
                  {copyButton('url-loopback', 'loopback URL', urls.loopback)}
                </div>
              </div>

              <h4 className="settings-section-heading">Tailscale HTTPS</h4>
              <div className="card remote-tailscale-card" role="group" aria-label="Tailscale HTTPS">
                <div className="remote-tailscale-head">
                  <div>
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
                    <div className="remote-tailscale-sub">
                      {tailscale?.connected
                        ? `Machine ${tailscale.machineName ?? '—'}${tailscale.tailnetUrl ? ` · ${tailscale.tailnetUrl}` : ''}`
                        : 'Optional; LAN pairing works without it.'}
                    </div>
                  </div>
                  <div className="remote-tailscale-actions">
                    {tailscale?.connected &&
                      (tailscale.serveEnabled ? (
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
                    <button
                      type="button"
                      className="button button-quiet"
                      onClick={onTailscaleRefresh}
                      disabled={busy}
                    >
                      <RefreshCw size={13} aria-hidden="true" /> Refresh
                    </button>
                  </div>
                </div>
                {tailscale?.connected && !tailscale.serveEnabled && (
                  <p className="remote-hint">
                    Runs <code>tailscale serve --bg --https=443 http://127.0.0.1:{status.port}</code>{' '}
                    at your machine&apos;s <code>*.ts.net</code> name. Needs Tailscale admin rights and
                    HTTPS enabled.
                  </p>
                )}
                {tailscale?.serveEnabled && tailscale.tailnetUrl && (
                  <p className="remote-hint">
                    Serve active: {tailscale.tailnetUrl} →{' '}
                    <code>http://127.0.0.1:{status.port}</code>.
                  </p>
                )}
                {tailscale?.error && (
                  <div className="remote-tailscale-error" role="alert">
                    {tailscale.error}
                  </div>
                )}
                {tailscale?.guidance && (
                  <div className="remote-guidance">{tailscale.guidance}</div>
                )}
              </div>
            </>
          )}

          {status?.lastError && !error && (
            <div className="remote-guidance" role="status">
              Last action: {status.lastError}
            </div>
          )}

          <div className="card remote-security-card" role="note" aria-label="Remote control security notes">
            <div className="remote-security-title">
              <ShieldCheck size={14} aria-hidden="true" /> Security
            </div>
            <ul className="remote-security-list">
              <li>
                Shares the current session, Home overview and pending permissions. Keys, config and
                arbitrary files stay local.
              </li>
              <li>
                6-digit code; 5 failed attempts/min → 429. Session cookie is <code>HttpOnly</code>{' '}
                + <code>SameSite=Strict</code>; mutations need <code>X-TC-Remote: 1</code> and JSON.
              </li>
              <li>
                <strong>LAN HTTP is unencrypted.</strong> Use Tailscale off-LAN. Anyone with the code
                can control sessions; Permissions and auto-accept still apply.
              </li>
              <li>
                Code rotates on start/regenerate; stopping revokes clients. Off by default and stops
                when the app quits.
              </li>
            </ul>
          </div>
        </>
      )}
    </section>
  );
}
