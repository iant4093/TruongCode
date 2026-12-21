// T116: pure presentation/validation helpers for Settings → Preferences →
// Web search. The provider preference itself is persisted by the Rust host in
// the global config `[websearch] provider`; these helpers only shape labels,
// query validation and key-status copy so the rules are unit-testable.

import type { WebsearchProviderId } from '../contract';

/** Maximum Test search query length (characters); mirrors the Rust host. */
export const WEBSEARCH_QUERY_MAX_CHARS = 200;

/** Placeholder/example query shown in the empty Test search input. */
export const WEBSEARCH_QUERY_PLACEHOLDER = 'OpenCode AI coding agent';

/** Default provider options in display order (`auto` first = default). */
export const WEBSEARCH_PROVIDER_OPTIONS: readonly {
  value: WebsearchProviderId;
  label: string;
}[] = [
  { value: 'auto', label: 'Auto — Tavily, then Exa' },
  { value: 'tavily', label: 'Tavily' },
  { value: 'exa', label: 'Exa' },
  { value: 'off', label: 'Off' },
];

/** Footnote shared by the default-provider and key-status rows. */
export const WEBSEARCH_KEY_GUIDANCE =
  'Both providers support keyless search.';

/** Text returned by the host-safe key status line. */
export function websearchKeyStatusLabel(isSet: boolean): string {
  return isSet ? 'set' : 'not set';
}

/** Coerce arbitrary host/older-overview values to a known provider id. */
export function normalizeWebsearchProvider(value: unknown): WebsearchProviderId {
  if (value === false || value === 'off') return 'off';
  return value === 'tavily' || value === 'exa' || value === 'auto' ? value : 'auto';
}

/** Human label for a provider preference (falls back to Auto). */
export function websearchProviderLabel(value: unknown): string {
  const normalized = normalizeWebsearchProvider(value);
  return (
    WEBSEARCH_PROVIDER_OPTIONS.find((option) => option.value === normalized)?.label ??
    'Auto — Tavily, then Exa'
  );
}

/** Short label for the provider that actually answered a test search. */
export function websearchProviderResultLabel(provider: unknown): string {
  return provider === 'tavily' ? 'Tavily' : provider === 'exa' ? 'Exa' : 'Unknown provider';
}

/** Helper copy under the provider selector explaining fallback and limits. */
export function websearchProviderSummary(value: WebsearchProviderId): string {
  switch (value) {
    case 'off':
      return 'Built-in search is off for all projects in the desktop app, TUI and CLI. Web fetch, browser tools and shell commands have separate permissions.';
    case 'tavily':
      return 'Send searches to Tavily only.';
    case 'exa':
      return 'Send searches to Exa only.';
    default:
      return 'Try Tavily first, then Exa if Tavily fails or returns no results. Skip rate-limited providers for up to five minutes.';
  }
}

/** Result of client-side Test search query validation. */
export type WebsearchQueryValidation =
  | { ok: true; query: string }
  | { ok: false; error: string };

/**
 * Validate the Test search query exactly like the Rust host: trimmed, 1–200
 * characters, no control characters. The empty state disables the button, so
 * its message is only shown if validation is called directly.
 */
export function validateWebsearchQuery(raw: string): WebsearchQueryValidation {
  const query = raw.trim();
  if (query.length === 0) {
    return { ok: false, error: 'Enter a search query to test.' };
  }
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f-\u009f]/.test(query)) {
    return { ok: false, error: 'Search query must not contain control characters.' };
  }
  const length = Array.from(query).length;
  if (length > WEBSEARCH_QUERY_MAX_CHARS) {
    return {
      ok: false,
      error: `Search query is too long (${length} characters); maximum is ${WEBSEARCH_QUERY_MAX_CHARS}.`,
    };
  }
  return { ok: true, query };
}

/** Latency label, e.g. `540 ms`. */
export function websearchLatencyLabel(latencyMs: number): string {
  const safe = Number.isFinite(latencyMs) ? Math.max(0, Math.round(latencyMs)) : 0;
  return `${safe} ms`;
}

/** Result-count label, e.g. `8 results` / `1 result`. */
export function websearchResultCountLabel(count: number): string {
  const safe = Number.isFinite(count) ? Math.max(0, Math.round(count)) : 0;
  return `${safe} ${safe === 1 ? 'result' : 'results'}`;
}

/**
 * Human fallback note for the result panel. The backend supplies a body-free
 * note like `Tavily: rate limited (HTTP 429)`; we only prefix it with
 * `Fell back to Exa — ` so the copy reads naturally. Returns null when there
 * was no fallback.
 */
export function websearchFallbackLabel(result: {
  fallback: boolean;
  fallback_note: string | null;
  provider?: unknown;
}): string | null {
  if (!result.fallback) return null;
  const target = websearchProviderResultLabel(result.provider);
  const reason = result.fallback_note?.trim();
  return reason ? `Fell back to ${target} — ${reason}` : `Fell back to ${target}`;
}
