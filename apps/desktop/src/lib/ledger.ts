// Ledger view model: how persisted messages and live runtime events become
// "turns" (a request plus the assistant response, tool strip, usage and stop
// notices).
//
// Everything here is a pure projection of Rust-owned data. The reducer in
// `workbench.ts` appends live events to the same shape so a streaming turn and
// a bootstrapped transcript render with the exact same components.

import type {
  ImageAttachmentInput,
  AttachmentInput,
  LspDiagnostic,
  MessageDto,
  MessagePart,
  ModelDto,
  PermissionRequest,
  TodoItem,
  TokenUsage,
  ToolResultImage,
  TurnStopReason,
} from '../contract';
import { displayDocumentName } from './attachments';
import { backgroundReport, type BackgroundReport } from './backgroundReport';
import { rememberRequest } from './requestDraft';
import { MAX_RECORDING_BYTES, recordingBytes, recordingMime, recordingName, type RecordingMime } from './recordings';
import { displaySummary } from './todos';
import { prettyJson } from './format';
import { bashExitCode, toolOutcome } from './toolOutcome';
import { cachePolicies, recordTokens, stepSource, type TurnTokenReport } from './turnTokens';

export type NoticeKind = 'info' | 'success' | 'warning' | 'error';

/** Dismissible/serialisable notice used for alerts and inline ledger notes. */
export interface NoticeView {
  id: string;
  kind: NoticeKind;
  text: string;
}

export type TurnStatus = 'streaming' | TurnStopReason;
export type ToolStatus = 'running' | 'completed' | 'error' | 'cancelled' | 'unknown';
export const CANCELLED_TOOL_OUTCOME = 'Tool call cancelled. Check for partial changes before retrying.';
export const UNKNOWN_TOOL_OUTCOME = 'No result was recorded. Check the current state before trying again.';

/** Accumulated token/cost telemetry (summed from `StepMeta` / `step_finished`). */
export interface TokenTotalsView {
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  costUsd: number;
}

export function emptyTotals(): TokenTotalsView {
  return {
    inputTokens: 0,
    outputTokens: 0,
    cacheReadTokens: 0,
    cacheWriteTokens: 0,
    costUsd: 0,
  };
}

/** Add one step's usage + reported cost, returning a new totals object. */
export function addUsage(
  totals: TokenTotalsView,
  usage: TokenUsage,
  costUsd: number,
): TokenTotalsView {
  return {
    inputTokens: totals.inputTokens + usage.input_tokens,
    outputTokens: totals.outputTokens + usage.output_tokens,
    cacheReadTokens: totals.cacheReadTokens + usage.cache_read_tokens,
    cacheWriteTokens: totals.cacheWriteTokens + usage.cache_write_tokens,
    costUsd: totals.costUsd + (Number.isFinite(costUsd) ? costUsd : 0),
  };
}

/** One Markdown text segment emitted by an assistant message. */
export interface TextBlock {
  kind: 'text';
  id: string;
  seq: number;
  messageId: string;
  text: string;
}

/** One extended-thinking segment emitted by an assistant message. */
export interface ReasoningBlock {
  kind: 'reasoning';
  id: string;
  seq: number;
  messageId: string;
  text: string;
}

/** A context-compaction summary block. */
export interface CompactionBlock {
  kind: 'compaction';
  id: string;
  seq: number;
  summary: string;
}

export type LedgerBlock = TextBlock | ReasoningBlock | CompactionBlock;

/** One tool call, keyed by the provider `call_id` and message that issued it. */
/**
 * T75: defensively normalize tool-result images from persisted or streamed
 * payloads. Older hosts omit `images` entirely, and a malformed entry (not an
 * object with string `media_type` and `data`) is dropped rather than rendered.
 */
export function normalizeToolResultImages(raw: unknown): ToolResultImage[] {
  if (!Array.isArray(raw)) return [];
  return raw.filter((value): value is ToolResultImage => {
    if (typeof value !== 'object' || value === null) return false;
    const candidate = value as Partial<ToolResultImage>;
    return typeof candidate.media_type === 'string' && typeof candidate.data === 'string';
  });
}

export interface ToolStepView {
  callId: string;
  messageId: string | null;
  /** Exact persisted tool message, once the result has been delivered. */
  resultId?: string;
  /** A saved display policy or contradictory live diff forbids a fallback target. */
  changeChecked?: boolean;
  name: string;
  arguments: unknown;
  argumentsText: string;
  status: ToolStatus;
  /** Several calls and results share one assistant-scoped ID. */
  conflictingResults?: true;
  /** One pending live call received different arguments for the same ID. */
  revisedStart?: true;
  /** Foreground launch time excludes any prior wait for approval. */
  foregroundAt?: number;
  /** Latest partial `tool_call_progress` text while running. */
  progress: string;
  output: string;
  /** Invocation error. A nonzero Bash exit instead sets status to error. */
  isError: boolean;
  exitCode?: number;
  truncated: boolean;
  /**
   * T75: image attachments returned by the tool (`tool_call_completed.images`
   * live, `tool_result.images` on reload/import). Always an array; empty for
   * text-only tools so existing snapshots keep their shape.
   */
  images: ToolResultImage[];
  /** Native unified diff from completion or an approved local history row. */
  diff: string | null;
  durationMs: number | null;
  /** Local receipt time of `tool_call_started` (ms) for live duration. */
  startedAt: number | null;
  finishedAt: number | null;
  /** Ordering key within the turn so the feed can interleave prose and steps. */
  seq: number;
}

