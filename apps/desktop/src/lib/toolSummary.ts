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
  /** True while at least one visible call or its background worker is running. */
  running: boolean;
  /** Active children of completed launches in this group only. */
  workers: number;
  /** Friendly name of the latest running tool, or null when idle. */
  runningTool: string | null;
  /** Number of visible calls that ended in an error (shown as `N failed`). */
  errorCount: number;
  /** Explicitly stopped calls are separate from failures and missing results. */
  cancelledCount: number;
  /** Newest visible call with a non-empty diff (the `View diff` target). */
  diffCallId: string | null;
}

const TOOL_LABELS: Record<string, string> = {
  read: 'Read',
  cd: 'Change directory',
  edit: 'Edit',
  write: 'Write',
  apply_patch: 'Patch',
  bash: 'Bash',
  bash_wait: 'Shell wait',
  bash_output: 'Shell output',
  bash_kill: 'Stop shell',
  shell: 'Bash',
  glob: 'Glob',
  grep: 'Grep',
  list: 'List',
  webfetch: 'Webfetch',
  websearch: 'Web search',
  subagent: 'Subagent',
  todowrite: 'Plan',
};

/** Only trusted labels may appear in a summary outside the transcript. */
export function knownToolLabel(name: string): string {
  if (typeof name !== 'string' || name.length > 64) return 'Other tool';
  const normalized = name.trim().toLowerCase();
  return Object.hasOwn(TOOL_LABELS, normalized) ? TOOL_LABELS[normalized] : 'Other tool';
}

/** Friendly display name for a tool id (`read` → `Read`, `apply_patch` → `Patch`). */
export function friendlyToolName(name: string): string {
  const normalized = name.trim().toLowerCase();
  if (normalized.length === 0) {
    return 'Tool';
  }
  const mapped = Object.hasOwn(TOOL_LABELS, normalized) ? TOOL_LABELS[normalized] : undefined;
  if (mapped !== undefined) {
    return mapped;
  }
  return `${normalized.charAt(0).toUpperCase()}${normalized.slice(1)}`;
}

/** Use only the action and validated thread label, never the delegated
 * prompt or a command, in the compact summary. */
function actionLabel(tool: ToolStepView): string {
  const args = tool.arguments;
  if (typeof args !== 'object' || args === null) return friendlyToolName(tool.name);
  const params = args as Record<string, unknown>;
  if (tool.name === 'bash_output' && params.shell_id === 'list') return 'Shell jobs';
  if (tool.name === 'bash_output' && params.offset !== undefined) return 'Shell log';
  if (tool.name === 'bash' && params.yield_ms !== undefined) return 'Shell with yield';
  if (tool.name !== 'subagent') return friendlyToolName(tool.name);
  switch (params.action) {
    case 'wait': return params.include_shells === true ? 'Job wait' : 'Agent wait';
    case 'steer': return 'Agent steering';
    case 'cancel': return 'Stop agent';
    case 'list': return 'Agent list';
    case 'models': return 'Agent models';
    default:
      if (params.resume === true) return 'Agent follow-up';
      if (params.background === true) {
        if (params.agent === 'general') return 'Background General';
        if (params.agent && params.agent !== 'explore') return 'Background agent';
        return 'Background Explore';
      }
      return 'Subagent';
  }
}

