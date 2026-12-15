// Pure helpers for Settings → Server (T14). Kept DOM-free for vitest.
import { DEFAULT_REMOTE_PORT } from '../contract';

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

/** Short, human label for Tailscale's state in the Server card. */
export function tailscaleStateLabel(status: {
  available: boolean;
  connected: boolean;
  serveEnabled: boolean;
}): string {
  if (!status.available) return 'Not installed';
  if (!status.connected) return 'Not connected';
  return status.serveEnabled ? 'HTTPS enabled' : 'Connected · HTTPS off';
}

/** Human label for the remote server state used by the status badge. */
export function remoteStateLabel(running: boolean): string {
  return running ? 'Running' : 'Off';
}
