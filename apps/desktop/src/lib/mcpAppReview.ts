import { useLayoutEffect, useMemo, useRef, useState } from 'react';
import { openMcpAppChat, type McpAppDetails, type McpAppLink, type McpAppNotice } from '../contract';
import { stageLocalContext, type PendingAttachment } from './attachments';

interface Connection {
  link: McpAppLink;
  notice?: McpAppNotice;
}

interface Scope {
  active: boolean;
  current?: Connection;
  opening?: Connection;
}

export interface AppRequest {
  id: string;
  link: McpAppLink;
  context: boolean;
  current: () => boolean;
}

export function ownsRequest(request: AppRequest, data: McpAppDetails) {
  const { link, id, context } = request;
  return data.id === id && link.id === data.view_id && link.session_id === data.session_id &&
    link.tool === data.tool && link.server === data.server && context === data.context;
}

export function attachAppContext(files: readonly PendingAttachment[], data: McpAppDetails) {
  const name = data.server.replace(/[^a-z0-9_-]+/gi, '-').slice(0, 72);
  return stageLocalContext(files, {
    media_type: 'text/plain',
    name: 'MCP-' + (name || 'app') + '-context.txt',
    data: data.text,
    size: new TextEncoder().encode(data.text).length,
  }, false, () => 'mcp-context-' + data.id);
}

/** New chat, document, restored tab, view expiry or replacement invalidates
 * the old subscription. A failed open keeps the previous one alive. */
export function useMcpAppReview(links: readonly McpAppLink[] | undefined, owner: string) {
  const scope = useMemo((): Scope => ({ active: false }), [links, owner]);
  const [pending, setPending] = useState<{ scope: Scope; requests: AppRequest[] }>();
  const opening = useRef<Connection | undefined>(undefined);

  useLayoutEffect(() => {
    scope.active = true;
    return () => {
      scope.active = false;
      if (opening.current === scope.opening) opening.current = undefined;
      scope.opening = scope.current = undefined;
    };
  }, [scope]);

  const views = useMemo(() => links?.map((link) => ({
    ...link,
    async openReview() {
      if (!scope.active || opening.current) throw new Error('App view unavailable.');
      const connection: Connection = { link };
      scope.opening = opening.current = connection;
      const refresh = () => {
        if (!scope.active || scope.current !== connection) return;
        const requests: AppRequest[] = [];
        for (const kind of ['message', 'context'] as const) {
          const id = connection.notice?.[kind];
          if (connection.notice?.closed || !id) continue;
          requests.push({
            id, link, context: kind === 'context',
            current: () => scope.active && scope.current === connection &&
              !connection.notice?.closed && connection.notice?.[kind] === id,
          });
        }
        setPending({ scope, requests });
      };
      try {
        await openMcpAppChat(link.session_id, link.id, (notice) => {
          if (!scope.active || connection.notice?.closed ||
              (scope.current !== connection && scope.opening !== connection)) return;
          connection.notice = notice;
          refresh();
        });
        if (scope.active && scope.opening === connection) {
          scope.current = connection;
          refresh();
        }
      } finally {
        if (scope.opening === connection) scope.opening = undefined;
        if (opening.current === connection) opening.current = undefined;
      }
    },
  })), [links, scope]);

  return { views, requests: pending?.scope === scope ? pending.requests : [] };
}
