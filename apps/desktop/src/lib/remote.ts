// Pure helpers for Settings → Server (T14/T26). Kept DOM-free for vitest.
import { DEFAULT_REMOTE_PORT } from '../contract';
import type { RemoteStatus, RemoteTailscaleStatus, RemoteUrls } from '../contract';

export const REMOTE_MIN_PORT = 1024;
export const REMOTE_MAX_PORT = 65535;
export { DEFAULT_REMOTE_PORT };

export type RemotePortResult =
  | { ok: true; port: number }
  | { ok: false; message: string };

/** Validate the optional remote-control port (1024–65535, integer). */
export function parseRemotePort(input: string): RemotePortResult {
  const trimmed = input.trim();
  if (!/^\d+$/.test(trimmed)) {
    return { ok: false, message: 'Enter a port number between 1024 and 65535.' };
  }
  const port = Number(trimmed);
  if (!Number.isInteger(port) || port < REMOTE_MIN_PORT || port > REMOTE_MAX_PORT) {
    return { ok: false, message: 'Port must be between 1024 and 65535.' };
  }
  return { ok: true, port };
}

/** Render the Rust-generated QR SVG as a data URL (no raw HTML injection). */
export function qrDataUrl(svg: string): string {
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

/** Short, human label for Tailscale's state in the Tailscale card. */
export function tailscaleStateLabel(status: {
  available: boolean;
  connected: boolean;
  serveEnabled: boolean;
}): string {
  if (!status.available) return 'Not installed';
  if (!status.connected) return 'Not connected';
  return status.serveEnabled ? 'HTTPS on' : 'Connected';
}

/** Human label for the remote server state used by the status badge. */
export function remoteStateLabel(running: boolean): string {
  return running ? 'Enabled' : 'Off';
}

export interface RemoteUrlRow {
  key: 'lan' | 'mdns' | 'tailscale' | 'directTailscale' | 'loopback';
  label: string;
  value: string;
  /** Accessible name for the icon-only copy button ("Copy <copyLabel>"). */
  copyLabel: string;
  primary?: boolean;
  disabled?: boolean;
  title?: string;
}

/** Connection URLs in display order: LAN first (the QR/default pairing target
 * on the same Wi-Fi), then Local name, Tailscale HTTPS / IP when present, and
 * This computer for the desktop itself. No prose rows. */
export function remoteUrlRows(
  urls: RemoteUrls,
  mdns: { active: boolean; warning: string | null },
): RemoteUrlRow[] {
  const rows: RemoteUrlRow[] = [
    {
      key: 'lan',
      label: 'LAN',
      value: urls.lan ?? 'No LAN address',
      copyLabel: 'LAN URL',
      primary: true,
      disabled: !urls.lan,
    },
  ];
  if (urls.mdns) {
    rows.push({
      key: 'mdns',
      label: 'Local name',
      value: urls.mdns,
      copyLabel: 'mDNS URL',
      disabled: !mdns.active,
      title: mdns.warning ?? undefined,
    });
  }
  if (urls.tailscale) {
    rows.push({
      key: 'tailscale',
      label: 'Tailscale',
      value: urls.tailscale,
      copyLabel: 'Tailscale URL',
    });
  }
  if (urls.directTailscale) {
    rows.push({
      key: 'directTailscale',
      label: 'Tailscale IP',
      value: urls.directTailscale,
      copyLabel: 'Tailscale direct URL',
    });
  }
  rows.push({
    key: 'loopback',
    label: 'This computer',
    value: urls.loopback,
    copyLabel: 'loopback URL',
  });
  return rows;
}

export interface RemoteGuidance {
  /** One quiet line under the URLs: same Wi-Fi uses LAN, off-LAN uses Tailscale. */
  sameNetwork: string | null;
  /** Only when the LAN self-check failed or no LAN IPv4 was detected. */
  warning: string | null;
}

export const REMOTE_SAME_NETWORK_HINT = 'Same Wi-Fi: use LAN. Off-LAN: use Tailscale.';
export const REMOTE_LAN_UNREACHABLE_HINT = 'LAN unreachable — check firewall.';
export const REMOTE_NO_LAN_HINT = 'No LAN address.';

/** Minimal phone troubleshooting copy: one Wi-Fi/off-LAN line plus, only when
 * needed, a quiet LAN self-check warning. Never claims a phone was tested:
 * the self-check only proves the desktop can reach its own LAN `/api/health`. */
export function remoteGuidance(
  status: Pick<RemoteStatus, 'running' | 'urls' | 'lan'>,
): RemoteGuidance {
  if (!status.running) return { sameNetwork: null, warning: null };
  if (!status.urls.lan || status.lan.state === 'unavailable') {
    return { sameNetwork: null, warning: REMOTE_NO_LAN_HINT };
  }
  return {
    sameNetwork: REMOTE_SAME_NETWORK_HINT,
    warning: status.lan.state === 'unreachable' ? REMOTE_LAN_UNREACHABLE_HINT : null,
  };
}

/** Native routing checks decide which actions are safe. A matching rule
 * created outside this server can be used but cannot be removed here. */
export function tailscaleAction(
  status: Pick<RemoteTailscaleStatus, 'available' | 'checked' | 'connected' | 'canChangeServe' | 'serveEnabled'> | null,
): 'enable' | 'disable' | null {
  if (!status?.available || !status.checked || !status.connected || status.canChangeServe !== true) return null;
  return status.serveEnabled ? 'disable' : 'enable';
}

/** One-line hint shown in the Tailscale card only while HTTPS is still off. */
export function tailscaleHint(status: {
  available: boolean;
  connected: boolean;
  serveEnabled: boolean;
}): string | null {
  if (status.available && status.connected && !status.serveEnabled) {
    return 'Off-LAN access. Needs Tailscale on your phone.';
  }
  return null;
}
