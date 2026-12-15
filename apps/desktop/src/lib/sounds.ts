// Small synthesized in-app chimes (T10) — Web Audio only, no binary assets.
// Each event has a short, quiet tone sequence; toggles live in Settings →
// Notifications (Sound effects). `soundEnabled` is pure; `playUiSound` is a
// best-effort no-op when Web Audio is unavailable (never throws).

import type { UiPreferences } from './preferences';

export type UiSoundKind = 'agent' | 'permissions' | 'errors' | 'interface';

export type SoundToggleKey =
  | 'soundAgent'
  | 'soundPermissions'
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
    description: 'Play a subtle chime when the agent is complete or needs attention.',
  },
  {
    kind: 'permissions',
    key: 'soundPermissions',
    label: 'Permissions',
    description: 'Play a subtle chime when a permission is required.',
  },
  {
    kind: 'errors',
    key: 'soundErrors',
    label: 'Errors',
    description: 'Play a subtle chime when an error occurs.',
  },
  {
    kind: 'interface',
    key: 'soundInterface',
    label: 'Interface',
    description: 'Play a subtle chime when the wordmark appears on a new thread.',
  },
];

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
 * Short, quiet two- or three-note chimes. Kept deliberately soft and brief
 * (<= 0.5s total) so they read as an interface cue rather than an alarm.
 */
export function soundTones(kind: UiSoundKind): SoundTone[] {
  switch (kind) {
    case 'agent':
      return [
        { frequency: 660, start: 0, duration: 0.12, type: 'sine', gain: 0.045 },
        { frequency: 880, start: 0.11, duration: 0.17, type: 'sine', gain: 0.04 },
      ];
    case 'permissions':
      return [
        { frequency: 520, start: 0, duration: 0.13, type: 'triangle', gain: 0.04 },
        { frequency: 660, start: 0.13, duration: 0.16, type: 'triangle', gain: 0.035 },
      ];
    case 'errors':
      return [
        { frequency: 300, start: 0, duration: 0.16, type: 'sine', gain: 0.045 },
        { frequency: 220, start: 0.15, duration: 0.22, type: 'sine', gain: 0.04 },
      ];
    case 'interface':
      return [{ frequency: 440, start: 0, duration: 0.1, type: 'sine', gain: 0.028 }];
  }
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

/**
 * Play a chime. Returns true when scheduled, false when Web Audio is missing or
 * fails (e.g. blocked by autoplay policy before any user gesture) — callers
 * treat this as best-effort and never surface errors.
 */
export function playUiSound(
  kind: UiSoundKind,
  createContext: () => AudioContext | null = defaultAudioContext,
): boolean {
  let context: AudioContext | null = null;
  try {
    context = createContext();
    if (context === null) return false;
    const now = context.currentTime;
    const tones = soundTones(kind);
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
      gain.connect(context.destination);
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
