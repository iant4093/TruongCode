import { useId, useRef, useState } from 'react';
import { ChevronDown, GitFork } from 'lucide-react';
import type { ForkLink, ForkLinks } from '../lib/forkOrigin';

interface Props {
  links: ForkLinks;
  blocked?: string;
  onOpen: (id: string) => void;
}

/** Stable historical context, including for a fork that is now empty. */
export function ForkOrigin({ links, blocked, onOpen }: Props) {
  const [expanded, setExpanded] = useState(false);
  const toggle = useRef<HTMLButtonElement>(null);
  const listId = useId();
  const { source, copies } = links;

  function chatLink(item: ForkLink, kind: 'source' | 'copy') {
    return (
      <button type="button" className="fork-chat-link" disabled={!!blocked}
        aria-label={'Open ' + kind + ' chat ' + item.title + '. ' + item.summary}
        title={blocked ?? (item.title + ' · ' + item.summary)} onClick={() => onOpen(item.id)}>
        <bdi dir="auto">{item.title}</bdi>
        <span>{item.summary}</span>
      </button>
    );
  }

  return (
    <nav aria-label="Related chats" className="fork-origin" onKeyDown={(event) => {
      if (!expanded || event.key !== 'Escape' || event.nativeEvent.isComposing) return;
      event.preventDefault();
      event.stopPropagation();
      setExpanded(false);
      toggle.current?.focus();
    }}>
      <div className="fork-origin-row">
        <GitFork size={13} aria-hidden="true" />
        {source && <><span>Forked from</span>{chatLink(source, 'source')}</>}
        {copies.length > 0 && (
          <button type="button" className="fork-copies-toggle" ref={toggle}
            aria-expanded={expanded} aria-controls={listId} onClick={() => setExpanded(!expanded)}>
            {copies.length} {copies.length === 1 ? 'fork' : 'forks'}
            <ChevronDown size={12} aria-hidden="true" />
          </button>
        )}
      </div>
      {copies.length > 0 && (
        <ul id={listId} aria-label="Direct forks" hidden={!expanded}>
          {expanded && copies.map((copy) => <li key={copy.id}>{chatLink(copy, 'copy')}</li>)}
        </ul>
      )}
    </nav>
  );
}
