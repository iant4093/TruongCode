// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { compactionRef, toggleCompaction, visibleCompaction } from '../lib/compactionDisclosure';
import { createTurn, type CompactionBlock } from '../lib/ledger';

const scroller = document.createElement('div');
scroller.getBoundingClientRect = () => new DOMRect(100, 100, 200, 200);
afterEach(() => {
  scroller.remove();
  scroller.scrollTop = 0;
  scroller.removeAttribute('data-dock-covered');
  scroller.replaceChildren();
});

function row(id: string, top: number, summary = 'Summary') {
  document.body.append(scroller);
  const card = document.createElement('article');
  card.dataset.turnId = id;
  card.innerHTML = '<details class="compaction-block"><summary class="compaction-summary-row"></summary></details>';
  scroller.append(card);
  const details = card.querySelector('details')!;
  const header = card.querySelector('summary')!;
  header.getBoundingClientRect = () => new DOMRect(100, top, 120, 32);
  const turn = createTurn(id, null, null);
  const block: CompactionBlock = { kind: 'compaction', seq: 1, id: 'compaction-1', summary };
  turn.blocks.push(block);
  const retire = compactionRef(turn, block)(details)!;
  return { details, turn, header, block, retire };
}

it('chooses the last registered intersecting header, never a body or lookalike', () => {
  const rows = [row('before', 68), row('one', 126), row('two', 290), row('below', 301), row('empty', 226, ' ')];
  const turns = rows.map(r => r.turn);
  const impostor = row('fake', 232);
  impostor.retire();
  const target = visibleCompaction(scroller, turns)!;
  expect(target.header).toBe(rows[2].header);
  expect(toggleCompaction(target, scroller, turns)).toBe(true);
  expect(rows.map(r => r.details.open)).toEqual([false, false, true, false, false]);
  expect(toggleCompaction(target, scroller, turns)).toBe(false);
  rows[2].header.hidden = true;
  expect(visibleCompaction(scroller, turns)?.header).toBe(rows[1].header);
  rows[1].header.getBoundingClientRect = () => new DOMRect(300, 126, 90, 25);
  expect(visibleCompaction(scroller, turns)).toBeUndefined();
});

it('refuses ambiguous turn and block ids, stale ownership and retired disclosures', () => {
  const item = row('a', 120);
  const { turn, block } = item;
  const target = visibleCompaction(scroller, [turn])!;
  expect(toggleCompaction(target, scroller, [{ ...turn }])).toBe(false);
  expect(toggleCompaction(target, scroller, [turn, turn])).toBe(false);
  expect(toggleCompaction(target, scroller, [turn, { ...turn }])).toBe(false);
  turn.blocks.push({ ...block });
  expect(toggleCompaction(target, scroller, [turn])).toBe(false);
  turn.blocks.pop();
  item.retire();
  expect(visibleCompaction(scroller, [turn])).toBeUndefined();
  const replacement = row('a', 120);
  expect(toggleCompaction(target, scroller, [replacement.turn])).toBe(false);
  expect(item.details.open || replacement.details.open).toBe(false);
});

it('rejects moved, clipped, covered or substituted targets at the point of action', () => {
  const { header, turn, details } = row('a', 120);
  const target = visibleCompaction(scroller, [turn])!;
  scroller.scrollTop = 2;
  expect(toggleCompaction(target, scroller, [turn])).toBe(false);
  scroller.scrollTop = 0;
  scroller.dataset.dockCovered = 'true';
  expect(toggleCompaction(target, scroller, [turn])).toBe(false);
  delete scroller.dataset.dockCovered;
  header.getBoundingClientRect = () => new DOMRect(100, 150, 120, 32);
  expect(toggleCompaction(target, scroller, [turn])).toBe(false);
  const next = row('b', 180);
  expect(toggleCompaction(target, scroller, [turn, next.turn])).toBe(false);
  expect(details.open || next.details.open).toBe(false);
});
