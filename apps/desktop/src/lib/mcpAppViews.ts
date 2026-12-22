import { useEffect, useMemo, useState } from 'react';
import { listMcpAppViews, type McpAppLink } from '../contract';
import type { ToolStepView, TurnView } from './ledger';

function completed(tool: ToolStepView): boolean {
  return !!tool.messageId && !!tool.callId && !tool.isError && !tool.truncated &&
    tool.status === 'completed' && tool.images.length === 0;
}

/** Call IDs may be reused on a later assistant step. Never attach an
 * action by tool name or call ID alone, or guess between duplicates. */
export function matchingView(
  links: readonly McpAppLink[], session: string, tool: ToolStepView, tools: readonly ToolStepView[],
): McpAppLink | undefined {
  if (!completed(tool)) return;
  const same = (link: McpAppLink) => link.session_id === session &&
    link.message_id === tool.messageId && link.call_id === tool.callId;
  const link = links.find(same);
  if (!link || !link.id || link.tool !== tool.name || !link.server ||
    !Number.isFinite(link.remaining_ms) || link.remaining_ms <= 0 ||
    links.some((other) => other !== link && (other.id === link.id || same(other))) ||
    tools.some((other) => other !== tool && other.callId === tool.callId && other.messageId === tool.messageId)) return;
  return link;
}

interface Scope {
  session: string;
  turn: TurnView;
}

interface Ready {
  scope: Scope;
  links: McpAppLink[];
}

/** The native bridge releases TurnFinished after adopting the turn.
 * Query its local references once. No polls, tool calls or resource reads. */
export function useMcpAppViews(
  workspace: string, session: string | null, turn?: TurnView,
): readonly McpAppLink[] | undefined {
  const scope = useMemo((): Scope | null =>
    workspace && session && turn?.status === 'completed' && turn.tools.some(completed)
      ? { session, turn } : null, [workspace, session, turn]);
  const [ready, setReady] = useState<Ready | null>(null);
  useEffect(() => {
    if (!scope) {
      setReady(null);
      return;
    }
    let current = true;
    let expiry: ReturnType<typeof setTimeout> | undefined;
    const start = performance.now();
    void listMcpAppViews(scope.session).then((links) => {
      if (!current || !Array.isArray(links) || !links.length) return;
      const tools = scope.turn.tools;
      const eligible = links.filter((link) => tools.some((tool) =>
        matchingView(links, scope.session, tool, tools) === link));
      if (!eligible.length) return;
      const left = Math.min(...eligible.map((link) => link.remaining_ms)) - (performance.now() - start);
      if (left <= 0) return;
      setReady({ scope, links: eligible });
      expiry = setTimeout(() => { if (current) setReady(null); }, left);
    }).catch(() => { /* An unavailable link leaves the ordinary tool result intact. */ });
    return () => {
      current = false;
      clearTimeout(expiry);
    };
  }, [scope]);
  return ready?.scope === scope ? ready.links : undefined;
}
