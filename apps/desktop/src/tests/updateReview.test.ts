// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { saveDrafts } from '../lib/drafts';
import { QueueEdits } from '../lib/queueEdits';
import { initialUpdateState, updateReducer } from '../lib/update';
import { currentUpdateWork, liveTerminalPanes, reviewUpdateWork } from '../lib/updateReview';
import { WorkspaceDraftQueues } from '../lib/workspaceDrafts';

const editing = () => ({
  board: { activeSessionId: 'shown', workspacePath: '/one', busy: false,
    runningSessionId: null, runningSessionIds: [] as string[] },
  draft: '', historyDraft: '', pendingAttachments: [], quotes: [], rejected: [], sourceComments: [],
  attachmentRead: null, sendingTurnId: null,
});
const pending = (): Parameters<typeof reviewUpdateWork>[1] => ({
  drafts: {}, book: { entries: [] }, projects: new WorkspaceDraftQueues(), queues: {},
  edits: new QueueEdits(), recoveries: [], terminals: [], storageFailed: false,
});

afterEach(() => { document.body.replaceChildren(); localStorage.clear(); });

it('reviews transient inputs and recovery without putting prompt, path or terminal data in the offer', () => {
  const state = { ...editing(), draft: 'Private body', pendingAttachments: [{ data: 'Private payload' }],
    quotes: ['Private quote', 'Private comment'], rejected: ['Private request'],
    sourceComments: [{ session: null }, { session: 'shown' }],
    attachmentRead: Symbol('Private path'), sendingTurnId: 'Private id' };
  const inputs = { ...pending(), recoveries: ['Private steer'] };
  const review = reviewUpdateWork(state, inputs);
  expect(review.items).toEqual(['1 draft to review', '1 unsent attachment', '2 unsent quotes',
    '1 draft file comment', '2 messages awaiting recovery', 'An attachment is loading', 'A message is being sent']);
  const offer = { ...initialUpdateState(), phase: 'available' as const,
    feed: { available: true, version: '9.9.8', notes: null } };
  const shown = updateReducer(offer, { type: 'install-requested', review });
  expect(shown.review).toBe(review);
  expect(JSON.stringify(shown)).not.toMatch(/Private|shown|\/one/);
  expect(updateReducer(shown, { type: 'install-cancelled' })).toEqual(offer);
  const changed = updateReducer(shown, { type: 'install-cancelled', changed: true });
  expect(changed).toEqual({ ...offer, reviewChanged: true });
  expect(updateReducer(changed, { type: 'install-requested', review })).toEqual(shown);
  expect(updateReducer(shown, { type: 'install-started' }).review).toBeUndefined();
});

it('checks both quote and file counts without keeping any draft details on the update prompt', () => {
  const inputs = pending();
  const parked = { files: [{}], quotes: { cards: [{ text: 'private note', comment: 'private comment' }, {}] } };
  const context = { ...editing(), parkedAttachments: [parked], quotes: [{}] };
  const offered = reviewUpdateWork(context, inputs);
  expect(offered.items).toEqual(['1 unsent attachment', '3 unsent quotes']);
  expect(JSON.stringify(offered)).not.toContain('private');
  expect(currentUpdateWork(offered, context, inputs)).toBe(true);
  const fresh = { ...context, parkedAttachments: [{ files: parked.files }] };
  expect(currentUpdateWork(offered, fresh, inputs)).toBe(false);
  expect(reviewUpdateWork(fresh, inputs).items).toEqual(['1 unsent attachment', '1 unsent quote']);
});

it('counts parked attachments once, cancels stale offers and checks the refreshed count before restart', () => {
  const inputs = pending();
  const parked = { session: 'private session', files: [{ name: '猫.png' }, { data: 'sensitive data' }] };
  const state = { ...editing(), parkedAttachments: [parked], pendingAttachments: [{}] };
  const review = reviewUpdateWork(state, inputs);
  expect(review.items).toEqual(['3 unsent attachments']);
  expect(currentUpdateWork(review, state, inputs)).toBe(true);
  expect(JSON.stringify(review)).not.toMatch(/private|sensitive|猫/);
  const offer = { ...initialUpdateState(), phase: 'available' as const,
    feed: { available: true, version: '9.9.8', notes: null } };
  const shown = updateReducer(offer, { type: 'install-requested', review });
  expect(currentUpdateWork(review, { ...state, parkedAttachments: [{ ...parked }] }, inputs)).toBe(false);
  const returned = { ...editing(), parkedAttachments: [], pendingAttachments: parked.files };
  expect(currentUpdateWork(review, returned, inputs)).toBe(false);
  const stale = updateReducer(shown, { type: 'install-cancelled', changed: true });
  expect(stale.reviewChanged).toBe(true);
  const fresh = reviewUpdateWork(returned, inputs);
  const renewed = updateReducer(stale, { type: 'install-requested', review: fresh });
  expect(renewed.review?.items).toEqual(['2 unsent attachments']);
  expect(currentUpdateWork(fresh, returned, inputs)).toBe(true);
  expect(updateReducer(renewed, { type: 'install-started' }).review).toBeUndefined();
});

