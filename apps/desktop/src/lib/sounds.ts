// Small synthesized in-app chimes (T10, extended by T40 and T99) — Web Audio
// only, no binary assets. Each event has a short, quiet tone sequence; the
// sound choice, sound pack and master volume live in Settings → Notifications
// (Sound effects). `soundEnabled` / `resolveSoundChoice` / `soundTonesFor` are
// pure; `playUiSound` is a best-effort no-op when Web Audio is unavailable
// (never throws).
//
// T40 adds three named packs (Default = the original chimes, Soft, Crisp) with
// distinct synthesized patterns per event kind plus a 0–100 volume applied
// through a Web Audio master GainNode. Volume 0 is a true mute: no context is
// created and `playUiSound` returns false. No audio-file import is supported.
//
// T99 adds per-event selection for Agent / Permissions / Questions / Errors:
// each can follow the master pack ('pack'), pin one of the three built-in
// packs ('default' / 'soft' / 'crisp'), or be silent ('none'). The Interface
// chime stays a boolean toggle and follows the master pack, as in T40.

export type UiSoundKind = 'agent' | 'permissions' | 'questions' | 'errors' | 'interface';

/** T99: the four event kinds with a per-event sound choice. */
export type SoundEventKind = 'agent' | 'permissions' | 'questions' | 'errors';
export const SOUND_EVENT_KINDS: readonly SoundEventKind[] = [
  'agent',
  'permissions',
  'questions',
  'errors',
];

/**
 * T99: per-event choice.
 * - `pack` — follow the master Sound pack's motif for this event (T40 behavior).
 * - `default` / `soft` / `crisp` — play that built-in pack's motif for this event
 *   regardless of the master pack.
 * - `none` — silent.
 */
export type SoundChoice = 'pack' | 'default' | 'soft' | 'crisp' | 'none';

/** T99: every event kind always has a choice (missing/corrupt → `pack`). */
export type SoundChoices = Record<SoundEventKind, SoundChoice>;

/** T99: default choices — every event follows the master sound pack. */
export const DEFAULT_SOUND_CHOICES: SoundChoices = {
  agent: 'pack',
  permissions: 'pack',
  questions: 'pack',
  errors: 'pack',
};

/** Interface sounds stay a plain on/off toggle (T10/T40/T99) rather than a choice. */
export type SoundToggleKey = 'soundInterface';

export const SOUND_EVENT_ROWS: ReadonlyArray<{
  kind: SoundEventKind;
  label: string;
  description: string;
}> = [
  {
    kind: 'agent',
    label: 'Agent',
    description: 'Chime when the agent finishes.',
  },
  {
    kind: 'permissions',
    label: 'Permissions',
    description: 'Chime when permission is required.',
  },
  {
    kind: 'questions',
    label: 'Questions',
    description: 'Chime when the agent asks a question.',
  },
  {
    kind: 'errors',
    label: 'Errors',
    description: 'Chime on errors.',
  },
];

export const SOUND_INTERFACE_ROW: {
  kind: 'interface';
  key: SoundToggleKey;
  label: string;
  description: string;
} = {
  kind: 'interface',
  key: 'soundInterface',
  label: 'Interface',
  description: 'Play a subtle chime when the wordmark appears on a new thread.',
};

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

// ---------------------------------------------------------------------------
// Per-event choices (T99)
// ---------------------------------------------------------------------------

/** T99: selectable per-event options, in menu order. */
export const SOUND_CHOICE_OPTIONS: ReadonlyArray<{ id: SoundChoice; label: string }> = [
  { id: 'pack', label: 'Use sound pack' },
  { id: 'default', label: 'Default' },
  { id: 'soft', label: 'Soft' },
  { id: 'crisp', label: 'Crisp' },
  { id: 'none', label: 'None' },
];

export const SOUND_CHOICE_IDS: readonly SoundChoice[] = SOUND_CHOICE_OPTIONS.map(
  (option) => option.id,
);

/**
 * Validate a stored per-event choice. Unknown/missing/corrupt values clamp to
 * the default `'pack'` (follow the master pack) rather than throwing.
 */
export function normalizeSoundChoice(value: unknown): SoundChoice {
  return typeof value === 'string' && (SOUND_CHOICE_IDS as readonly string[]).includes(value)
    ? (value as SoundChoice)
    : 'pack';
}

/**
 * Label for one option in a per-event select. `'pack'` names the current master
 * pack so each row shows what “Use sound pack” will actually play.
 */
export function soundChoiceLabel(
  choice: SoundChoice,
  masterPack: unknown = DEFAULT_SOUND_PACK,
): string {
  switch (normalizeSoundChoice(choice)) {
    case 'pack':
      return `Use sound pack — ${soundPackFor(masterPack).label}`;
    case 'default':
      return 'Default';
    case 'soft':
      return 'Soft';
    case 'crisp':
      return 'Crisp';
    default:
      return 'None';
  }
}

