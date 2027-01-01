import { useId, useLayoutEffect, useRef, useState } from 'react';
import { AppWindow, ChevronDown, ChevronRight } from 'lucide-react';
import { inspectMcpAppRequest, resolveMcpAppRequest, type McpAppDetails } from '../contract';
import { ownsRequest, type AppRequest } from '../lib/mcpAppReview';

interface Props {
  request: AppRequest;
  related?: AppRequest;
  available: boolean;
  canApprove: (details: McpAppDetails) => boolean;
  approve: (details: McpAppDetails, include?: McpAppDetails) => Promise<void>;
  onError: (message: string) => void;
}

/** Keep the request outside the editor. Expanding it must be deliberate.
 * No Markdown, rich previews, URL handling or server-provided controls. */
export function McpAppReview({ request, related, available, canApprove, approve, onError }: Props) {
  const { context, link, id } = request;
  const [details, setDetails] = useState<McpAppDetails>();
  const [extra, setExtra] = useState<McpAppDetails>();
  const [include, setInclude] = useState(false);
  const [busy, setBusy] = useState(false);
  const [ready, setReady] = useState(false);
  const [failed, setFailed] = useState(false);
  const preview = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const active = useRef(false);
  const revision = useRef(0);
  const flight = useRef(false);
  const kind = context ? 'context' : 'message';
  useLayoutEffect(() => {
    active.current = true;
    return () => { active.current = false; };
  }, []);
  useLayoutEffect(() => {
    if (details && available) cancel.current?.focus({ preventScroll: true });
  }, [details]);
  useLayoutEffect(() => {
    if (!available) {
      revision.current++;
      setReady(false);
      setDetails(undefined);
    }
  }, [available]);

  // A refreshed selection needs its own preview and explicit consent.
  // Never pair it with a checkbox left over from an older proposal.
  useLayoutEffect(() => {
    setReady(false);
    setInclude(false);
    setExtra(undefined);
  }, [related?.id, available, details]);

  function collapse() {
    setDetails(undefined);
    setReady(false);
    trigger.current?.focus({ preventScroll: true });
  }

  async function act(choice: 'review' | 'extra' | 'decline' | 'approve') {
    if (flight.current || !active.current || !available || !request.current()) return;
    if (choice === 'review' && details) return collapse();
    if (choice === 'approve' && (!details || !ready || !ownsRequest(request, details) || !canApprove(details))) return;
    if (choice === 'approve' && include && (!extra || !related?.current() ||
        !ownsRequest(related, extra) || !canApprove(extra))) return;
    const seen = revision.current;
    flight.current = true;
    setBusy(true);
    setFailed(false);
    try {
      if (choice === 'review') {
        const data = await inspectMcpAppRequest(id);
        if (!active.current || seen !== revision.current || !request.current()) return;
        if (!ownsRequest(request, data)) throw new Error('Request changed.');
        setDetails(data);
        setReady(false);
      } else if (choice === 'extra') {
        if (!details || !related?.current()) return;
        setReady(false);
        const selected = await inspectMcpAppRequest(related.id);
        if (!active.current || seen !== revision.current || !request.current() || !related.current()) return;
        if (!ownsRequest(related, selected) || selected.view_id !== details.view_id ||
            selected.session_id !== details.session_id) throw new Error('Request changed.');
        setExtra(selected);
        setInclude(false);
      } else if (choice === 'decline') {
        await resolveMcpAppRequest(id, 'decline');
      } else if (details) {
        await approve(details, include ? extra : undefined);
      }
    } catch {
      if (active.current && request.current()) {
        setFailed(true);
        collapse();
      } else if (choice === 'approve') {
        onError(context ? 'Could not add app context. Check the current draft.' :
          'Could not confirm the app message. Check the chat before trying again.');
      }
    } finally {
      flight.current = false;
      if (active.current) setBusy(false);
    }
  }

  const locked = busy || !available;
  const expanded = !!details && available;
  return (
    <section className="mcp-app-request" aria-label={'App ' + kind + ' from ' + link.server}
      onKeyDown={(event) => {
        if (event.key === 'Escape' && expanded && !busy) {
          event.stopPropagation();
          event.preventDefault();
          collapse();
        } else if (event.key === 'Enter' && event.repeat) {
          event.preventDefault();
        }
      }}>
      <div className="mcp-request-actions">
        <AppWindow size={14} aria-hidden="true" />
        <span role="status"><bdi>{link.server}</bdi> proposed {context ? 'context' : 'a message'}</span>
        <button type="button" className="button button-quiet" ref={trigger}
          aria-expanded={expanded} aria-controls={expanded ? preview : undefined} disabled={locked}
          onClick={() => void act('review')}>
          {expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          {expanded ? 'Hide' : 'Review ' + kind}
        </button>
        <button type="button" className="button button-quiet" ref={cancel} disabled={locked}
          onClick={() => void act('decline')}>Decline</button>
      </div>
      {failed && <span role="alert">Request unavailable. Check this chat or reopen the app.</span>}
      {details && expanded && (
        <div className="mcp-request-details" id={preview}>
          <span>From <bdi>{link.server}</bdi> · <bdi>{link.tool}</bdi></span>
          {details.text && <pre dir="auto" tabIndex={0} aria-label={'Proposed ' + kind}>{details.text}</pre>}
          {details.images.map((image, i) => (
            <img key={i} src={'data:' + image.media_type + ';base64,' + image.data}
              alt={'Proposed image ' + (i + 1) + ' of ' + details.images.length} />
          ))}
          {!context && related?.current() && (extra && ownsRequest(related, extra) ? (
            <>
              <span>Context from <bdi>{link.server}</bdi></span>
              <pre dir="auto" tabIndex={0} aria-label="Context for this message">{extra.text}</pre>
              <label><input type="checkbox" checked={include} disabled={locked || !canApprove(extra)}
                onChange={(event) => {
                  event.currentTarget.focus({ preventScroll: true });
                  setInclude(event.target.checked);
                  setReady(false);
                }} /> Include this context in the message</label>
            </>
          ) : (
            <button type="button" className="button button-quiet" disabled={locked}
              onClick={() => void act('extra')}>Review optional context</button>
          ))}
          <span>{context ? 'Adds a text attachment to your draft. You can remove it before sending.' :
            <>Sends {include ? 'this message with the reviewed context' : 'just this message'} to <bdi>{details.agent}</bdi> · <bdi>{details.model}</bdi> in {details.mode} mode. Your draft stays separate.</>}
          </span>
          <div className="mcp-request-actions">
            <label><input type="checkbox" checked={ready} disabled={locked}
              onChange={(event) => {
                // WebKit does not always focus a checkbox clicked with the pointer.
                event.currentTarget.focus({ preventScroll: true });
                setReady(event.target.checked);
              }} /> I reviewed this {kind}</label>
            <button type="button" className="button button-primary"
              disabled={locked || !ready || !canApprove(details)} onClick={() => void act('approve')}>
              {context ? 'Add to draft' : 'Send message'}
            </button>
          </div>
        </div>
      )}
    </section>
  );
}
