// T10: desktop-notification gating/formatting, font stacks and synthesized
// sound helpers. Pure: no Tauri, DOM or AudioContext required.
import { describe, expect, it, vi } from 'vitest';
import {
  CODE_FONT_OPTIONS,
  CODE_FONT_STACKS,
  UI_FONT_OPTIONS,
  UI_FONT_STACKS,
  codeFontStack,
  uiFontStack,
} from '../lib/preferences';
import {
  NOTIFICATION_APP_NAME,
  formatNotification,
  isErrorStopReason,
  notificationToggle,
  sanitizeNotificationText,
  shouldSendDesktopNotification,
} from '../lib/notifications';
import { SOUND_TOGGLES, playUiSound, soundEnabled, soundTones } from '../lib/sounds';

const toggles = {
  notifyAgent: true,
  notifyPermissions: true,
  notifyErrors: false,
};

describe('desktop notification gating', () => {
  it('uses the per-event toggles (Agent/Permissions on, Errors off by default)', () => {
    expect(notificationToggle(toggles, 'agent')).toBe(true);
    expect(notificationToggle(toggles, 'permissions')).toBe(true);
    expect(notificationToggle(toggles, 'errors')).toBe(false);
    expect(notificationToggle({ ...toggles, notifyErrors: true }, 'errors')).toBe(true);
  });

  it('only sends while unfocused or hidden and when the kind is enabled', () => {
    const base = { prefs: toggles } as const;
    // Focused + visible: suppressed even when enabled.
    expect(shouldSendDesktopNotification({ ...base, kind: 'agent', windowFocused: true, documentHidden: false })).toBe(false);
    expect(shouldSendDesktopNotification({ ...base, kind: 'permissions', windowFocused: true, documentHidden: false })).toBe(false);
    // Unfocused: enabled kinds fire, disabled Errors stay silent.
    expect(shouldSendDesktopNotification({ ...base, kind: 'agent', windowFocused: false, documentHidden: false })).toBe(true);
    expect(shouldSendDesktopNotification({ ...base, kind: 'permissions', windowFocused: false, documentHidden: false })).toBe(true);
    expect(shouldSendDesktopNotification({ ...base, kind: 'errors', windowFocused: false, documentHidden: false })).toBe(false);
    expect(shouldSendDesktopNotification({ ...base, prefs: { ...toggles, notifyErrors: true }, kind: 'errors', windowFocused: false, documentHidden: false })).toBe(true);
    // Hidden always counts as away, even if focus reporting is stale.
    expect(shouldSendDesktopNotification({ ...base, kind: 'agent', windowFocused: true, documentHidden: true })).toBe(true);
    // Disabling a kind suppresses it everywhere.
    expect(shouldSendDesktopNotification({ prefs: { ...toggles, notifyAgent: false }, kind: 'agent', windowFocused: false, documentHidden: true })).toBe(false);
  });

  it('suppresses every kind for a muted session, even when unfocused and hidden (T31)', () => {
    for (const kind of ['agent', 'permissions', 'errors'] as const) {
      const enabled = { ...toggles, notifyErrors: true };
      // Muted wins over the kind toggle, unfocused and hidden state.
      expect(
        shouldSendDesktopNotification({ prefs: enabled, kind, windowFocused: false, documentHidden: false, muted: true }),
      ).toBe(false);
      expect(
        shouldSendDesktopNotification({ prefs: enabled, kind, windowFocused: true, documentHidden: true, muted: true }),
      ).toBe(false);
      // Unmuted behaves exactly as before.
      expect(
        shouldSendDesktopNotification({ prefs: enabled, kind, windowFocused: false, documentHidden: false, muted: false }),
      ).toBe(true);
    }
  });

  it('treats error and max-steps stops as errors, not completed/cancelled turns', () => {
    expect(isErrorStopReason('error')).toBe(true);
    expect(isErrorStopReason('max_steps')).toBe(true);
    expect(isErrorStopReason('completed')).toBe(false);
    expect(isErrorStopReason('cancelled')).toBe(false);
    expect(isErrorStopReason(null)).toBe(false);
    expect(isErrorStopReason(undefined)).toBe(false);
  });
});

