import { diffFileKind } from './diff';
import type { FileTarget } from './fileNavigation';
import { toolKey, type ToolStepView, type TurnView } from './ledger';
import { recordedChangeFiles, timelineTargets, type ToolChangeTarget } from './toolChange';
import { validAccessWorkspace } from './workspaceAccess';

const native = new Set(['write', 'edit', 'apply_patch']);
const uuid = /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/;
const maxBytes = 1024 * 1024;
const utf8 = new TextEncoder();

interface Counts {
  additions: number;
  deletions: number;
}

export interface RecordedEdit extends Counts {
  tool: ToolStepView;
  path: string;
  kind: ReturnType<typeof diffFileKind>;
  current: () => boolean;
}

export interface ChangedPath extends Counts {
  path: string;
  edits: RecordedEdit[];
}

export interface TurnChangesSummary extends Counts {
  files: ChangedPath[];
  repeated: boolean;
  partial: boolean;
  ambiguousCalls: Set<string>;
}

/** Only a completed native event or a reauthorized, adjacent persisted
 * pair can supply a diff. Legacy paths, arguments and output are hints. */
function recorded(tool: ToolStepView) {
  if (tool.status !== 'completed' || tool.isError !== false || tool.truncated !== false ||
      !Array.isArray(tool.images) || tool.images.length || !tool.messageId || !uuid.test(tool.messageId) ||
      typeof tool.callId !== 'string' || !tool.callId.trim() ||
      tool.callId.length > 256 || /\p{Cc}/u.test(tool.callId) || utf8.encode(tool.callId).length > 256) return false;
  return tool.changeChecked === true
    ? !!tool.resultId && uuid.test(tool.resultId) && tool.messageId !== tool.resultId
    : tool.changeChecked === undefined && tool.resultId === undefined && tool.finishedAt !== null &&
      Number.isSafeInteger(tool.finishedAt) && tool.finishedAt >= 0;
}

function boundedFiles(diff: string, workspace: string, name: string, size: number) {
  if (size > maxBytes || /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f\ufffd]/u.test(diff)) return null;
  let lines = 0;
  for (let pos = diff.indexOf('\n'); pos !== -1; pos = diff.indexOf('\n', pos + 1)) {
    if (++lines > 20_000) return null;
  }
  return recordedChangeFiles(diff, workspace, name);
}

/** The Inspector and summary use the same display policy and exact sections. */
export function recordedToolFiles(tool: ToolStepView, workspace: string) {
  const { name, diff, callId, messageId, resultId } = tool;
  if (!native.has(name) || !validAccessWorkspace(workspace) || !recorded(tool) ||
      !diff || typeof diff !== 'string' || diff.length > maxBytes) return null;
  const files = boundedFiles(diff, workspace, name, utf8.encode(diff).length);
  if (!files) return null;
  const paths = files.map(file => (file.newPath ?? file.oldPath)!);
  if (new Set(paths.map(path => path.normalize('NFC').toLowerCase())).size !== paths.length) return null;
  return {
    tool, files, diff, paths, token: Symbol(),
    current: () => tool.diff === diff && tool.name === name && tool.callId === callId &&
      tool.messageId === messageId && tool.resultId === resultId && recorded(tool),
  };
}

/** Counts describe recorded editing operations, never a net working-tree
 * diff. The same line may be changed twice. Never guess a missing file or
 * repair a clipped patch from assistant text. */
export function turnChanges(turn: TurnView, workspace: string, sessionId: string,
  options?: { savedOnly: boolean }): TurnChangesSummary | null {
  if (turn.status !== 'completed' || !turn.request || turn.steerPending || !uuid.test(sessionId) ||
      !validAccessWorkspace(workspace) || turn.tools.length > 1024 || !turn.tools.some(t => native.has(t.name))) return null;
  const files = new Map<string, ChangedPath>();
  const calls = new Set<string>();
  const ambiguousCalls = new Set<string>();
  const pairs = new Set<string>();
  const resultOwners = new Map<string, string>();
  const ownerResults = new Map<string, string>();
  const assistantIds = new Set<string>();
  let bytes = 0, count = 0, additions = 0, deletions = 0;
  let repeated = false, partial = false;
  for (const tool of turn.tools) {
    const { messageId, resultId, callId, diff, name } = tool;
    if (calls.has(callId)) ambiguousCalls.add(callId);
    calls.add(callId);
    if (messageId) {
      const key = toolKey(messageId, callId);
      if (pairs.has(key)) return null;
      pairs.add(key);
      assistantIds.add(messageId);
    }
    if (!native.has(name)) continue;
    if ((options?.savedOnly && tool.changeChecked !== true) ||
        !recorded(tool) || !messageId || !diff || typeof diff !== 'string' || diff.length > maxBytes) {
      partial = true;
      continue;
    }
    if (messageId === turn.request.id) return null;
    if (resultId) {
      if (!turn.request.id || !uuid.test(turn.request.id) || resultId === turn.request.id ||
          (resultOwners.has(resultId) && resultOwners.get(resultId) !== messageId) ||
          (ownerResults.has(messageId) && ownerResults.get(messageId) !== resultId)) return null;
      resultOwners.set(resultId, messageId);
      ownerResults.set(messageId, resultId);
    }
    const size = utf8.encode(diff).length;
    if (++count > 128 || (bytes += size) > 8 * maxBytes) return null;
    const sections = boundedFiles(diff, workspace, name, size);
    if (!sections) {
      partial = true;
      continue;
    }
    const current = () => tool.callId === callId && tool.messageId === messageId && tool.resultId === resultId &&
      tool.name === name && tool.diff === diff && recorded(tool);
    for (const section of sections) {
      const path = section.newPath ?? section.oldPath;
      if (!path) return null;
      const key = path.normalize('NFC').toLowerCase();
      const file = files.get(key) ?? { path, additions: 0, deletions: 0, edits: [] };
      // Distinct spellings can identify the same file on either desktop.
      if (file.path !== path) return null;
      if (file.edits.length) repeated = true;
      file.edits.push({ tool, path, current, kind: diffFileKind(section),
        additions: section.additions, deletions: section.deletions });
      file.additions += section.additions;
      file.deletions += section.deletions;
      additions += section.additions;
      deletions += section.deletions;
      files.set(key, file);
      if (files.size > 200) return null;
    }
  }
  if (!files.size || [...resultOwners.keys()].some(id => assistantIds.has(id))) return null;
  return { files: [...files.values()], repeated, partial, ambiguousCalls, additions, deletions };
}

/** Only the newest edit may offer current-file actions. Resolve a multi-file
 * patch once per call and use the same destinations as the tool row. */
export function changeDestinations(summary: TurnChangesSummary, workspace: string) {
  const targets = new Map<ToolStepView, ReturnType<typeof timelineTargets>>();
  const result = new Map<ChangedPath, { source?: FileTarget; review?: ToolChangeTarget }>();
  if (summary.partial) return result;
  for (const file of summary.files) {
    const edit = file.edits.at(-1)!;
    const { tool } = edit;
    if (summary.ambiguousCalls.has(tool.callId) || !edit.current()) continue;
    const links = targets.get(tool) ?? timelineTargets(tool, workspace);
    targets.set(tool, links);
    const row = links.choices?.find(item => item.target.path === file.path);
    const source = row?.file ?? links.file;
    const review = row?.target ?? links.change;
    result.set(file, {
      source: source?.path === file.path && edit.kind !== 'deleted' ? source : undefined,
      review: review?.path === file.path ? review : undefined,
    });
  }
  return result;
}
