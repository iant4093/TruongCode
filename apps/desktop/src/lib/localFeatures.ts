import type { LocalFeature, SettingsOverview } from '../contract';

// These opt-ins share one idle-host save. Patch only the fields belonging
// to the chosen preference when the host confirms the change.
export const TOOL_OPT_INS = {
  openai_decisions: { veto: 'decisions_blocked', error: 'decisionsError', label: 'OpenAI classifications' },
  compatible_skills: {
    veto: 'compatible_skills_blocked', error: 'compatibleSkillsError', label: 'compatible project skills',
  },
  session_control: { veto: 'session_control_blocked', error: 'sessionControlError', label: 'chat handoffs' },
  anthropic_thinking_titles: {
    veto: 'thinking_titles_blocked', error: 'localFeatureError', label: 'Anthropic thinking titles',
  },
  mcp_app_views: { veto: 'mcp_app_views_blocked', error: 'localFeatureError', label: 'MCP App previews' },
} as const;

export type ToolOptIn = keyof typeof TOOL_OPT_INS;
export type LocalFeatureControls = {
  overview: SettingsOverview | null;
  pending: boolean;
  error: string | null;
  onSet: (key: LocalFeature, enabled: boolean) => void;
};

export function hasOptInState(settings: SettingsOverview | null, key: ToolOptIn): boolean {
  const enabled = settings?.[key];
  if (typeof enabled !== 'boolean') return false;
  // Older hosts supported OpenAI classifications before reporting a veto.
  if (key === 'openai_decisions') return true;
  const blocked = settings?.[TOOL_OPT_INS[key].veto];
  return typeof blocked === 'boolean' && (enabled || !blocked);
}