export function conflictingTool(
  messageId: string, callId: string, name: string, seq: number,
): ToolStepView {
  return {
    callId, messageId, name, seq, status: 'unknown', conflictingResults: true,
    arguments: null, argumentsText: 'null', progress: '', output: '', isError: false,
    truncated: false, images: [], diff: null, durationMs: null, startedAt: null, finishedAt: null,
  };
}

export function unknownToolOutcome(tool: ToolStepView): string {
  return tool.conflictingResults
    ? 'Multiple calls share an ID. Their results could not be matched to individual calls.'
    : UNKNOWN_TOOL_OUTCOME;
}

export interface TurnRequest {
  /** Persisted user message id (null for an optimistic send). */
  id: string | null;
  text: string;
  /** A display-only observation. No user text, attachments or prompt receipt. */
  report?: BackgroundReport;
  createdAt: number | null;
  /**
   * T55: this user message steered a turn already in progress rather than
   * starting a new turn. Set optimistically when `steer_prompt` accepts the
   * prompt and re-derived on reload for a user message that follows a tool
   * result or a tool-calling assistant step (the only positions a steer is
   * injected in). Drives the subtle "Steered" marker in the transcript.
   */
  steered?: boolean;
  /**
   * User image parts attached to this request (T34), in message order.
   * Omitted for text-only turns so existing request shapes stay unchanged.
   * Optimistic turns carry the staged images and the resynced turn carries
   * the persisted `image` parts (raw base64 + MIME + optional display name).
   */
  images?: ImageAttachmentInput[];
  /** Mixed files in their original order. Document bytes stay out of the view model. */
  attachments?: (ImageAttachmentInput | { kind: 'pdf' | 'text' | 'folder'; name: string } |
    { kind: 'recording'; media_type: RecordingMime; name: string; size?: number })[];
}

/** Build the same display payload for a live send and a restored transcript. */
export function requestAttachments(
  files: readonly (AttachmentInput | Extract<MessagePart, { type: 'recording' }>)[], optimistic = false,
): Pick<TurnRequest, 'images' | 'attachments'> {
  const images: ImageAttachmentInput[] = [];
  const attachments: NonNullable<TurnRequest['attachments']> = [];
  for (const file of files) {
    if (recordingMime(file.media_type)) {
      const size = 'type' in file ? file.size : recordingBytes(file.data);
      attachments.push({
        kind: 'recording', media_type: file.media_type, name: recordingName(file.media_type, file.name),
        ...(size && Number.isSafeInteger(size) && size > 0 && size <= MAX_RECORDING_BYTES ? { size } : {}),
      });
      continue;
    }
    if (typeof file.data !== 'string' || !file.data || typeof file.media_type !== 'string') continue;
    if (file.media_type === 'application/pdf') {
      attachments.push({ kind: 'pdf', name: displayDocumentName(file.name) });
    } else if (optimistic && (file.media_type === 'text/plain' || file.media_type === 'text/x-directory-list')) {
      // The committed message will contain the native fenced text. Until
      // acceptance only a label belongs in the transcript and copy actions.
      attachments.push({ kind: file.media_type === 'text/plain' ? 'text' : 'folder', name: file.name ?? 'Context' });
    } else if (file.media_type.startsWith('image/')) {
      const image = { media_type: file.media_type, data: file.data, ...(file.name ? { name: file.name } : {}) };
      images.push(image);
      attachments.push(image);
    }
  }
  return {
    ...(images.length ? { images } : {}),
    ...(attachments.length > images.length ? { attachments } : {}),
  };
}

/** One ledger card: a user request and everything the assistant did for it. */
export interface TurnView {
  id: string;
  /** In-memory React identity while a matching optimistic response adopts
   * its saved turn id. History, navigation and IPC always use id. */
  renderKey?: string;
  request: TurnRequest | null;
  blocks: LedgerBlock[];
  tools: ToolStepView[];
  notices: NoticeView[];
  usage: TokenTotalsView;
  tokens?: TurnTokenReport;
  steps: number;
  status: TurnStatus;
  startedAt: number | null;
  finishedAt: number | null;
  /** Next value to hand out for `block.seq` / `tool.seq`. */
  sequence: number;
  /**
   * T55: an optimistic steer accepted by `steer_prompt` that has not yet been
   * confirmed by `steer_injected`. Pending steers are dropped/re-queued if the
   * turn ends before injection. Absent on persisted turns.
   */
  steerPending?: boolean;
}

/** Ordered feed inside a turn: individual blocks or a grouped tool strip. */
export type TurnFeedItem =
  | { kind: 'block'; block: LedgerBlock }
  | { kind: 'tools'; tools: ToolStepView[] };

/** Key for merging live tool extras (diff/duration) into a resynced tool. */
export function toolKey(messageId: string | null, callId: string): string {
  return `${messageId ?? ''}:${callId}`;
}

/** A blank turn (optimistic request or live event before any persisted row). */
export function createTurn(
  id: string,
  request: TurnRequest | null,
  startedAt: number | null,
): TurnView {
  return {
    id,
    request,
    blocks: [],
    tools: [],
    notices: [],
    usage: emptyTotals(),
    steps: 0,
    status: 'streaming',
    startedAt,
    finishedAt: null,
    sequence: 0,
  };
}

