// Small synthesized in-app chimes (T10, extended by T40) — Web Audio only, no
// binary assets. Each event has a short, quiet tone sequence; toggles, the
// sound pack and the master volume live in Settings → Notifications (Sound
// effects). `soundEnabled` / `soundTones` are pure; `playUiSound` is a
// best-effort no-op when Web Audio is unavailable (never throws).
//
// T40 adds three named packs (Default = the original chimes, Soft, Crisp) with
// distinct synthesized patterns per event kind plus a 0–100 volume applied
// through a Web Audio master GainNode. Volume 0 is a true mute: no context is
// created and `playUiSound` returns false. No audio-file import is supported.

import type { UiPreferences } from './preferences';

export type UiSoundKind = 'agent' | 'permissions' | 'questions' | 'errors' | 'interface';

export type SoundToggleKey =
  | 'soundAgent'
  | 'soundPermissions'
  | 'soundQuestions'
  | 'soundErrors'
  | 'soundInterface';

export const SOUND_TOGGLES: ReadonlyArray<{
  kind: UiSoundKind;
  key: SoundToggleKey;
  label: string;
  description: string;
}> = [
  {
    kind: 'agent',
    key: 'soundAgent',
    label: 'Agent',
    description: 'Chime when the agent finishes.',
  },
  {
    kind: 'permissions',
    key: 'soundPermissions',
    label: 'Permissions',
    description: 'Chime when permission is required.',
  },
  {
    kind: 'questions',
    key: 'soundQuestions',
    label: 'Questions',
    description: 'Chime when the agent asks a question.',
  },
  {
    kind: 'errors',
    key: 'soundErrors',
    label: 'Errors',
    description: 'Chime on errors.',
  },
  {
    kind: 'interface',
    key: 'soundInterface',
    label: 'Interface',
    description: 'Play a subtle chime when the wordmark appears on a new thread.',
  },
];

// ---------------------------------------------------------------------------
// Packs + volume (T40)
// ---------------------------------------------------------------------------

export type SoundPackId = 'default' | 'soft' | 'crisp';

export interface SoundPack {
  id: SoundPackId;
  label: string;
  description: string;
}

export const DEFAULT_SOUND_PACK: SoundPackId = 'default';
/** 100 = the original T10 loudness (tone gains unchanged). */
export const DEFAULT_SOUND_VOLUME = 100;

export const SOUND_PACKS: readonly SoundPack[] = [
  {
    id: 'default',
    label: 'Default',
    description: 'Original two-note chimes.',
  },
  {
    id: 'soft',
    label: 'Soft',
    description: 'Rounded, quieter sine tones.',
  },
  {
    id: 'crisp',
    label: 'Crisp',
    description: 'Bright, short triangle cues.',
  },
] as const;

export const SOUND_PACK_IDS: readonly SoundPackId[] = SOUND_PACKS.map((pack) => pack.id);

/** Validate a stored pack id; unknown/missing → Default. */
export function normalizeSoundPack(value: unknown): SoundPackId {
  return typeof value === 'string' && (SOUND_PACK_IDS as readonly string[]).includes(value)
    ? (value as SoundPackId)
    : DEFAULT_SOUND_PACK;
}

/** The pack description shown in Settings. */
export function soundPackFor(value: unknown): SoundPack {
  const id = normalizeSoundPack(value);
  return SOUND_PACKS.find((pack) => pack.id === id) ?? SOUND_PACKS[0]!;
}

/**
 * Validate + clamp a stored volume to an integer 0–100. Non-numbers, NaN,
 * infinities and out-of-range values fall back / clamp rather than throw.
 */
export function clampSoundVolume(value: unknown): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return DEFAULT_SOUND_VOLUME;
  return Math.min(100, Math.max(0, Math.round(value)));
}

/** Linear Web Audio gain for a 0–100 volume (0 at mute, 1 at 100). */
export function soundVolumeScale(volume: number): number {
  return clampSoundVolume(volume) / 100;
}

/** Accessible value text for the volume slider (`Muted` at 0). */
export function soundVolumeLabel(volume: number): string {
  const clamped = clampSoundVolume(volume);
  return clamped === 0 ? 'Muted' : `${clamped}%`;
}

