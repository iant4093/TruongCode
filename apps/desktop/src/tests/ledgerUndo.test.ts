import { expect, it } from 'vitest';
import { buildTurnsFromMessages, savedQuoteTime, savedTurnRequest } from '../lib/ledger';
import { SESSION_ID, SESSION_ID_2, assistantMessage, textPart, userMessage } from './fixtures';

it('keeps a saved request boundary when a merged or invalid assistant source disallows quotations', () => {
  for (const answer of [
    assistantMessage('answer', [textPart('one'), textPart('two')]),
    assistantMessage('answer', [textPart('one')], Number.NaN),
  ]) {
    const [turn] = buildTurnsFromMessages([
      userMessage('saved', 'question'), answer,
      assistantMessage('later', [textPart('A separate reply')]),
    ]);
    expect(savedTurnRequest(turn, SESSION_ID)).toBe(turn.request);
    expect(savedQuoteTime(turn, SESSION_ID, 'assistant')).toBeNull();
    expect(savedQuoteTime(turn, SESSION_ID, 'user')).toBeNull();
  }
});

it('does not transfer a saved boundary to a cloned, retyped, or foreign user row', () => {
  const [turn] = buildTurnsFromMessages([userMessage('saved', 'question')]);
  const row = turn.request!;
  expect(savedTurnRequest(turn, SESSION_ID)).toBe(row);
  expect(savedQuoteTime(turn, SESSION_ID, 'user')).toBe(row.createdAt);
  expect(savedTurnRequest(turn, SESSION_ID_2)).toBeNull();
  expect(savedTurnRequest({ ...turn, request: { ...row } }, SESSION_ID)).toBeNull();
  expect(savedTurnRequest({ ...turn, blocks: [...turn.blocks] }, SESSION_ID)).toBeNull();
  row.report = { label: 'Worker report' };
  expect(savedTurnRequest(turn, SESSION_ID)).toBeNull();
  delete row.report;
  row.createdAt = 123;
  expect(savedTurnRequest(turn, SESSION_ID)).toBeNull();
});
