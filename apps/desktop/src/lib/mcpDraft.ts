import type { ComposerMcpPrompt } from '../contract';
import { matchMcpPromptDraft, type McpPromptDraftMatch } from './composer';

// Names produced by sanitize_prompt_component. Do not claim ordinary slash
// text, URLs, or absolute paths while protecting command arguments offline.
function token(draft: string): string | undefined {
  return /^\/([a-zA-Z0-9_-]+:[a-zA-Z0-9_-]+)(?:\s|$)/.exec(draft)?.[1];
}

/** A live draft keeps its first resolved target while its arguments change. */
export function bindMcpDraft(
  prior: ComposerMcpPrompt | null,
  draft: string,
  prompts: readonly ComposerMcpPrompt[],
): ComposerMcpPrompt | null {
  const command = token(draft);
  if (!command) return null;
  if (prior?.command === command) return prior;
  return prompts.find((p) => p.command === command) ?? null;
}

function samePrompt(a: ComposerMcpPrompt, b: ComposerMcpPrompt): boolean {
  return a.connection === b.connection && a.server === b.server && a.name === b.name &&
    a.command === b.command && a.arguments.length === b.arguments.length &&
    a.arguments.every((arg, i) => arg.name === b.arguments[i]?.name &&
      arg.required === b.arguments[i]?.required);
}

export function resolveMcpDraft(
  bound: ComposerMcpPrompt | null,
  draft: string,
  prompts: readonly ComposerMcpPrompt[],
): McpPromptDraftMatch | { error: string } | null {
  const command = token(draft);
  if (!command) return null;
  const match = matchMcpPromptDraft(draft, prompts);
  if (!match) return { error: 'That MCP prompt is unavailable. Reconnect the server or choose another command.' };
  if (!bound || !samePrompt(bound, match.prompt)) {
    return { error: 'The MCP prompt changed. Remove the command name and choose it again.' };
  }
  return match;
}
