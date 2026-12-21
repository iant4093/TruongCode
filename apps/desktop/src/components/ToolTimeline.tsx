// Collapsed, OpenCode-like tool summary for a consecutive run of tool calls.
//
// By default a run renders as one quiet line (`Used 4 tools · Read ×2, Edit,
// Bash`, or `Using Bash…` while a call is in flight) with a chevron that reveals
// the detailed rows. A `View diff` pill selects the newest diff and opens the
// inspector without expanding the group. `todowrite` rows are hidden entirely;
// the working plan lives in the inspector. Errors show a `N failed` marker and
// auto-expand so they are never silent.
import { useEffect, useId, useMemo, useState } from 'react';
import { ChevronRight, CircleCheck, CircleX, FileText, GitCompare, Loader2 } from 'lucide-react';
import { fileTargetLabel, toolFileTarget, type FileNavigation } from '../lib/fileNavigation';
import { visibleToolRows, type ToolStepView } from '../lib/ledger';
import { summarizeTools } from '../lib/toolSummary';
import { formatDuration, summarizeToolCall } from '../lib/format';
import { ToolElapsed } from './ElapsedTime';
import { ToolResultImageGrid } from './ToolResultImages';

const PREVIEW_LINES = 8;
const PREVIEW_CHARS = 720;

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
  navigation,
}: {
  tools: readonly ToolStepView[];
  selectedCallId: string | null;
  onSelectTool: (callId: string) => void;
  navigation?: FileNavigation;
}) {
  const listId = useId();
  const [open, setOpen] = useState(false);
  const [previews, setPreviews] = useState<Record<string, boolean>>({});
  const summary = summarizeTools(tools);
  const rows = visibleToolRows(tools);
  const targets = useMemo(() => open && navigation
    ? new Map(tools.map((tool) => [tool.callId, toolFileTarget(tool, navigation.workspace)]))
    : null, [open, tools, navigation]);
  // The collapsed label names the last visible running call. Never borrow
  // an older call's timestamp when the named call has no known start.
  const activeStart = summary.running && !open ? rows.reduce<number | null>(
    (start, row) => row.status === 'running' ? row.startedAt : start, null,
  ) : null;
  const diffCallId = summary.diffCallId;
  // T75: a run that returned images (for example browser_screenshot) opens by
  // default so the attached thumbnails are visible without an extra click.
  const hasImages = rows.some((tool) => tool.images.length > 0);

  // Abnormal states are never silent: an error auto-reveals the detailed rows
  // (and its group summary keeps a `N failed` marker afterwards).
  useEffect(() => {
    if (summary.errorCount > 0 || hasImages) {
      setOpen(true);
    }
  }, [summary.errorCount, hasImages]);

  if (summary.total === 0) {
    return null;
  }

  return (
    <section
      className={`tool-timeline${open ? ' is-open' : ''}`}
      aria-label="Tool calls"
    >
      <div className="tool-summary-row">
        <button
          type="button"
          className="tool-summary-toggle"
          aria-expanded={open}
          aria-controls={listId}
          title={open ? 'Hide tool calls' : 'Show tool calls'}
          onClick={() => setOpen((current) => !current)}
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
        </button>
        {diffCallId !== null && (
          <button
            type="button"
            className="tool-view-diff"
            title="Open the latest diff in the inspector"
            onClick={() => onSelectTool(diffCallId)}
          >
            <GitCompare size={12} aria-hidden="true" />
            View diff
          </button>
        )}
      </div>

      {open && (
        <ol id={listId} className="tool-steps">
          {rows.map((tool) => {
            const file = targets?.get(tool.callId);
            const callSummary = summarizeToolCall(tool.name, tool.arguments);
            const selected = selectedCallId === tool.callId;
            const previewOpen = previews[tool.callId] === true;
            const preview = previewFor(tool.output);
            const hasPreview =
              tool.output.length > 0 ||
              tool.progress.length > 0 ||
              tool.isError ||
              tool.truncated ||
              tool.images.length > 0;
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
                    title="Open this tool call in the inspector"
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
                    <span className="tool-name">{tool.name}</span>
                    {callSummary && (
                      <span className="tool-summary mono" title={callSummary}>
                        {callSummary}
                      </span>
                    )}
                    {tool.truncated && <span className="badge badge-warn tool-tag">Truncated</span>}
                    {tool.images.length > 0 && (
                      <span
                        className="badge tool-tag tool-image-badge"
                        title={`${tool.images.length} image${
                          tool.images.length === 1 ? '' : 's'
                        } attached to this tool result`}
                      >
                        {tool.images.length === 1 ? 'Image' : `${tool.images.length} images`}
                      </span>
                    )}
                    {tool.status === 'running' ? <ToolElapsed start={tool.startedAt} /> : (
                      <span className="tool-duration tabular">{formatDuration(tool.durationMs)}</span>
                    )}
                  </button>
                  {file && navigation && (
                    <button
                      type="button"
                      className="icon-button tool-expand tool-open-file"
                      aria-label={fileTargetLabel(file)}
                      title={fileTargetLabel(file)}
                      onClick={(event) => navigation.open(file, event.currentTarget)}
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
                        previewOpen
                          ? `Hide ${tool.name} output preview`
                          : `Show ${tool.name} output preview`
                      }
                      title={previewOpen ? 'Hide output preview' : 'Preview output'}
                      onClick={() =>
                        setPreviews((current) => ({
                          ...current,
                          [tool.callId]: !previewOpen,
                        }))
                      }
                    >
                      <ChevronRight size={14} className={previewOpen ? 'chev-open' : undefined} />
                    </button>
                  )}
                </div>

                {tool.images.length > 0 && (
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