/** True when the user enabled the sound for this event. */
export function soundEnabled(prefs: Pick<UiPreferences, SoundToggleKey>, kind: UiSoundKind): boolean {
  const entry = SOUND_TOGGLES.find((toggle) => toggle.kind === kind);
  return entry ? prefs[entry.key] : false;
}

export interface SoundTone {
  frequency: number;
  /** Start offset in seconds from "now". */
  start: number;
  /** Duration in seconds. */
  duration: number;
  type: OscillatorType;
  gain: number;
}

/**
 * Short, quiet chimes per pack and event. Kept deliberately soft and brief
 * (<= 0.5s total) so they read as an interface cue rather than an alarm.
 * `default` is byte-for-byte the original T10 patterns.
 */
export const SOUND_PACK_TONES: Record<SoundPackId, Record<UiSoundKind, readonly SoundTone[]>> = {
  default: {
    agent: [
      { frequency: 660, start: 0, duration: 0.12, type: 'sine', gain: 0.045 },
      { frequency: 880, start: 0.11, duration: 0.17, type: 'sine', gain: 0.04 },
    ],
    permissions: [
      { frequency: 520, start: 0, duration: 0.13, type: 'triangle', gain: 0.04 },
      { frequency: 660, start: 0.13, duration: 0.16, type: 'triangle', gain: 0.035 },
    ],
    questions: [
      { frequency: 587.33, start: 0, duration: 0.1, type: 'sine', gain: 0.042 },
      { frequency: 739.99, start: 0.1, duration: 0.17, type: 'sine', gain: 0.038 },
    ],
    errors: [
      { frequency: 300, start: 0, duration: 0.16, type: 'sine', gain: 0.045 },
      { frequency: 220, start: 0.15, duration: 0.22, type: 'sine', gain: 0.04 },
    ],
    interface: [{ frequency: 440, start: 0, duration: 0.1, type: 'sine', gain: 0.028 }],
  },
  soft: {
    agent: [
      { frequency: 523.25, start: 0, duration: 0.16, type: 'sine', gain: 0.032 },
      { frequency: 659.25, start: 0.16, duration: 0.2, type: 'sine', gain: 0.028 },
    ],
    permissions: [
      { frequency: 392, start: 0, duration: 0.16, type: 'sine', gain: 0.03 },
      { frequency: 493.88, start: 0.16, duration: 0.2, type: 'sine', gain: 0.026 },
    ],
    questions: [
      { frequency: 440, start: 0, duration: 0.14, type: 'sine', gain: 0.03 },
      { frequency: 554.37, start: 0.14, duration: 0.2, type: 'sine', gain: 0.026 },
    ],
    errors: [
      { frequency: 246.94, start: 0, duration: 0.2, type: 'sine', gain: 0.034 },
      { frequency: 185, start: 0.2, duration: 0.24, type: 'sine', gain: 0.03 },
    ],
    interface: [{ frequency: 329.63, start: 0, duration: 0.14, type: 'sine', gain: 0.022 }],
  },
  crisp: {
    agent: [
      { frequency: 880, start: 0, duration: 0.07, type: 'triangle', gain: 0.042 },
      { frequency: 1174.66, start: 0.07, duration: 0.09, type: 'triangle', gain: 0.036 },
    ],
    permissions: [
      { frequency: 739.99, start: 0, duration: 0.08, type: 'triangle', gain: 0.04 },
      { frequency: 987.77, start: 0.09, duration: 0.1, type: 'triangle', gain: 0.034 },
      { frequency: 1174.66, start: 0.19, duration: 0.12, type: 'triangle', gain: 0.03 },
    ],
    questions: [
      { frequency: 659.25, start: 0, duration: 0.06, type: 'triangle', gain: 0.036 },
      { frequency: 830.61, start: 0.07, duration: 0.08, type: 'triangle', gain: 0.032 },
      { frequency: 987.77, start: 0.16, duration: 0.1, type: 'triangle', gain: 0.028 },
    ],
    errors: [
      { frequency: 392, start: 0, duration: 0.09, type: 'triangle', gain: 0.042 },
      { frequency: 293.66, start: 0.1, duration: 0.12, type: 'triangle', gain: 0.036 },
      { frequency: 220, start: 0.22, duration: 0.14, type: 'triangle', gain: 0.03 },
    ],
    interface: [
      { frequency: 659.25, start: 0, duration: 0.06, type: 'triangle', gain: 0.026 },
      { frequency: 987.77, start: 0.07, duration: 0.08, type: 'triangle', gain: 0.022 },
    ],
  },
};

