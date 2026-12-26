import type { MessageDto, WorkspaceSnapshot } from '../contract';
import { toolKey, type TurnView } from './ledger';
import { completeSavedChange } from './toolChange';
import { toolOutcome } from './toolOutcome';
import { validAccessWorkspace } from './workspaceAccess';

type Change = NonNullable<MessageDto['tool_changes']>[number];
type Projection = Pick<WorkspaceSnapshot, 'session' | 'sessions' | 'workspace_path' | 'messages'>;
const NATIVE = new Set(['write', 'edit', 'apply_patch']);
const MAX_BYTES = 1024 * 1024;
const MAX_COUNT = 128;
const UUID = /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/;

/** Authorization belongs to one adjacent pair. A matching path or call
 * name elsewhere in the transcript is never an alternative source. */
function matchesPair(assistant: MessageDto, result: MessageDto, change: Change): boolean {
  if (assistant.role !== 'assistant' || assistant.id !== change.message_id ||
      result.role !== 'tool' || result.id !== change.result_id || !NATIVE.has(change.name)) return false;
  const calls = assistant.parts.filter((part) => part.type === 'tool_call' && part.call_id === change.call_id);
  const results = result.parts.filter((part) => part.type === 'tool_result' && part.call_id === change.call_id);
  const output = results[0];
  return calls.length === 1 && calls[0].type === 'tool_call' && calls[0].name === change.name &&
    results.length === 1 && output.type === 'tool_result' && output.name === change.name &&
    toolOutcome(output) === 'completed' && output.truncated === false;
}

function boundedChanges(snapshot: Projection): Map<string, Map<string, Change>> | null {
  const { session, sessions, workspace_path: workspace, messages } = snapshot;
  if (!session || session.parent_id !== null || !validAccessWorkspace(workspace) ||
      !UUID.test(session.id) || sessions.filter((row) => row.id === session.id).length !== 1 ||
      !sessions.some((row) => row.id === session.id && row.created_at === session.created_at && row.parent_id === null)) return null;
  const ids = new Set<string>();
  const byResult = new Map<string, Map<string, Change>>();
  const utf8 = new TextEncoder();
  let bytes = 0;
  let count = 0;
  for (const [i, result] of messages.entries()) {
    if (result.session_id !== session.id || ids.has(result.id)) return null;
    ids.add(result.id);
    const entries = result.tool_changes;
    if (entries === undefined) continue;
    if (!Array.isArray(entries) || (count += entries.length) > MAX_COUNT) return null;
    if (!entries.length) continue;
    const assistant = messages[i - 1];
    if (!assistant || !UUID.test(result.id) || !UUID.test(assistant.id)) return null;
    const approved = new Map<string, Change>();
    const seen = new Set<string>();
    for (const change of entries) {
      if (!change || typeof change.call_id !== 'string' || change.call_id.length > 256 || !change.call_id.trim() ||
          /\p{Cc}/u.test(change.call_id) || utf8.encode(change.call_id).length > 256 ||
          typeof change.diff !== 'string' || change.diff.length > MAX_BYTES || change.diff.includes('\0')) return null;
      const length = utf8.encode(change.diff).length;
      bytes += length;
      if (bytes > MAX_BYTES * 8 || length > MAX_BYTES || seen.has(change.call_id)) return null;
      seen.add(change.call_id);
      let lines = 0;
      for (let at = change.diff.indexOf('\n'); at >= 0; at = change.diff.indexOf('\n', at + 1)) {
        if (++lines > 20_000) return null;
      }
      if (matchesPair(assistant, result, change) && completeSavedChange(change.diff, workspace, change.name)) {
        approved.set(change.call_id, change);
      }
    }
    byResult.set(result.id, approved);
  }
  return byResult;
}

/** Apply to newly built rows only, before a live view can be merged into
 * the snapshot. Keep policy omissions distinct from legacy snapshots. */
export function restoreToolChanges(snapshot: Projection, turns: readonly TurnView[]) {
  const checked = new Set<string>();
  for (const message of snapshot.messages) if (message.tool_changes !== undefined) checked.add(message.id);
  if (!checked.size) return;
  const changes = boundedChanges(snapshot);
  const settled = new Set<string>();
  for (const turn of turns) {
    for (const tool of turn.tools) {
      if (!tool.resultId || !checked.has(tool.resultId) || !NATIVE.has(tool.name)) continue;
      tool.changeChecked = true;
      if (tool.messageId) settled.add(toolKey(tool.messageId, tool.callId));
      const change = changes?.get(tool.resultId)?.get(tool.callId);
      tool.diff = change && change.message_id === tool.messageId && change.name === tool.name &&
        !tool.truncated && !tool.isError && tool.status === 'completed' ? change.diff : null;
    }
  }
  // A delayed event can arrive while a later request is already streaming.
  // Its settled call belongs to an older turn, never the new one.
  return settled.size ? settled : undefined;
}
