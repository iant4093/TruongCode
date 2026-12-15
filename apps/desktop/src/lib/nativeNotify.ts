// Thin wrapper over the official Tauri v2 notification plugin (T10).
//
// The plugin exposes the Web Notification API in the Tauri webview; in a plain
// browser preview the same calls fall back to the browser Notification API.
// Permission is requested lazily (first enabled notification / explicit retry)
// and denial is reported to the caller so Settings can show an inline hint
// instead of spamming failed sends.

import {
  isPermissionGranted,
  requestPermission,
  sendNotification,
} from '@tauri-apps/plugin-notification';
import {
  formatNotification,
  type DesktopNotificationKind,
  type NotificationContent,
  type NotificationContext,
} from './notifications';

export type NotificationPermissionResult = 'granted' | 'denied' | 'unsupported';
export type NotificationSendResult = {
  status: 'sent' | 'denied' | 'unsupported' | 'error';
  content: NotificationContent;
};

/** Check (and if needed request) OS permission to show desktop notifications. */
export async function ensureNotificationPermission(): Promise<NotificationPermissionResult> {
  try {
    if (typeof window === 'undefined' || typeof window.Notification === 'undefined') {
      return 'unsupported';
    }
    if (await isPermissionGranted()) return 'granted';
    const permission = await requestPermission();
    return permission === 'granted' ? 'granted' : 'denied';
  } catch {
    return 'unsupported';
  }
}

/** Send one short OS notification for a gated event. Never throws. */
export async function sendDesktopNotification(
  kind: DesktopNotificationKind,
  context: NotificationContext = {},
): Promise<NotificationSendResult> {
  const content = formatNotification(kind, context);
  const permission = await ensureNotificationPermission();
  if (permission !== 'granted') {
    return { status: permission === 'denied' ? 'denied' : 'unsupported', content };
  }
  try {
    sendNotification({ title: content.title, body: content.body });
    return { status: 'sent', content };
  } catch {
    return { status: 'error', content };
  }
}