/**
 * Build the ordered feed for a turn: blocks in sequence order, with each run
 * of consecutive tool calls grouped into one timeline strip. This is what lets
 * a multi-step turn read `text → tool strip → text → tool strip → final text`.
 */
export function turnFeed(turn: TurnView): TurnFeedItem[] {
  type Entry =
    | { seq: number; kind: 'block'; block: LedgerBlock }
    | { seq: number; kind: 'tool'; tool: ToolStepView };
  const entries: Entry[] = [
    ...turn.blocks.map((block) => ({ seq: block.seq, kind: 'block' as const, block })),
    ...turn.tools.map((tool) => ({ seq: tool.seq, kind: 'tool' as const, tool })),
  ];
  entries.sort((a, b) => a.seq - b.seq);
  const items: TurnFeedItem[] = [];
  for (const entry of entries) {
    if (entry.kind === 'block') {
      items.push({ kind: 'block', block: entry.block });
      continue;
    }
    const previous = items[items.length - 1];
    if (previous && previous.kind === 'tools') {
      previous.tools.push(entry.tool);
    } else {
      items.push({ kind: 'tools', tools: [entry.tool] });
    }
  }
  return items;
}

/**
 * Plain text copied by the response-level Copy action: the assistant's `text`
 * blocks in order, joined with a blank line. Reasoning, compaction summaries
 * and tool output are deliberately excluded. Turns without assistant prose
 * produce the empty string (the Copy action is hidden).
 */
export function turnCopyText(turn: Pick<TurnView, 'blocks'>): string {
  return turn.blocks
    .filter((block): block is TextBlock => block.kind === 'text')
    .map((block) => block.text)
    .join('\n\n');
}

/**
 * Tool names hidden from transcript tool strips. `todowrite` updates the
 * working plan, which the inspector already renders; showing one row per todo
 * rewrite makes the transcript read like four noisy tool calls.
 */
const TIMELINE_HIDDEN_TOOLS: ReadonlySet<string> = new Set(['todowrite']);

/** Whether a tool row is transcript noise rather than a visible step. */
export function isTimelineHiddenTool(name: string): boolean {
  return typeof name === 'string' && TIMELINE_HIDDEN_TOOLS.has(name.trim().toLowerCase());
}

/**
 * Tool rows shown in a transcript timeline strip: hides `todowrite` noise
 * while leaving `turn.tools` (and therefore the inspector, selection and
 * working-plan state) untouched.
 */
export function visibleToolRows(tools: readonly ToolStepView[]): ToolStepView[] {
  return tools.filter((tool) => !isTimelineHiddenTool(tool.name));
}

/** Whether any turn currently holds the given tool call. */
export function turnHasTool(turns: readonly TurnView[], callId: string | null): boolean {
  if (!callId) {
    return false;
  }
  return turns.some((turn) => turn.tools.some((tool) => tool.callId === callId));
}

/**
 * The selected tool call id when it belongs to this turn, otherwise `null`.
 * `TurnCard` is memoized: passing the id only to its owning card keeps the
 * other completed cards from re-rendering when the inspector selection changes.
 */
export function turnSelectedCallId(
  turn: Pick<TurnView, 'tools'>,
  callId: string | null,
): string | null {
  if (callId === null) {
    return null;
  }
  return turn.tools.some((tool) => tool.callId === callId) ? callId : null;
}

/** Summed usage across every turn (header telemetry). */
export function totalUsage(turns: readonly TurnView[]): TokenTotalsView {
  let totals = emptyTotals();
  for (const turn of turns) {
    totals = {
      inputTokens: totals.inputTokens + turn.usage.inputTokens,
      outputTokens: totals.outputTokens + turn.usage.outputTokens,
      cacheReadTokens: totals.cacheReadTokens + turn.usage.cacheReadTokens,
      cacheWriteTokens: totals.cacheWriteTokens + turn.usage.cacheWriteTokens,
      costUsd: totals.costUsd + turn.usage.costUsd,
    };
  }
  return totals;
}

/** Summed step count across every turn. */
export function totalSteps(turns: readonly TurnView[]): number {
  return turns.reduce((sum, turn) => sum + turn.steps, 0);
}

type PreviousTool = ToolStepView & { previousRequestId?: string };

/** Flat map of live tool data (`diff`, timing, output) for resync merging. */
export function collectToolExtras(
  turns: readonly TurnView[],
  current?: readonly MessageDto[],
): Map<string, PreviousTool> {
  const map = new Map<string, PreviousTool>();
  const ambiguous = new Set<string>();
  let retained: Set<string> | undefined;
  for (const turn of turns) {
    if (current && turn.tools.length && turn.request?.id != null) {
      // A rewind can remove the owner while a later request reuses its call
      // id. Do not treat that removed request's diff as a rekeyed live call.
      if (!retained) {
        retained = new Set();
        for (const message of current) if (message.role === 'user') retained.add(message.id);
      }
      if (!retained.has(turn.request.id)) continue;
    }
    for (const row of turn.tools) {
      // A request may survive while only its calls disappear. A later
      // request cannot inherit those details through the rekey alias.
      const tool = current && turn.request?.id ? { ...row, previousRequestId: turn.request.id } : row;
      const alias = toolKey(null, tool.callId);
      const previous = map.get(alias);
      if (previous && previous.messageId !== tool.messageId) {
        // No unique owner remains for an orphaned result or a rekeyed call.
        ambiguous.add(tool.callId);
        map.delete(alias);
        map.delete(tool.callId);
      }
      if (!ambiguous.has(tool.callId)) {
        map.set(alias, tool);
        map.set(tool.callId, tool);
      }
      if (tool.messageId !== null) map.set(toolKey(tool.messageId, tool.callId), tool);
    }
  }
  return map;
}

