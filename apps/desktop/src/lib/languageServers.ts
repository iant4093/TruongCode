import type { LanguageServerRoute, SettingsOverview } from '../contract';
import { permissionWorkspaceMatches } from './settings';
import { validAccessWorkspace } from './workspaceAccess';

export interface LanguageServerStatus {
  workspace: string;
  enabled: boolean;
  blocked: boolean;
  locked: boolean;
  servers: LanguageServerRoute[];
}

export interface LanguageServerControls extends LanguageServerStatus {
  disabled: boolean;
  busy: boolean;
  pending: boolean;
  error: string | null;
  onSet: (enabled: boolean) => void;
}

/** Only disclose complete, current routing data from this host. A file type
 * belongs to one server even if that server is disabled. No probes or paths. */
export function languageServerStatus(
  settings: SettingsOverview | null, workspace: string,
): LanguageServerStatus | null {
  if (!settings || settings.lsp_navigation_workspace !== workspace || !validAccessWorkspace(workspace) ||
      !permissionWorkspaceMatches(settings, workspace)) return null;
  const { lsp_navigation: enabled, lsp_navigation_blocked: blocked, lsp_navigation_locked: locked,
    language_servers: routes } = settings;
  if (typeof enabled !== 'boolean' || typeof blocked !== 'boolean' || typeof locked !== 'boolean' ||
      !Array.isArray(routes) || routes.length > 35) return null;

  const servers: LanguageServerRoute[] = [];
  const ids = new Set<string>();
  const types = new Set<string>();
  for (const row of routes) {
    if (!row || typeof row.id !== 'string' || !/^[A-Za-z0-9+_-]{1,64}$/.test(row.id) || ids.has(row.id) ||
        typeof row.disabled !== 'boolean' || !Array.isArray(row.extensions) ||
        row.extensions.length > 64 || (!row.disabled && !row.extensions.length)) return null;
    ids.add(row.id);
    for (const ext of row.extensions) {
      if (typeof ext !== 'string' || !/^[a-z0-9+_-]{1,64}$/.test(ext) || types.has(ext)) return null;
      types.add(ext);
    }
    servers.push({ id: row.id, disabled: row.disabled, extensions: [...row.extensions] });
  }
  if (!blocked && servers.every((row) => row.disabled)) return null;
  return { workspace, enabled, blocked, locked, servers };
}
