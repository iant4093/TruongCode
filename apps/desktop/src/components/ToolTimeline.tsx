// Grouped tool rows inside a turn: one compact card per consecutive run of
// tool calls, with status icons, duration, an inline output preview and a
// click target that selects the step for the inspector drawer.
import { useState } from 'react';
import {
  Bot,
  ChevronRight,
  CircleCheck,
  CircleX,
  FilePen,
  FilePlus,
  FileText,
  FolderOpen,
  FolderSearch,
  GitCompare,
  Globe,
  ListTodo,
  Loader2,
  Search,
  Terminal,
  Wrench,
} from 'lucide-react';
import {
  isHiddenOnlyToolStrip,
  visibleToolRows,
  type ToolStepView,
} from '../lib/ledger';
import { formatDuration, summarizeToolCall } from '../lib/format';

const PREVIEW_LINES = 8;
const PREVIEW_CHARS = 720;

type ToolIcon = typeof FileText;

function iconForTool(name: string): ToolIcon {
  switch (name.toLowerCase()) {
    case 'read':
      return FileText;
    case 'edit':
      return FilePen;
    case 'write':
      return FilePlus;
    case 'apply_patch':
      return GitCompare;
    case 'bash':
    case 'shell':
      return Terminal;
    case 'glob':
      return FolderSearch;
    case 'grep':
      return Search;
    case 'list':
      return FolderOpen;
    case 'webfetch':
      return Globe;
    case 'todowrite':
      return ListTodo;
    case 'subagent':
      return Bot;
    default:
      return Wrench;
  }
}

function previewFor(output: string): { text: string; truncated: boolean } {
  if (output.length === 0) {
    return { text: '', truncated: false };
  }
  const lines = output.split('\n');
  if (lines.length <= PREVIEW_LINES && output.length <= PREVIEW_CHARS) {
    return { text: output, truncated: false };
  }
  const joined = lines.slice(0, PREVIEW_LINES).join('\n');
  const text = joined.length > PREVIEW_CHARS ? `${joined.slice(0, PREVIEW_CHARS - 1)}…` : joined;
  return { text, truncated: true };
}

export function ToolTimeline({
  tools,
  selectedCallId,
  onSelectTool,
}: {
  tools: readonly ToolStepView[];
  selectedCallId: string | null;
  onSelectTool: (callId: string) => void;
}) {
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  // `todowrite` rows are working-plan bookkeeping (the inspector owns the
  // plan); keep them out of the visible strip and its count.
  const rows = visibleToolRows(tools);
  if (rows.length === 0) {
    if (!isHiddenOnlyToolStrip(tools)) return null;
    return (
      <div className="tool-todo-note" role="note">
        <ListTodo size={12} aria-hidden="true" />
        <span>Working plan updated</span>
      </div>
    );
  }
  const runningCount = rows.filter((tool) => tool.status === 'running').length;

  return (
    <section className="tool-timeline" aria-label="Tool calls">
      <div className="tool-group-head">
        <span className="tool-group-title">
          <Wrench size={12} aria-hidden="true" />
          <span>
            {rows.length} {rows.length === 1 ? 'tool call' : 'tool calls'}
          </span>
        </span>
        {runningCount > 0 && (
          <span className="muted tool-running-count">
            <Loader2 size={11} className="spin" aria-hidden="true" />
            {runningCount} running
          </span>
        )}
      </div>
      <ol className="tool-steps">
        {rows.map((tool) => {
          const summary = summarizeToolCall(tool.name, tool.arguments);
          const selected = selectedCallId === tool.callId;
          const previewOpen = expanded[tool.callId] === true;
          const preview = previewFor(tool.output);
          const hasPreview =
            tool.output.length > 0 ||
            tool.progress.length > 0 ||
            tool.isError ||
            tool.truncated;
          const Icon = iconForTool(tool.name);
          const hasDiff = tool.diff !== null && tool.diff.trim().length > 0;
          return (
            <li
              key={tool.callId}
              className={`tool-step${selected ? ' is-selected' : ''}${
                tool.status === 'error' ? ' is-error' : ''
              }`}
            >
              <div className="tool-step-row">
                <button
                  type="button"
                  className="tool-step-main"
                  aria-pressed={selected}
                  onClick={() => onSelectTool(tool.callId)}
                  title={
                    selected
                      ? 'Selected — click to deselect'
                      : 'Open this tool call in the inspector'
                  }
                >
                  <span className={`tool-status tool-status-${tool.status}`} aria-hidden="true">
                    {tool.status === 'running' ? (
                      <Loader2 size={14} className="spin" />
                    ) : tool.status === 'error' ? (
                      <CircleX size={14} />
                    ) : (
                      <CircleCheck size={14} />
                    )}
                  </span>
                  <Icon size={14} className="tool-kind-icon" aria-hidden="true" />
                  <span className="tool-name">{tool.name}</span>
                  {summary && (
                    <span className="tool-summary mono" title={summary}>
                      {summary}
                    </span>
                  )}
                  {hasDiff && <span className="badge tool-tag">Diff</span>}
                  {tool.truncated && <span className="badge badge-warn tool-tag">Truncated</span>}
                  <span className="tool-duration tabular">
                    {tool.status === 'running' ? 'running…' : formatDuration(tool.durationMs)}
                  </span>
                </button>
                {hasPreview && (
                  <button
                    type="button"
                    className="icon-button tool-expand"
                    aria-expanded={previewOpen}
                    aria-label={
                      previewOpen
                        ? `Hide ${tool.name} output preview`
                        : `Show ${tool.name} output preview`
                    }
                    title={previewOpen ? 'Hide output preview' : 'Preview output'}
                    onClick={() =>
                      setExpanded((current) => ({
                        ...current,
                        [tool.callId]: !previewOpen,
                      }))
                    }
                  >
                    <ChevronRight size={14} className={previewOpen ? 'chev-open' : undefined} />
                  </button>
                )}
              </div>

              {previewOpen && (
                <div className="tool-preview">
                  {tool.status === 'running' && tool.output.length === 0 ? (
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
                            onClick={() => onSelectTool(tool.callId)}
                          >
                            Open in inspector
                          </button>
                        )}
                      </div>
                    </>
                  ) : (
                    <div className="tool-preview-empty">No output recorded.</div>
                  )}
                </div>
              )}
            </li>
          );
        })}
      </ol>
    </section>
  );
}