/**
 * Banner notice for abnormal turn stops only.
 *
 * A normally completed turn needs no green "Turn complete" banner in the
 * transcript — the absence of a stop notice is the success signal. Cancelled,
 * max-steps and error turns keep their distinct safety/status notices.
 * Returns `null` for `completed`.
 */
export function turnStopNotice(
  reason: TurnStopReason,
  steps: number,
): { kind: NoticeKind; text: string } | null {
  const stepLabel = `${steps} ${steps === 1 ? 'step' : 'steps'}`;
  switch (reason) {
    case 'completed':
      return null;
    case 'max_steps':
      return { kind: 'warning', text: `Stopped at the step limit after ${stepLabel}.` };
    case 'cancelled':
      return { kind: 'warning', text: 'Stopped — partial transcript kept.' };
    case 'error':
      return { kind: 'error', text: 'Turn ended with an error — see the transcript above.' };
  }
}

interface ToolResultInfo {
  id: string;
  name: string;
  status: ReturnType<typeof toolOutcome>;
  output: string;
  isError: boolean;
  exitCode?: number;
  truncated: boolean;
  images: ToolResultImage[];
}

/** Use the same terminal state for a live event, a paired saved call and
 * a standalone result. A cancelled step cannot inherit previous images. */
export function projectToolResult(
  result: Omit<Extract<MessageDto['parts'][number], { type: 'tool_result' }>, 'type'>,
  previousImages?: ToolResultImage[],
  pairedArguments?: unknown,
): Omit<ToolResultInfo, 'id' | 'name'> {
  const status = toolOutcome(result);
  const exitCode = status === 'completed' && result.name === 'bash'
    ? bashExitCode(result.exit_code, pairedArguments) : undefined;
  const hidden = isTimelineHiddenTool(result.name);
  const dropImages = hidden || (result.cancelled !== undefined && result.cancelled !== false);
  return {
    status: exitCode ? 'error' : status,
    ...(exitCode !== undefined && { exitCode }),
    output: hidden ? '' : result.output,
    isError: status !== 'completed',
    truncated: result.truncated,
    images: dropImages ? [] : result.images === undefined ? previousImages ?? [] : normalizeToolResultImages(result.images),
  };
}

function appendBlockDraft(
  turn: TurnView,
  block:
    | { kind: 'text' | 'reasoning'; messageId: string; text: string }
    | { kind: 'compaction'; summary: string },
): void {
  if (block.kind !== 'compaction') {
    const last = turn.blocks[turn.blocks.length - 1];
    if (last && last.kind === block.kind && last.messageId === block.messageId) {
      last.text += block.text;
      return;
    }
  }
  const seq = turn.sequence;
  turn.sequence += 1;
  if (block.kind === 'compaction') {
    turn.blocks.push({ kind: 'compaction', id: `compaction-${seq}`, seq, summary: displaySummary(block.summary) });
  } else {
    turn.blocks.push({
      kind: block.kind,
      id: `${block.messageId}:${block.kind}:${seq}`,
      seq,
      messageId: block.messageId,
      text: block.text,
    });
  }
}

function addStepMetaDraft(
  turn: TurnView,
  part: Extract<MessageDto['parts'][number], { type: 'step_meta' }>,
): void {
  turn.usage = addUsage(
    turn.usage,
    {
      input_tokens: part.input_tokens,
      output_tokens: part.output_tokens,
      cache_read_tokens: part.cache_read_tokens,
      cache_write_tokens: part.cache_write_tokens,
    },
    part.cost_usd,
  );
  turn.steps += 1;
}

/** Results for an actual call are paired before rendering. Keep a separate
 * per-turn index to coalesce standalone results without reopening a call. */
interface DraftTools {
  byOwner: Map<string, ToolStepView>;
  latest: Map<string, ToolStepView>;
}

function appendToolDraft(turn: TurnView, index: DraftTools, tool: ToolStepView): ToolStepView {
  turn.tools.push(tool);
  index.byOwner.set(toolKey(tool.messageId, tool.callId), tool);
  index.latest.set(tool.callId, tool);
  return tool;
}

type SavedResult = ToolResultInfo | 'conflict';

