import { historyKey } from './historyNamespace';

/** Profile-local shortcuts, never a default model or a source of route metadata. */
export interface RecentModel {
  id: string;
  provider: string;
}

export const RECENT_MODELS_KEY = historyKey('truongcode.ui.recentModels.v1');
const LIMIT = 5;

function identifier(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= 512 &&
    value === value.trim() && !/[\u0000-\u001f\u007f-\u009f]/.test(value);
}

/** Capture only the two catalog identifiers. Ignore any extra stored fields. */
export function normalizeRecentModels(value: unknown): RecentModel[] {
  const clean: RecentModel[] = [];
  if (!Array.isArray(value)) return clean;
  for (const row of value) {
    if (!row || typeof row !== 'object') continue;
    const { id, provider } = row;
    if (!identifier(id) || !identifier(provider) ||
        clean.some((entry) => entry.id === id && entry.provider === provider)) continue;
    clean.push({ id, provider });
    if (clean.length === LIMIT) break;
  }
  return clean;
}

// Keep history separate from general preferences. Saving an older settings
// form in another window must never put cleared models back in the list.
export function loadRecentModels(): RecentModel[] {
  try {
    const raw = localStorage.getItem(RECENT_MODELS_KEY);
    return raw && raw.length <= 32_768 ? normalizeRecentModels(JSON.parse(raw)) : [];
  } catch {
    return [];
  }
}

export function recordRecentModel(model: RecentModel): RecentModel[] {
  const entries = normalizeRecentModels([model, ...loadRecentModels()]);
  try {
    localStorage.setItem(RECENT_MODELS_KEY, JSON.stringify(entries));
  } catch {
    // Model selection has already succeeded. History is best effort.
  }
  return entries;
}

export function clearRecentModels(): boolean {
  try {
    localStorage.removeItem(RECENT_MODELS_KEY);
    return true;
  } catch {
    return false;
  }
}
