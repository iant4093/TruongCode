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
import {
  DEFAULT_SOUND_CHOICES,
  DEFAULT_SOUND_PACK,
  DEFAULT_SOUND_VOLUME,
  SOUND_CHOICE_IDS,
  SOUND_CHOICE_OPTIONS,
  SOUND_EVENT_ROWS,
  SOUND_INTERFACE_ROW,
  SOUND_PACKS,
  clampSoundVolume,
  normalizeSoundChoice,
  normalizeSoundPack,
  playSoundForPreferences,
  playUiSound,
  previewSoundForEvent,
  resolveSoundChoice,
  resolveSoundPack,
  soundChoiceLabel,
  soundEnabled,
  soundPackFor,
  soundTones,
  soundTonesFor,
  soundVolumeLabel,
  soundVolumeScale,
  type SoundChoice,
  type SoundPackId,
  type SoundPreferenceInput,
} from '../lib/sounds';

const toggles = {
  notifyAgent: true,
  notifyPermissions: true,
  notifyQuestions: true,
  notifyErrors: false,
};

describe('desktop notification gating', () => {
  it('uses the per-event toggles (Agent/Permissions/Questions on, Errors off by default)', () => {
    expect(notificationToggle(toggles, 'agent')).toBe(true);
    expect(notificationToggle(toggles, 'permissions')).toBe(true);
    // T69: OpenCode's notification categories include Questions (default on).
    expect(notificationToggle(toggles, 'questions')).toBe(true);
    expect(notificationToggle(toggles, 'errors')).toBe(false);
    expect(notificationToggle({ ...toggles, notifyErrors: true }, 'errors')).toBe(true);
    expect(notificationToggle({ ...toggles, notifyQuestions: false }, 'questions')).toBe(false);
  });

  it('only sends while unfocused or hidden and when the kind is enabled', () => {
    const base = { prefs: toggles } as const;
    // Focused + visible: suppressed even when enabled.
    expect(shouldSendDesktopNotification({ ...base, kind: 'agent', windowFocused: true, documentHidden: false })).toBe(false);
    expect(shouldSendDesktopNotification({ ...base, kind: 'permissions', windowFocused: true, documentHidden: false })).toBe(false);
    expect(shouldSendDesktopNotification({ ...base, kind: 'questions', windowFocused: true, documentHidden: false })).toBe(false);
    // Unfocused: enabled kinds fire, disabled Errors stay silent.
    expect(shouldSendDesktopNotification({ ...base, kind: 'agent', windowFocused: false, documentHidden: false })).toBe(true);
    expect(shouldSendDesktopNotification({ ...base, kind: 'permissions', windowFocused: false, documentHidden: false })).toBe(true);
    expect(shouldSendDesktopNotification({ ...base, kind: 'questions', windowFocused: false, documentHidden: false })).toBe(true);
    expect(shouldSendDesktopNotification({ ...base, kind: 'errors', windowFocused: false, documentHidden: false })).toBe(false);
    expect(shouldSendDesktopNotification({ ...base, prefs: { ...toggles, notifyErrors: true }, kind: 'errors', windowFocused: false, documentHidden: false })).toBe(true);
    // Hidden always counts as away, even if focus reporting is stale.
    expect(shouldSendDesktopNotification({ ...base, kind: 'agent', windowFocused: true, documentHidden: true })).toBe(true);
    // Disabling a kind suppresses it everywhere.
    expect(shouldSendDesktopNotification({ prefs: { ...toggles, notifyAgent: false }, kind: 'agent', windowFocused: false, documentHidden: true })).toBe(false);
    expect(shouldSendDesktopNotification({ prefs: { ...toggles, notifyQuestions: false }, kind: 'questions', windowFocused: false, documentHidden: true })).toBe(false);
  });

  it('suppresses every kind for a muted session, even when unfocused and hidden (T31)', () => {
    for (const kind of ['agent', 'permissions', 'questions', 'errors'] as const) {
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
  it('formats short, app-titled bodies for Agent / Permissions / Questions / Errors', () => {
    expect(formatNotification('agent', { sessionTitle: 'Harden the AgentRunner stream' })).toEqual({
      title: NOTIFICATION_APP_NAME,
      body: 'Turn complete — Harden the AgentRunner stream',
    });
    expect(formatNotification('permissions', { toolLabel: 'Edit files' })).toEqual({
      title: 'TruongCode',
      body: 'Permission required — Edit files',
    });
    // T69: Questions body is deliberately generic — never the question text.
    expect(formatNotification('questions')).toEqual({
      title: 'TruongCode',
      body: 'The agent has a question.',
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
    // T69: even if a caller passes question-ish context, the Questions body
    // never echoes it (question prompts/options/custom answers stay in-app).
    const questionBody = formatNotification('questions', {
      sessionTitle: 'Secret project — sk-questionsecret1234',
      toolLabel: 'Which database should we drop?',
    });
    expect(questionBody).toEqual({ title: 'TruongCode', body: 'The agent has a question.' });
    expect(JSON.stringify(questionBody)).not.toContain('database');
    expect(JSON.stringify(questionBody)).not.toContain('sk-questionsecret1234');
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

function recordingAudio() {
  const frequencies: number[] = [];
  const gainValues: number[] = [];
  const connections: unknown[] = [];
  const destination = { kind: 'destination' };
  const context = {
    currentTime: 2,
    destination,
    createOscillator: () => ({
      type: 'sine',
      frequency: { setValueAtTime: (value: number) => frequencies.push(value) },
      connect: () => undefined,
      start: () => undefined,
      stop: () => undefined,
    }),
    createGain: () => ({
      gain: {
        setValueAtTime: (value: number) => gainValues.push(value),
        exponentialRampToValueAtTime: (value: number) => gainValues.push(value),
      },
      connect: (target: unknown) => connections.push(target),
    }),
    close: () => Promise.resolve(),
  } as unknown as AudioContext;
  return { context, frequencies, gainValues, connections, destination };
}

describe('sound effects (T10)', () => {
  // T99: per-event choices replace the boolean Agent/Permissions/Questions/Errors
  // toggles; a stored legacy `soundErrors: false` migrates to `'none'`.
  const sounds = {
    soundByEvent: { agent: 'pack', permissions: 'pack', questions: 'pack', errors: 'none' } as const,
    soundInterface: false,
  };

  it('maps per-event choices (T99) and the Interface toggle, keeping T69 event order', () => {
    // T69 order: Agent / Permissions / Questions / Errors, then the Interface row.
    expect(SOUND_EVENT_ROWS.map((entry) => entry.kind)).toEqual([
      'agent',
      'permissions',
      'questions',
      'errors',
    ]);
    expect(SOUND_INTERFACE_ROW).toMatchObject({
      kind: 'interface',
      key: 'soundInterface',
      label: 'Interface',
    });
    expect(soundEnabled(sounds, 'agent')).toBe(true);
    expect(soundEnabled(sounds, 'permissions')).toBe(true);
    expect(soundEnabled(sounds, 'questions')).toBe(true);
    expect(soundEnabled(sounds, 'errors')).toBe(false);
    expect(soundEnabled(sounds, 'interface')).toBe(false);
    const withSounds = {
      ...sounds,
      soundByEvent: { ...sounds.soundByEvent, errors: 'pack' },
      soundInterface: true,
    } as const;
    expect(soundEnabled(withSounds, 'errors')).toBe(true);
    expect(soundEnabled(withSounds, 'interface')).toBe(true);
    // A pinned pack counts as enabled even though it is not the master pack.
    expect(
      soundEnabled(
        { ...sounds, soundByEvent: { ...sounds.soundByEvent, questions: 'crisp' } },
        'questions',
      ),
    ).toBe(true);
    expect(
      soundEnabled(
        { ...sounds, soundByEvent: { ...sounds.soundByEvent, questions: 'none' } },
        'questions',
      ),
    ).toBe(false);
    expect(SOUND_EVENT_ROWS.find((entry) => entry.kind === 'questions')?.label).toBe('Questions');
    expect(SOUND_EVENT_ROWS.find((entry) => entry.kind === 'questions')?.description).toBe(
      'Chime when the agent asks a question.',
    );
  });

  it('uses short, quiet synthesized tone sequences (no assets, no alarms)', () => {
    for (const kind of ['agent', 'permissions', 'questions', 'errors', 'interface'] as const) {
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

describe('sound packs + volume (T40)', () => {
  it('offers three named packs with distinct patterns per event kind', () => {
    expect(SOUND_PACKS.map((pack) => pack.id)).toEqual(['default', 'soft', 'crisp']);
    expect(DEFAULT_SOUND_PACK).toBe('default');
    expect(DEFAULT_SOUND_VOLUME).toBe(100);
    for (const pack of SOUND_PACKS) {
      expect(pack.label.trim().length).toBeGreaterThan(0);
      expect(pack.description.trim().length).toBeGreaterThan(0);
    }
    expect(normalizeSoundPack('soft')).toBe('soft');
    expect(normalizeSoundPack('crisp')).toBe('crisp');
    expect(normalizeSoundPack('loud')).toBe('default');
    expect(normalizeSoundPack(null)).toBe('default');
    expect(soundPackFor('crisp').label).toBe('Crisp');
    expect(soundPackFor('nope').id).toBe('default');

    // Every pack has a real, bounded chime for all five kinds.
    for (const pack of SOUND_PACKS) {
      for (const kind of ['agent', 'permissions', 'questions', 'errors', 'interface'] as const) {
        const tones = soundTones(kind, pack.id);
        expect(tones.length).toBeGreaterThan(0);
        expect(tones.every((tone) => tone.frequency > 100 && tone.gain > 0 && tone.gain <= 0.06)).toBe(true);
        expect(tones.every((tone) => tone.duration > 0 && tone.duration <= 0.25)).toBe(true);
        const end = Math.max(...tones.map((tone) => tone.start + tone.duration));
        expect(end).toBeLessThanOrEqual(0.5);
      }
    }
    // Soft/Crisp are genuinely different patterns from Default (not just gain).
    for (const kind of ['agent', 'permissions', 'questions', 'errors', 'interface'] as const) {
      const base = soundTones(kind);
      const soft = soundTones(kind, 'soft');
      const crisp = soundTones(kind, 'crisp');
      expect(soft.map((tone) => tone.frequency)).not.toEqual(base.map((tone) => tone.frequency));
      expect(crisp.map((tone) => tone.frequency)).not.toEqual(base.map((tone) => tone.frequency));
      expect(soft.map((tone) => tone.frequency)).not.toEqual(crisp.map((tone) => tone.frequency));
      expect(base.map((tone) => tone.type)).toEqual(soundTones(kind, 'default').map((tone) => tone.type));
    }
    // Default pack is the original T10 frequency set, unchanged.
    expect(soundTones('agent').map((tone) => tone.frequency)).toEqual([660, 880]);
    expect(soundTones('permissions').map((tone) => tone.frequency)).toEqual([520, 660]);
    // T69: Questions has its own soft rising motif, distinct from Agent/Permissions.
    expect(soundTones('questions').map((tone) => tone.frequency)).toEqual([587.33, 739.99]);
    expect(soundTones('questions').map((tone) => tone.frequency)).not.toEqual(
      soundTones('agent').map((tone) => tone.frequency),
    );
    expect(soundTones('errors').map((tone) => tone.frequency)).toEqual([300, 220]);
    expect(soundTones('interface').map((tone) => tone.frequency)).toEqual([440]);
    // Returned tones are copies (registry cannot be mutated through callers).
    const tones = soundTones('agent');
    tones[0]!.frequency = 1;
    expect(soundTones('agent')[0]!.frequency).toBe(660);
  });

  it('clamps volume 0–100 and labels mute at zero', () => {
    expect(clampSoundVolume(0)).toBe(0);
    expect(clampSoundVolume(55)).toBe(55);
    expect(clampSoundVolume(100)).toBe(100);
    expect(clampSoundVolume(-30)).toBe(0);
    expect(clampSoundVolume(900)).toBe(100);
    expect(clampSoundVolume(41.6)).toBe(42);
    expect(clampSoundVolume(Number.NaN)).toBe(100);
    expect(clampSoundVolume(Number.POSITIVE_INFINITY)).toBe(100);
    expect(clampSoundVolume('80')).toBe(100);
    expect(clampSoundVolume(undefined)).toBe(100);
    expect(soundVolumeScale(0)).toBe(0);
    expect(soundVolumeScale(50)).toBe(0.5);
    expect(soundVolumeScale(250)).toBe(1);
    expect(soundVolumeLabel(0)).toBe('Muted');
    expect(soundVolumeLabel(65)).toBe('65%');
    expect(soundVolumeLabel(140)).toBe('100%');
  });

  it('schedules the selected pack through a master gain node at the chosen volume', () => {
    const defaultRun = recordingAudio();
    expect(playUiSound('agent', () => defaultRun.context, { pack: 'default', volume: 40 })).toBe(true);
    expect(defaultRun.frequencies).toEqual([660, 880]);
    // First createGain call is the master gain; its gain = 40 / 100.
    expect(defaultRun.gainValues[0]).toBeCloseTo(0.4, 6);
    // Tone envelopes keep their relative gains after the master value.
    expect(defaultRun.gainValues).toContain(0.045);
    // Only the master connects to the destination; tone gains connect to it.
    expect(defaultRun.connections.filter((target) => target === defaultRun.destination)).toHaveLength(1);
    expect(defaultRun.connections).toContain(defaultRun.destination);

    const softRun = recordingAudio();
    expect(playUiSound('permissions', () => softRun.context, { pack: 'soft', volume: 100 })).toBe(true);
    expect(softRun.frequencies).toEqual([392, 493.88]);
    expect(softRun.gainValues[0]).toBe(1);

    const crispRun = recordingAudio();
    expect(playUiSound('agent', () => crispRun.context, { pack: 'crisp', volume: 99 })).toBe(true);
    expect(crispRun.frequencies).toEqual([880, 1174.66]);
    expect(crispRun.gainValues[0]).toBeCloseTo(0.99, 6);

    // Out-of-range volume clamps to 1; invalid pack falls back to Default.
    const clampedRun = recordingAudio();
    expect(playUiSound('interface', () => clampedRun.context, { pack: 'bogus' as never, volume: 500 })).toBe(true);
    expect(clampedRun.frequencies).toEqual([440]);
    expect(clampedRun.gainValues[0]).toBe(1);
  });

  it('does not create audio at volume 0 (true mute) and delegates configured playback', () => {
    const mutedFactory = vi.fn(() => recordingAudio().context);
    expect(playUiSound('agent', mutedFactory, { pack: 'crisp', volume: 0 })).toBe(false);
    expect(mutedFactory).not.toHaveBeenCalled();

    const run = recordingAudio();
    expect(
      playSoundForPreferences('agent', { soundPack: 'crisp', soundVolume: 25 }, () => run.context),
    ).toBe(true);
    expect(run.frequencies).toEqual([880, 1174.66]);
    expect(run.gainValues[0]).toBeCloseTo(0.25, 6);

    // Missing Web Audio still fails soft, as before.
    expect(playSoundForPreferences('agent', { soundPack: 'soft', soundVolume: 80 }, () => null)).toBe(false);
  });
});

describe('per-event sound selection (T99)', () => {
  const kinds = ['agent', 'permissions', 'questions', 'errors'] as const;
  const packs = ['default', 'soft', 'crisp'] as const;
  const choices = ['pack', 'default', 'soft', 'crisp', 'none'] as const;

  function prefsFor(
    kind: (typeof kinds)[number],
    choice: SoundChoice,
    master: SoundPackId,
    overrides: Partial<SoundPreferenceInput> = {},
  ): SoundPreferenceInput {
    return {
      soundPack: master,
      soundVolume: 100,
      soundByEvent: { ...DEFAULT_SOUND_CHOICES, [kind]: choice },
      soundInterface: false,
      ...overrides,
    };
  }

  it('defaults every event to “Use sound pack”, exposes the five options and clamps invalid choices', () => {
    expect(DEFAULT_SOUND_CHOICES).toEqual({
      agent: 'pack',
      permissions: 'pack',
      questions: 'pack',
      errors: 'pack',
    });
    expect(SOUND_CHOICE_IDS).toEqual(['pack', 'default', 'soft', 'crisp', 'none']);
    expect(SOUND_CHOICE_OPTIONS.map((option) => option.id)).toEqual([
      'pack',
      'default',
      'soft',
      'crisp',
      'none',
    ]);
    expect(normalizeSoundChoice('soft')).toBe('soft');
    expect(normalizeSoundChoice('none')).toBe('none');
    for (const invalid of ['loud', 'mute', '', null, undefined, 0, true, {}]) {
      expect(normalizeSoundChoice(invalid)).toBe('pack');
    }
    // Missing / corrupt map entries clamp to 'pack' (the default).
    expect(resolveSoundChoice({}, 'agent')).toBe('pack');
    expect(resolveSoundChoice({ soundByEvent: { agent: 'bogus' as never } }, 'agent')).toBe('pack');
    expect(resolveSoundChoice({ soundByEvent: null }, 'permissions')).toBe('pack');
    // Interface stays a boolean toggle: on follows the master pack, off is silent.
    expect(resolveSoundChoice({ soundInterface: false }, 'interface')).toBe('none');
    expect(resolveSoundChoice({ soundInterface: true }, 'interface')).toBe('pack');
    expect(resolveSoundPack({ soundPack: 'crisp', soundInterface: true }, 'interface')).toBe('crisp');
    expect(resolveSoundPack({ soundPack: 'crisp', soundInterface: false }, 'interface')).toBeNull();
  });

  it('resolves every kind × choice × master pack to the right concrete pack and tones', () => {
    for (const kind of kinds) {
      for (const master of packs) {
        for (const choice of choices) {
          const prefs = prefsFor(kind, choice, master);
          const expectedPack = choice === 'none' ? null : choice === 'pack' ? master : choice;
          expect(resolveSoundChoice(prefs, kind)).toBe(choice);
          expect(resolveSoundPack(prefs, kind)).toBe(expectedPack);
          expect(soundEnabled(prefs, kind)).toBe(choice !== 'none');
          const expectedTones = expectedPack === null ? [] : soundTones(kind, expectedPack);
          expect(soundTonesFor(kind, choice, master)).toEqual(expectedTones);
          // Every other event still follows its own (default 'pack') choice.
          for (const other of kinds) {
            if (other === kind) continue;
            expect(resolveSoundPack(prefs, other)).toBe(master);
          }
        }
      }
    }
    expect(soundTonesFor('agent', 'none', 'crisp')).toEqual([]);
    expect(soundTonesFor('agent', 'pack', 'crisp').map((tone) => tone.frequency)).toEqual([
      880, 1174.66,
    ]);
    expect(soundTonesFor('agent', 'soft', 'crisp').map((tone) => tone.frequency)).toEqual([
      523.25, 659.25,
    ]);
    expect(soundTonesFor('errors', 'default', 'soft').map((tone) => tone.frequency)).toEqual([
      300, 220,
    ]);
  });

  it('plays the selected motif for the event regardless of the master pack, and None is silent', () => {
    const prefs: SoundPreferenceInput = {
      soundPack: 'crisp',
      soundVolume: 80,
      soundByEvent: { agent: 'soft', permissions: 'none', questions: 'pack', errors: 'default' },
    };
    const softAgent = recordingAudio();
    expect(playSoundForPreferences('agent', prefs, () => softAgent.context)).toBe(true);
    expect(softAgent.frequencies).toEqual([523.25, 659.25]);
    expect(softAgent.gainValues[0]).toBeCloseTo(0.8, 6);

    const mutedFactory = vi.fn(() => recordingAudio().context);
    expect(playSoundForPreferences('permissions', prefs, mutedFactory)).toBe(false);
    expect(mutedFactory).not.toHaveBeenCalled();

    const packQuestion = recordingAudio();
    expect(playSoundForPreferences('questions', prefs, () => packQuestion.context)).toBe(true);
    expect(packQuestion.frequencies).toEqual(
      soundTones('questions', 'crisp').map((tone) => tone.frequency),
    );

    const defaultErrors = recordingAudio();
    expect(playSoundForPreferences('errors', prefs, () => defaultErrors.context)).toBe(true);
    expect(defaultErrors.frequencies).toEqual([300, 220]);
  });

  it('honours volume 0 as a true mute for every choice, and playUiSound accepts an explicit choice', () => {
    const factory = vi.fn(() => recordingAudio().context);
    for (const kind of kinds) {
      for (const choice of choices) {
        expect(
          playSoundForPreferences(
            kind,
            prefsFor(kind, choice, 'crisp', { soundVolume: 0 }),
            factory,
          ),
        ).toBe(false);
      }
    }
    expect(factory).not.toHaveBeenCalled();

    const run = recordingAudio();
    expect(
      playUiSound('agent', () => run.context, { pack: 'crisp', volume: 100, choice: 'soft' }),
    ).toBe(true);
    expect(run.frequencies).toEqual([523.25, 659.25]);

    const noneFactory = vi.fn(() => recordingAudio().context);
    expect(
      playUiSound('agent', noneFactory, { pack: 'crisp', volume: 100, choice: 'none' }),
    ).toBe(false);
    expect(noneFactory).not.toHaveBeenCalled();
  });

  it('keeps Interface on its toggle and the master pack', () => {
    const on = recordingAudio();
    expect(
      playSoundForPreferences(
        'interface',
        {
          soundPack: 'crisp',
          soundVolume: 50,
          soundByEvent: { ...DEFAULT_SOUND_CHOICES, agent: 'soft' },
          soundInterface: true,
        },
        () => on.context,
      ),
    ).toBe(true);
    expect(on.frequencies).toEqual(
      soundTones('interface', 'crisp').map((tone) => tone.frequency),
    );
    expect(on.gainValues[0]).toBeCloseTo(0.5, 6);

    const offFactory = vi.fn(() => recordingAudio().context);
    expect(
      playSoundForPreferences(
        'interface',
        { soundPack: 'crisp', soundVolume: 50, soundByEvent: DEFAULT_SOUND_CHOICES, soundInterface: false },
        offFactory,
      ),
    ).toBe(false);
    expect(offFactory).not.toHaveBeenCalled();
  });

  it('preview helper auditions the event’s selected motif and respects None / volume 0', () => {
    const soft = recordingAudio();
    const prefs: SoundPreferenceInput = {
      soundPack: 'crisp',
      soundVolume: 60,
      soundByEvent: { ...DEFAULT_SOUND_CHOICES, agent: 'soft' },
    };
    expect(previewSoundForEvent('agent', prefs, () => soft.context)).toBe(true);
    expect(soft.frequencies).toEqual([523.25, 659.25]);
    expect(soft.gainValues[0]).toBeCloseTo(0.6, 6);

    const masterPack = recordingAudio();
    expect(
      previewSoundForEvent(
        'permissions',
        { ...prefs, soundByEvent: { ...DEFAULT_SOUND_CHOICES, permissions: 'pack' } },
        () => masterPack.context,
      ),
    ).toBe(true);
    expect(masterPack.frequencies).toEqual(
      soundTones('permissions', 'crisp').map((tone) => tone.frequency),
    );

    const factory = vi.fn(() => recordingAudio().context);
    expect(
      previewSoundForEvent(
        'errors',
        { ...prefs, soundByEvent: { ...DEFAULT_SOUND_CHOICES, errors: 'none' } },
        factory,
      ),
    ).toBe(false);
    expect(previewSoundForEvent('agent', { ...prefs, soundVolume: 0 }, factory)).toBe(false);
    expect(factory).not.toHaveBeenCalled();
  });

  it('labels each option, naming the current master pack on “Use sound pack”', () => {
    expect(soundChoiceLabel('pack', 'default')).toBe('Use sound pack — Default');
    expect(soundChoiceLabel('pack', 'crisp')).toBe('Use sound pack — Crisp');
    expect(soundChoiceLabel('default', 'crisp')).toBe('Default');
    expect(soundChoiceLabel('soft', 'crisp')).toBe('Soft');
    expect(soundChoiceLabel('crisp', 'default')).toBe('Crisp');
    expect(soundChoiceLabel('none', 'soft')).toBe('None');
    expect(soundChoiceLabel('bogus' as never, 'soft')).toBe('Use sound pack — Soft');
  });
});