function upsertToolCallDraft(
  turn: TurnView,
  index: DraftTools,
  messageId: string,
  part: Extract<MessageDto['parts'][number], { type: 'tool_call' }>,
  results: ReadonlyMap<string, SavedResult>,
  lookupPrevious: (messageId: string | null, callId: string) => ToolStepView | undefined,
): ToolStepView {
  // Keep call identities for the ledger without duplicating raw plan data.
  if (isTimelineHiddenTool(part.name)) part = { ...part, arguments: null };
  const existing = index.byOwner.get(toolKey(messageId, part.call_id));
  if (existing) {
    if (existing.conflictingResults || existing.name !== part.name) return existing;
    existing.arguments = part.arguments ?? null;
    existing.argumentsText = prettyJson(part.arguments ?? null);
    return existing;
  }
  const saved = results.get(toolKey(messageId, part.call_id));
  if (saved === 'conflict') {
    // Keep one inert disclosure in the timeline. Neither call can prove
    // ownership of the output, file links, images or previous live extras.
    return appendToolDraft(turn, index, conflictingTool(messageId, part.call_id, part.name, turn.sequence++));
  }
  const result = saved?.name === part.name ? saved : undefined;
  const candidate = lookupPrevious(messageId, part.call_id);
  const argumentsText = prettyJson(part.arguments ?? null);
  // A live event may be rekeyed once as it becomes durable. An already
  // stored result cannot lend its data to a different assistant or result.
  const previous = candidate?.name === part.name &&
    (candidate.exitCode === undefined || (candidate.messageId === messageId && candidate.argumentsText === argumentsText)) &&
    (candidate.status !== 'cancelled' || candidate.messageId === messageId) && (!candidate.resultId ||
    (candidate.resultId === result?.id && candidate.messageId === messageId)) ? candidate : undefined;
  const exitCode = result ? result.exitCode : previous?.exitCode;
  const seq = turn.sequence;
  turn.sequence += 1;
  return appendToolDraft(turn, index, {
    callId: part.call_id,
    messageId,
    ...(result && { resultId: result.id }),
    name: part.name,
    arguments: part.arguments ?? null,
    argumentsText,
    ...(exitCode !== undefined && { exitCode }),
    status: result ? result.status :
      previous?.status === 'unknown' && previous.messageId !== messageId ? 'running' : (previous?.status ?? 'running'),
    progress: '',
    output: result ? result.output : (previous?.output ?? ''),
    isError: result ? result.isError : (previous?.isError ?? false),
    truncated: result ? result.truncated : (previous?.truncated ?? false),
    images: result ? result.images : (previous?.images ?? []),
    diff: previous?.changeChecked || result?.isError || exitCode !== undefined ? null : previous?.diff ?? null,
    ...(previous?.changeChecked && { changeChecked: true }),
    durationMs: previous?.durationMs ?? null,
    startedAt: previous?.startedAt ?? null,
    finishedAt: previous?.finishedAt ?? null,
    seq,
  });
}

function upsertToolResultDraft(
  turn: TurnView,
  index: DraftTools,
  resultId: string,
  part: Extract<MessageDto['parts'][number], { type: 'tool_result' }>,
  lookupPrevious: (messageId: string | null, callId: string) => ToolStepView | undefined,
): void {
  const existing = index.latest.get(part.call_id);
  if (existing) {
    // A real call already has its matching result, if any. A mismatched
    // result must not rename that row or add unverified output or images.
    if (existing.messageId !== null || existing.name !== part.name || existing.status === 'cancelled') return;
    existing.resultId = resultId;
    Object.assign(existing, projectToolResult(part));
    if (existing.isError) existing.diff = null;
    existing.progress = '';
    return;
  }
  const candidate = lookupPrevious(null, part.call_id);
  const previous = candidate?.messageId === null && candidate.name === part.name &&
    (!candidate.resultId || candidate.resultId === resultId) ? candidate : undefined;
  const result = projectToolResult(part, previous?.images);
  const seq = turn.sequence;
  turn.sequence += 1;
  appendToolDraft(turn, index, {
    callId: part.call_id,
    messageId: null,
    resultId,
    name: part.name,
    arguments: previous?.arguments ?? null,
    argumentsText: previous?.argumentsText ?? 'null',
    ...result,
    progress: '',
    diff: previous?.changeChecked || result.isError ? null : previous?.diff ?? null,
    ...(previous?.changeChecked && { changeChecked: true }),
    durationMs: previous?.durationMs ?? null,
    startedAt: previous?.startedAt ?? null,
    finishedAt: previous?.finishedAt ?? null,
    seq,
  });
}

// One small provenance record per saved request, never one per token or
// block. Streaming replaces the block array and cannot inherit its proof.
const proseOwners = new WeakMap<readonly LedgerBlock[], {
  session: string; request: string; original: TurnRequest; createdAt: number | null;
  report: boolean; quoteInvalid?: boolean; assistantAt?: number;
  asideReplyId?: string;
}>();

// The displayed transcript drops step metadata and unrendered parts. Keep
// just the ID of a plain or normally recorded reply for a side selection.
// Never copy reasoning or use its contents as selection context.
function singleReply(parts: MessageDto['parts']) {
  if (parts.length === 1) return parts[0].type === 'text';
  const text = parts.length - 2;
  if (text < 0 || parts[text].type !== 'text' || parts[text + 1].type !== 'step_meta') return false;
  for (let i = 0; i < text; ++i) if (parts[i].type !== 'reasoning') return false;
  return true;
}

export function savedAsideReply(turn: TurnView, messageId: string) {
  return proseOwners.get(turn.blocks)?.asideReplyId === messageId;
}

// The final request stays stable when streaming replaces its block array.
// Keep just its owner to recognize a background finish. It cannot validate
// changed prose for a quote or grant a history action.
const savedTails = new WeakMap<TurnRequest, string>();
export function savedTailOwner(request: TurnRequest) {
  return savedTails.get(request);
}

