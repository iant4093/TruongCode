import { isTimelineHiddenTool, type ToolStepView, type TurnView } from './ledger';

/** Provider call IDs can repeat within one request, even in two adjacent
 * steps. Keep identifiers only, never a second copy of the selected tool. */
export interface ToolOwner {
  request: string | null;
  assistant: string | null;
  result?: string;
  name: string;
}

export function resolveTool(
  turns: readonly TurnView[], callId: string | null, owner?: ToolOwner | null, clicked?: ToolStepView,
): { tool: ToolStepView; owner: ToolOwner } | null {
  if (!callId || owner === null) return null;
  let found = null;
  for (const turn of turns) {
    for (const tool of turn.tools) {
      if (tool.callId !== callId || (clicked && clicked !== tool)) continue;
      const request = turn.request?.id ?? null;
      if (owner && (owner.assistant !== tool.messageId || owner.name !== tool.name ||
          (owner.result !== undefined && owner.result !== tool.resultId) ||
          ((owner.request !== null || owner.result !== undefined) && owner.request !== request))) continue;
      if (found || isTimelineHiddenTool(tool.name)) return null;
      found = { tool, owner: { request, assistant: tool.messageId, result: tool.resultId, name: tool.name } };
    }
  }
  return found;
}
