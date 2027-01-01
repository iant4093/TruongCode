// Inspector body (T72: the **Inspector** tab of the unified Workspace dock).
// Shows the selected tool call (status, duration, target summary, arguments,
// output and unified diff) followed by the working plan, LSP diagnostics and
// workspace warnings. The dock owns the tab strip, close control and width;
// this panel no longer renders its own heading/close button.
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import {
  AlertTriangle,
  ChevronDown,
  ChevronUp,
  CheckCircle2,
  Circle,
  CircleDot,
  CircleSlash,
  CircleX,
  Info,
  Lightbulb,
  Wrench,
} from 'lucide-react';
import type {
  DiagnosticSeverity,
  LspDiagnostic,
  TodoItem,
  TodoStatus,
} from '../contract';
import {
  CANCELLED_TOOL_OUTCOME,
  countDiagnostics,
  unknownToolOutcome,
  todoProgress,
  type ToolStepView,
} from '../lib/ledger';
import {
  DIAGNOSTIC_FILES, DIAGNOSTIC_ROWS, diagnosticFile, diagnosticLocation, type DiagnosticTarget,
} from '../lib/lspDiagnostic';
import type { TodoSummary } from '../lib/todos';
import { formatDuration, summarizeToolCall } from '../lib/format';
import { timelineTargets } from '../lib/toolChange';
import { readRequestLabel } from '../lib/toolRead';
import { patchCallSummary } from '../lib/toolPatchSummary';
import { toolStatusLabel, toolStatusTone } from '../lib/view';
import { DiffView } from './DiffView';
import { InspectorFind, type InspectorTextActions } from './InspectorFind';
import type { InspectorPane } from '../lib/inspectorText';
import { useInspectorFiles, type InspectorDiffJump } from '../lib/inspectorDiff';
import { ToolResultImageGrid } from './ToolResultImages';
import { NoticeBanner } from './Notice';
import { Badge, EmptyState, Spinner } from './ui';

function statusIcon(status: ToolStepView['status']) {
  switch (status) {
    case 'cancelled':
      return <CircleSlash size={15} aria-hidden="true" />;
    case 'unknown':
      return <AlertTriangle size={15} aria-hidden="true" />;
    case 'running':
      return <Spinner size={15} />;
    case 'error':
      return <CircleX size={15} aria-hidden="true" />;
    case 'completed':
      return <CheckCircle2 size={15} aria-hidden="true" />;
  }
}

function SeverityIcon({ severity }: { severity: DiagnosticSeverity }) {
  switch (severity) {
    case 'error':
      return <CircleX size={14} aria-hidden="true" />;
    case 'warning':
      return <AlertTriangle size={14} aria-hidden="true" />;
    case 'information':
      return <Info size={14} aria-hidden="true" />;
    case 'hint':
      return <Lightbulb size={14} aria-hidden="true" />;
  }
}

function TodoIcon({ status }: { status: TodoStatus }) {
  switch (status) {
    case 'completed':
      return <CheckCircle2 size={15} aria-hidden="true" />;
    case 'in_progress':
      return <CircleDot size={15} aria-hidden="true" />;
    case 'pending':
      return <Circle size={15} aria-hidden="true" />;
    case 'cancelled':
      return <CircleSlash size={15} aria-hidden="true" />;
  }
}

function todoStatusLabel(status: TodoStatus): string {
  switch (status) {
    case 'completed':
      return 'completed';
    case 'in_progress':
      return 'in progress';
    case 'pending':
      return 'pending';
    case 'cancelled':
      return 'cancelled';
  }
}

interface DiagnosticActions {
  scope: string;
  workspace: string;
  open: (issue: DiagnosticTarget, anchor: HTMLButtonElement) => void;
}

// Do not reuse a focused or pressed button for a replacement issue at
// the same list index. Entries disappear with the corresponding report.
const issueKeys = new WeakMap<LspDiagnostic, number>();
let nextIssueKey = 0;
function issueKey(row: LspDiagnostic): number {
  const key = issueKeys.get(row) ?? ++nextIssueKey;
  issueKeys.set(row, key);
  return key;
}