export function savedQuoteTime(turn: TurnView, session: string, role: 'user' | 'assistant') {
  const origin = proseOwners.get(turn.blocks);
  if (!origin || origin.quoteInvalid || origin.session !== session || origin.request !== turn.request?.id) return null;
  return role === 'user' ? turn.request.createdAt : origin.assistantAt ?? null;
}

/** A merged assistant block invalidates source quotations but leaves the
 * original user boundary intact. Only the very same saved request owns it. */
export function savedTurnRequest(turn: TurnView, session: string): TurnRequest | null {
  const origin = proseOwners.get(turn.blocks);
  const row = turn.request;
  return origin && row && origin.session === session && origin.original === row &&
    origin.request === row.id && origin.report === !!row.report && turn.id === 'turn-' + row.id &&
    origin.createdAt === row.createdAt && Number.isSafeInteger(row.createdAt) ? row : null;
}

function savedFailureText(category: MessageDto['prompt_failure']): string | undefined {
  // Never pass through an unknown value as display text.
  switch (category) {
    case 'access_denied': return 'The provider denied access to this request.';
    case 'rate_limited': return 'The provider rate-limited this request.';
    case 'rejected': return 'The provider rejected this request.';
    case 'connection': return 'Could not connect to the provider.';
    case 'failed': return 'The provider could not complete this request.';
    default: return undefined;
  }
}

/**
 * Rebuild ledger turns from persisted messages (`bootstrap`, `load_session`).
 *
 * The stored transcript uses `Role::User` for prompts and compaction rows,
 * `Role::Assistant` for text/reasoning/tool calls/step metadata and
 * `Role::Tool` for results. `previousTools` lets a post-turn resync carry over
 * live-only data (diff text and measured duration) that the frozen
 * `tool_result` message part does not persist.
 */
