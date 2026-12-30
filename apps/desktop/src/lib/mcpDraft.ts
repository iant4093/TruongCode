import type { ComposerMcpPrompt, McpPromptResult } from '../contract';
import type { WorkbenchState } from './workbench';
import type { PendingAttachment } from './attachments';
import { MAX_DRAFT_ENTRIES } from './drafts';
import { matchMcpPromptDraft, type McpPromptDraftMatch } from './composer';

// Names produced by sanitize_prompt_component. Do not claim ordinary slash
// text, URLs, or absolute paths while protecting command arguments offline.
function token(draft: string): string | undefined {
  return /^\/([a-zA-Z0-9_-]+:[a-zA-Z0-9_-]+)(?:\s|$)/.exec(draft)?.[1];
}

interface Binding {
  command: string;
  /** A restored command with no provable recipient must be reselected. */
  recipient: ComposerMcpPrompt | null;
}

type Owner = Pick<WorkbenchState, 'workspacePath' | 'activeSessionId' | 'activeSession'>;

function key(board: Owner): string {
  return JSON.stringify([board.workspacePath, board.activeSessionId, board.activeSession?.created_at]);
}

/** Hold identities only in memory. An alias may have been reassigned while a
 * draft was parked, even when the user never left the same workspace. */
export class McpDrafts {
  private readonly parked = new Map<string, Binding>();

  switch(previous: Owner, binding: Binding | null, next: Owner, draft: string): Binding | null {
    if (binding) {
      this.parked.set(key(previous), binding);
      if (this.parked.size > MAX_DRAFT_ENTRIES) {
        const first = this.parked.keys().next().value;
        if (first !== undefined) this.parked.delete(first);
      }
    }
    const saved = this.parked.get(key(next));
    this.parked.delete(key(next));
    const command = token(draft);
    if (!command) return null;
    return saved?.command === command ? saved : { command, recipient: null };
  }
}

/** A live draft keeps its first resolved target while its arguments change. */
export function bindMcpDraft(
  prior: Binding | null,
  draft: string,
  prompts: readonly ComposerMcpPrompt[],
): Binding | null {
  const command = token(draft);
  if (!command) return null;
  if (prior?.command === command) return prior;
  const recipient = prompts.find((p) => p.command === command);
  return recipient ? { command, recipient } : null;
}

function samePrompt(a: ComposerMcpPrompt, b: ComposerMcpPrompt): boolean {
  // Compare the complete row the host verifies in invoke_mcp_prompt. A
  // restored draft must never silently adopt a newly described argument.
  return a.connection === b.connection && a.server === b.server && a.name === b.name &&
    a.command === b.command && a.title === b.title && a.description === b.description &&
    a.hint === b.hint && a.arguments.length === b.arguments.length &&
    a.arguments.every((arg, i) => arg.name === b.arguments[i]?.name &&
      arg.required === b.arguments[i]?.required && arg.description === b.arguments[i]?.description);
}

/** A rejected command whose original row is gone at recovery needs a fresh
 * choice, even if the alias later returns with the same name. */
export function restoreMcpBinding(binding: Binding | null, prompts: readonly ComposerMcpPrompt[]): Binding | null {
  const selected = binding?.recipient;
  return binding && selected && !prompts.some(prompt => samePrompt(selected, prompt))
    ? { command: binding.command, recipient: null }
    : binding;
}

export function resolveMcpDraft(
  bound: Binding | null,
  draft: string,
  prompts: readonly ComposerMcpPrompt[],
  pendingAttachments?: readonly PendingAttachment[],
): McpPromptDraftMatch | { error: string } | null {
  const command = token(draft);
  if (!command) return null;
  const match = matchMcpPromptDraft(draft, prompts, pendingAttachments);
  if (!match) return { error: 'That MCP prompt is unavailable. Reconnect the server or choose another command.' };
  if (bound?.recipient === null) {
    return { error: 'This draft was restored. Remove the command name and choose the MCP prompt again.' };
  }
  if (!bound || !samePrompt(bound.recipient, match.prompt)) {
    return { error: 'The MCP prompt changed. Remove the command name and choose it again.' };
  }
  return match;
}


export function checkedMcpResult(
  selected: ComposerMcpPrompt,
  latest: readonly ComposerMcpPrompt[],
  result: McpPromptResult,
): { text: string; overrides: null } | { error: string } {
  if (result.server !== selected.server || result.name !== selected.name ||
      !latest.some((prompt) => samePrompt(selected, prompt))) {
    return { error: 'The MCP prompt changed while loading. Nothing was sent.' };
  }
  if (result.truncated || !result.text.trim()) {
    return { error: 'The MCP server returned an incomplete prompt. Try a shorter request.' };
  }
  return { text: result.text, overrides: null };
}
