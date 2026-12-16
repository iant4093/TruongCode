// Pure notification policy + formatting (T10).
//
// Desktop notifications only fire while the app is unfocused or hidden and only
// for events the user enabled in Settings → Notifications. Content is short,
// never includes prompts or credentials, and session titles are sanitized +
// lightly redacted before they reach the OS notification centre. No DOM/Tauri
// access here so vitest can lock the gating + formatting down.

import type { UiPreferences } from './preferences';

export type DesktopNotificationKind = 'agent' | 'permissions' | 'questions' | 'errors';

export const NOTIFICATION_APP_NAME = 'TruongCode';

export interface NotificationContext {
  /** Friendly session title for turn-complete / turn-failed bodies. */
  sessionTitle?: string | null;
  /** Human tool/action label for permission-required bodies (e.g. `Edit files`). */
  toolLabel?: string | null;
}

export interface NotificationContent {
  title: string;
  body: string;
}

type NotifyPrefs = Pick<
  UiPreferences,
  'notifyAgent' | 'notifyPermissions' | 'notifyQuestions' | 'notifyErrors'
>;

/** The preference key backing each notification kind. */
export function notificationToggle(prefs: NotifyPrefs, kind: DesktopNotificationKind): boolean {
  switch (kind) {
    case 'agent':
      return prefs.notifyAgent;
    case 'permissions':
      return prefs.notifyPermissions;
    case 'questions':
      return prefs.notifyQuestions;
    case 'errors':
      return prefs.notifyErrors;
  }
}

/**
 * Gate for OS notifications: the kind's toggle must be ON, the session must not
 * be muted (T31: mute or a muted root silences OS notifications and sounds —
 * `sessionState.isSessionSilenced` resolves the root before calling), and the
 * app must be away (window unfocused, or the page hidden). A focused window
 * never raises a notification, even if the user enabled the toggle.
 */
export function shouldSendDesktopNotification({
  kind,
  prefs,
  windowFocused,
  documentHidden,
  muted = false,
}: {
  kind: DesktopNotificationKind;
  prefs: NotifyPrefs;
  windowFocused: boolean;
  documentHidden: boolean;
  /** True when the session is muted (or under a muted root): never notify. */
  muted?: boolean;
}): boolean {
  if (muted) return false;
  return notificationToggle(prefs, kind) && (documentHidden || !windowFocused);
}

/** True for stop reasons that should count as an error notification. */
export function isErrorStopReason(reason: string | null | undefined): boolean {
  return reason === 'error' || reason === 'max_steps';
}

// Key-shaped tokens are scrubbed even from titles (a session title can be
// auto-generated from a prompt). Never include full prompts in notifications.
const SECRET_PATTERN =
  /\b(?:sk-[A-Za-z0-9_-]{8,}|sk-or-v1-[A-Za-z0-9_-]{8,}|AIza[0-9A-Za-z_-]{16,}|gsk_[A-Za-z0-9_-]{8,}|xai-[A-Za-z0-9_-]{8,}|fw_[A-Za-z0-9_-]{8,})\b/g;

/** Collapse whitespace, scrub key-shaped tokens, cap length, and fall back when empty. */
export function sanitizeNotificationText(
  value: string | null | undefined,
  fallback: string,
  maxLength = 120,
): string {
  const cleaned = (value ?? '')
    .replace(SECRET_PATTERN, '[redacted]')
    .replace(/\s+/g, ' ')
    .trim();
  const text = cleaned.length > 0 ? cleaned : fallback;
  if (text.length <= maxLength) return text;
  return `${text.slice(0, Math.max(0, maxLength - 1)).trimEnd()}…`;
}

/**
 * Short OS-notification content per event:
 *   agent       → `Turn complete — <session title>`
 *   permissions → `Permission required — <tool label>`
 *   questions   → `The agent has a question.`
 *   errors      → `Turn failed — <session title>`
 * Always titled `TruongCode`; never includes prompt text, question text,
 * arguments or paths.
 */
export function formatNotification(
  kind: DesktopNotificationKind,
  context: NotificationContext = {},
): NotificationContent {
  const title = sanitizeNotificationText(context.sessionTitle, 'Untitled session');
  const tool = sanitizeNotificationText(context.toolLabel, 'Action', 60);
  switch (kind) {
    case 'agent':
      return { title: NOTIFICATION_APP_NAME, body: `Turn complete — ${title}` };
    case 'permissions':
      return { title: NOTIFICATION_APP_NAME, body: `Permission required — ${tool}` };
    case 'questions':
      // Deliberately generic: question prompts/options/custom answers can hold
      // private project detail, so the OS notification never includes them.
      return { title: NOTIFICATION_APP_NAME, body: 'The agent has a question.' };
    case 'errors':
      return { title: NOTIFICATION_APP_NAME, body: `Turn failed — ${title}` };
  }
}
