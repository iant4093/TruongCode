import type { PendingQuestion } from '../contract';

export function McpFormSource({ origin, id }: { origin: NonNullable<PendingQuestion['mcp']>; id: string }) {
  return (
    <div id={id} className="mcp-form-source" tabIndex={-1}>
      <div className="mcp-form-route">
        <span>Server <bdi>{origin.server}</bdi></span>
        <span>Tool <bdi>{origin.tool}</bdi></span>
      </div>
      <p><strong>Never enter secrets.</strong> <span>The server writes the questions and may repeat your answers.</span></p>
    </div>
  );
}

export function McpFormNotice({ conflict, onReturn }: { conflict?: boolean; onReturn?: () => void }) {
  return (
    <div className="mcp-form-notice" role="status">
      {conflict
        ? 'The request changed. Stop the turn to dismiss it safely.'
        : 'An MCP form is waiting in the requesting chat.'}
      {/* WebKit can skip native buttons unless their Tab stop is explicit. */}
      {!conflict && onReturn && <button type="button" className="button button-quiet" tabIndex={0} onClick={onReturn}>
        Open chat
      </button>}
    </div>
  );
}
