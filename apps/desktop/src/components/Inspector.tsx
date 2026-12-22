// Inspector body (T72: the **Inspector** tab of the unified Workspace dock).
// Shows the selected tool call (status, duration, target summary, arguments,
// output and unified diff) followed by the working plan, LSP diagnostics and
// workspace warnings. The dock owns the tab strip, close control and width;
// this panel no longer renders its own heading/close button.
import { memo, useEffect, useLayoutEffect, useRef, useState } from 'react';
import {
  AlertTriangle,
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
  countDiagnostics,
  todoProgress,
  type ToolStepView,
} from '../lib/ledger';
import type { TodoSummary } from '../lib/todos';
import { formatDuration, summarizeToolCall } from '../lib/format';
import { toolStatusLabel, toolStatusTone } from '../lib/view';
import { DiffView } from './DiffView';
import { ToolResultImageGrid } from './ToolResultImages';
import { NoticeBanner } from './Notice';
import { Badge, EmptyState, Spinner } from './ui';

type InspectorTab = 'diff' | 'output' | 'arguments';

function statusIcon(status: ToolStepView['status']) {
  switch (status) {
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

export interface InspectorProps {
  open: boolean;
  tool: ToolStepView | null;
  todos: readonly TodoItem[];
  todoSummary?: TodoSummary;
  revealPlan?: (target: HTMLElement) => void;
  warnings: readonly string[];
  diagnostics: Record<string, LspDiagnostic[]>;
}

function InspectorImpl({ open, tool, todos, todoSummary, revealPlan, warnings, diagnostics }: InspectorProps) {
  const planRef = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    if (open && planRef.current) revealPlan?.(planRef.current);
  }, [open, revealPlan]);

  const [tab, setTab] = useState<InspectorTab>('output');
  const trackedCallId = useRef<string | null>(null);
  const trackedHadDiff = useRef(false);

  const hasDiff = tool !== null && tool.diff !== null && tool.diff.trim().length > 0;
  const imageCount = tool ? tool.images.length : 0;
  const summary = tool ? summarizeToolCall(tool.name, tool.arguments) : '';
  const durationLabel = tool
    ? tool.durationMs !== null
      ? formatDuration(tool.durationMs)
      : tool.status === 'running'
        ? 'in flight'
        : '—'
    : '';
  const diagnosticCounts = countDiagnostics(diagnostics);
  const diagnosticEntries = Object.entries(diagnostics).filter(([, list]) => list.length > 0);
  const plan = todoSummary ?? todoProgress(todos);
  const planPercent = plan.total > 0 ? Math.round((plan.done / plan.total) * 100) : 0;
  const effectiveTab: InspectorTab = tab === 'diff' && !hasDiff ? 'output' : tab;

  // Pick a sensible default tab for the selected step; switch to Diff as soon
  // as a running edit reports one, and never leave a stale Diff tab open.
  useEffect(() => {
    if (!tool) {
      trackedCallId.current = null;
      trackedHadDiff.current = false;
      return;
    }
    if (tool.callId !== trackedCallId.current) {
      trackedCallId.current = tool.callId;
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
      role="tabpanel"
      aria-labelledby="dock-tab-inspector"
      hidden={!open}
      inert={!open}
      data-dock-panel="inspector"
    >
        <div className="inspector-body">
          {tool ? (
            <section className="inspector-tool" aria-label="Selected tool">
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
                      {toolStatusLabel(tool.status)}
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

              <div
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
              </div>

              <div className="inspector-panel">
                {effectiveTab === 'diff' && hasDiff && tool.diff ? (
                  <DiffView diff={tool.diff} />
                ) : effectiveTab === 'arguments' ? (
                  <pre className="inspector-code mono">{tool.argumentsText}</pre>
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
          ) : !revealPlan && (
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

          {diagnosticEntries.length > 0 && (
            <section className="inspector-section" aria-labelledby="inspector-diag-title">
              <div className="inspector-section-head">
                <h3 id="inspector-diag-title">Diagnostics</h3>
                <span className="muted tabular">
                  {diagnosticCounts.total} {diagnosticCounts.total === 1 ? 'issue' : 'issues'}
                </span>
              </div>
              <div className="diag-list">
                {diagnosticEntries.map(([path, list]) => (
                  <div className="diag-group" key={path}>
                    <div className="diag-path mono" title={path}>
                      {path}
                    </div>
                    <ul className="diag-items">
                      {list.map((diagnostic, index) => (
                        <li
                          key={`${path}:${index}`}
                          className={`diag diag-${diagnostic.severity}`}
                        >
                          <span className="diag-icon">
                            <SeverityIcon severity={diagnostic.severity} />
                          </span>
                          <span className="diag-text">
                            <span className="diag-message">{diagnostic.message}</span>
                            <span className="diag-loc muted">
                              line {diagnostic.line}, col {diagnostic.column}
                              {diagnostic.source ? ` · ${diagnostic.source}` : ''}
                              {diagnostic.code ? ` · ${diagnostic.code}` : ''}
                            </span>
                          </span>
                        </li>
                      ))}
                    </ul>
                  </div>
                ))}
              </div>
            </section>
          )}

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
