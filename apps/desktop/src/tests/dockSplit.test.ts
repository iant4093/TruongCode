import { expect, it } from 'vitest';
import { moveDivider, splitSpace, stepDivider, topPixels } from '../lib/dockSplit';
import {
  CLOSED_WORKSPACE_DOCK, closeWorkspaceDock, closeWorkspaceDockTab, closeWorkspaceDockTabs, dockTabOpen,
  inspectorVisible, openWorkspaceDockTab, recordChatDock, restoreChatDock, revealInspector, setInspectorSplit,
  keepBelowReview, setWorkspaceDockExpanded, sourceBelowReview, toggleWorkspaceDock,
} from '../lib/workspaceDock';

const files = openWorkspaceDockTab(CLOSED_WORKSPACE_DOCK, 'files');
const split = setInspectorSplit(files, true);
const review = openWorkspaceDockTab(split, 'review');

it('retains one read-only source only below an unexpanded Review and never in preferences', () => {
  const primary = setInspectorSplit(review, false);
  const pair = keepBelowReview(primary);
  expect(sourceBelowReview(pair)).toBe(true);
  expect(inspectorVisible(pair)).toBe(false);
  expect(setInspectorSplit(pair, true)).toBe(pair);
  expect(closeWorkspaceDockTab(pair, 'inspector')).toBe(pair);
  expect(closeWorkspaceDockTab(pair, 'files')).toEqual(primary);
  expect(closeWorkspaceDockTabs(pair, ['files', 'inspector'])).toEqual(primary);
  expect(closeWorkspaceDockTab(pair, 'review')).toEqual(closeWorkspaceDock(primary));
  for (const state of [review, files, split, openWorkspaceDockTab(pair, 'browser'), revealInspector(pair),
    setWorkspaceDockExpanded(pair, true), closeWorkspaceDock(pair)]) {
    expect(sourceBelowReview(state)).toBe(false);
    expect(keepBelowReview(state)).toBe(state);
  }
  const owner = { workspace: '/example', session: 'chat' };
  expect(restoreChatDock(recordChatDock([], owner, pair), owner)).toEqual(primary);
  expect(splitSpace(1101, 511, true)).toBeNull();
  const size = splitSpace(1101, 512, true)!;
  expect(size).toEqual({ min: 224, max: 272, available: 482 });
  expect(stepDivider(size, 250, 'End', false)).toBe(size.available - 210);
});

it('supports one transient lower Inspector with either primary and no duplicate Inspector tab', () => {
  expect(inspectorVisible(split)).toBe(true);
  expect(dockTabOpen(split, 'files')).toBe(true);
  expect(dockTabOpen(split, 'inspector')).toBe(false);
  expect(revealInspector(split)).toBe(split);
  expect(revealInspector(review)).toBe(review);
  expect(openWorkspaceDockTab(review, 'files')).toEqual(split);
  expect(setInspectorSplit(split, true)).toBe(split);
  expect(closeWorkspaceDockTab(split, 'inspector')).toEqual(files);
  expect(closeWorkspaceDockTabs(split, ['inspector'])).toEqual(files);
  expect(closeWorkspaceDockTabs(split, ['review'])).toBe(split);
  const solo = openWorkspaceDockTab(review, 'inspector');
  expect(solo).toEqual({ open: true, tab: 'inspector', expanded: false });
  expect(setInspectorSplit(solo, true)).toBe(solo);
  expect(inspectorVisible(solo)).toBe(true);
});

it('never carries an Inspector into Browser, expanded Review, a reopened dock or chat preferences', () => {
  const browser = openWorkspaceDockTab(split, 'browser');
  const expanded = setWorkspaceDockExpanded(review, true);
  const shut = closeWorkspaceDock(split);
  for (const state of [browser, expanded, shut, CLOSED_WORKSPACE_DOCK]) {
    expect(state.split).toBeUndefined();
    expect(inspectorVisible(state)).toBe(false);
    expect(setInspectorSplit(state, true)).toBe(state);
    expect(inspectorVisible({ ...state, split: true })).toBe(false);
  }
  expect(toggleWorkspaceDock(shut)).toEqual(files);
  expect(inspectorVisible(setWorkspaceDockExpanded(expanded, false))).toBe(false);
  expect(closeWorkspaceDockTabs(split, ['files', 'inspector'])).toEqual(shut);
  const owner = { workspace: '/example', session: 'chat' };
  const saved = recordChatDock([], owner, split);
  expect(saved).toEqual([{ ...owner, tab: 'files', open: true }]);
  expect(restoreChatDock(saved, owner)).toEqual(files);
});

it('requires real room and clamps logical height independently of pointer scale', () => {
  expect(splitSpace(1100, 800)).toBeNull();
  expect(splitSpace(1101, 453)).toBeNull();
  expect(splitSpace(Infinity, 800)).toBeNull();
  expect(splitSpace(1400, NaN)).toBeNull();
  const space = splitSpace(1101, 454)!;
  expect(space).toEqual({ min: 224, max: 272, available: 424 });
  expect(topPixels(space, -1)).toBe(224);
  expect(topPixels(space, 999)).toBe(272);
  expect(moveDivider(space, 238, 100, 124, 1.2)).toBe(258);
  expect(moveDivider(space, 238, 100, 124, 0)).toBe(238);
  expect(moveDivider(space, 238, 100, 71, 0.9)).toBe(space.min);
  expect(stepDivider(space, 238, 'ArrowDown', false)).toBe(262);
  expect(stepDivider(space, 238, 'ArrowUp', true)).toBe(space.min);
  expect(stepDivider(space, 238, 'End', false)).toBe(space.max);
  expect(stepDivider(space, 238, 'Home', false)).toBe(space.min);
  expect(stepDivider(space, 238, 'Enter', false)).toBe(topPixels(space, NaN));
  expect(stepDivider(space, 238, 'ArrowLeft', false)).toBeNull();
});
