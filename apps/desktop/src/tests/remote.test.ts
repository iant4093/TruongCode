// T14/T26: Settings → Server helpers (port validation, QR data URL, state
// labels, LAN-first URL rows, minimal troubleshooting copy).
import { describe, expect, it } from 'vitest';
import type { RemoteUrls } from '../contract';
import {
  DEFAULT_REMOTE_PORT,
  REMOTE_LAN_UNREACHABLE_HINT,
  REMOTE_MAX_PORT,
  REMOTE_MIN_PORT,
  REMOTE_NO_LAN_HINT,
  REMOTE_SAME_NETWORK_HINT,
  parseRemotePort,
  qrDataUrl,
  remoteGuidance,
  remoteStateLabel,
  remoteUrlRows,
  tailscaleAction,
  tailscaleHint,
  tailscaleStateLabel,
} from '../lib/remote';

const URLS: RemoteUrls = {
  mdns: 'http://truongcode.local:38421',
  lan: 'http://192.168.1.192:38421',
  loopback: 'http://127.0.0.1:38421',
  tailscale: 'https://machine.tailnet.ts.net',
  directTailscale: 'http://100.64.0.9:38421',
  preferredPairingUrl: 'http://192.168.1.192:38421/#pair=482913',
};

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

  it('labels server and Tailscale states briefly and honestly', () => {
    expect(remoteStateLabel(true)).toBe('Enabled');
    expect(remoteStateLabel(false)).toBe('Off');
    expect(tailscaleStateLabel({ available: false, connected: false, serveEnabled: false })).toBe('Not installed');
    expect(tailscaleStateLabel({ available: true, connected: false, serveEnabled: false })).toBe('Not connected');
    expect(tailscaleStateLabel({ available: true, connected: true, serveEnabled: false })).toBe('Connected');
    expect(tailscaleStateLabel({ available: true, connected: true, serveEnabled: true })).toBe('HTTPS on');
  });
});

describe('remote URL rows (T26 — LAN first, no prose)', () => {
  it('lists LAN first as the primary URL, then Local name, Tailscale, Tailscale IP and This computer', () => {
    const rows = remoteUrlRows(URLS, { active: true, warning: null });
    expect(rows.map((row) => row.key)).toEqual([
      'lan',
      'mdns',
      'tailscale',
      'directTailscale',
      'loopback',
    ]);
    expect(rows.map((row) => row.label)).toEqual([
      'LAN',
      'Local name',
      'Tailscale',
      'Tailscale IP',
      'This computer',
    ]);
    expect(rows[0]).toMatchObject({
      value: 'http://192.168.1.192:38421',
      primary: true,
      copyLabel: 'LAN URL',
      disabled: false,
    });
    expect(rows[1]).toMatchObject({ value: 'http://truongcode.local:38421', disabled: false });
    expect(rows[2]).toMatchObject({ value: 'https://machine.tailnet.ts.net', copyLabel: 'Tailscale URL' });
    expect(rows[3]).toMatchObject({ value: 'http://100.64.0.9:38421', copyLabel: 'Tailscale direct URL' });
    expect(rows[4]).toMatchObject({ value: 'http://127.0.0.1:38421', copyLabel: 'loopback URL' });
    // No row carries a description sentence or protocol note.
    for (const row of rows) {
      expect(Object.keys(row)).not.toContain('note');
      expect(row.value.length).toBeLessThan(64);
    }
  });

  it('omits Tailscale rows when absent and disables copy for an inactive Local name', () => {
    const rows = remoteUrlRows(
      { ...URLS, tailscale: null, directTailscale: null },
      { active: false, warning: 'mDNS unavailable' },
    );
    expect(rows.map((row) => row.key)).toEqual(['lan', 'mdns', 'loopback']);
    expect(rows[1]).toMatchObject({ disabled: true, title: 'mDNS unavailable' });
    expect(rows.some((row) => row.key === 'tailscale')).toBe(false);
  });

  it('shows a disabled placeholder row when no LAN IPv4 exists', () => {
    const rows = remoteUrlRows({ ...URLS, lan: null }, { active: false, warning: null });
    expect(rows[0]).toMatchObject({
      key: 'lan',
      value: 'No LAN address',
      primary: true,
      disabled: true,
    });
  });
});

describe('remote troubleshooting copy (T26 — only what is needed)', () => {
  const base = {
    running: true,
    urls: URLS,
    lan: { state: 'reachable' as const, url: 'http://192.168.1.192:38421' },
  };

  it('shows one quiet Wi-Fi/off-LAN line when the LAN self-check passes', () => {
    expect(remoteGuidance(base)).toEqual({
      sameNetwork: REMOTE_SAME_NETWORK_HINT,
      warning: null,
    });
    expect(REMOTE_SAME_NETWORK_HINT).toBe('Same Wi-Fi: use LAN. Off-LAN: use Tailscale.');
  });

  it('adds one short firewall warning when the LAN self-check is unreachable', () => {
    expect(
      remoteGuidance({ ...base, lan: { state: 'unreachable', url: 'http://192.168.1.192:38421' } }),
    ).toEqual({
      sameNetwork: REMOTE_SAME_NETWORK_HINT,
      warning: REMOTE_LAN_UNREACHABLE_HINT,
    });
    expect(REMOTE_LAN_UNREACHABLE_HINT).toBe('LAN unreachable — check firewall.');
  });

  it('says No LAN address and drops the Wi-Fi hint when there is no LAN IPv4', () => {
    expect(
      remoteGuidance({
        running: true,
        urls: { ...URLS, lan: null },
        lan: { state: 'unavailable', url: null },
      }),
    ).toEqual({ sameNetwork: null, warning: REMOTE_NO_LAN_HINT });
    expect(REMOTE_NO_LAN_HINT).toBe('No LAN address.');
  });

  it('shows nothing while remote control is off', () => {
    expect(remoteGuidance({ running: false, urls: URLS, lan: base.lan })).toEqual({
      sameNetwork: null,
      warning: null,
    });
  });

  it('shows the off-LAN Tailscale hint only while connected with HTTPS off', () => {
    const connected = { available: true, connected: true, serveEnabled: false };
    expect(tailscaleHint(connected)).toBe('Off-LAN access. Needs Tailscale on your phone.');
    expect(tailscaleHint({ ...connected, serveEnabled: true })).toBeNull();
    expect(tailscaleHint({ ...connected, connected: false })).toBeNull();
    expect(tailscaleHint({ ...connected, available: false })).toBeNull();
  });
});

it('only offers HTTPS controls for a verified free port or an owned route', () => {
  const available = { available: true, connected: true, checked: true, serveEnabled: false, canChangeServe: true };
  expect(tailscaleAction(available)).toBe('enable');
  expect(tailscaleAction({ ...available, serveEnabled: true })).toBe('disable');
  expect(tailscaleAction(null)).toBeNull();
  for (const change of [{ available: false }, { checked: false }, { connected: false }, { canChangeServe: false }]) {
    for (const serveEnabled of [true, false]) {
      expect(tailscaleAction({ ...available, ...change, serveEnabled })).toBeNull();
    }
  }
});
