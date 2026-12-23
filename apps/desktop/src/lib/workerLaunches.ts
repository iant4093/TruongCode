import { watchVisibility, windowVisible } from './visibility';
import { useEffect, useMemo, useState } from 'react';
import { sessionWorkerLaunches, type WorkerActivityTarget } from '../contract';
import { toolKey, type ToolStepView, type TurnView } from './ledger';
import { activeSteer } from './steering';
import type { WorkbenchState } from './workbench';
import type { WorkerOwner } from './workerActivity';

type Candidate = { turn: TurnView; tool: ToolStepView };
interface Watch {
  target: WorkerActivityTarget;
  turnId: string;
  eligible: Set<string>;
}

function launchKey(message: unknown, call: unknown) {
  if (typeof message !== 'string' || message === '00000000-0000-0000-0000-000000000000' ||
      !/^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/.test(message) ||
      typeof call !== 'string' || call.length > 256 || !/\P{White_Space}/u.test(call) ||
      /[\p{Cc}\ud800-\udfff]/u.test(call) ||
      new TextEncoder().encode(call).length > 256) return;
  return toolKey(message, call);
}

/** A titled research task can start without an explicit background flag.
 * Only the native host knows the custom role's capabilities and whether
 * the request started a worker or steered one already running. */
function possibleLaunch(args: unknown) {
  if (!args || typeof args !== 'object' || Array.isArray(args)) return false;
  const fields = args as Record<string, unknown>;
  if (Object.hasOwn(fields, 'background')) {
    return fields.background === true && (!('action' in fields) || fields.action === 'run');
  }
  return ['agent', 'description', 'prompt'].every((field) => Object.hasOwn(fields, field) &&
    typeof fields[field] === 'string' && fields[field].trim()) &&
    fields.agent !== 'general' &&
    Object.keys(fields).every((field) => ['agent', 'description', 'prompt', 'model', 'sessionID', 'session_id'].includes(field));
}

/** Include the preceding requests of this same steered turn. A successful
 * launch is a reason to ask the host, never evidence that a child is live. */
export function launchCandidates(turns: readonly TurnView[], stream: string | null) {
  if (!stream) return;
  let end = turns.length - 1;
  while (end >= 0 && turns[end].id !== stream) end--;
  if (end < 0 || turns[end].status !== 'streaming') return;
  let start = end;
  while (start > 0 && turns[start].request?.steered) start--;
  const candidates = new Map<string, Candidate>();
  for (let i = start; i <= end; i++) {
    const turn = turns[i];
    for (const tool of turn.tools) {
      if (tool.name !== 'subagent' || tool.status !== 'completed' || tool.isError || tool.truncated) continue;
      if (!possibleLaunch(tool.arguments)) continue;
      const key = launchKey(tool.messageId, tool.callId);
      if (key) candidates.set(key, { turn, tool });
    }
  }
  if (!candidates.size) return;
  // Reject ambiguous identities even if only one row looks like a launch.
  const seen = new Set<string>();
  for (let i = start; i <= end; i++) {
    for (const tool of turns[i].tools) {
      const key = toolKey(tool.messageId, tool.callId);
      if (!candidates.has(key)) continue;
      if (seen.has(key)) candidates.delete(key);
      else seen.add(key);
    }
  }
  if (candidates.size) return candidates;
}

export function checkedLaunches(rows: unknown): string[] | undefined {
  if (!Array.isArray(rows) || rows.length > 4) return;
  const found = new Set<string>();
  for (const row of rows) {
    if (!row || typeof row !== 'object' || Array.isArray(row) || Object.keys(row).length !== 2 ||
        !Object.hasOwn(row, 'message_id') || !Object.hasOwn(row, 'call_id')) return;
    const key = launchKey(row.message_id, row.call_id);
    if (!key || found.has(key)) return;
    found.add(key);
  }
  return [...found].sort();
}

/** Read only while displaying a proven live launch. Stop on idle, unknown
 * host, stale owner or timeout. Never touch the separate Stop review. */
function observe(watch: Watch, publish: (active: string[]) => void) {
  let sequence = 0;
  let timer: number | undefined;
  let paused = true;
  function invalidate() {
    window.clearTimeout(timer);
    sequence++;
  }
  function stop() {
    invalidate();
    unwatch();
    window.removeEventListener('pagehide', pause);
    window.removeEventListener('pageshow', resume);
  }
  function clear() {
    stop();
    publish([]);
  }
  async function read() {
    if (!windowVisible()) return pause();
    const request = ++sequence;
    timer = window.setTimeout(clear, 5000);
    let rows: string[] | undefined;
    try {
      rows = checkedLaunches(await sessionWorkerLaunches(watch.target, watch.turnId));
    } catch {
      // An older or busy host cannot prove a running worker.
    }
    if (request !== sequence) return;
    window.clearTimeout(timer);
    if (!windowVisible()) return pause();
    const active = rows?.filter((key) => watch.eligible.has(key));
    if (!active?.length) return clear();
    publish(active);
    timer = window.setTimeout(read, 1200);
  }
  function pause() {
    paused = true;
    invalidate();
    publish([]);
  }
  function resume() {
    if (!paused || !windowVisible()) return;
    paused = false;
    void read();
  }
  function visibility() {
    if (!windowVisible()) pause();
    else resume();
  }
  const unwatch = watchVisibility(visibility);
  window.addEventListener('pagehide', pause);
  window.addEventListener('pageshow', resume);
  // Give an immediately replaced owner (including Strict Mode's first
  // effect) a chance to retire before making a native request.
  queueMicrotask(() => { if (!sequence) resume(); });
  return stop;
}

export function useWorkerLaunches(board: WorkbenchState, owner: WorkerOwner | null) {
  const candidates = useMemo(() => launchCandidates(board.turns, owner?.stream ?? null),
    [board.turns, owner?.stream]);
  const turnId = candidates && activeSteer(board)?.turn.turn_id;
  // Rebuilding a transcript or receiving a text delta can replace every
  // object. Retain a watch only for the exact owner and launch identities.
  const identity = owner && turnId && candidates && JSON.stringify([owner, turnId, ...candidates.keys()]);
  const watch = useMemo<Watch | undefined>(() => owner && turnId && candidates
    ? { target: owner.target, turnId, eligible: new Set(candidates.keys()) } : undefined, [identity]);
  const [live, setLive] = useState<{ watch: Watch; keys: string[] } | null>(null);
  useEffect(() => {
    setLive(null);
    if (!watch) return;
    return observe(watch, (keys) => setLive((prior) => {
      if (!keys.length) return null;
      if (prior?.watch === watch && prior.keys.length === keys.length &&
          keys.every((key, i) => prior.keys[i] === key)) return prior;
      return { watch, keys };
    }));
  }, [watch]);

  return useMemo(() => {
    if (!candidates || !live || live.watch !== watch) return;
    const groups = new Map<TurnView, Set<ToolStepView>>();
    for (const key of live.keys) {
      const item = candidates.get(key);
      if (!item) continue;
      const group = groups.get(item.turn) ?? new Set();
      group.add(item.tool);
      groups.set(item.turn, group);
    }
    return { groups, count: live.keys.length };
  }, [live, watch, candidates]);
}