export function buildTurnsFromMessages(
  messages: readonly MessageDto[],
  previousTools?: ReadonlyMap<string, PreviousTool>,
  foregroundShells?: readonly [string, string][],
  usageOwner?: string | null,
  models?: readonly ModelDto[],
): TurnView[] {
  const results = new Map<string, SavedResult>();
  const owners = new Map<string, {
    id: string; session: string; name: string; args?: unknown;
    repeated?: true; received?: true;
  }>();
  const seenCalls = new Set<string>();
  const reused = new Set<string>();
  const seenMessages = new Set<string>();
  let unambiguous = true;
  let session: string | undefined;
  for (const message of messages) {
    if (unambiguous) {
      if (!message.session_id || (session && message.session_id !== session) || !message.id ||
          seenMessages.has(message.id)) unambiguous = false;
      else seenMessages.add(message.id);
    }
    // Only the immediately following result block can close a batch.
    // Some older exports use a user result row, or close the last batch
    // at the start of an assistant message before opening another one.
    let newBatch = message.role === 'assistant';
    if (message.session_id !== session || message.role === 'system' ||
        (message.role === 'user' && !message.parts.some(p => p.type === 'tool_result'))) {
      owners.clear();
    }
    session = message.session_id;
    for (const part of message.parts) {
      if ((newBatch || message.role === 'user') && part.type !== 'tool_result' && part.type !== 'step_meta') {
        owners.clear();
      }
      if (message.role === 'assistant' && part.type === 'tool_call') {
        newBatch = false;
        const call = part.call_id;
        const owner = owners.get(call);
        if (seenCalls.has(call) && owner?.id !== message.id) {
          reused.add(call);
          // Malformed history can reuse even the assistant message ID.
          const key = toolKey(message.id, call);
          if (results.has(key)) results.set(key, 'conflict');
        }
        seenCalls.add(call);
        if (owner) {
          owner.args = undefined;
          owner.repeated = true;
        } else {
          owners.set(call, {
            id: message.id, session: message.session_id, name: part.name,
            args: part.name === 'bash' ? part.arguments : undefined,
          });
        }
      }
      if (message.role !== 'system' && part.type === 'tool_result') {
        const owner = owners.get(part.call_id);
        if (!owner || owner.session !== message.session_id) continue;
        const key = toolKey(owner.id, part.call_id);
        // A repeated start with a single receipt can be a legacy update.
        // Keep the owner until the batch boundary so a second receipt,
        // even in another result row, can invalidate an ambiguous pairing.
        if (owner.repeated && owner.received) {
          results.set(key, 'conflict');
          continue;
        }
        owner.received = true;
        // A unique call still retains only its first exact result.
        if (owner.name !== part.name || results.has(key)) continue;
        results.set(key, {
          id: message.id,
          name: part.name,
          ...projectToolResult(part, undefined,
            unambiguous && message.role === 'tool' && typeof part.call_id === 'string' && part.call_id.trim()
              ? owner.args : undefined),
        });
      }
    }
    if (newBatch) owners.clear();
  }

  // A later duplicate message ID can alias an earlier owner or result,
  // even if that original pair looked valid when first encountered.
  if (!unambiguous) {
    for (const result of results.values()) {
      if (result === 'conflict' || result.exitCode === undefined) continue;
      delete result.exitCode;
      result.status = 'completed'; // Only successful invocations carry codes.
    }
  }

  const lookupPrevious = (messageId: string | null, callId: string): ToolStepView | undefined => {
    if (!previousTools) {
      return undefined;
    }
    const exact = messageId === null ? undefined : previousTools.get(toolKey(messageId, callId));
    if (exact && exact.callId === callId && exact.messageId === messageId) {
      if (!unambiguous && exact.exitCode !== undefined) return undefined;
      return !exact.previousRequestId || exact.previousRequestId === current?.request?.id ? exact : undefined;
    }
    // Retain live-only details when a single call was rekeyed on persistence.
    // A bare ID is ambiguous as soon as another step has used it.
    if (reused.has(callId)) return undefined;
    const fallback = previousTools.get(toolKey(null, callId)) ?? previousTools.get(callId);
    return fallback?.callId === callId && (!fallback.previousRequestId ||
      fallback.previousRequestId === current?.request?.id) ? fallback : undefined;
  };

  const foreground = foregroundShells?.length
    ? new Set(foregroundShells.map(([owner, call]) => toolKey(owner, call))) : null;
  const tools: DraftTools = { byOwner: new Map(), latest: new Map() };
  const turns: TurnView[] = [];
  let current: TurnView | null = null;
  // T55: the last message that can precede a mid-turn steer. A steered user
  // message is injected at a step boundary, so it follows either the tool
  // results of the prior step or an assistant step that requested tools.
  // Compaction/StepMeta-only user rows and system rows do not break the chain.
  let lastMeaningful: MessageDto | null = null;
  const startTurn = (
    id: string,
    request: TurnRequest | null,
    startedAt: number | null,
  ): TurnView => {
    if (tools.byOwner.size) {
      tools.byOwner.clear();
      tools.latest.clear();
    }
    const turn = createTurn(id, request, startedAt);
    turn.status = 'completed';
    if (unambiguous && session && request?.id) {
      proseOwners.set(turn.blocks, {
        session, request: request.id, original: request, createdAt: request.createdAt, report: !!request.report,
      });
    }
    turns.push(turn);
    current = turn;
    return turn;
  };

  // Release the inventory before building the transcript. Step accounting
  // needs only the much smaller set of measured message IDs.
  seenMessages.clear();
  const measured = new Set<string>();
  const policies = models && usageOwner ? cachePolicies(models) : undefined;
  let promptOwned = false;
  let unanswered: { turn: TurnView; text: string } | undefined;
  const markUnanswered = () => {
    if (!unanswered) return;
    const { turn, text } = unanswered;
    turn.status = 'error';
    turn.notices.push({ kind: 'error', id: 'prompt-failure', text });
  };
  for (const message of messages) {
    if (message.role === 'system') {
      continue;
    }
    // Any assistant or tool response supersedes a stale failure hint.
    if (message.role === 'user') markUnanswered();
    unanswered = undefined;
    if (message.role === 'assistant') {
      lastMeaningful = message;
    }
    if (message.role === 'user') {
      const texts = message.parts.filter(
        (part): part is Extract<MessageDto['parts'][number], { type: 'text' }> =>
          part.type === 'text' && part.text.length > 0,
      );
      const steered = lastMeaningful !== null && isMidTurnSteerPredecessor(lastMeaningful);
      const first = texts.find(part => /[^\s\u0085]/.test(part.text));
      const report = backgroundReport(first?.text ?? '');
      if (report) {
        promptOwned = false;
        // Retain the actual message id for event reconciliation. Never treat
        // an envelope as a prompt or extract actions from its other parts.
        startTurn(`turn-${message.id}`, {
          id: message.id, text: '', report, createdAt: message.created_at,
          ...(steered ? { steered: true } : {}),
        }, message.created_at);
        lastMeaningful = message;
        continue;
      }
      const compactions = message.parts.filter(
        (part): part is Extract<MessageDto['parts'][number], { type: 'compaction' }> =>
          part.type === 'compaction',
      );
      const files = requestAttachments(message.parts.filter(
        (part): part is Extract<MessageDto['parts'][number], { type: 'image' | 'document' | 'recording' }> =>
          (part.type === 'recording' && recordingMime(part.media_type)) ||
          (part.type === 'image' && part.media_type !== 'application/pdf' && !recordingMime(part.media_type)) ||
          (part.type === 'document' && part.media_type === 'application/pdf'),
      ));
      if (texts.length > 0 || files.images || files.attachments) {
        promptOwned = !!message.id && message.session_id === usageOwner;
        const request: TurnRequest = {
          id: message.id,
          text: texts.map((part) => part.text).join('\n\n'),
          createdAt: message.created_at,
          ...(steered ? { steered: true } : {}),
          ...files,
        };
        rememberRequest(request, message);
        const turn = startTurn(`turn-${message.id}`, request, message.created_at);
        if (unambiguous && promptOwned && !steered && !compactions.length && message.prompt_failure) {
          const text = savedFailureText(message.prompt_failure);
          if (text) unanswered = { turn, text };
        }
        for (const compaction of compactions) {
          appendBlockDraft(turn, { kind: 'compaction', summary: compaction.summary });
        }
        lastMeaningful = message;
      } else if (compactions.length > 0) {
        const turn = current ?? startTurn(`turn-${message.id}`, null, message.created_at);
        for (const compaction of compactions) {
          appendBlockDraft(turn, { kind: 'compaction', summary: compaction.summary });
        }
      }
      continue;
    }
    if (message.role === 'assistant') {
      const turn = current ?? startTurn(`turn-${message.id}`, null, message.created_at);
      const displayUsage = policies && promptOwned && !!message.id && message.session_id === usageOwner;
      const asideReplyId = singleReply(message.parts) ? message.id : undefined;
      let receipt: Extract<MessagePart, { type: 'step_meta' }> | undefined;
      let compacted: boolean | undefined;
      for (const part of message.parts) {
        switch (part.type) {
          case 'text':
            if (part.text.length > 0) {
              const count = turn.blocks.length;
              appendBlockDraft(turn, { kind: 'text', messageId: message.id, text: part.text });
              const origin = proseOwners.get(turn.blocks);
              if (origin) {
                if (turn.blocks.length === count || !Number.isSafeInteger(message.created_at)) {
                  origin.quoteInvalid = true;
                } else {
                  origin.assistantAt = message.created_at;
                  origin.asideReplyId = asideReplyId;
                }
              }
            }
            break;
          case 'reasoning':
            if (part.text.length > 0) {
              appendBlockDraft(turn, {
                kind: 'reasoning',
                messageId: message.id,
                text: part.text,
              });
            }
            break;
          case 'tool_call': {
            const tool = upsertToolCallDraft(turn, tools, message.id, part, results, lookupPrevious);
            if (part.name === 'bash' && tool.status === 'running' && foreground?.has(toolKey(message.id, part.call_id))) {
              tool.progress = 'Running in foreground';
              const prior = lookupPrevious(message.id, part.call_id);
              if (prior?.name === 'bash' && prior.messageId === message.id && prior.status === 'running' &&
                  prior.progress === 'Running in foreground' && prior.foregroundAt !== undefined) {
                tool.foregroundAt = prior.foregroundAt;
              }
            }
            break;
          }
          case 'tool_result':
            upsertToolResultDraft(turn, tools, message.id, part, lookupPrevious);
            break;
          case 'compaction':
            appendBlockDraft(turn, { kind: 'compaction', summary: part.summary });
            break;
          case 'step_meta':
            // Match restoreContext's scope without changing the messages
            // used for transcript identity or tool-result pairing.
            if (usageOwner !== undefined && (!usageOwner || message.session_id !== usageOwner)) break;
            if (measured.has(message.id)) break;
            compacted ??= message.parts.some((item) => item.type === 'compaction');
            if (compacted) break;
            measured.add(message.id);
            addStepMetaDraft(turn, part);
            receipt = part;
            break;
          // Images are user attachments only; a stray assistant image part is
          // ignored rather than rendered as assistant prose.
          case 'image':
          case 'document':
            break;
        }
      }
      if (displayUsage && receipt) {
        turn.tokens = recordTokens(turn.tokens, receipt, policies.get(receipt.model_id), stepSource(turn, message.id));
      } else if (displayUsage && !measured.has(message.id) &&
          !message.parts.some(part => part.type === 'compaction')) {
        turn.tokens = recordTokens(turn.tokens);
      }
      continue;
    }
    // Only an assistant message carries provider usage.
    if (message.parts.length > 0) {
      lastMeaningful = message;
      const turn = current ?? startTurn(`turn-${message.id}`, null, message.created_at);
      for (const part of message.parts) {
        switch (part.type) {
          case 'tool_result':
            upsertToolResultDraft(turn, tools, message.id, part, lookupPrevious);
            break;
          case 'compaction':
            appendBlockDraft(turn, { kind: 'compaction', summary: part.summary });
            break;
          case 'image':
          case 'document':
            break;
          default:
            break;
        }
      }
    }
  }

  markUnanswered();
  const tail = turns.at(-1)?.request;
  if (unambiguous && session && tail?.id && !tail.report) savedTails.set(tail, session);
  return turns;
}