/**
 * Tone sequence for `kind` in the selected pack (default pack when omitted).
 * Always returns a fresh copy so callers cannot mutate the registry.
 */
export function soundTones(kind: UiSoundKind, pack: unknown = DEFAULT_SOUND_PACK): SoundTone[] {
  const tones = SOUND_PACK_TONES[normalizeSoundPack(pack)][kind];
  return tones.map((tone) => ({ ...tone }));
}

type AudioContextCtor = new () => AudioContext;

function defaultAudioContext(): AudioContext | null {
  try {
    if (typeof window === 'undefined') return null;
    const Ctor =
      (window as unknown as { AudioContext?: AudioContextCtor; webkitAudioContext?: AudioContextCtor })
        .AudioContext ??
      (window as unknown as { webkitAudioContext?: AudioContextCtor }).webkitAudioContext;
    return Ctor ? new Ctor() : null;
  } catch {
    return null;
  }
}

export interface PlayUiSoundOptions {
  /** Pack to synthesize with (invalid → Default). */
  pack?: SoundPackId;
  /** Master volume 0–100 (clamped; 0 = muted, no audio context is created). */
  volume?: number;
}

/**
 * Play a chime with the selected pack through a master gain node. Returns true
 * when scheduled, false when muted (volume 0), disabled, or Web Audio is
 * missing/fails (e.g. blocked by autoplay policy before any user gesture) —
 * callers treat this as best-effort and never surface errors.
 */
export function playUiSound(
  kind: UiSoundKind,
  createContext: () => AudioContext | null = defaultAudioContext,
  options: PlayUiSoundOptions = {},
): boolean {
  const pack = normalizeSoundPack(options.pack);
  const volume = clampSoundVolume(options.volume ?? DEFAULT_SOUND_VOLUME);
  if (volume <= 0) return false;
  let context: AudioContext | null = null;
  try {
    context = createContext();
    if (context === null) return false;
    const now = context.currentTime;
    const tones = soundTones(kind, pack);
    // Master gain carries the user's volume (0–1); per-tone envelopes stay
    // relative so changing volume never reshapes the chime.
    const master = context.createGain();
    master.gain.setValueAtTime(soundVolumeScale(volume), now);
    master.connect(context.destination);
    let end = now;
    for (const tone of tones) {
      const oscillator = context.createOscillator();
      const gain = context.createGain();
      oscillator.type = tone.type;
      oscillator.frequency.setValueAtTime(tone.frequency, now + tone.start);
      gain.gain.setValueAtTime(0.0001, now + tone.start);
      gain.gain.exponentialRampToValueAtTime(tone.gain, now + tone.start + 0.012);
      gain.gain.exponentialRampToValueAtTime(0.0001, now + tone.start + tone.duration);
      oscillator.connect(gain);
      gain.connect(master);
      oscillator.start(now + tone.start);
      oscillator.stop(now + tone.start + tone.duration + 0.02);
      end = Math.max(end, now + tone.start + tone.duration + 0.04);
    }
    // Close the short-lived context once the chime has finished so repeated
    // events do not leak audio contexts.
    globalThis.setTimeout(() => {
      try {
        void context?.close();
      } catch {
        /* ignore */
      }
    }, Math.ceil((end - now + 0.1) * 1000));
    return true;
  } catch {
    try {
      void context?.close();
    } catch {
      /* ignore */
    }
    return false;
  }
}

/**
 * Play `kind` using the stored pack + volume. The per-event enable toggle and
 * session mute are gated by the caller (`soundEnabled` / App `maybePlaySound`),
 * exactly as before T40.
 */
export function playSoundForPreferences(
  kind: UiSoundKind,
  prefs: Pick<UiPreferences, 'soundPack' | 'soundVolume'>,
  createContext: () => AudioContext | null = defaultAudioContext,
): boolean {
  return playUiSound(kind, createContext, { pack: prefs.soundPack, volume: prefs.soundVolume });
}