const PAGE_SIZE = 16;
const DiagnosticSection = memo(function DiagnosticSection({
  reports, actions,
}: { reports: Record<string, LspDiagnostic[]>; actions?: DiagnosticActions }) {
  const [page, setPage] = useState(0);
  const { total } = countDiagnostics(reports);
  if (!total) return null;
  const number = Math.min(page, Math.ceil(total / PAGE_SIZE) - 1);
  const first = number * PAGE_SIZE;
  const last = Math.min(first + PAGE_SIZE, total);
  const entries = Object.entries(reports);
  const limited = entries.length >= DIAGNOSTIC_FILES || entries.some(([, list]) => list.length >= DIAGNOSTIC_ROWS);
  let index = 0;
  return (
    <section className="inspector-section" aria-labelledby="inspector-diag-title">
      <div className="inspector-section-head">
        <h3 id="inspector-diag-title">Diagnostics</h3>
        <span className="muted tabular" role="status">
          {total > PAGE_SIZE && (first + 1) + '–' + last + ' of '}{total} {total === 1 ? 'issue' : 'issues'}
        </span>
      </div>
      {limited && <p className="inspector-note muted">
        Showing up to {DIAGNOSTIC_ROWS} issues per file from {DIAGNOSTIC_FILES} recent files.
      </p>}
      {total > PAGE_SIZE && <div className="row diag-pages">
        <button className="button button-quiet" type="button" disabled={!number}
          onClick={() => setPage(number - 1)}>Previous issues</button>
        <button className="button button-quiet" type="button" disabled={last >= total}
          onClick={() => setPage(number + 1)}>Next issues</button>
      </div>}
      <div className="diag-list">
        {entries.map(([report, rows]) => {
          const start = index;
          index += rows.length;
          if (!rows.length || start >= last || index <= first) return null;
          const path = actions && diagnosticFile(actions.workspace, report);
          return (
            <div className="diag-group" key={report}>
              <div className="diag-path mono" title={path ?? undefined}>{path ?? 'Source unavailable'}</div>
              <ul className="diag-items">
                {rows.slice(Math.max(0, first - start), last - start).map((row) => {
                  const key = issueKey(row);
                  const target = { report, row };
                  const location = actions && diagnosticLocation(actions.workspace, reports, target);
                  const label = 'Line ' + row.line + ', column ' + row.column;
                  return (
                    <li key={key} className={'diag diag-' + row.severity}>
                      <span className="diag-icon"><SeverityIcon severity={row.severity} /></span>
                      <span className="diag-text">
                        <span className="diag-message" id={'diag-message-' + key}>
                          {!location && <span className="sr-only">{row.severity} </span>}
                          {row.message}
                        </span>
                        <span className="diag-loc muted">
                          {location && actions ? (
                            <button className="diag-open" type="button"
                              aria-describedby={'diag-message-' + key}
                              aria-label={'Open ' + location.path + ', ' + label + ' · ' + row.severity}
                              onClick={(event) => actions.open(target, event.currentTarget)}>
                              {label}
                            </button>
                          ) : label}
                          {row.source ? ' · ' + row.source : ''}
                          {row.code ? ' · ' + row.code : ''}
                        </span>
                      </span>
                    </li>
                  );
                })}
              </ul>
            </div>
          );
        })}
      </div>
    </section>
  );
});

export interface InspectorProps {
  open: boolean;
  below?: boolean;
  tool: ToolStepView | null;
  showReadRequests?: boolean;
  textActions?: InspectorTextActions;
  todos: readonly TodoItem[];
  todoSummary?: TodoSummary;
  revealPlan?: (target: HTMLElement) => void;
  diffJump?: InspectorDiffJump;
  warnings: readonly string[];
  diagnostics: Record<string, LspDiagnostic[]>;
  diagnosticActions?: DiagnosticActions;
}

