// Collapsed, OpenCode-like tool summary for a consecutive run of tool calls.
//
// By default a run renders as one quiet line (`Used 4 tools · Read ×2, Edit,
// Bash`, or `Using Bash…` while a call is in flight) with a chevron that reveals
// the detailed rows. A `View diff` pill selects the newest diff and opens the
// inspector without expanding the group. `todowrite` rows are hidden entirely;
// the working plan lives in the inspector. Failures show a count. A nonzero
// process exit alone never opens a collapsed group.
import { useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { AlertTriangle, ChevronRight, CircleCheck, CircleSlash, CircleX, FileText, GitCompare, Loader2 } from 'lucide-react';
import { guardToolChangeKey, timelineTargets, toolChangeOpener, type PatchChange, type TimelineTargets } from '../lib/toolChange';
import { processFailed } from '../lib/toolOutcome';
import { readRequestLabel } from '../lib/toolRead';
import { patchCallSummary } from '../lib/toolPatchSummary';
import { fileTargetLabel, type FileNavigation } from '../lib/fileNavigation';
import { useTimelineDisclosure, type DisclosureControls } from '../lib/timelineDisclosure';
import { CANCELLED_TOOL_OUTCOME, unknownToolOutcome, visibleToolRows, type TurnView, type ToolStepView } from '../lib/ledger';
import type { Placement } from '../lib/timelineDetail';
import { newestDiffTool, summarizeTools } from '../lib/toolSummary';
import { pinnedToolHeading, revealFocusedTool } from '../lib/toolTimelinePosition';
import { toolGroupRef } from '../lib/toolDisclosure';
import { formatDuration, summarizeToolCall } from '../lib/format';
import { ToolElapsed } from './ElapsedTime';
import { ToolResultImageGrid } from './ToolResultImages';
import type { McpAppLink } from '../contract';
import { matchingView } from '../lib/mcpAppViews';
import { McpAppView } from './McpAppView';

const PREVIEW_LINES = 8;
const PREVIEW_CHARS = 720;

function previewFor(output: string): { text: string; truncated: boolean } {
  if (output.length === 0) {
    return { text: '', truncated: false };
  }
  const sample = output.slice(0, PREVIEW_CHARS + 1);
  const lines = sample.split('\n', PREVIEW_LINES + 1);
  if (lines.length <= PREVIEW_LINES && output.length <= PREVIEW_CHARS) {
    return { text: output, truncated: false };
  }
  const joined = lines.slice(0, PREVIEW_LINES).join('\n');
  const text = joined.length > PREVIEW_CHARS ? `${joined.slice(0, PREVIEW_CHARS - 1)}…` : joined;
  return { text, truncated: true };
}

export function ToolTimeline({
  tools,
  allTools = tools,
  turn,
  disclosures,
  activeLaunches,
  placement = 'grouped',
  appViews,
  selectedCallId,
  selectedTool,
  onSelectTool,
  navigation,
}: {
  tools: readonly ToolStepView[];
  /** Keep duplicate checks scoped to the complete turn when a run is split. */
  allTools?: readonly ToolStepView[];
  turn?: TurnView;
  disclosures?: DisclosureControls;
  activeLaunches?: ReadonlySet<ToolStepView>;
  placement?: Placement;
  appViews?: readonly McpAppLink[];
  selectedCallId: string | null;
  selectedTool?: ToolStepView;
  onSelectTool: (callId: string, tool: ToolStepView) => void;
  navigation?: FileNavigation;
}) {
  const listId = useId();
  const summary = summarizeTools(tools, activeLaunches);
  const rows = visibleToolRows(tools);
  // T75: a run that returned images (for example browser_screenshot) opens by
  // default so the attached thumbnails are visible without an extra click.
  const hasImages = rows.some((tool) => tool.images.length > 0);
  // Reveal the action, never fetch a document on render. The owner may
  // expire while this timeline remains mounted.
  const views = useMemo(() => {
    if (!appViews?.length || !navigation?.sessionId) return undefined;
    const matches = new Map<ToolStepView, McpAppLink>();
    for (const tool of tools) {
      if (tool.conflictingResults) continue;
      const link = matchingView(appViews, navigation.sessionId, tool, allTools);
      if (link) matches.set(tool, link);
    }
    return matches;
  }, [tools, allTools, appViews, navigation?.sessionId]);
  const hasView = !!views?.size;

  // Invocation errors, images and app views reveal themselves as they arrive.
  // User choices apply only to the exact, verified group of completed calls.
  const hasUnknown = rows.some(tool => tool.status === 'unknown');
  const invocationErrors = summary.errorCount && rows.filter(tool => tool.status === 'error' && !processFailed(tool)).length;
  const automatic = invocationErrors > 0 || summary.cancelledCount > 0 || hasImages || hasView || hasUnknown;
  const stable = !automatic && !summary.running && turn?.status === 'completed' ? turn : null;
  // Live calls retain their own manual state while tokens arrive. A
  // rebuilt durable group must prove its membership and contents again.
  const durable = disclosures && tools.every(tool => tool.resultId) ? allTools : undefined;
  const scope = useMemo(() => Symbol(), [
    disclosures, turn?.id, turn?.startedAt, placement, invocationErrors, summary.cancelledCount,
    hasImages, hasView, hasUnknown, durable,
  ]);
  const item = useMemo(() => disclosures && stable
    ? { kind: 'tools' as const, turn: stable, rows: tools, placement } : null, [disclosures, stable, tools, placement]);
  const [choice, setChoice] = useTimelineDisclosure(disclosures, item, scope);
  const open = choice.open ?? (automatic || placement === 'separate' || placement === 'expanded');
  const groupRef = useMemo(() => turn && open && tools.length > 1
    ? toolGroupRef(turn, tools) : undefined, [turn, open, tools, scope]);
  const closing = useRef<{ scope: symbol; restore: () => void } | null>(null);
  useLayoutEffect(() => {
    const pending = closing.current;
    closing.current = null;
    if (!open && pending?.scope === scope) pending.restore();
  }, [open, scope]);
  const latest = newestDiffTool(rows);
  const targets = useMemo(() => {
    const result = new Map<ToolStepView, TimelineTargets & { patch?: ReturnType<typeof patchCallSummary> }>();
    if (!open && !latest) return result;
    const seen = new Set<string>();
    const repeated = new Set<string>();
    for (const tool of allTools) {
      if (seen.has(tool.callId)) repeated.add(tool.callId);
      seen.add(tool.callId);
    }
    // A collapsed group exposes only the source of the selected diff.
    // Never substitute an earlier file if that change is unavailable.
    for (const tool of open ? tools : latest ? [latest] : []) {
      if (tool.conflictingResults) continue;
      const workspace = navigation?.sessionId && tool.callId && !repeated.has(tool.callId)
        ? navigation.workspace : undefined;
      // An ambiguous row or inactive transcript gets a generic patch
      // label. Never fall back to showing its unverified arguments.
      const patch = open ? patchCallSummary(tool, navigation?.showReadRequests ? workspace : undefined) : undefined;
      if (workspace) result.set(tool, { ...timelineTargets(tool, workspace), patch });
      else if (patch) result.set(tool, { patch });
    }
    return result;
  }, [open, tools, allTools, latest, navigation]);
  const latestTargets = latest && !open ? targets.get(latest) : null;
  const source = latestTargets?.file;
  const diffHint = open || source ? 'Open the latest diff in the inspector'
    : latestTargets?.choices ? 'View the recorded diff or expand tool calls to choose a file.'
    : 'View the recorded diff. The current file is unavailable for this change.';
  // The collapsed label names the last visible running call. Never borrow
  // an older call's timestamp when the named call has no known start.
  const activeStart = summary.running && !open ? rows.reduce<number | null>(
    (start, row) => row.status === 'running' ? row.startedAt : start, null,
  ) : null;
  if (summary.total === 0) {
    return null;
  }

  return (
    <section
      className={`tool-timeline${open ? ' is-open' : ''}`}
      data-tool-group={open && rows.length > 1 || undefined}
      aria-label="Tool calls"
    >
      <div className="tool-summary-row">
        <button
          type="button"
          className="tool-summary-toggle"
          ref={groupRef}
          data-active-workers={summary.workers || undefined}
          aria-expanded={open}
          aria-controls={listId}
          title={open ? 'Hide tool calls' : 'Show tool calls'}
          onClick={event => {
            const restore = open && rows.length > 1 && pinnedToolHeading(event.currentTarget);
            closing.current = restore ? { scope, restore } : null;
            setChoice({ ...choice, open: !open });
          }}
        >
          <ChevronRight
            size={13}
            className="tool-summary-chevron"
            aria-hidden="true"
          />
          {summary.running && (
            <Loader2 size={13} className="spin tool-summary-spinner" aria-hidden="true" />
          )}
          <span className="tool-summary-label">{summary.label}</span>
          {activeStart !== null && <ToolElapsed start={activeStart} collapsed />}
          {summary.errorCount > 0 && (
            <span className="tool-summary-error">
              <CircleX size={12} aria-hidden="true" />
              {summary.errorCount} failed
            </span>
          )}
          {summary.cancelledCount > 0 && (
            <span className="tool-summary-cancelled">
              <CircleSlash size={12} aria-hidden="true" />
              {summary.cancelledCount} cancelled
            </span>
          )}
        </button>
        {latest && (
          <button
            key={JSON.stringify([latest.messageId, latest.resultId, latest.callId])}
            type="button"
            className="tool-view-diff"
            aria-label="View diff"
            aria-description={diffHint}
            title={diffHint}
            onClick={() => onSelectTool(latest.callId, latest)}
          >
            <GitCompare size={12} aria-hidden="true" />
            <span>View diff</span>
          </button>
        )}
        {latest && source && navigation && (
          <button
            type="button"
            className="tool-view-file"
            aria-label={'View file ' + source.path}
            title={fileTargetLabel(source)}
            onClick={(event) => navigation.open(source, event.currentTarget, latest)}
          >
            <FileText size={12} aria-hidden="true" />
            <span>View file</span>
          </button>
        )}
      </div>

      {open && (
        <ol id={listId} className="tool-steps" onFocus={event => revealFocusedTool(event.currentTarget, event.target)}>
          {rows.map((tool) => {
            const { file, change, choices, patch } = targets.get(tool) ?? {};
            const request = patch ?? (navigation?.showReadRequests && file
              ? readRequestLabel(tool, navigation.workspace, file) : undefined);
            const callSummary = tool.conflictingResults ? '' : request?.label ?? summarizeToolCall(tool.name, tool.arguments);
            const selected = selectedTool ? selectedTool === tool : selectedCallId === tool.callId;
            const cancelled = tool.status === 'cancelled';
            const workerRunning = tool.status === 'completed' && activeLaunches?.has(tool);
            const status = workerRunning ? 'running' : tool.status;
            const row = JSON.stringify([tool.messageId, tool.callId]);
            // A hidden activity can be inserted between calls in this very
            // group. Tie each choice to its row, never its visible index.
            const previewId = tool.resultId ? tool.seq : row;
            const previewOpen = choice.previews?.[previewId] ?? placement === 'expanded';
            const app = views?.get(tool);
            const preview = previewFor(tool.output);
            const hasPreview =
              tool.output.length > 0 ||
              tool.progress.length > 0 ||
              tool.isError ||
              tool.status === 'unknown' ||
              tool.truncated ||
              tool.images.length > 0;
            return (
              <li
                key={row}
                className={`tool-step${selected ? ' is-selected' : ''}${
                  tool.status === 'error' ? ' is-error' : ''
                }`}
              >
                <div className="tool-step-row">
                  <button
                    type="button"
                    className="tool-step-main"
                    aria-pressed={selected}
                    onClick={() => onSelectTool(tool.callId, tool)}
                    title="Open this tool call in the inspector"
                  >
                    <span className={`tool-status tool-status-${status}`} aria-hidden="true">
                      {status === 'running' ? (
                        <Loader2 size={14} className="spin" />
                      ) : tool.status === 'unknown' ? (
                        <AlertTriangle size={14} />
                      ) : cancelled ? (
                        <CircleSlash size={14} />
                      ) : tool.status === 'error' ? (
                        <CircleX size={14} />
                      ) : (
                        <CircleCheck size={14} />
                      )}
                    </span>
                    {workerRunning ? (
                      <span className="tool-name tool-worker-running" title="Launch completed. The background agent is still running.">
                        Agent running
                      </span>
                    ) : <span className="tool-name">{tool.name}</span>}
                    {request?.fields ? (
                      <span className="tool-summary tool-read-request row-wrap" title={callSummary}>
                        <bdi className="tool-summary mono" dir="ltr">{request.path}</bdi>
                        <span className="tabular">{request.fields}</span>
                      </span>
                    ) : callSummary && (
                      <span className="tool-summary mono" title={callSummary}>
                        {callSummary}
                      </span>
                    )}
                    {tool.exitCode !== undefined && (
                      <span className={`badge tool-tag tabular${tool.exitCode ? ' badge-danger' : ''}`}>
                        Exit {tool.exitCode}
                      </span>
                    )}
                    {tool.truncated && <span className="badge badge-warn tool-tag">Truncated</span>}
                    {!cancelled && tool.images.length > 0 && (
                      <span
                        className="badge tool-tag tool-image-badge"
                        title={`${tool.images.length} image${
                          tool.images.length === 1 ? '' : 's'
                        } attached to this tool result`}
                      >
                        {tool.images.length === 1 ? 'Image' : `${tool.images.length} images`}
                      </span>
                    )}
                    {tool.status === 'unknown' ? (
                      <span className="tool-duration tool-status-unknown" title={unknownToolOutcome(tool)}>Outcome unknown</span>
                    ) : cancelled ? (
                      <span className="tool-duration tool-status-cancelled" title={CANCELLED_TOOL_OUTCOME}>Cancelled</span>
                    ) : tool.status === 'running' ? <ToolElapsed start={tool.startedAt} /> : !workerRunning && (
                      <span className="tool-duration tabular">{formatDuration(tool.durationMs)}</span>
                    )}
                  </button>
                  {change && navigation && (
                    <button
                      key={toolChangeOpener(tool).key}
                      type="button"
                      className="icon-button tool-expand tool-open-change"
                      aria-label={'Show change in ' + change.path}
                      title={'Show change in ' + change.path}
                      onKeyDown={guardToolChangeKey}
                      onClick={event => {
                        if (event.defaultPrevented || event.button || event.detail > 1) return;
                        navigation.open({ ...change, opener: toolChangeOpener(tool) }, event.currentTarget);
                      }}
                    >
                      <GitCompare size={14} aria-hidden="true" />
                    </button>
                  )}
                  {file && navigation && (
                    <button
                      type="button"
                      className="icon-button tool-expand tool-open-file"
                      aria-label={fileTargetLabel(file)}
                      title={fileTargetLabel(file)}
                      onClick={(event) => navigation.open(file, event.currentTarget, tool)}
                    >
                      <FileText size={14} aria-hidden="true" />
                    </button>
                  )}
                  {hasPreview && (
                    <button
                      type="button"
                      className="icon-button tool-expand"
                      aria-expanded={previewOpen}
                      aria-label={
                        tool.status === 'unknown'
                          ? (previewOpen ? 'Hide' : 'Show') + (tool.conflictingResults
                            ? ' details about unmatched results for ' : ' details about the missing result for ') + tool.name
                          : previewOpen
                          ? `Hide ${tool.name} output preview`
                          : `Show ${tool.name} output preview`
                      }
                      title={tool.conflictingResults ? 'Unmatched result details'
                        : tool.status === 'unknown' ? 'Missing result details'
                        : previewOpen ? 'Hide output preview' : 'Preview output'}
                      onClick={() => setChoice({
                        ...choice, previews: { ...choice.previews, [previewId]: !previewOpen },
                      })}
                    >
                      <ChevronRight size={14} className={previewOpen ? 'chev-open' : undefined} />
                    </button>
                  )}
                </div>

                {app && <McpAppView key={app.id} link={app} />}
                {choices && navigation && (
                  <PatchChoices
                    key={JSON.stringify([navigation.workspace, navigation.sessionId, tool.messageId, tool.callId])}
                    choices={choices}
                    tool={tool}
                    navigation={navigation}
                  />
                )}

                {!cancelled && tool.images.length > 0 && (
                  <div className="tool-step-images">
                    <ToolResultImageGrid
                      images={tool.images}
                      testIdPrefix="tool-card-image"
                      label={`Tool-result images (${tool.images.length}) for ${tool.name}`}
                    />
                  </div>
                )}

                {previewOpen && (
                  <div className="tool-preview">
                    {tool.status === 'unknown' ? (
                      <div className="tool-preview-empty">{unknownToolOutcome(tool)}</div>
                    ) : cancelled ? (
                      <div className="tool-preview-empty">{CANCELLED_TOOL_OUTCOME}</div>
                    ) : tool.status === 'running' && tool.output.length === 0 ? (
                      tool.progress.length > 0 ? (
                        <pre className="tool-preview-pre">{tool.progress}</pre>
                      ) : (
                        <div className="tool-preview-empty">
                          Still running — output streams here when it lands.
                        </div>
                      )
                    ) : tool.output.length > 0 ? (
                      <>
                        <pre
                          className={`tool-preview-pre${tool.isError ? ' is-error' : ''}`}
                        >{`${preview.text}${preview.truncated ? '\n…' : ''}`}</pre>
                        <div className="tool-preview-foot">
                          <span className="muted">
                            {preview.truncated
                              ? 'Preview clipped — open the inspector for the full output.'
                              : `${tool.output.split('\n').length} lines · open the inspector for arguments and the full output.`}
                          </span>
                          {tool.isError && <span className="badge badge-danger">Error</span>}
                          {tool.truncated && (
                            <span className="badge badge-warn">Truncated by runtime</span>
                          )}
                          {!selected && (
                            <button
                              type="button"
                              className="button button-quiet tool-preview-open"
                              onClick={() => onSelectTool(tool.callId, tool)}
                            >
                              Open in inspector
                            </button>
                          )}
                        </div>
                      </>
                    ) : tool.images.length > 0 ? null : (
                      <div className="tool-preview-empty">No output recorded.</div>
                    )}
                  </div>
                )}
              </li>
            );
          })}
        </ol>
      )}
    </section>
  );
}

function patchPath(path: string) {
  const name = path.lastIndexOf('/') + 1;
  return (
    <bdi className="mono">
      {name > 0 && <span>{path.slice(0, name)}</span>}
      <span>{path.slice(name)}</span>
    </bdi>
  );
}

function PatchChoices({ choices, navigation, tool }: {
  choices: PatchChange[]; navigation: FileNavigation; tool: ToolStepView;
}) {
  const id = useId();
  const toggle = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLOListElement>(null);
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const focusOnOpen = useRef<number | null>(null);
  const tabStop = Math.min(active, choices.length - 1);

  // One tab stop per action, even at the 200-file review limit. Keep the
  // disclosure mounted so Escape from Review can return to the exact row.
  const focusRow = (index: number, source = false) => {
    const row = list.current?.children.item(index);
    const file = source && row?.querySelector<HTMLButtonElement>('.tool-open-file');
    (file || row?.querySelector<HTMLButtonElement>('.tool-open-change'))?.focus();
  };
  useLayoutEffect(() => {
    if (open && focusOnOpen.current !== null) focusRow(focusOnOpen.current);
    focusOnOpen.current = null;
    // The transcript follows the latest reply on resize. After the list
    // expands, keep the chosen control visible without moving focus again.
    const focused = document.activeElement;
    if (!open || !list.current || !focused || typeof ResizeObserver === 'undefined' ||
        (focused !== toggle.current && !list.current.contains(focused))) return;
    const observer = new ResizeObserver(() => {
      observer.disconnect();
      if (document.activeElement === focused) focused.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
    });
    observer.observe(list.current);
    return () => observer.disconnect();
  }, [open]);
  const onKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (event.altKey || event.metaKey || event.ctrlKey || event.shiftKey) return;
    const target = event.target;
    if (event.key === 'Escape' && open) {
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
      toggle.current?.focus();
      return;
    }
    const last = choices.length - 1;
    const fromToggle = target === toggle.current;
    let next: number;
    if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = last;
    else if (event.key === 'ArrowDown') next = fromToggle ? 0 : Math.min(active + 1, last);
    else if (event.key === 'ArrowUp') next = fromToggle ? last : Math.max(active - 1, 0);
    else return;
    event.preventDefault();
    event.stopPropagation();
    if (open) focusRow(next, target instanceof HTMLElement && target.classList.contains('tool-open-file'));
    else {
      focusOnOpen.current = next;
      setOpen(true);
    }
  };
  return (
    <div className="tool-patch" onKeyDown={onKeyDown}>
      <button type="button" className="tool-patch-toggle" ref={toggle}
        aria-expanded={open} aria-controls={open ? id : undefined} onClick={() => setOpen(!open)}>
        <ChevronRight size={13} aria-hidden="true" />
        {choices.length} changed files
      </button>
      {open && (
        <ol className="tool-patch-list" id={id} ref={list} aria-label="Files changed by this patch">
          {choices.map(({ target, file, status }, index) => (
            <li key={target.path} onFocus={() => setActive(index)}>
              <button key={toolChangeOpener(tool).key} type="button" className="tool-patch-path tool-open-change"
                tabIndex={index === tabStop ? 0 : -1}
                title={'Show change in ' + target.path}
                aria-label={'Show change in ' + target.path + ' (' + status + ')'}
                onKeyDown={guardToolChangeKey}
                onClick={event => {
                  if (event.defaultPrevented || event.button || event.detail > 1) return;
                  navigation.open({ ...target, opener: toolChangeOpener(tool) }, event.currentTarget);
                }}>
                <span className={'review-mark review-mark-' + status} aria-hidden="true">
                  {status === 'added' ? 'A' : status === 'deleted' ? 'D' : 'M'}
                </span>
                {patchPath(target.path)}
              </button>
              {file && (
                <button type="button" className="icon-button tool-expand tool-open-file"
                  tabIndex={index === tabStop ? 0 : -1}
                  title={fileTargetLabel(file)} aria-label={fileTargetLabel(file)}
                  onClick={(event) => navigation.open(file, event.currentTarget, tool)}>
                  <FileText size={14} aria-hidden="true" />
                </button>
              )}
            </li>
          ))}
        </ol>
      )}
    </div>
  );
}
