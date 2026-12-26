import { useLayoutEffect, useRef, useState } from 'react';
import type { ReasoningBlock, ToolStepView, TurnView } from './ledger';
import { processFailed } from './toolOutcome';
import { attachmentDigest } from './recordings';
import { validAccessWorkspace } from './workspaceAccess';
import { normalizeSessionId } from './sessionMentions';
import { toolDetailKey, type DetailKey, type Placement, type TimelineDetail } from './timelineDetail';
import {
  locateTurn, sameTranscriptOwner, transcriptKey, transcriptOwner, type TranscriptBoard, type TranscriptOwner,
} from './transcriptPlace';

type Item = { turn: TurnView; placement: Placement } & (
  | { kind: 'reasoning'; block: ReasoningBlock }
  | { kind: 'tools'; rows: readonly ToolStepView[] }
);
type State = { open?: boolean; previews?: Readonly<Record<string, boolean>> };
type Display = () => { board: TranscriptBoard; preferences: TimelineDetail } | null;
export interface DisclosureControls {
  restore(item: Item): Promise<State | null> | null;
  change(item: Item, state: State): void;
}
const MAX_ENTRY_BYTES = 128 * 1024;
const MAX_TOTAL_BYTES = 1024 * 1024;

interface Choice {
  owner: TranscriptOwner;
  family: string;
  turnId: string;
  started: number;
  categories: DetailKey[];
  placement: Placement;
  proof: Promise<string | null>;
  bytes: number;
  state: State;
}

function uuid(id?: string | null): id is string {
  return !!id && id !== '00000000-0000-0000-0000-000000000000' && normalizeSessionId(id) === id;
}

// A child with the same id and timestamp can be moved under a different
// parent. Check the complete chain, including each parent's generation.
export function timelineFamily(board: TranscriptBoard) {
  const chat = board.activeSession;
  if (!chat || !board.sessions || !validAccessWorkspace(board.workspacePath)) return null;
  const parents = new Map<string, number>();
  let id: string | null = chat.id;
  while (id) {
    if (!uuid(id) || parents.has(id) || parents.size >= 32) return null;
    const matches = board.sessions.filter(row => normalizeSessionId(row.id) === id);
    const row = matches[0];
    if (matches.length !== 1 || !row || row.id !== id || !Number.isSafeInteger(row.created_at) ||
        row.created_at <= 0 || (id === chat.id && (row.created_at !== chat.created_at ||
        row.parent_id !== chat.parent_id))) return null;
    parents.set(id, row.created_at);
    id = row.parent_id;
  }
  return id === null ? JSON.stringify([...parents]) : null;
}

function displayed(board: TranscriptBoard, turn: TurnView) {
  const match = locateTurn(board.turns, turn.id);
  return !!match && uuid(turn.id.slice(5)) && turn.status === 'completed' && board.turns[match.index] === turn;
}

function key(owner: TranscriptOwner, item: Item) {
  const seq = item.kind === 'tools' ? item.rows[0]?.seq : item.block.seq;
  return JSON.stringify([owner.key, item.turn.id, item.kind, seq]);
}

// Encode only selected, settled rows. Never keep tool input, provider call
// IDs, output, reasoning text or a reference to an old transcript in the map.
function proof({ turn, ...item }: Item, settings: TimelineDetail) {
  if (item.placement === 'hidden') return null;
  let body: string;
  let categories: DetailKey[];
  if (item.kind === 'reasoning') {
    const { block } = item;
    if (!uuid(block.messageId) || !block.text || block.text.length > MAX_ENTRY_BYTES ||
        !turn.blocks.includes(block) || turn.blocks.filter(row => row.seq === block.seq).length !== 1) return null;
    categories = ['timelineReasoning'];
    body = JSON.stringify([block.messageId, block.seq, block.text]);
  } else {
    if (!item.rows.length || item.rows.length > 32) return null;
    const fields = [];
    let size = 0;
    for (const tool of item.rows) {
      if (!uuid(tool.messageId) || !uuid(tool.resultId) || !tool.callId.trim() || tool.callId.length > 256 ||
          (tool.status !== 'completed' && !processFailed(tool)) || tool.isError ||
          tool.images.length || tool.truncated || tool.progress ||
          !turn.tools.includes(tool) || turn.tools.filter(row => row.callId === tool.callId || row.seq === tool.seq).length !== 1) return null;
      size += tool.argumentsText.length + tool.output.length + (tool.diff?.length ?? 0) + tool.name.length;
      if (size > MAX_ENTRY_BYTES) return null;
      fields.push([tool.seq, tool.messageId, tool.callId, tool.resultId, tool.name, tool.argumentsText,
        tool.output, tool.diff, tool.exitCode]);
    }
    body = JSON.stringify(fields);
    categories = [...new Set(item.rows.map(toolDetailKey))];
  }
  if (categories.some(category => settings[category] !== item.placement)) return null;
  const bytes = new TextEncoder().encode(body).length;
  return bytes <= MAX_ENTRY_BYTES ? { categories, bytes, proof: attachmentDigest(body) } : null;
}

