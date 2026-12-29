import { homeDir } from '@tauri-apps/api/path';
import { isWindowsPlatform } from './tray';
import { validAccessWorkspace } from './workspaceAccess';

/** Propose a local user folder only. Never turn an invalid reply into a broader root. */
export function homeFolderPath(raw: unknown, windows: boolean): string | null {
  if (typeof raw !== 'string') return null;
  const path = (windows ? raw.replaceAll('\\', '/') : raw).replace(/\/$/, '');
  if (!validAccessWorkspace(path)) return null;
  if (windows) {
    if (!/^[A-Za-z]:\/[^/]/.test(path) || /[:<>|"?*]/.test(path.slice(2)) ||
        path.split('/').some(part => part.endsWith('.'))) return null;
  } else if (!/^\/[^/]/.test(path)) return null;
  return path;
}

export async function reviewHomeFolder(): Promise<string | null> {
  try {
    return homeFolderPath(await homeDir(), isWindowsPlatform());
  } catch {
    return null;
  }
}