function InspectorImpl({
  open, below, tool, showReadRequests, textActions, todos, todoSummary, revealPlan, warnings, diagnostics, diagnosticActions, diffJump,
}: InspectorProps) {
  const planRef = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    if (open && planRef.current) revealPlan?.(planRef.current);
  }, [open, revealPlan]);

  const [tab, setTab] = useState<InspectorPane>('output');
  const body = useRef<HTMLDivElement>(null);
  const toolKeys = useRef<((event: KeyboardEvent) => void) | null>(null);
  const trackedCallId = useRef<string | null>(null);
  const trackedHadDiff = useRef(false);

  const cancelled = tool?.status === 'cancelled';
  const hasDiff = !cancelled && tool !== null && tool.diff !== null && tool.diff.trim().length > 0;
  const imageCount = tool && !cancelled ? tool.images.length : 0;
  const request = open && showReadRequests && textActions && tool?.name === 'read'
    ? readRequestLabel(tool, textActions.workspace, timelineTargets(tool, textActions.workspace).file) : undefined;
  const workspace = open && showReadRequests ? textActions?.workspace : undefined;
  const patch = useMemo(() => tool && patchCallSummary(tool, workspace), [tool, workspace]);
  const summary = tool && !tool.conflictingResults
    ? request?.label ?? patch?.label ?? summarizeToolCall(tool.name, tool.arguments) : '';
  const durationLabel = tool
    ? tool.durationMs !== null
      ? formatDuration(tool.durationMs)
      : tool.status === 'running'
        ? 'in flight'
        : '—'
    : '';
  const plan = todoSummary ?? todoProgress(todos);
  const planPercent = plan.total > 0 ? Math.round((plan.done / plan.total) * 100) : 0;
  const effectiveTab: InspectorPane = tool?.conflictingResults || (tab === 'diff' && !hasDiff) ? 'output' : tab;
  const files = useInspectorFiles(tool, open ? textActions : undefined, body, effectiveTab, setTab, diffJump);

  // Pick a sensible default tab for the selected step; switch to Diff as soon
  // as a running edit reports one, and never leave a stale Diff tab open.
  useEffect(() => {
    if (!tool) {
      trackedCallId.current = null;
      trackedHadDiff.current = false;
      return;
    }
    const identity = JSON.stringify([tool.messageId, tool.resultId, tool.callId]);
    if (identity !== trackedCallId.current) {
      trackedCallId.current = identity;
      trackedHadDiff.current = hasDiff;
      setTab(hasDiff ? 'diff' : 'output');
    } else if (hasDiff && !trackedHadDiff.current) {
      trackedHadDiff.current = true;
      setTab('diff');
    }
  }, [tool, hasDiff]);

  return (
    <section
      className="dock-panel inspector-panel"
      id="dock-panel-inspector"
      role={below ? 'region' : 'tabpanel'}
      aria-labelledby="dock-tab-inspector"
      hidden={!open}
      inert={!open}
      data-dock-panel="inspector"
    >
        <div className="inspector-body">
          {tool ? (
            <section className="inspector-tool" aria-label="Selected tool"
              onKeyDown={(event) => {
                files.key(event);
                if (!event.defaultPrevented) toolKeys.current?.(event);
              }}>
              <div className="inspector-tool-head">
                <div className="inspector-tool-title-row">
                  <div className="row inspector-tool-name-row">
                    <span
                      className={`tool-status tool-status-${tool.status}`}
                      aria-hidden="true"
                    >
                      {statusIcon(tool.status)}
                    </span>
                    <h3 className="inspector-tool-name">{tool.name}</h3>
                    <Badge tone={toolStatusTone(tool.status)}>
                      {tool.exitCode === undefined ? toolStatusLabel(tool.status) : `Exit ${tool.exitCode}`}
                    </Badge>
                  </div>
                  <span
                    className="muted tabular inspector-duration"
                    title="Receipt-to-completion duration"
                  >
                    {durationLabel}
                  </span>
                </div>
                {summary && (
                  <div className="mono muted inspector-target" title={summary}>
                    {summary}
                  </div>
                )}
              </div>

              {!tool.conflictingResults && <div
                className="segmented-control inspector-tabs"
                role="group"
                aria-label="Inspector view"
              >
                {hasDiff && (
                  <button
                    type="button"
                    className="button"
                    aria-pressed={effectiveTab === 'diff'}
                    onClick={() => setTab('diff')}
                  >
                    Diff
                  </button>
                )}
                <button
                  type="button"
                  className="button"
                  aria-pressed={effectiveTab === 'output'}
                  onClick={() => setTab('output')}
                >
                  Output
                </button>
                <button
                  type="button"
                  className="button"
                  aria-pressed={effectiveTab === 'arguments'}
                  onClick={() => setTab('arguments')}
                >
                  Arguments
                </button>
              </div>}

              {open && !tool.conflictingResults && textActions && <InspectorFind actions={textActions} tool={tool}
                pane={effectiveTab} body={body} keys={toolKeys} />}
              {effectiveTab === 'diff' && files.patch && files.count > 1 && (
                <div className="inspector-patch-nav" data-inspector-files role="group" aria-label="Files in this patch"
                  aria-description="While focused here, press the left or right square bracket for the previous or next file.">
                  <span className="tabular">{files.active + 1} / {files.count}</span>
                  <bdi className="mono" dir="ltr" title={files.patch.paths[files.active]}>{files.patch.paths[files.active]}</bdi>
                  {([-1, 1] as const).map(direction => {
                    const previous = direction === -1;
                    const Icon = previous ? ChevronUp : ChevronDown;
                    const label = previous ? 'Previous file in patch' : 'Next file in patch';
                    const shortcut = previous ? '[' : ']';
                    const target = files.patch?.paths[(files.active + files.count + direction) % files.count];
                    return <button type="button" key={direction} className="icon-button" aria-label={label}
                      aria-description={target}
                      aria-keyshortcuts={shortcut} title={label + ' (' + shortcut + ')'}
                      onClick={event => {
                        if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey ||
                            event.button !== 0) return;
                        files.step(direction, event.currentTarget);
                      }}>
                      <Icon size={14} aria-hidden />
                    </button>;
                  })}
                </div>
              )}
              <div ref={body} className="inspector-panel">
                {effectiveTab === 'diff' && hasDiff && tool.diff ? (
                  <DiffView diff={tool.diff} patch={files.patch} />
                ) : effectiveTab === 'arguments' ? (
                  <pre className="inspector-code mono">{tool.argumentsText}</pre>
                ) : tool.status === 'unknown' ? (
                  <div className="inspector-state">{unknownToolOutcome(tool)}</div>
                ) : cancelled ? (
                  <div className="inspector-state">{CANCELLED_TOOL_OUTCOME}</div>
                ) : tool.status === 'running' ? (
                  <>
                    <div className="inspector-state">
                      <Spinner size={14} />
                      <span>
                        {tool.progress.length > 0
                          ? 'Running — live output'
                          : 'Running — waiting for output…'}
                      </span>
                    </div>
                    {tool.progress.length > 0 && (
                      <pre className="inspector-code mono">{tool.progress}</pre>
                    )}
                  </>
                ) : tool.output.length > 0 || imageCount > 0 ? (
                  <>
                    {tool.isError && (
                      <div className="error-banner inspector-error" role="alert">
                        Tool reported an error
                      </div>
                    )}
                    {imageCount > 0 && (
                      <div className="inspector-tool-images" data-testid="inspector-tool-images">
                        <ToolResultImageGrid
                          images={tool.images}
                          testIdPrefix="inspector-tool-image"
                          label={`Tool-result images (${imageCount}) for ${tool.name}`}
                        />
                      </div>
                    )}
                    {tool.output.length > 0 && (
                      <pre
                        data-inspector-output
                        tabIndex={0}
                        className={`inspector-code mono${tool.isError ? ' is-error' : ''}`}
                      >
                        {tool.output}
                      </pre>
                    )}
                  </>
                ) : (
                  <div className="muted inspector-state">No output recorded for this step.</div>
                )}
              </div>

              {tool.truncated && (
                <p className="muted inspector-note">
                  The runtime truncated this output before handing it to the workbench.
                </p>
              )}
            </section>
          ) : !revealPlan && !Object.values(diagnostics).some((rows) => rows.length) && (
            <EmptyState
              className="inspector-empty"
              icon={<Wrench size={20} aria-hidden="true" />}
              title="No tool selected"
              description="Select a tool call in the transcript to inspect its arguments, output and diff. Working plan, diagnostics and workspace warnings appear here too."
            />
          )}

          {(todos.length > 0 || revealPlan) && (
            <section ref={planRef} tabIndex={-1} className="inspector-section inspector-plan"
              aria-labelledby="inspector-plan-title">
              <div className="inspector-section-head">
                <h3 id="inspector-plan-title">Working plan</h3>
                {todos.length > 0 && (
                  <span className="muted tabular">{plan.done}/{plan.total} done</span>
                )}
              </div>
              {todos.length === 0 ? (
                <p className="muted inspector-note" role="status">No tasks to show for this chat.</p>
              ) : (
                <>
                  <div
                    className="progress-bar"
                    role="progressbar"
                    aria-label="Working plan progress"
                    aria-valuemin={0}
                    aria-valuemax={100}
                    aria-valuenow={planPercent}
                    aria-valuetext={`${plan.done} of ${plan.total} tasks done`}
                  >
                    <div style={{ width: `${planPercent}%` }} />
                  </div>
                  {plan.total > todos.length && (
                    <p className="muted inspector-note">Showing the first {todos.length} tasks.</p>
                  )}
                  <ul className="todo-list">
                    {todos.map((todo, index) => (
                      <li key={index} className={`todo todo-${todo.status}`}
                        aria-current={index === todoSummary?.current?.index ? 'step' : undefined}>
                        <span className="todo-icon">
                          <TodoIcon status={todo.status} />
                        </span>
                        <bdi className="todo-text">{todo.content}</bdi>
                        <span className="sr-only">{todoStatusLabel(todo.status)}</span>
                      </li>
                    ))}
                  </ul>
                </>
              )}
            </section>
          )}

          {open && <DiagnosticSection key={diagnosticActions?.scope}
            reports={diagnostics} actions={diagnosticActions} />}

          {warnings.length > 0 && (
            <section className="inspector-section" aria-labelledby="inspector-warn-title">
              <div className="inspector-section-head">
                <h3 id="inspector-warn-title">Workspace warnings</h3>
                <span className="muted tabular">{warnings.length}</span>
              </div>
              <div className="stack">
                {warnings.map((warning, index) => (
                  <NoticeBanner
                    key={index}
                    kind="warning"
                    text={warning}
                    className="inspector-warning"
                  />
                ))}
              </div>
            </section>
          )}
        </div>
    </section>
  );
}

/** Memoized: streaming text deltas do not change the inspector inputs. */
export const Inspector = memo(InspectorImpl);
Inspector.displayName = 'Inspector';
