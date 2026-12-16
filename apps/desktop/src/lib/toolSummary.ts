// Compact, OpenCode-like summaries for a turn's tool strip.
//
// The transcript no longer shows one row per tool call by default: a run of
// tool calls collapses into a single quiet line such as
// `Used 4 tools · Read ×2, Edit, Bash`, or `Using Bash…` while one is running.
// The full rows stay one disclosure away, and the newest diff keeps a direct
// `View diff` jump. Pure and deterministic so it can be unit tested without a
// DOM.

import { visibleToolRows, type ToolStepView } from './ledger';

/** One friendly tool name and how many times it ran in the group. */
export interface ToolSummaryPart {
  /** Friendly display label (for example `Read`, `Bash`, `Patch`). */
  label: string;
  /** Number of calls with this friendly label in the group. */
  count: number;
}

/** Everything the collapsed tool summary line needs to render. */
export interface ToolSummary {
  /** Visible (non-`todowrite`) calls in the group. */
  total: number;
  /** Friendly tool names in first-use order, with counts. */
  parts: ToolSummaryPart[];
  /** `Used 4 tools · Read ×2, Edit, Bash` or `Using Bash…` while running. */
  label: string;
  /** True while at least one visible call is still running. */
  running: boolean;
  /** Friendly name of the latest running tool, or null when idle. */
  runningTool: string | null;
  /** Number of visible calls that ended in an error (shown as `N failed`). */
  errorCount: number;
  /** Newest visible call with a non-empty diff (the `View diff` target). */
  diffCallId: string | null;
}

const TOOL_LABELS: Record<string, string> = {
  read: 'Read',
  edit: 'Edit',
  write: 'Write',
  apply_patch: 'Patch',
  bash: 'Bash',
  shell: 'Bash',
  glob: 'Glob',
  grep: 'Grep',
  list: 'List',
  webfetch: 'Webfetch',
  websearch: 'Web search',
  subagent: 'Subagent',
  todowrite: 'Plan',
};

/** Friendly display name for a tool id (`read` → `Read`, `apply_patch` → `Patch`). */
export function friendlyToolName(name: string): string {
  const normalized = name.trim().toLowerCase();
  if (normalized.length === 0) {
    return 'Tool';
  }
  const mapped = TOOL_LABELS[normalized];
  if (mapped !== undefined) {
    return mapped;
  }
  return `${normalized.charAt(0).toUpperCase()}${normalized.slice(1)}`;
}

/** Newest call in the group that produced a diff, or null when none did. */
export function newestDiffCallId(tools: readonly ToolStepView[]): string | null {
  let found: string | null = null;
  for (const tool of tools) {
    if (tool.diff !== null && tool.diff.trim().length > 0) {
      found = tool.callId;
    }
  }
  return found;
}

/**
 * Build the collapsed summary for one consecutive tool run.
 *
 * `todowrite` rows are excluded (the inspector owns the working plan) and never
 * counted or shown. A group that contains only hidden rows summarizes to
 * `total: 0`, so the caller can skip rendering it entirely.
 */
export function summarizeTools(tools: readonly ToolStepView[]): ToolSummary {
  const rows = visibleToolRows(tools);
  const counts = new Map<string, number>();
  for (const tool of rows) {
    const label = friendlyToolName(tool.name);
    counts.set(label, (counts.get(label) ?? 0) + 1);
  }
  const parts: ToolSummaryPart[] = [...counts.entries()].map(([label, count]) => ({
    label,
    count,
  }));
  const runningRows = rows.filter((tool) => tool.status === 'running');
  const running = runningRows.length > 0;
  const latestRunning = running ? runningRows[runningRows.length - 1] : undefined;
  const runningTool = latestRunning ? friendlyToolName(latestRunning.name) : null;
  const errorCount = rows.filter((tool) => tool.status === 'error').length;
  const diffCallId = newestDiffCallId(rows);

  let label: string;
  if (rows.length === 0) {
    label = '';
  } else if (running && runningTool !== null) {
    label = `Using ${runningTool}…`;
  } else {
    const breakdown = parts
      .map((part) => (part.count > 1 ? `${part.label} ×${part.count}` : part.label))
      .join(', ');
    label = `Used ${rows.length} ${rows.length === 1 ? 'tool' : 'tools'} · ${breakdown}`;
  }

  return {
    total: rows.length,
    parts,
    label,
    running,
    runningTool,
    errorCount,
    diffCallId,
  };
}
