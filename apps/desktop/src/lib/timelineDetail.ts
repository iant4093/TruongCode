// Local presentation choices only. Keep the stored turn, model transcript,
// response copy and export independent of what is folded or hidden.
import {
  isTimelineHiddenTool, type TurnFeedItem, type ToolStepView, type TurnView,
} from './ledger';
import type { McpAppLink } from '../contract';
import { processFailed } from './toolOutcome';

export const DETAIL_KEYS = [
  'timelineShell', 'timelineEdits', 'timelineReasoning', 'timelineWorkers',
  'timelineNotices', 'timelineTools', 'timelineCommentary',
] as const;
export type DetailKey = typeof DETAIL_KEYS[number];
export type Placement = 'separate' | 'expanded' | 'grouped' | 'hidden';
export type TimelineDetail = Record<DetailKey, Placement>;

const categories = ['separate', 'grouped', 'hidden'] as const;
const output = ['expanded', ...categories] as const;
export const DETAIL_FIELDS: Record<DetailKey, { title: string; options: readonly Placement[] }> = {
  timelineShell: { title: 'Shell commands', options: output },
  timelineEdits: { title: 'File edits', options: output },
  timelineReasoning: { title: 'Reasoning', options: ['expanded', 'grouped', 'hidden'] },
  timelineWorkers: { title: 'Subagents', options: categories },
  timelineNotices: { title: 'Routine notices', options: categories },
  timelineTools: { title: 'Other tools', options: categories },
  timelineCommentary: { title: 'Progress messages', options: categories },
};

export function validPlacement(key: DetailKey, raw: unknown): raw is Placement {
  return DETAIL_FIELDS[key].options.some(option => option === raw);
}

export function placementLabel(key: DetailKey, placement: Placement): string {
  if (placement === 'expanded') return key === 'timelineReasoning' ? 'Expanded' : 'With output';
  if (placement === 'hidden') return 'Hidden';
  const text = key === 'timelineReasoning' || key === 'timelineCommentary' || key === 'timelineNotices';
  if (placement === 'grouped') return text ? 'Collapsed' : 'Grouped';
  return text ? 'Shown' : 'Separate';
}

export const COMPACT: TimelineDetail = {
  timelineShell: 'grouped', timelineEdits: 'grouped', timelineReasoning: 'grouped',
  timelineWorkers: 'grouped', timelineNotices: 'separate', timelineTools: 'grouped',
  timelineCommentary: 'separate',
};

export const DETAIL_PRESETS: readonly { name: string; title: string; values: TimelineDetail }[] = [
  { name: 'everything', title: 'Everything', values: {
    ...COMPACT, timelineShell: 'expanded', timelineEdits: 'expanded', timelineReasoning: 'expanded',
    timelineWorkers: 'separate', timelineTools: 'separate',
  } },
  { name: 'detailed', title: 'Detailed', values: {
    ...COMPACT, timelineShell: 'expanded', timelineEdits: 'expanded', timelineWorkers: 'separate',
    timelineNotices: 'grouped',
  } },
  { name: 'compact', title: 'Compact', values: COMPACT },
  { name: 'quiet', title: 'Quiet', values: {
    ...COMPACT, timelineShell: 'hidden', timelineReasoning: 'hidden', timelineWorkers: 'separate',
    timelineTools: 'hidden', timelineNotices: 'hidden',
  } },
  { name: 'messages', title: 'Messages only', values: {
    ...COMPACT, timelineShell: 'hidden', timelineEdits: 'hidden', timelineReasoning: 'hidden',
    timelineWorkers: 'hidden', timelineNotices: 'hidden', timelineTools: 'hidden',
  } },
];

export function activePreset(settings: TimelineDetail): string {
  return DETAIL_PRESETS.find(p => DETAIL_KEYS.every(key => p.values[key] === settings[key]))?.name ?? 'custom';
}

export function timelineDetail(raw: Partial<Record<DetailKey, unknown>>): TimelineDetail {
  const result = { ...COMPACT };
  for (const key of DETAIL_KEYS) {
    const value = raw[key];
    if (Object.hasOwn(raw, key) && validPlacement(key, value)) result[key] = value;
  }
  return result;
}

export function toolDetailKey(tool: ToolStepView): DetailKey {
  switch (tool.name.trim().toLowerCase()) {
    case 'bash': case 'shell': case 'bash_wait': case 'bash_output': case 'bash_kill': case 'cd':
      return 'timelineShell';
    case 'edit': case 'write': case 'apply_patch': case 'patch': return 'timelineEdits';
    case 'subagent': return 'timelineWorkers';
    default: return 'timelineTools';
  }
}

type Presented =
  | (Extract<TurnFeedItem, { kind: 'block' }> & { collapsed?: boolean })
  | (Extract<TurnFeedItem, { kind: 'tools' }> & { placement: Placement });

/** Compute display groups without changing sequence numbers or splitting a
 * response's final message. A folded activity can always be revealed in place. */
export function presentTimeline(
  turn: TurnView,
  feed: readonly TurnFeedItem[],
  settings: TimelineDetail,
  selected: string | ToolStepView | null,
  views: readonly McpAppLink[] | undefined,
  reveal: boolean,
  finding: boolean,
  activeLaunches?: ReadonlySet<ToolStepView>,
) {
  const settled = turn.status === 'completed';
  let hidden = 0;
  const items: Presented[] = [];
  // Keep every block belonging to the last assistant message. A turn may
  // have text and calls but no separate final response.
  let lastMessage: string | null = null;
  if (settled && settings.timelineCommentary !== 'separate') {
    for (const item of feed) {
      if (item.kind === 'block' && item.block.kind === 'text' && item.block.text.trim()) {
        lastMessage = item.block.messageId || null;
      }
    }
  }
  for (const item of feed) {
    if (item.kind === 'block') {
      const block = item.block;
      const progress = !finding && block.kind === 'text' && !!lastMessage &&
        !!block.messageId && block.messageId !== lastMessage;
      if ((progress && settings.timelineCommentary === 'hidden') ||
        (settled && block.kind === 'reasoning' && settings.timelineReasoning === 'hidden')) {
        hidden++;
        if (!reveal) continue;
      }
      items.push(progress && settings.timelineCommentary === 'grouped' ? { ...item, collapsed: true } : item);
      continue;
    }
    let group: ToolStepView[] | null = null;
    for (const tool of item.tools) {
      if (isTimelineHiddenTool(tool.name)) continue;
      let placement = settings[toolDetailKey(tool)];
      if (placement === 'hidden') {
        const protectedRow = !settled || (tool.status !== 'completed' && !processFailed(tool)) ||
          tool.isError || activeLaunches?.has(tool) ||
          tool.truncated || tool.images.length > 0 || tool === selected || tool.callId === selected ||
          views?.some(view => view.call_id === tool.callId && view.message_id === tool.messageId);
        if (!protectedRow) {
          hidden++;
          if (!reveal) continue;
        }
        placement = 'grouped';
      }
      if (placement === 'grouped' && group) {
        group.push(tool);
      } else {
        const tools = [tool];
        items.push({ kind: 'tools', tools, placement });
        group = placement === 'grouped' ? tools : null;
      }
    }
  }
  // Warnings and errors always keep the complete notice list visible.
  const routine = settled && turn.notices.length > 0 &&
    turn.notices.every(n => n.kind === 'info' || n.kind === 'success');
  let notices = routine ? settings.timelineNotices : 'separate';
  if (notices === 'hidden') {
    hidden += turn.notices.length;
    if (reveal) notices = 'separate';
  }
  return { items, hidden, notices };
}
