import { useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { ChevronRight, ExternalLink, Globe } from 'lucide-react';
import type { FileNavigation } from '../lib/fileNavigation';
import { pluralize } from '../lib/format';
import type { TurnView } from '../lib/ledger';
import { turnSourceReport, type WebStep } from '../lib/turnSources';

const STEP_PAGE = 10;

function WebSteps({ steps, onMatch }: { steps: WebStep[]; onMatch: (position: number) => void }) {
  const [start, setStart] = useState(0);
  const offset = start < steps.length ? start : 0;
  const end = Math.min(offset + STEP_PAGE, steps.length);
  const rows = useRef<HTMLOListElement>(null);

  function move(to: number) {
    if (to < 0 || to >= steps.length) return;
    setStart(to);
    if (rows.current) rows.current.scrollTop = 0;
  }

  return <div className="turn-web-steps">
    {steps.length > STEP_PAGE && (
      <div className="turn-step-controls">
        <button type="button" className="button" aria-disabled={!offset}
          onClick={() => move(offset - STEP_PAGE)}>Previous</button>
        <span role="status" className="tabular">Steps {offset + 1}–{end} of {steps.length}</span>
        <button type="button" className="button" aria-disabled={end === steps.length}
          onClick={() => move(end)}>Next</button>
      </div>
    )}
    <ol aria-label="Web steps" ref={rows} start={offset + 1} tabIndex={0}>
      {steps.slice(offset, end).map(({ kind, outcome, references }, i) => (
        <li key={offset + i}>
          {kind}
          <span className={outcome === 'Failed' ? 'web-step-failed' : undefined}>
            {outcome === 'Completed' && !references.length ? 'No listed pages' : outcome}
          </span>
          {references.map(position => (
            <button key={position} className="button" type="button"
              aria-label={'Locate source ' + position + ' from step ' + (offset + i + 1)}
              onClick={() => onMatch(position)}>Source {position}</button>
          ))}
        </li>
      ))}
    </ol>
  </div>;
}

/** Local disclosure. No remote icons, native anchors or speculative requests. */
export function TurnSources({ turn, navigation }: { turn: TurnView; navigation: FileNavigation }) {
  const { pages, steps, limited } = useMemo(() => turnSourceReport(turn), [turn]);
  const panelId = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLOListElement>(null);
  // App gives navigation a new identity on every workspace or session change.
  const [expandedFor, setExpandedFor] = useState<{
    navigation: FileNavigation; turn: string; prompt: string; details: boolean;
  } | null>(null);
  const open = expandedFor?.navigation === navigation && expandedFor.turn === turn.id &&
    expandedFor.prompt === turn.request?.id;
  const prompt = turn.request?.id;
  const available = !!steps.length && !!prompt;
  useLayoutEffect(() => {
    if ((!open || !available) && expandedFor) setExpandedFor(null);
  }, [open, available, expandedFor]);
  if (!available || !prompt) return null;
  const label = pluralize(steps.length, 'web step');

  function locate(position: number) {
    const target = list.current?.children.item(position - 1);
    if (target instanceof HTMLElement) target.focus();
  }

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
    if (event.target !== trigger.current && !list.current?.contains(event.target as Node)) return;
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
        onClick={() => setExpandedFor(open ? null : { navigation, turn: turn.id, prompt, details: false })}
      >
        <Globe size={13} aria-hidden="true" />
        {pages.length ? pluralize(pages.length, 'source') : label}
        <ChevronRight size={12} aria-hidden="true" />
      </button>
      {open && (
        <div className="turn-sources-panel" id={panelId}>
          {pages.length ? <p>Search results and pages opened by the agent. The reply may cite only some of them.</p>
            : <p>No pages could be listed for this turn.</p>}
          {pages.length > 0 && <ol aria-label="Web sources" ref={list} tabIndex={0}>
            {pages.map(({ host, destination, found, opened }, i) => (
              <li key={destination ?? i} tabIndex={-1}>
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
          </ol>}
          {pages.some((page) => !page.destination) && (
            <p>Some addresses are hidden. Links with query parameters stay private.</p>
          )}
          {limited && <p>More results may be available in the tool details.</p>}
          {pages.length > 0 && <button type="button" className="turn-steps-toggle"
            aria-expanded={expandedFor.details}
            onClick={() => setExpandedFor({ ...expandedFor, details: !expandedFor.details })}>
            {expandedFor.details ? 'Hide ' : 'Review '}{label}
            <ChevronRight size={12} aria-hidden="true" />
          </button>}
          {(!pages.length || expandedFor.details) && <WebSteps steps={steps} onMatch={locate} />}
        </div>
      )}
    </div>
  );
}
