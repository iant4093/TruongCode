import { useId, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { ChevronRight, ExternalLink, Globe } from 'lucide-react';
import type { FileNavigation } from '../lib/fileNavigation';
import { pluralize } from '../lib/format';
import type { TurnView } from '../lib/ledger';
import { turnSources } from '../lib/turnSources';

/** Local disclosure. No remote icons, native anchors or speculative requests. */
export function TurnSources({ turn, navigation }: { turn: TurnView; navigation: FileNavigation }) {
  const { pages, limited } = useMemo(() => turnSources(turn), [turn]);
  const panelId = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLOListElement>(null);
  // App gives navigation a new identity on every workspace or session change.
  const [expandedFor, setExpandedFor] = useState<FileNavigation | null>(null);
  const open = expandedFor === navigation;
  if (!pages.length) return null;

  function onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (!open || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey ||
        event.nativeEvent.isComposing) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      setExpandedFor(null);
      trigger.current?.focus();
      return;
    }
    if (!['ArrowUp', 'ArrowDown', 'Home', 'End'].includes(event.key)) return;
    const links = Array.from(list.current?.querySelectorAll<HTMLButtonElement>('button') ?? []);
    // Preserve native scrolling if all entries are informational.
    if (!links.length) return;
    const i = links.findIndex((button) => button === event.target);
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? links.length - 1
      : event.key === 'ArrowDown' ? i + 1 : i - 1;
    event.preventDefault();
    event.stopPropagation();
    (links[next] ?? trigger.current)?.focus();
  }

  return (
    <div className="turn-sources" data-quote-ignore="true" onKeyDown={onKeyDown}>
      <button
        type="button"
        className="turn-sources-toggle"
        ref={trigger}
        aria-expanded={open}
        aria-controls={open ? panelId : undefined}
        onClick={() => setExpandedFor(open ? null : navigation)}
      >
        <Globe size={13} aria-hidden="true" />
        {pluralize(pages.length, 'source')}
        <ChevronRight size={12} aria-hidden="true" />
      </button>
      {open && (
        <div className="turn-sources-panel" id={panelId}>
          <p>Search results and pages opened by the agent. The reply may cite only some of them.</p>
          <ol aria-label="Web sources" ref={list} tabIndex={0}>
            {pages.map(({ host, destination, found, opened }, i) => (
              <li key={destination ?? i}>
                {destination ? (
                  <button
                    type="button"
                    className="turn-source-link"
                    aria-label={'Open ' + host + ', source ' + (i + 1)}
                    onClick={(event) => {
                      if (event.button !== 0 || !event.currentTarget.isConnected) return;
                      navigation.open({ kind: 'external', url: destination }, event.currentTarget);
                    }}
                  >
                    <bdi>{host}</bdi>
                    <ExternalLink size={12} aria-hidden="true" />
                  </button>
                ) : <bdi>{host}</bdi>}
                <span>{opened ? (found ? 'Found and opened' : 'Opened') : 'Search result'}</span>
              </li>
            ))}
          </ol>
          {pages.some((page) => !page.destination) && (
            <p>Some addresses are hidden. Links with query parameters stay private.</p>
          )}
          {limited && <p>More results may be available in the tool details.</p>}
        </div>
      )}
    </div>
  );
}