/**
 * Preferences consumed by sound resolution. Every field is optional so legacy
 * callers/tests that only pass pack + volume keep working (missing
 * `soundByEvent` resolves to `'pack'`, the T40 behavior).
 */
export interface SoundPreferenceInput {
  soundPack?: SoundPackId | string | null;
  soundVolume?: number;
  soundByEvent?: Partial<Record<SoundEventKind, SoundChoice>> | null;
  soundInterface?: boolean;
}

/**
 * T99: effective choice for one event kind. Event kinds read
 * `soundByEvent[kind]` (missing/invalid → `'pack'`); Interface keeps its T10
 * boolean toggle: on → follow the master pack, off → silent.
 */
export function resolveSoundChoice(prefs: SoundPreferenceInput, kind: UiSoundKind): SoundChoice {
  if (kind === 'interface') return prefs.soundInterface === true ? 'pack' : 'none';
  return normalizeSoundChoice(prefs.soundByEvent?.[kind]);
}

/**
 * T99: the concrete pack that will play for `kind`, or null when silent.
 * `'pack'` resolves to the master pack; a pinned choice ignores the master.
 */
export function resolveSoundPack(
  prefs: SoundPreferenceInput,
  kind: UiSoundKind,
): SoundPackId | null {
  const choice = resolveSoundChoice(prefs, kind);
  if (choice === 'none') return null;
  if (choice === 'pack') return normalizeSoundPack(prefs.soundPack);
  return choice;
}

/**
 * T99: tone sequence for an explicit choice + master pack. `'none'` → `[]`,
 * `'pack'` → the master pack's motif for `kind`, a pinned pack → that pack's
 * motif for `kind`. Always returns fresh copies.
 */
export function soundTonesFor(
  kind: UiSoundKind,
  choice: SoundChoice,
  masterPack: unknown = DEFAULT_SOUND_PACK,
): SoundTone[] {
  const resolved = normalizeSoundChoice(choice);
  if (resolved === 'none') return [];
  return soundTones(kind, resolved === 'pack' ? masterPack : resolved);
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

/**
 * True when this event will make a sound — its resolved choice is not `'none'`
 * (T99), or the Interface toggle is on. Volume 0 is a separate master mute;
 * `playUiSound` returns false without creating an AudioContext.
 */
export function soundEnabled(prefs: SoundPreferenceInput, kind: UiSoundKind): boolean {
  return resolveSoundChoice(prefs, kind) !== 'none';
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
  /** Master pack used for the `'pack'` choice (and Interface); invalid → Default. */
  pack?: SoundPackId | string | null;
  /** Master volume 0–100 (clamped; 0 = muted, no audio context is created). */
  volume?: number;
  /**
   * T99: explicit per-event choice. Defaults to `'pack'` (the master pack), so
   * pre-T99 callers keep their behavior. `'none'` is a true mute.
   */
  choice?: SoundChoice;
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
  const choice = normalizeSoundChoice(options.choice ?? 'pack');
  const volume = clampSoundVolume(options.volume ?? DEFAULT_SOUND_VOLUME);
  if (choice === 'none' || volume <= 0) return false;
  let context: AudioContext | null = null;
  try {
    context = createContext();
    if (context === null) return false;
    const now = context.currentTime;
    const tones = soundTonesFor(kind, choice, options.pack);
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
 * Play `kind` using the stored per-event choice, master pack + volume (T99).
 * A `'none'` choice (or Interface toggle off) is silent; `'pack'` follows
 * `soundPack`; a pinned pack ignores it. Session mute is still gated by the
 * caller (App `maybePlaySound`).
 */
export function playSoundForPreferences(
  kind: UiSoundKind,
  prefs: SoundPreferenceInput,
  createContext: () => AudioContext | null = defaultAudioContext,
): boolean {
  return playUiSound(kind, createContext, {
    choice: resolveSoundChoice(prefs, kind),
    pack: prefs.soundPack,
    volume: prefs.soundVolume,
  });
}

/**
 * T99: Settings → Notifications per-row Preview. Auditions the motif the
 * currently stored choice resolves to for `kind` (master pack for `'pack'`, the
 * pinned pack for `'default' | 'soft' | 'crisp'`, nothing for `'none'`) at the
 * master volume. A `None` row or volume 0 is a true mute (no AudioContext).
 */
export function previewSoundForEvent(
  kind: SoundEventKind,
  prefs: SoundPreferenceInput,
  createContext: () => AudioContext | null = defaultAudioContext,
): boolean {
  return playSoundForPreferences(kind, prefs, createContext);
}