/**
 * T55: whether `message` is a position a mid-turn steer can be injected
 * after. A steered user row follows the previous step's tool result(s) or an
 * assistant message that requested tools; anything else is a new user turn.
 */
function isMidTurnSteerPredecessor(message: MessageDto): boolean {
  if (message.role === 'tool') return true;
  if (message.role === 'assistant') {
    return message.parts.some((part) => part.type === 'tool_call');
  }
  return false;
}

/** Diagnostic counters for the header chip and inspector section. */
export interface DiagnosticCounts {
  total: number;
  errors: number;
  warnings: number;
}

export function countDiagnostics(
  diagnostics: Readonly<Record<string, LspDiagnostic[]>>,
): DiagnosticCounts {
  let total = 0;
  let errors = 0;
  let warnings = 0;
  for (const list of Object.values(diagnostics)) {
    for (const diagnostic of list) {
      total += 1;
      if (diagnostic.severity === 'error') {
        errors += 1;
      } else if (diagnostic.severity === 'warning') {
        warnings += 1;
      }
    }
  }
  return { total, errors, warnings };
}

/** Working-plan progress for the inspector header. */
export function todoProgress(todos: readonly TodoItem[]): { done: number; total: number } {
  return {
    done: todos.filter((todo) => todo.status === 'completed').length,
    total: todos.length,
  };
}

/** Pending permission requests are shown one at a time (FIFO). */
export function currentPermission(
  permissions: readonly PermissionRequest[],
): PermissionRequest | null {
  return permissions.length > 0 ? permissions[0] : null;
}