/** Per-window manual overrides only. Do no digest work on ordinary turns
 * or unmarked rows, including while the assistant is streaming. */
export class TimelineDisclosures {
  private readonly choices = new Map<string, Choice>();

  forget(workspace: string, ids: Iterable<string>) {
    if (!this.choices.size) return;
    const keys = new Set(Array.from(ids, id => transcriptKey(workspace, id)));
    for (const [slot, choice] of this.choices) {
      if (keys.has(choice.owner.key)) this.choices.delete(slot);
    }
  }

  reconcile(board: TranscriptBoard, settings: TimelineDetail) {
    if (!this.choices.size) return;
    const current = transcriptOwner(board);
    let lineage: string | null | undefined;
    for (const [slot, choice] of this.choices) {
      if (choice.categories.some(category => settings[category] !== choice.placement)) {
        this.choices.delete(slot);
      } else if (current?.key === choice.owner.key) {
        if (lineage === undefined) lineage = timelineFamily(board);
        const match = locateTurn(board.turns, choice.turnId);
        if (!match || match.started !== choice.started || !sameTranscriptOwner(current, choice.owner) ||
            board.turns[match.index]?.status !== 'completed' || choice.family !== lineage) {
          this.choices.delete(slot);
        }
      }
    }
  }

  bind(current: Display): DisclosureControls {
    return {
      change: (item, state) => {
        const view = current();
        const owner = view && transcriptOwner(view.board);
        if (!view || !owner || !displayed(view.board, item.turn)) return;
        const slot = key(owner, item);
        this.choices.delete(slot);
        if (typeof WeakRef === 'undefined') return;
        const scope = timelineFamily(view.board);
        const check = scope && proof(item, view.preferences);
        if (!check) return;
        const previews = item.kind === 'tools' ? item.rows.flatMap(({ seq }) => {
          const value = state.previews?.[seq];
          return typeof value === 'boolean' ? [[seq, value]] : [];
        }) : [];
        this.remember(slot, {
          ...check, owner, family: scope, turnId: item.turn.id, started: item.turn.startedAt!,
          placement: item.placement, state: { open: state.open, previews: Object.fromEntries(previews) },
        });
      },
      restore: item => {
        if (!this.choices.size || typeof WeakRef === 'undefined') return null;
        const view = current();
        const owner = view && transcriptOwner(view.board);
        if (!view || !owner) return null;
        const slot = key(owner, item);
        const saved = this.choices.get(slot);
        if (!saved || !displayed(view.board, item.turn)) return null;
        const check = sameTranscriptOwner(saved.owner, owner) && item.turn.startedAt === saved.started &&
          item.placement === saved.placement && saved.family === timelineFamily(view.board) && proof(item, view.preferences);
        if (!check) {
          this.choices.delete(slot);
          return null;
        }
        return this.verify(slot, saved, check.proof, current, new WeakRef(item.turn));
      },
    };
  }

  private remember(slot: string, choice: Choice) {
    this.choices.set(slot, choice);
    let count = 0;
    let total = 0;
    for (const entry of this.choices.values()) {
      if (entry.owner.key === choice.owner.key) count++;
      total += entry.bytes;
    }
    for (const [key, entry] of this.choices) {
      const here = entry.owner.key === choice.owner.key;
      if (this.choices.size <= 64 && total <= MAX_TOTAL_BYTES && (!here || count <= 12)) continue;
      this.choices.delete(key);
      total -= entry.bytes;
      if (here) count--;
    }
  }

  private async verify(slot: string, saved: Choice, proof: Choice['proof'], current: Display, row: WeakRef<TurnView>) {
    const [before, after] = await Promise.all([saved.proof, proof]);
    if (this.choices.get(slot) !== saved) return null;
    const view = current();
    const turn = row.deref();
    if (!view || !turn || !sameTranscriptOwner(saved.owner, transcriptOwner(view.board)) ||
        saved.family !== timelineFamily(view.board) || !displayed(view.board, turn)) return null;
    if (!before || before !== after) {
      this.choices.delete(slot);
      return null;
    }
    return saved.state;
  }
}

export function useTimelineDisclosure(controls: DisclosureControls | undefined, item: Item | null, version: symbol) {
  const [local, setLocal] = useState<{ version: symbol; state: State; pending?: boolean }>();
  const applied = local?.version === version && !local.pending;
  const intent = useRef(0);
  useLayoutEffect(() => {
    if (!item || !controls || applied) return;
    const pending = controls.restore(item);
    if (!pending) return;
    // Don't flash a manually closed preview or reasoning block while a
    // saved choice is being verified against a new snapshot.
    setLocal({ version, state: { open: false }, pending: true });
    const expected = intent.current;
    let mounted = true;
    void pending.then(state => {
      if (mounted && expected === intent.current) setLocal({ version, state: state ?? {} });
    });
    return () => { mounted = false; };
  }, [controls, item, version, applied]);

  const state: State = local?.version === version ? local.state : {};
  function change(state: State) {
    intent.current++;
    setLocal({ version, state });
    if (item) controls?.change(item, state);
  }
  return [state, change] as const;
}