it('skips safely saved inactive text but detects storage loss and the parked history draft', () => {
  const state = editing();
  const inputs = pending();
  inputs.drafts = { 'session:other': 'Previously saved', 'session:shown': 'Current', new: 'New' };
  expect(saveDrafts(inputs.drafts)).toBe(true);
  const clean = reviewUpdateWork(state, inputs);
  expect(clean.items).toEqual([]);
  expect(currentUpdateWork(clean, state, inputs)).toBe(true);
  localStorage.clear();
  expect(currentUpdateWork(clean, state, inputs)).toBe(false);
  expect(reviewUpdateWork(state, inputs).items).toEqual(['1 draft to review']);
  state.historyDraft = 'Restorable until restart';
  inputs.storageFailed = true;
  inputs.book.entries.push({ workspace: '/elsewhere', text: 'Parked' });
  expect(reviewUpdateWork(state, inputs).items).toEqual(['Project drafts may be unsaved', '2 drafts to review']);
});

it('counts active, projected and parked queues once, including edits on their live rows', () => {
  const projects = new WorkspaceDraftQueues();
  const edits = new QueueEdits();
  const item = { id: 'pending', text: 'Unsaved', createdAt: 1 };
  const visible = [{ ...item }];
  const hidden = [{ ...item }];
  edits.start(hidden[0]!, { kind: 'draft', workspace: '/two' });
  const one = projects.patch({ entries: [] }, '/one', { queue: visible });
  const book = projects.patch(one, '/two', { queue: hidden });
  const inputs = { ...pending(), book, projects, edits, queues: { new: visible, 'session:x': [item] } };
  const review = reviewUpdateWork(editing(), inputs);
  expect(review.items).toEqual(['3 queued messages', '1 open queue edit']);
  expect(currentUpdateWork(review, editing(), inputs)).toBe(true);
  expect(currentUpdateWork(review, editing(), { ...inputs, queues: { ...inputs.queues } })).toBe(false);
  expect(currentUpdateWork(review, editing(), { ...inputs, recoveries: [] })).toBe(false);
});

it('combines hidden and optimistic active turns without double-counting', () => {
  const state = editing();
  state.board.runningSessionIds = ['hidden'];
  expect(reviewUpdateWork(state, pending()).items).toEqual(['1 active turn']);
  state.board.busy = true;
  expect(reviewUpdateWork(state, pending()).items).toEqual(['2 active turns']);
  state.board.runningSessionIds.push('shown');
  expect(reviewUpdateWork(state, pending()).items).toEqual(['2 active turns']);
});

it('checks exact hidden and starting terminals while ignoring completed or unrelated panes', () => {
  const root = document.createElement('section');
  const panel = document.createElement('section');
  panel.className = 'terminal-panel is-hidden';
  root.className = 'terminal-panes';
  panel.append(root);
  document.body.append(panel);
  for (const status of ['running', 'starting', 'error', 'exited']) {
    const pane = document.createElement('div');
    pane.dataset.terminalKey = status;
    pane.dataset.status = status;
    root.append(pane);
  }
  // The tab strip mirrors every pane's key and status.
  const strip = root.cloneNode(true) as HTMLElement;
  strip.className = 'terminal-tabs';
  panel.prepend(strip);
  document.body.append(root.firstElementChild!.cloneNode());
  const inputs = { ...pending(), terminals: liveTerminalPanes() };
  const review = reviewUpdateWork(editing(), inputs);
  expect(review.items).toEqual(['2 live terminals']);
  expect(currentUpdateWork(review, editing(), { ...inputs, terminals: liveTerminalPanes() })).toBe(true);
  const pane = root.firstElementChild!;
  pane.replaceWith(pane.cloneNode());
  expect(currentUpdateWork(review, editing(), { ...inputs, terminals: liveTerminalPanes() })).toBe(false);
});

it('counts parked review comments without revealing them, rejects a replacement or discarded entry', () => {
  const state = editing();
  const first = { path: 'Private path', body: 'Confidential words' };
  const input = { ...pending(), reviewDrafts: [first] };
  const review = reviewUpdateWork(state, input);
  expect(review.items).toEqual(['1 unfinished review comment']);
  expect(JSON.stringify(review)).not.toMatch(/Private|Confidential/);
  expect(currentUpdateWork(review, state, input)).toBe(true);
  expect(currentUpdateWork(review, state, { ...input, reviewDrafts: [{ ...first }] })).toBe(false);
  expect(currentUpdateWork(review, state, { ...input, reviewDrafts: [] })).toBe(false);
});

it('includes inactive trays without exposing details and rechecks replacements with identical counts', () => {
  const row = { files: ['Private file'], quotes: { cards: ['Private quote'] } };
  const inputs = pending();
  const state = { ...editing(), parkedAttachments: [row], inactiveAttachments: [row, row] };
  const review = reviewUpdateWork(state, inputs);
  expect(review.items).toEqual(['3 unsent attachments', '3 unsent quotes']);
  expect(JSON.stringify(review)).not.toContain('Private');
  expect(currentUpdateWork(review, state, inputs)).toBe(true);
  expect(currentUpdateWork(review, { ...state, inactiveAttachments: [row, row] }, inputs)).toBe(false);
});
