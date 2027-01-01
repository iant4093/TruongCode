import type { LocalFeature, SettingsOverview } from '../contract';

// These opt-ins share one idle-host save. Patch only the fields belonging
// to the chosen preference when the host confirms the change.
export const TOOL_OPT_INS = {
  openai_decisions: { veto: 'decisions_blocked', error: 'decisionsError', label: 'OpenAI classifications' },
  google_decisions: {
    veto: 'google_decisions_blocked', error: 'googleDecisionsError', label: 'Google classifications',
  },
  lsp_navigation: {
    veto: 'lsp_navigation_blocked', error: 'languageServersError', label: 'Language server navigation',
  },
  compatible_skills: {
    veto: 'compatible_skills_blocked', error: 'compatibleSkillsError', label: 'compatible project skills',
  },
  session_control: { veto: 'session_control_blocked', error: 'sessionControlError', label: 'chat handoffs' },
  anthropic_thinking_titles: {
    veto: 'thinking_titles_blocked', error: 'localFeatureError', label: 'Anthropic thinking titles',
  },
  anthropic_thinking_updates: {
    veto: 'thinking_updates_blocked', error: 'localFeatureError', label: 'Claude progress updates',
  },
  openai_responses_websocket: {
    veto: 'openai_responses_websocket_blocked', error: 'localFeatureError', label: 'OpenAI Responses WebSocket',
  },
  openai_concise_responses: {
    veto: 'openai_concise_responses_blocked', error: 'localFeatureError', label: 'Concise OpenAI responses',
  },
  mcp_app_views: { veto: 'mcp_app_views_blocked', error: 'localFeatureError', label: 'MCP App previews' },
} as const;

export type ToolOptIn = keyof typeof TOOL_OPT_INS;
export type GoogleDecisionControls = {
  enabled?: boolean;
  blocked: boolean;
  unsupported: boolean;
  locked: boolean;
  busy: boolean;
  error: string | null;
  onSet: (enabled: boolean) => void;
};

export type LocalFeatureControls = {
  overview: SettingsOverview | null;
  pending: boolean;
  error: string | null;
  onSet: (key: LocalFeature, enabled: boolean) => void;
};

export type ScopedOptIn = 'lsp_navigation' | 'compatible_skills' | 'google_decisions' | 'openai_decisions';

// Both new consent commands shipped together. Even a partial overview or a
// missing runtime identifies a host that must never use the old unbound save.
export function usesDecisionWorkspaces(settings: SettingsOverview | null): boolean {
  return !!settings && (Object.hasOwn(settings, 'openai_decisions_workspace') ||
    Object.hasOwn(settings, 'google_decisions') || Object.hasOwn(settings, 'google_decisions_blocked') ||
    Object.hasOwn(settings, 'google_decisions_workspace'));
}

export function scopedOptInMatches(
  settings: SettingsOverview | null, key: ScopedOptIn, workspace: string, requireDecisionWorkspace = true,
): boolean {
  if (!workspace || !settings || !hasOptInState(settings, key)) return false;
  if (key === 'openai_decisions' && !requireDecisionWorkspace) return !usesDecisionWorkspaces(settings);
  return settings[`${key}_workspace`] === workspace;
}

export function hasOptInState(settings: SettingsOverview | null, key: ToolOptIn): boolean {
  if (!settings) return false;
  const enabled = settings[key];
  if (typeof enabled !== 'boolean') return false;
  // Older hosts supported OpenAI classifications before reporting a veto.
  if (key === 'openai_decisions' && !usesDecisionWorkspaces(settings) &&
      !Object.hasOwn(settings, 'decisions_blocked')) return true;
  const blocked = settings[TOOL_OPT_INS[key].veto];
  // A project can veto navigation or have no routes even with the global switch off.
  if (key === 'lsp_navigation') return typeof blocked === 'boolean' && typeof settings.lsp_navigation_locked === 'boolean';
  return typeof blocked === 'boolean' && (enabled || !blocked);
}