function progressLabel(tool: ToolStepView, name: string): string {
  if (tool.name === 'cd') return 'Changing directory…';
  if (tool.name === 'bash' && name === 'Shell with yield') return 'Running command…';
  if (tool.name === 'bash_wait') return 'Waiting for shell output…';
  if (tool.name === 'bash_kill') return 'Stopping shell…';
  if (tool.name === 'bash_output') {
    return name === 'Shell jobs' ? 'Listing shells…' : 'Reading shell output…';
  }
  if (tool.name === 'subagent' && typeof tool.arguments === 'object' && tool.arguments !== null) {
    const { action, thread, background, resume, include_shells } = tool.arguments as Record<string, unknown>;
    const label = typeof thread === 'string' && /^[a-zA-Z0-9_-]{1,48}$/.test(thread)
      ? thread : null;
    switch (action) {
      case 'wait': return include_shells === true ? 'Waiting for a job…' : `Waiting for ${label ?? 'an agent'}…`;
      case 'steer': return `Steering ${label ?? 'agent'}…`;
      case 'cancel': return `Stopping ${label ?? 'agent'}…`;
      case 'list': return 'Listing agents…';
      case 'models': return 'Listing agent models…';
      default:
        if (resume === true) return `Resuming ${label ?? 'agent'}…`;
        if (background === true) return `Starting ${label ?? 'background agent'}…`;
        if (label) return `Running ${label}…`;
    }
  }
  return `Using ${name}…`;
}

export function activeAgentLabel(count: number) {
  return count === 1 ? '1 agent running' : `${count} agents running`;
}

/** Newest call in the group that produced a diff, or null when none did. */
export function newestDiffCallId(tools: readonly ToolStepView[]): string | null {
  return newestDiffTool(tools)?.callId ?? null;
}

export function newestDiffTool(tools: readonly ToolStepView[]): ToolStepView | null {
  for (let i = tools.length - 1; i >= 0; i--) {
    const tool = tools[i];
    if (tool.status !== 'cancelled' && tool.diff !== null && tool.diff.trim().length > 0) {
      return tool;
    }
  }
  return null;
}

/**
 * Build the collapsed summary for one consecutive tool run.
 *
 * `todowrite` rows are excluded (the inspector owns the working plan) and never
 * counted or shown. A group that contains only hidden rows summarizes to
 * `total: 0`, so the caller can skip rendering it entirely.
 */
export function summarizeTools(
  tools: readonly ToolStepView[], activeLaunches?: ReadonlySet<ToolStepView>,
): ToolSummary {
  const rows = visibleToolRows(tools);
  const counts = new Map<string, number>();
  for (const tool of rows) {
    const label = actionLabel(tool);
    counts.set(label, (counts.get(label) ?? 0) + 1);
  }
  const parts: ToolSummaryPart[] = [...counts.entries()].map(([label, count]) => ({
    label,
    count,
  }));
  const runningRows = rows.filter((tool) => tool.status === 'running');
  const workers = activeLaunches ? rows.filter((row) => row.status === 'completed' && activeLaunches.has(row)).length : 0;
  const running = runningRows.length > 0 || workers > 0;
  const latestRunning = runningRows.at(-1);
  const runningTool = latestRunning ? actionLabel(latestRunning) : workers ? 'Background agent' : null;
  const errorCount = rows.filter((tool) => tool.status === 'error').length;
  const cancelledCount = rows.filter((tool) => tool.status === 'cancelled').length;
  const unknown = rows.filter(tool => tool.status === 'unknown').length;
  const diffCallId = newestDiffCallId(rows);

  let label: string;
  if (workers > 0) {
    label = activeAgentLabel(workers);
    if (latestRunning && runningTool) label += ' · ' + progressLabel(latestRunning, runningTool);
  } else if (rows.length === 0) {
    label = '';
  } else if (latestRunning && runningTool !== null) {
    label = progressLabel(latestRunning, runningTool);
  } else {
    const breakdown = parts
      .map((part) => (part.count > 1 ? `${part.label} ×${part.count}` : part.label))
      .join(', ');
    label = unknown ? breakdown : `Used ${rows.length} ${rows.length === 1 ? 'tool' : 'tools'} · ${breakdown}`;
  }

  if (unknown) {
    const missing = `${unknown} outcome${unknown === 1 ? '' : 's'} unknown`;
    label = running ? label + ' · ' + missing : missing + ' · ' + label;
  }
  return {
    total: rows.length,
    parts,
    label,
    running,
    workers,
    runningTool,
    errorCount,
    cancelledCount,
    diffCallId,
  };
}
