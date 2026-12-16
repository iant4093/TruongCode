// T65 — pure helpers for custom primary agents: composer picker labels, the
// `⌘.` / `⇧⌘.` cycle order and option badges. No React/DOM/Tauri here.

import type { AgentOption, ModelDto } from '../contract';
import { modelDisplayLabel } from './view';

/** Built-in default agentic primary: always present, implicit in `agents`. */
export const BUILD_AGENT_ID = 'build';
/** Display label for the built-in Build agent. */
export const BUILD_AGENT_LABEL = 'Build';

/** Human label for an agent id: `Build` or the custom agent's own name. */
export function agentDisplayName(agentId: string): string {
  return agentId === BUILD_AGENT_ID ? BUILD_AGENT_LABEL : agentId;
}

/** Cycle/picker order: Build first, then custom primary agents in host order. */
export function agentPickerIds(agents: readonly AgentOption[]): string[] {
  return [BUILD_AGENT_ID, ...agents.map((agent) => agent.name)];
}

/**
 * Next agent id in the cycle (wrap both ways). Returns `null` when there are no
 * custom primary agents — the caller treats that as a clean no-op (no toast),
 * matching OpenCode where `⌘.` does nothing without custom agents.
 */
export function nextAgentId(
  current: string,
  agents: readonly AgentOption[],
  reverse = false,
): string | null {
  if (agents.length === 0) return null;
  const order = agentPickerIds(agents);
  const index = order.indexOf(current);
  const from = index < 0 ? 0 : index;
  const delta = reverse ? -1 : 1;
  return order[(from + delta + order.length) % order.length] ?? null;
}

/**
 * Model badge for a custom primary option: the configured override resolved
 * through the catalog's friendly label, or `Automatic` when the agent follows
 * the chat model.
 */
export function agentModelBadge(
  agent: Pick<AgentOption, 'model'>,
  models: readonly ModelDto[],
): string {
  return agent.model === null ? 'Automatic' : modelDisplayLabel(models, agent.model);
}