describe('notification content', () => {
  it('formats short, app-titled bodies for Agent / Permissions / Errors', () => {
    expect(formatNotification('agent', { sessionTitle: 'Harden the AgentRunner stream' })).toEqual({
      title: NOTIFICATION_APP_NAME,
      body: 'Turn complete — Harden the AgentRunner stream',
    });
    expect(formatNotification('permissions', { toolLabel: 'Edit files' })).toEqual({
      title: 'TruongCode',
      body: 'Permission required — Edit files',
    });
    expect(formatNotification('errors', { sessionTitle: 'Tune model labels' })).toEqual({
      title: 'TruongCode',
      body: 'Turn failed — Tune model labels',
    });
  });

  it('falls back when context is missing, collapses whitespace and caps length', () => {
    expect(formatNotification('agent')).toEqual({ title: 'TruongCode', body: 'Turn complete — Untitled session' });
    expect(formatNotification('permissions', { toolLabel: '   ' })).toEqual({ title: 'TruongCode', body: 'Permission required — Action' });
    expect(formatNotification('errors', { sessionTitle: '  a\n\n  b  ' }).body).toBe('Turn failed — a b');
    const long = formatNotification('agent', { sessionTitle: 'x'.repeat(300) }).body;
    expect(long.length).toBeLessThanOrEqual('Turn complete — '.length + 120);
    expect(long.endsWith('…')).toBe(true);
  });

  it('never includes key-shaped tokens, prompts or other private detail', () => {
    expect(sanitizeNotificationText('fix key sk-1234567890abcdef now', 'fallback')).toBe('fix key [redacted] now');
    expect(sanitizeNotificationText('AIzaSyA1234567890abcdefghi', 'fallback')).toBe('[redacted]');
    const formatted = formatNotification('permissions', { toolLabel: 'bash: cat .env (sk-secretvalue1234)' });
    expect(formatted.body).not.toContain('sk-secretvalue1234');
    expect(formatted.body).toContain('[redacted]');
    // Only the event type + short labels ever reach the OS notification.
    expect(JSON.stringify(formatNotification('agent', { sessionTitle: 'Refactor' }))).not.toContain('prompt');
  });
});

describe('font stacks (T10)', () => {
  it('offers honest system-installed stacks and resolves them', () => {
    expect(UI_FONT_OPTIONS.map(([id]) => id)).toEqual(['system', 'sans', 'serif']);
    expect(CODE_FONT_OPTIONS.map(([id]) => id)).toEqual(['system', 'menlo', 'sfmono', 'consolas', 'courier']);
    for (const [id] of UI_FONT_OPTIONS) {
      expect(uiFontStack(id)).toBe(UI_FONT_STACKS[id]);
      expect(UI_FONT_STACKS[id].length).toBeGreaterThan(8);
    }
    for (const [id] of CODE_FONT_OPTIONS) {
      expect(codeFontStack(id)).toBe(CODE_FONT_STACKS[id]);
      expect(CODE_FONT_STACKS[id]).toContain('monospace');
    }
    expect(uiFontStack('serif')).toContain('Georgia');
    expect(uiFontStack('sans')).toContain('Helvetica');
    expect(codeFontStack('menlo')).toContain('Menlo');
    expect(codeFontStack('sfmono')).toContain('SF Mono');
    expect(codeFontStack('consolas')).toContain('Consolas');
    expect(codeFontStack('courier')).toContain('Courier New');
  });
});

describe('sound effects (T10)', () => {
  const sounds = {
    soundAgent: true,
    soundPermissions: true,
    soundErrors: false,
    soundInterface: false,
  };

  it('maps sound toggles and defaults (Agent/Permissions on, Errors/Interface off)', () => {
    expect(SOUND_TOGGLES.map((entry) => entry.kind)).toEqual(['agent', 'permissions', 'errors', 'interface']);
    expect(soundEnabled(sounds, 'agent')).toBe(true);
    expect(soundEnabled(sounds, 'permissions')).toBe(true);
    expect(soundEnabled(sounds, 'errors')).toBe(false);
    expect(soundEnabled(sounds, 'interface')).toBe(false);
    expect(soundEnabled({ ...sounds, soundErrors: true, soundInterface: true }, 'errors')).toBe(true);
    expect(soundEnabled({ ...sounds, soundInterface: true }, 'interface')).toBe(true);
  });

  it('uses short, quiet synthesized tone sequences (no assets, no alarms)', () => {
    for (const kind of ['agent', 'permissions', 'errors', 'interface'] as const) {
      const tones = soundTones(kind);
      expect(tones.length).toBeGreaterThan(0);
      expect(tones.every((tone) => tone.frequency > 100 && tone.gain <= 0.06 && tone.duration <= 0.25)).toBe(true);
      const end = Math.max(...tones.map((tone) => tone.start + tone.duration));
      expect(end).toBeLessThanOrEqual(0.5);
    }
    expect(soundTones('errors')[0]!.frequency).toBeLessThan(soundTones('agent')[0]!.frequency);
  });

  it('schedules oscillators on an AudioContext and fails soft when unavailable', () => {
    const starts: number[] = [];
    const fakeCtx = {
      currentTime: 1,
      destination: {},
      createOscillator: () => ({
        type: 'sine',
        frequency: { setValueAtTime: () => undefined },
        connect: () => undefined,
        start: (at: number) => starts.push(at),
        stop: () => undefined,
      }),
      createGain: () => ({
        gain: { setValueAtTime: () => undefined, exponentialRampToValueAtTime: () => undefined },
        connect: () => undefined,
      }),
      close: () => Promise.resolve(),
    } as unknown as AudioContext;
    const setTimeoutSpy = vi.spyOn(globalThis, 'setTimeout');
    expect(playUiSound('agent', () => fakeCtx)).toBe(true);
    expect(starts.length).toBe(2);
    expect(starts[0]).toBeGreaterThanOrEqual(1);
    expect(playUiSound('agent', () => null)).toBe(false);
    expect(playUiSound('interface', () => { throw new Error('no audio'); })).toBe(false);
    setTimeoutSpy.mockRestore();
  });
});
