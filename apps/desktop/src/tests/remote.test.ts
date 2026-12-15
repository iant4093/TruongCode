// T14: pure Settings → Server helpers (port validation, QR data URL, labels).
import { describe, expect, it } from 'vitest';
import {
  DEFAULT_REMOTE_PORT,
  REMOTE_MAX_PORT,
  REMOTE_MIN_PORT,
  parseRemotePort,
  qrDataUrl,
  remoteStateLabel,
  tailscaleStateLabel,
} from '../lib/remote';

describe('remote control settings helpers (T14)', () => {
  it('keeps the default port 38421 and accepts only 1024–65535 integers', () => {
    expect(DEFAULT_REMOTE_PORT).toBe(38421);
    expect(REMOTE_MIN_PORT).toBe(1024);
    expect(REMOTE_MAX_PORT).toBe(65535);
    expect(parseRemotePort('38421')).toEqual({ ok: true, port: 38421 });
    expect(parseRemotePort(' 1024 ')).toEqual({ ok: true, port: 1024 });
    expect(parseRemotePort('65535')).toEqual({ ok: true, port: 65535 });
    expect(parseRemotePort('1023')).toEqual({ ok: false, message: 'Port must be between 1024 and 65535.' });
    expect(parseRemotePort('65536').ok).toBe(false);
    expect(parseRemotePort('80').ok).toBe(false);
    expect(parseRemotePort('abc').ok).toBe(false);
    expect(parseRemotePort('38421.5').ok).toBe(false);
    expect(parseRemotePort('').ok).toBe(false);
    expect(parseRemotePort('-1').ok).toBe(false);
  });

  it('turns the Rust QR SVG into an encoded data URL', () => {
    const url = qrDataUrl('<svg xmlns="http://www.w3.org/2000/svg"><path d="M0 0"/></svg>');
    expect(url.startsWith('data:image/svg+xml;charset=utf-8,')).toBe(true);
    expect(url).not.toContain('<svg');
    expect(decodeURIComponent(url.split(',')[1] ?? '')).toContain('<svg');
  });

  it('labels server and Tailscale states honestly', () => {
    expect(remoteStateLabel(true)).toBe('Running');
    expect(remoteStateLabel(false)).toBe('Off');
    expect(tailscaleStateLabel({ available: false, connected: false, serveEnabled: false })).toBe('Not installed');
    expect(tailscaleStateLabel({ available: true, connected: false, serveEnabled: false })).toBe('Not connected');
    expect(tailscaleStateLabel({ available: true, connected: true, serveEnabled: false })).toBe('Connected · HTTPS off');
    expect(tailscaleStateLabel({ available: true, connected: true, serveEnabled: true })).toBe('HTTPS enabled');
  });
});
