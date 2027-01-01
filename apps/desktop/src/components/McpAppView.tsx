import { useRef, useState } from 'react';
import { AppWindow, Loader2 } from 'lucide-react';
import { openMcpAppView, type McpAppLink } from '../contract';

/** A click authorizes one read. A failed IPC error can contain server
 * text so the row reports only a fixed local message. */
export function McpAppView({ link }: { link: McpAppLink & { openReview?: () => Promise<void> } }) {
  const flight = useRef(false);
  const [phase, setPhase] = useState<'ready' | 'loading' | 'failed'>('ready');
  const loading = phase === 'loading';
  async function open(review = false) {
    if (flight.current) return;
    flight.current = true;
    setPhase('loading');
    try {
      if (review && link.openReview) await link.openReview();
      else await openMcpAppView(link.session_id, link.id);
      setPhase('ready');
    } catch {
      setPhase('failed');
    } finally {
      flight.current = false;
    }
  }
  return (
    <div className="tool-app-preview">
      <button
        type="button"
        className="button button-quiet tool-preview-open"
        aria-disabled={loading}
        aria-busy={loading}
        aria-label={loading ? 'Opening app view' : 'Open read-only app from ' + link.server}
        title="Read the app from this MCP server in an isolated window. Tool calls and external resources are blocked."
        onClick={() => void open()}
      >
        {loading ? <Loader2 size={13} className="spin" aria-hidden="true" /> : <AppWindow size={13} aria-hidden="true" />}
        {loading ? 'Opening…' : 'Open app view'}
      </button>
      {link.openReview && (
        <button type="button" className="button button-quiet tool-preview-open"
          aria-disabled={loading}
          aria-label={'Open app from ' + link.server + ' with chat review'}
          title="Open offline and review proposed messages or context in this chat. Each request needs your approval."
          onClick={() => void open(true)}
        >Open with chat review</button>
      )}
      {phase === 'failed'
        ? <span role="status">Could not open the view. Check the connection or run the tool again.</span>
        : <span>{link.openReview ? 'Offline' : 'Read-only'} · <bdi>{link.server}</bdi></span>}
    </div>
  );
}
