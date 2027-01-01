// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import markup from '../../remote-web/index.html?raw';
import script from '../../remote-web/app.js?raw';

const id = '11111111-1111-4111-8111-111111111111';
const other = '22222222-2222-4222-8222-222222222222';
const owner = { session_id: id, workspace: '/work/home', agent: 'critic', model: 'deep' };
const variants = ['default', 'minimal', 'high'].map((value) => ({ id: value, label: value }));
const initial = {
  workspace_path: owner.workspace,
  model_id: 'deep',
  base_model_id: 'standard',
  agent: owner.agent,
  mode: 'build',
  busy: false,
  session: { id, title: 'Notes', parent_id: null as string | null } as {
    id: string;
    title: string;
    parent_id: string | null;
  } | null,
  models: [
    { id: 'deep', provider: 'local' },
    { id: 'standard', provider: 'local' },
  ],
  reasoning_effort: 'high' as string | null,
  reasoning_variants: variants,
  messages: [],
  sessions: [],
};
type Snapshot = typeof initial & { picker?: unknown };
const picker = { owner: 'a'.repeat(64), catalog: 'b'.repeat(64) };
const nextPicker = { ...picker, owner: 'c'.repeat(64) };
let frame: HTMLIFrameElement;

afterEach(() => {
  frame.remove();
  localStorage.clear();
});

async function mount(changes: Partial<Snapshot> = {}) {
  frame = document.createElement('iframe');
  document.body.appendChild(frame);
  const browser = frame.contentWindow as Window & typeof globalThis;
  const doc = browser.document;
  doc.documentElement.innerHTML = markup;
  const button = (key: string) => doc.getElementById(key) as HTMLButtonElement;
  const posted: unknown[] = [];
  let snapshot = { ...initial, ...changes };
  let polls = 0;
  let staleResponse = false;
  let nextReply: unknown;
  const request = async (path: string, init: RequestInit) => {
    if (path === '/api/auth/status') return Response.json({ authenticated: true });
    if (path === '/api/health') return Response.json({ ok: true });
    if (path === '/api/state') polls++;
    else if (path === '/api/model') {
      const body = JSON.parse(String(init.body));
      posted.push(body);
      if (nextReply !== undefined) {
        const response = nextReply;
        nextReply = undefined;
        return Response.json({ snapshot: response, pendingPermissions: [] });
      }
      if (staleResponse)
        return Response.json({
          snapshot: { ...snapshot, session: { id: other, title: 'Unrelated' } },
        });
      if (Object.hasOwn(body, 'reasoningEffort'))
        snapshot = { ...snapshot, reasoning_effort: body.reasoningEffort };
      else if (body.fallback && snapshot.session) {
        const adopted = { ...snapshot.session, model_id: body.modelId };
        snapshot = { ...snapshot, session: adopted };
      } else
        snapshot = { ...snapshot, model_id: body.modelId, agent: 'build', reasoning_effort: null };
      if (snapshot.picker !== undefined) {
        snapshot = { ...snapshot, picker: body.picker?.owner === picker.owner ? nextPicker : picker };
      }
    } else throw new Error('Unexpected remote request');
    return Response.json({ snapshot, pendingPermissions: [] });
  };
  new Function('window', 'document', 'fetch', 'HTMLElement', script)(browser, doc, request, browser.HTMLElement);
  await vi.waitFor(() => expect(button('variantChip').hidden).toBe(false));
  await vi.waitFor(() => expect(polls).toBeGreaterThan(0));
  async function change(patch: Partial<Snapshot>) {
    const previous = polls;
    snapshot = { ...snapshot, ...patch };
    browser.dispatchEvent(new browser.Event('online'));
    await vi.waitFor(() => expect(polls).toBeGreaterThan(previous));
  }
  const row = (attribute: string, value: string) =>
    doc.querySelector<HTMLButtonElement>('button[data-' + attribute + '="' + value + '"]')!;
  return {
    posted,
    button,
    row,
    change,
    respondOnce: (response: unknown) => { nextReply = response; },
    stale: () => {
      staleResponse = true;
    },
  };
}

it('sends an explicit default from a custom primary and a scoped request on the next model pick', async () => {
  const { button, row, posted } = await mount();
  button('variantChip').click();
  row('effort-id', 'default').click();
  await vi.waitFor(() => expect(button('variantOverlay').hidden).toBe(true));
  expect(posted).toEqual([{ modelId: 'deep', reasoningEffort: null, target: owner }]);
  button('modelChip').click();
  row('model-id', 'standard').click();
  await vi.waitFor(() => expect(button('modelOverlay').hidden).toBe(true));
  expect(posted[1]).toEqual({ modelId: 'standard', target: owner });
});

it('binds a model pick to the unsent phone draft including the custom primary', async () => {
  const { button, row, posted } = await mount({ session: null });
  button('modelChip').click();
  row('model-id', 'deep').click();
  await vi.waitFor(() => expect(posted).toHaveLength(1));
  expect(posted[0]).toEqual({ modelId: 'deep', target: { ...owner, session_id: null } });
});

it('closes a stale sheet on a switch or busy turn, refuses detached taps and restores idle controls', async () => {
  const { button, row, posted, change } = await mount();
  button('modelChip').click();
  const old = row('model-id', 'standard');
  await change({ session: { id: other, title: 'Another', parent_id: null } });
  expect(button('modelOverlay').hidden).toBe(true);
  button('modelChip').click();
  old.click();
  expect(posted).toEqual([]);
  await change({ busy: true });
  expect(button('modelOverlay').hidden).toBe(true);
  expect(button('modelChip').disabled).toBe(true);
  expect(button('variantChip').disabled).toBe(true);
  await change({ busy: false });
  button('variantChip').click();
  await change({ agent: 'build' });
  expect(button('variantOverlay').hidden).toBe(true);
  expect(posted).toEqual([]);
  await change({ session: { id: other, title: 'Worker', parent_id: id } });
  expect(button('modelChip').disabled).toBe(true);
  expect(button('variantChip').disabled).toBe(true);
});

const loaded = {
  ...initial,
  session: { ...initial.session!, mode: 'build', created_at: 1234, model_id: 'standard' },
  models: initial.models.map((row) => ({ ...row, reasoning_variants: variants })),
};
const confirmedModel = { ...loaded, model_id: 'standard', agent: 'build', reasoning_effort: null };
const confirmedEffort = { ...loaded, reasoning_effort: 'minimal' };
const replaced = { ...loaded.session, created_at: loaded.session.created_at + 1 };
const redirect = (index: number) => loaded.models.map((row, i) => i === index ? { ...row, provider: 'other' } : row);

it.each([
  ['replaced chat', { session: replaced }],
  ['stale sidebar', { sessions: [replaced] }],
  ['non-numeric timestamp', { session: { ...loaded.session, created_at: '1234' } }],
  ['missing timestamp', { session: initial.session }],
  ['changed original provider', { models: redirect(0) }],
  ['invalid new effort', { reasoning_effort: 'withdrawn' }],
  ['changed provider', { models: redirect(1) }],
  ['duplicate id', { models: [...loaded.models, loaded.models[1]] }],
  ['wrong saved model', { session: { ...loaded.session, model_id: 'deep' } }],
  ['wrong base', { base_model_id: 'deep' }],
  ['changed mode', { mode: 'plan', session: { ...loaded.session, mode: 'plan' } }],
] as const)('refuses an unconfirmed model (%s) and re-enables the exact selection', async (_, patch) => {
  const { button, row, posted, respondOnce } = await mount(loaded);
  respondOnce({ ...confirmedModel, ...patch });
  const input = button('promptInput');
  input.value = 'Keep my prompt';
  button('modelChip').click();
  row('model-id', 'standard').click();
  await vi.waitFor(() => expect(button('modelError').hidden).toBe(false));
  expect(button('modelOverlay').hidden).toBe(false);
  expect(button('modelError').textContent).toContain('The chat or model changed.');
  expect(button('liveRegion').textContent).not.toContain('Model set to');
  expect(button('modelChipLabel').textContent).toMatch(/deep/i);
  expect(input.value).toBe('Keep my prompt');
  row('model-id', 'standard').click();
  await vi.waitFor(() => expect(button('modelOverlay').hidden).toBe(true));
  expect(button('modelChipLabel').textContent).toMatch(/standard/i);
  expect(posted).toEqual([{ modelId: 'standard', target: owner }, { modelId: 'standard', target: owner }]);
});

it.each([
  ['replaced chat', { session: replaced }],
  ['changed provider', { models: redirect(0) }],
  ['different effort', { reasoning_effort: 'high' }],
  ['missing effort', { reasoning_effort: undefined }],
  ['withdrawn effort', { reasoning_variants: [variants[0], variants[2]] }],
  ['mislabelled effort', { reasoning_variants: [variants[0], { ...variants[1], label: 'High' }, variants[2]] }],
  ['unlisted effort', { models: [{ ...loaded.models[0], reasoning_variants: [variants[0], variants[2]] }] }],
  ['duplicate effort', { reasoning_variants: [...variants, variants[1]] }],
  ['changed saved model', { session: { ...loaded.session, model_id: 'another' } }],
  ['changed base', { base_model_id: 'another' }],
] as const)('keeps the displayed effort on %s and confirms only the fresh reply', async (_, patch) => {
  const { button, row, posted, respondOnce } = await mount(loaded);
  respondOnce({ ...confirmedEffort, ...patch });
  button('variantChip').click();
  row('effort-id', 'minimal').click();
  await vi.waitFor(() => expect(button('variantError').hidden).toBe(false));
  expect(button('variantOverlay').hidden).toBe(false);
  expect(button('variantChipLabel').textContent).toBe('high');
  expect(button('liveRegion').textContent).not.toContain('Reasoning effort set to');
  row('effort-id', 'minimal').click();
  await vi.waitFor(() => expect(button('variantOverlay').hidden).toBe(true));
  expect(button('variantChipLabel').textContent).toBe('minimal');
  const action = { modelId: 'deep', reasoningEffort: 'minimal', target: owner };
  expect(posted).toEqual([action, action]);
});

it('invalidates held rows on a changed provider, generation or withdrawn option', async () => {
  const { button, row, posted, change } = await mount(loaded);
  button('modelChip').click();
  const model = row('model-id', 'standard');
  await change({ models: redirect(1) });
  expect(button('modelOverlay').hidden).toBe(true);
  button('modelChip').click();
  model.click();
  await change({ session: replaced });
  expect(button('modelOverlay').hidden).toBe(true);
  button('variantChip').click();
  const effort = row('effort-id', 'minimal');
  const options = [variants[0], variants[2]];
  await change({ reasoning_variants: options, models: loaded.models.map((m) => ({ ...m, reasoning_variants: options })) });
  expect(button('variantOverlay').hidden).toBe(true);
  button('variantChip').click();
  effort.click();
  expect(row('effort-id', 'minimal')).toBeNull();
  expect(posted).toEqual([]);
});

it('preserves legacy Plan replies and models from providers with ordinary property names', async () => {
  const models = initial.models.map((m) => ({ ...m, provider: 'constructor' }));
  const { button, row, posted } = await mount({ mode: 'plan', models });
  expect(button('modelChip').disabled).toBe(false);
  button('modelChip').click();
  row('model-id', 'standard').click();
  await vi.waitFor(() => expect(button('modelOverlay').hidden).toBe(true));
  expect(button('modelChipLabel').textContent).toMatch(/standard/i);
  expect(posted).toEqual([{ modelId: 'standard', target: owner }]);
});

it('leaves other choices available when a model id is ambiguous', async () => {
  const { button, row, posted } = await mount({ ...loaded, models: [...loaded.models, loaded.models[1]] });
  button('modelChip').click();
  expect(row('model-id', 'standard').disabled).toBe(true);
  expect(row('model-id', 'deep').disabled).toBe(false);
  row('model-id', 'standard').click();
  expect(posted).toEqual([]);
});

const published = {
  ...loaded.models[1], release: { name: 'Iris XL', family: 'petal', released: '2026-04-30' },
  context_window: 8192, max_input: 4096, max_output: 1024,
  input_cost_per_mtok: 1.5, output_cost_per_mtok: 6,
  supports_thinking: true, supports_caching: true, supports_tools: false,
};

it('shows native model limits, exact aliases and release names while preserving focused controls across polls', async () => {
  const models = [loaded.models[0], published];
  const { button, row, posted, change } = await mount({ models });
  button('modelChip').click();
  const search = button('modelSearch') as unknown as HTMLInputElement;
  await vi.waitFor(() => expect(search.ownerDocument.activeElement).toBe(search));
  search.value = 'petal  LOCAL';
  search.dispatchEvent(new Event('input', { bubbles: true }));
  const selected = row('model-id', 'standard');
  const details = () => selected.querySelector('.model-sub')!.textContent;
  expect(row('model-id', 'deep')).toBeNull();
  expect(selected.querySelector('.model-name')?.textContent).toBe('Iris XL');
  expect(selected.querySelector('.model-route')?.textContent).toBe('standard');
  expect(details()).toBe('8.2k context · 4.1k input · 1k output\n$1.5 in / $6 out per Mtok\nReasoning · Caching · No tools');
  selected.focus();
  const latest = {
    ...published, context_window: 200_000, max_input: 180_000, output_cost_per_mtok: 15, supports_tools: true,
    release: { ...published.release, name: 'Iris XL Preview' },
  };
  await change({ models: [models[0], latest] });
  expect(row('model-id', 'standard')).toBe(selected);
  expect(selected.ownerDocument.activeElement).toBe(selected);
  expect(search.value).toBe('petal  LOCAL');
  expect(selected.querySelector('.model-name')?.textContent).toBe('Iris XL Preview');
  expect(details()).toBe('200k context · 180k input · 1k output\n$1.5 in / $15 out per Mtok\nReasoning · Caching · Tools');
  expect(posted).toEqual([]);
  selected.click();
  await vi.waitFor(() => expect(button('modelOverlay').hidden).toBe(true));
  expect(button('modelChipLabel').textContent).toBe('Iris XL Preview');
  expect(button('modelChip').title).toContain('standard');
  expect(posted).toEqual([{ modelId: 'standard', target: owner }]);
});

it('refreshes an open variant description without resetting the focused effort', async () => {
  const { button, row, change, posted } = await mount();
  button('variantChip').click();
  const active = row('effort-id', 'high');
  await vi.waitFor(() => expect(active.ownerDocument.activeElement).toBe(active));
  const updated = { ...published, id: 'deep' };
  await change({ models: [updated, initial.models[1]] });
  expect(button('variantDesc').textContent).toContain('Iris XL');
  expect(button('modelChipLabel').textContent).toBe('Iris XL');
  expect(active.ownerDocument.activeElement).toBe(active);
  expect(posted).toEqual([]);
});

it('reads legacy camelCase limits and ignores partial or malformed release metadata', async () => {
  const legacy = {
    ...initial.models[1], contextWindow: 128_000, maxInput: 100_000, maxOutput: 8192,
    inputCostPerMtok: 0.00001, outputCostPerMtok: 0, supportsThinking: true, supportsCaching: true,
    release: { name: 'Invalid name', released: '2026-02-30' },
  };
  const { button, row, change } = await mount({ models: [initial.models[0], legacy] });
  button('modelChip').click();
  const entry = row('model-id', 'standard');
  expect(entry.querySelector('.model-name')?.textContent).toBe('Standard');
  expect(entry.querySelector('.model-sub')?.textContent)
    .toBe('128k context · 100k input · 8.2k output\n$0.00001 in / $0 out per Mtok\nReasoning · Caching');
  for (const release of [
    { name: 'Invalid name' }, { ...published.release, name: 'Extra\nname' },
    { ...published.release, family: 'Not valid' }, { ...published.release, name: '名'.repeat(43) },
  ]) {
    const next = { ...legacy, release };
    await change({ models: [initial.models[0], next] });
    expect(entry.querySelector('.model-name')?.textContent).toBe('Standard');
  }
});

it('never describes placeholders, incomplete rates or an OpenCode plan as free', async () => {
  const pricing = [
    { provider: 'opencode', input_cost_per_mtok: 0, output_cost_per_mtok: 0 },
    { provider: 'openrouter', input_cost_per_mtok: 0, output_cost_per_mtok: 0 },
    { provider: 'openrouter', input_cost_per_mtok: 0, output_cost_per_mtok: 0, pricing_unknown: true },
    { provider: 'proxy', inputCostPerMtok: 0, outputCostPerMtok: 0, pricingUnknown: true },
    { provider: 'proxy', inputCostPerMtok: 0, outputCostPerMtok: 0 },
    { provider: 'proxy', inputCostPerMtok: 0 },
    { provider: 'proxy', input_cost_per_mtok: null, output_cost_per_mtok: 0 },
    { provider: 'proxy', input_cost_per_mtok: -1, output_cost_per_mtok: 4 },
    { provider: 'proxy', input_cost_per_mtok: 1, output_cost_per_mtok: 4, pricing_unknown: true },
    { provider: 'proxy', inputCostPerMtok: 0, input_cost_per_mtok: 1, outputCostPerMtok: 0, pricingUnknown: false },
  ].map((value, i) => ({ ...value, id: 'model-' + i }));
  const { button, row } = await mount({ models: [...initial.models, ...pricing] });
  button('modelChip').click();
  const captions = pricing.map(({ id }) => row('model-id', id).querySelector('.model-sub')?.textContent);
  expect(captions).toEqual(['OpenCode key or plan', 'Free', ...Array(8).fill('Price unknown')]);
});

it('keeps the active draft if a reply describes a different chat', async () => {
  const { button, row, posted, stale } = await mount();
  const prompt = button('promptInput');
  prompt.value = 'Unsent on this phone';
  prompt.dispatchEvent(new Event('input', { bubbles: true }));
  stale();
  button('variantChip').click();
  row('effort-id', 'minimal').click();
  await vi.waitFor(() => expect(posted).toHaveLength(1));
  await vi.waitFor(() => expect(button('variantChip').disabled).toBe(false));
  expect(posted[0]).toEqual({ modelId: 'deep', reasoningEffort: 'minimal', target: owner });
  expect(prompt.value).toBe('Unsent on this phone');
});

it('echoes the last confirmed receipt without changing the chat target or saving the receipt', async () => {
  const { button, row, posted } = await mount({ ...loaded, picker });
  button('variantChip').click();
  row('effort-id', 'default').click();
  await vi.waitFor(() => expect(button('variantOverlay').hidden).toBe(true));
  button('modelChip').click();
  row('model-id', 'standard').click();
  await vi.waitFor(() => expect(button('modelOverlay').hidden).toBe(true));
  expect(posted).toEqual([
    { modelId: 'deep', reasoningEffort: null, target: owner, picker },
    { modelId: 'standard', target: owner, picker: nextPicker },
  ]);
  expect(JSON.stringify(localStorage)).not.toContain(picker.catalog);
  expect(button('modelChipLabel').textContent).toMatch(/standard/i);
});

it('closes an old sheet when only the private route or generation moves and keeps ordinary polls focused', async () => {
  const { button, row, change, posted } = await mount({ ...loaded, picker });
  button('modelChip').click();
  const selected = row('model-id', 'standard');
  const models = [loaded.models[0], { ...loaded.models[1], input_cost_per_mtok: 4 }];
  await vi.waitFor(() => expect(selected.ownerDocument.activeElement).toBe(button('modelSearch')));
  selected.focus();
  await change({ models, picker: { catalog: picker.catalog, owner: picker.owner } });
  expect(button('modelOverlay').hidden).toBe(false);
  expect(row('model-id', 'standard')).toBe(selected);
  expect(selected.ownerDocument.activeElement).toBe(selected);
  await change({ picker: { ...picker, catalog: 'e'.repeat(64) } });
  expect(button('modelOverlay').hidden).toBe(true);
  button('modelChip').click();
  selected.click();
  expect(posted).toEqual([]);
  await change({ picker });
  button('variantChip').click();
  const effort = row('effort-id', 'minimal');
  await change({ picker: nextPicker });
  expect(button('variantOverlay').hidden).toBe(true);
  button('variantChip').click();
  effort.click();
  expect(posted).toEqual([]);
  row('effort-id', 'minimal').click();
  await vi.waitFor(() => expect(button('variantOverlay').hidden).toBe(true));
  expect(posted).toEqual([{ modelId: 'deep', reasoningEffort: 'minimal', target: owner, picker: nextPicker }]);
});

it('does not downgrade a guarded host on partial polls or accept malformed receipt fields', async () => {
  const { button, change, posted } = await mount({ ...loaded, picker });
  button('promptInput').value = 'Preserve my question';
  for (const invalid of [null, undefined, {}, true, '', { ...picker, owner: 'A'.repeat(64) },
    { ...picker, catalog: picker.catalog.slice(1) }, { ...picker, extra: 'unknown' }, undefined]) {
    await change({ picker: invalid });
    expect(button('modelChip').disabled).toBe(true);
    expect(button('variantChip').disabled).toBe(true);
    button('modelChip').click();
    button('variantChip').click();
    expect(button('modelOverlay').hidden).toBe(true);
    expect(button('variantOverlay').hidden).toBe(true);
  }
  await change({ picker: nextPicker });
  expect(button('modelChip').disabled).toBe(false);
  expect(button('variantChip').disabled).toBe(false);
  expect(button('promptInput').value).toBe('Preserve my question');
  expect(posted).toEqual([]);
});

it.each(['model', 'variant'] as const)('keeps the %s sheet open on an unconfirmed receipt and supports an explicit retry', async kind => {
  const { button, row, posted, respondOnce } = await mount({ ...loaded, picker });
  const model = kind === 'model';
  const accepted = model ? confirmedModel : confirmedEffort;
  const option = () => model ? row('model-id', 'standard') : row('effort-id', 'minimal');
  const body = model ? { modelId: 'standard', target: owner, picker }
    : { modelId: 'deep', reasoningEffort: 'minimal', target: owner, picker };
  button(kind + 'Chip').click();
  const invalid = [undefined, null, picker, { ...nextPicker, owner: 'X'.repeat(64) },
    { ...nextPicker, catalog: 'd'.repeat(64) }, { ...nextPicker, extra: 1 }];
  for (const receipt of invalid) {
    respondOnce({ ...accepted, picker: receipt });
    option().click();
    await vi.waitFor(() => expect(button(kind + 'Error').hidden).toBe(false));
    expect(button(kind + 'Overlay').hidden).toBe(false);
    expect(button('modelChipLabel').textContent).toMatch(/deep/i);
    expect(button('variantChipLabel').textContent).toBe('high');
    expect(option().ownerDocument.activeElement).toBe(option());
    expect(posted.at(-1)).toEqual(body);
  }
  option().click();
  await vi.waitFor(() => expect(button(kind + 'Overlay').hidden).toBe(true));
  expect(posted).toEqual(Array(invalid.length + 1).fill(body));
});

const missingModel = 'private-removed-alias';
const fallbackChat = {
  ...loaded,
  session: { ...loaded.session, model_id: missingModel },
  base_model_id: 'deep',
  agent: 'build',
  models: [loaded.models[0]],
  picker,
};
const recoveryBody = {
  modelId: 'deep',
  target: { ...owner, agent: 'build' },
  picker,
  fallback: { saved_model: missingModel, created_at: 1234, provider: 'local' },
};
const recovered = {
  ...fallbackChat,
  session: { ...fallbackChat.session, model_id: 'deep' },
  picker: nextPicker,
};

it.each(['build', 'plan'])('offers an explicit same-model repair in %s and preserves the draft and effort', async mode => {
  const session = { ...fallbackChat.session, mode };
  const { button, row, posted } = await mount({ ...fallbackChat, mode, session });
  button('promptInput').value = 'My question stays here';
  expect(button('modelFallbackChip').hidden).toBe(false);
  expect(button('modelChip').getAttribute('aria-label')).toContain('Saved model unavailable');
  button('modelChip').click();
  const adopt = row('model-id', 'deep');
  expect(adopt.getAttribute('aria-pressed')).toBe('false');
  expect(adopt.textContent).toContain('Use for this chat');
  expect(button('modelFallbackNotice').hidden).toBe(false);
  expect(button('modelFoot').hidden).toBe(true);
  expect(button('modelOverlay').textContent).not.toContain(missingModel);
  expect(posted).toEqual([]);
  adopt.click();
  adopt.click();
  await vi.waitFor(() => expect(button('modelOverlay').hidden).toBe(true));
  expect(posted).toEqual([recoveryBody]);
  expect(button('modelFallbackChip').hidden).toBe(true);
  expect(button('variantChipLabel').textContent).toBe('high');
  expect(button('promptInput').value).toBe('My question stays here');
  expect(JSON.stringify(localStorage)).not.toContain(missingModel);
  expect(JSON.stringify(localStorage)).not.toContain(picker.catalog);
  button('modelChip').click();
  expect(button('modelFoot').hidden).toBe(false);
  expect(row('model-id', 'deep').getAttribute('aria-pressed')).toBe('true');
  row('model-id', 'deep').click();
  expect(button('modelOverlay').hidden).toBe(true);
  expect(posted).toEqual([recoveryBody]);
});

it('never infers a repair from incomplete, conflicting, custom, read-only or legacy snapshots', async () => {
  const { button, change, posted } = await mount(fallbackChat);
  const saved = fallbackChat.session;
  const partial = [
    { agent: undefined }, { agent: 'critic' }, { busy: true }, { busy: undefined },
    { base_model_id: undefined }, { base_model_id: 'another' },
    { mode: 'explore', session: { ...saved, mode: 'explore' } },
    { mode: undefined }, { session: { ...saved, mode: undefined } },
    { session: { ...saved, created_at: 0 } }, { session: { ...saved, created_at: '1234' } },
    { session: { ...saved, parent_id: undefined } }, { session: { ...saved, parent_id: other } },
    { session: { ...saved, model_id: '' } }, { session: { ...saved, model_id: ' old ' } },
    { session: { ...saved, createdAt: 1235 } }, { session: { ...saved, modelId: 'different' } },
    { sessions: [{ ...saved, created_at: 1235 }] }, { sessions: [saved, saved] },
    { sessions: [{ ...saved, mode: 'plan' }] }, { sessions: undefined },
    { reasoning_effort: undefined }, { reasoning_effort: 'unknown' },
    { models: [...loaded.models, { id: missingModel, provider: 'restored' }] },
    { models: [loaded.models[0], loaded.models[0]] }, { session: null },
    { picker: { owner: picker.owner } }, { picker: null }, { picker: undefined },
  ];
  for (const patch of partial) {
    await change({ ...fallbackChat, ...patch } as Partial<Snapshot>);
    expect(button('modelFallbackChip').hidden, JSON.stringify(patch)).toBe(true);
    expect(button('modelChip').title).not.toContain(missingModel);
    await change(fallbackChat);
    expect(button('modelFallbackChip').hidden).toBe(false);
  }
  expect(posted).toEqual([]);
});

it('keeps legacy same-model taps a no-op and sends a normal model change for another route', async () => {
  const { button, change, posted, row, respondOnce } = await mount({ ...fallbackChat, picker: undefined });
  button('modelChip').click();
  expect(button('modelFallbackNotice').hidden).toBe(true);
  row('model-id', 'deep').click();
  expect(button('modelOverlay').hidden).toBe(true);
  expect(posted).toEqual([]);
  await change({ ...fallbackChat, models: loaded.models });
  button('modelChip').click();
  respondOnce({ ...confirmedModel, picker: nextPicker });
  row('model-id', 'standard').click();
  await vi.waitFor(() => expect(button('modelOverlay').hidden).toBe(true));
  expect(posted).toEqual([{ modelId: 'standard', target: recoveryBody.target, picker }]);
});

it('retires obsolete fallback controls while preserving price-only changes and keyboard focus', async () => {
  const { button, change, posted, row } = await mount(fallbackChat);
  for (const difference of [
    { picker: nextPicker },
    { picker: { ...picker, catalog: 'e'.repeat(64) } },
    { models: [{ ...loaded.models[0], provider: 'changed' }] },
    { models: [...loaded.models, { id: missingModel, provider: 'restored' }] },
    { session: { ...fallbackChat.session, created_at: 6789 } },
    { session: { ...fallbackChat.session, mode: undefined } },
    { reasoning_effort: 'minimal' },
  ]) {
    button('modelChip').click();
    const old = row('model-id', 'deep');
    old.focus();
    const repriced = { ...loaded.models[0], input_cost_per_mtok: 4 };
    await change({ models: [repriced] });
    expect(old.ownerDocument.activeElement).toBe(old);
    expect(row('model-id', 'deep')).toBe(old);
    await change(difference);
    expect(button('modelOverlay').hidden).toBe(true);
    await change(fallbackChat);
    button('modelChip').click();
    old.click();
    expect(posted).toEqual([]);
    button('modelCloseBtn').click();
    row('model-id', 'deep').click();
    expect(posted).toEqual([]);
  }
});

it('requires the same confirmed route, effort, scope and new receipt before dismissing recovery', async () => {
  const { button, row, posted, respondOnce } = await mount(fallbackChat);
  button('modelChip').click();
  const option = () => row('model-id', 'deep');
  for (const patch of [
    { reasoning_effort: null }, { reasoning_effort: undefined },
    { workspace_path: '/elsewhere' }, { agent: undefined }, { agent: 'critic' },
    { session: { ...recovered.session, created_at: 6789 } },
    { session: { ...recovered.session, mode: undefined } },
    { session: fallbackChat.session }, { sessions: [fallbackChat.session] },
    { models: [{ id: 'deep', provider: 'changed' }] },
    { models: [...loaded.models, { id: missingModel, provider: 'restored' }] },
    { picker }, { picker: { ...nextPicker, catalog: 'e'.repeat(64) } },
  ]) {
    respondOnce({ ...recovered, ...patch });
    option().click();
    await vi.waitFor(() => expect(button('modelError').hidden).toBe(false));
    expect(button('modelOverlay').hidden).toBe(false);
    expect(button('modelFallbackChip').hidden).toBe(false);
    expect(button('variantChipLabel').textContent).toBe('high');
    expect(option().ownerDocument.activeElement).toBe(option());
    expect(posted.at(-1)).toEqual(recoveryBody);
  }
  option().click();
  await vi.waitFor(() => expect(button('modelOverlay').hidden).toBe(true));
  expect(button('modelFallbackChip').hidden).toBe(true);
  expect(posted).toEqual(Array(14).fill(recoveryBody));
});

it.each([
  'same', 'finger jitter', 'metadata', 'expired', 'different point', 'keyboard', 'changed owner',
  'edited draft', 'scroll gesture', 'wheel', 'blur',
])('ignores only an immediate repeat of the recovery tap (%s)', async action => {
  const { button, row, posted, change } = await mount(fallbackChat);
  const browser = frame.contentWindow as Window & typeof globalThis;
  const edit = (text: string) => {
    button('promptInput').value = text;
    button('promptInput').dispatchEvent(new browser.Event('input', { bubbles: true }));
  };
  const click = (target: HTMLElement, time: number, offset = 0, detail = 1) => {
    const event = new browser.MouseEvent('click', {
      detail, button: 0, bubbles: true, cancelable: true, clientX: 200 + offset, clientY: 420,
    });
    Object.defineProperty(event, 'timeStamp', { value: time });
    target.dispatchEvent(event);
    return event.defaultPrevented;
  };
  edit('A deliberate draft');
  button('modelChip').click();
  click(row('model-id', 'deep'), 1000);
  await vi.waitFor(() => expect(button('modelOverlay').hidden).toBe(true));
  const send = button('sendBtn');
  expect(send.disabled).toBe(false);
  const deliberate = vi.fn((event: Event) => event.stopImmediatePropagation());
  send.addEventListener('click', deliberate, true);
  if (action === 'changed owner') {
    await change({ picker });
    await change({ picker: nextPicker });
  }
  if (action === 'metadata') {
    const repriced = { ...loaded.models[0], input_cost_per_mtok: 2 };
    await change({ models: [repriced] });
  }
  if (action === 'edited draft') edit('I made another edit');
  if (action === 'scroll gesture') send.dispatchEvent(new browser.Event('pointercancel', { bubbles: true }));
  if (action === 'wheel') send.dispatchEvent(new browser.WheelEvent('wheel', { bubbles: true }));
  if (action === 'blur') browser.dispatchEvent(new browser.Event('blur'));
  const blocked = ['same', 'finger jitter', 'metadata'].includes(action);
  const offset = action === 'different point' ? 48 : action === 'finger jitter' ? 14 : 0;
  expect(click(send, action === 'expired' ? 1600 : 1100, offset, action === 'keyboard' ? 0 : 1)).toBe(blocked);
  expect(deliberate).toHaveBeenCalledTimes(blocked ? 0 : 1);
  click(send, 1800);
  expect(deliberate).toHaveBeenCalledTimes(blocked ? 1 : 2);
  expect(posted).toEqual([recoveryBody]);
  expect(button('promptInput').value).toBe(action === 'edited draft' ? 'I made another edit' : 'A deliberate draft');
});

function pickerTap(button: HTMLElement, at: number) {
  const browser = frame.contentWindow as Window & typeof globalThis;
  const event = new browser.MouseEvent('click', {
    detail: 1, bubbles: true, cancelable: true, clientX: 165, clientY: 387,
  });
  Object.defineProperty(event, 'timeStamp', { value: at });
  return button.dispatchEvent(event);
}

it.each([
  ['model', 'backdrop'], ['model', 'close'], ['model', 'current'], ['model', 'change'],
  ['variant', 'backdrop'], ['variant', 'close'], ['variant', 'current'], ['variant', 'change'],
])('consumes one repeated tap after dismissing %s via %s', async (kind, action) => {
  const { button, row, posted } = await mount({ agent: 'build' });
  const opener = button(kind + 'Chip');
  opener.click();
  const overlay = button(kind + 'Overlay');
  const choice = kind === 'model'
    ? row('model-id', action === 'current' ? 'deep' : 'standard')
    : row('effort-id', action === 'current' ? 'high' : 'minimal');
  pickerTap(action === 'close' ? button(kind + 'CloseBtn') : action === 'backdrop' ? overlay : choice, 1000);
  await vi.waitFor(() => expect(overlay.hidden).toBe(true));
  expect(pickerTap(button('modelChip'), 1110)).toBe(false);
  expect(button('modelOverlay').hidden).toBe(true);
  expect(pickerTap(button('modelChip'), 1180)).toBe(true);
  expect(button('modelOverlay').hidden).toBe(false);
  expect(posted).toHaveLength(action === 'change' ? 1 : 0);
});

it.each(['model', 'variant'])('leaves an explicit retry available when a %s choice fails', async kind => {
  const { button, row, posted, respondOnce } = await mount();
  button(kind + 'Chip').click();
  const choice = () => kind === 'model' ? row('model-id', 'standard') : row('effort-id', 'minimal');
  respondOnce({ ...initial, workspace_path: '/unrelated' });
  pickerTap(choice(), 1000);
  await vi.waitFor(() => expect(button(kind + 'Error').hidden).toBe(false));
  expect(button(kind + 'Overlay').hidden).toBe(false);
  expect(pickerTap(choice(), 1160)).toBe(true);
  await vi.waitFor(() => expect(button(kind + 'Overlay').hidden).toBe(true));
  expect(posted).toHaveLength(2);
  expect(posted[0]).toEqual(posted[1]);
});

it.each([
  ['menuBtn', 'drawerCloseBtn'], ['modelChip', 'modelCloseBtn'],
  ['variantChip', 'variantCloseBtn'], ['renameBtn', 'renameCloseBtn'],
])('prevents held activation on the restored %s without swallowing editing keys', async (open, close) => {
  const { button, posted } = await mount();
  const browser = frame.contentWindow as Window & typeof globalThis;
  Object.defineProperty(browser, 'innerWidth', { value: 390 });
  const opener = button(open);
  opener.focus();
  opener.click();
  button(close).focus();
  button(close).click();
  expect(opener.ownerDocument.activeElement).toBe(opener);
  function press(target: HTMLElement, key: string, repeat: boolean) {
    return target.dispatchEvent(new browser.KeyboardEvent('keydown', { key, repeat, bubbles: true, cancelable: true }));
  }
  for (const key of ['Enter', ' ']) {
    expect(press(opener, key, true)).toBe(false);
    expect(press(opener, key, false)).toBe(true);
  }
  expect(press(button('promptInput'), ' ', true)).toBe(true);
  expect(press(opener, 'ArrowLeft', true)).toBe(true);
  expect(posted).toEqual([]);
});

it.each(['model', 'variant', 'fallback'])('requires a new key after a rejected %s activation', async action => {
  const { button, row, posted, respondOnce } = await mount(action === 'fallback' ? fallbackChat : {});
  const browser = frame.contentWindow as Window & typeof globalThis;
  const kind = action === 'variant' ? 'variant' : 'model';
  const option = () => kind === 'variant' ? row('effort-id', 'minimal')
    : row('model-id', action === 'fallback' ? 'deep' : 'standard');
  const press = (target: HTMLElement, key: string, repeat: boolean) => target.dispatchEvent(
    new browser.KeyboardEvent('keydown', { key, repeat, bubbles: true, cancelable: true }),
  );
  button(kind + 'Chip').click();
  if (kind === 'variant') expect(press(row('effort-id', 'high'), 'Enter', true)).toBe(false);
  else {
    const search = button('modelSearch');
    expect(press(search, ' ', true)).toBe(true);
    expect(press(search, 'Enter', true)).toBe(true);
    expect(press(button('modelSearchClear'), 'Enter', true)).toBe(false);
  }
  respondOnce({ ...initial, workspace_path: '/another' });
  option().focus();
  option().click();
  await vi.waitFor(() => expect(button(kind + 'Error').hidden).toBe(false));
  expect(browser.document.activeElement).toBe(option());
  for (const key of ['Enter', ' ']) {
    for (const target of [option(), button(kind + 'CloseBtn')]) {
      expect(press(target, key, true)).toBe(false);
      expect(press(target, key, false)).toBe(true);
    }
  }
  expect(press(option(), 'ArrowDown', true)).toBe(true);
  expect(posted).toHaveLength(1);
  expect(button(kind + 'Overlay').hidden).toBe(false);
  option().click();
  await vi.waitFor(() => expect(button(kind + 'Overlay').hidden).toBe(true));
  const expected = action === 'fallback' ? recoveryBody : kind === 'variant'
    ? { modelId: 'deep', reasoningEffort: 'minimal', target: owner }
    : { modelId: 'standard', target: owner };
  expect(posted).toEqual([expected, expected]);
});

it.each(['model', 'variant'])('restores the %s opener from document focus or the live previous selection', async kind => {
  const { button, posted } = await mount();
  const opener = button(kind + 'Chip');
  const doc = opener.ownerDocument;
  const field = doc.getElementById('promptInput') as HTMLTextAreaElement;
  field.blur();
  expect(doc.activeElement).toBe(doc.body);
  opener.click();
  button(kind + 'CloseBtn').focus();
  button(kind + 'CloseBtn').click();
  expect(doc.activeElement).toBe(opener);
  field.value = 'A local prompt';
  field.focus();
  field.setSelectionRange(2, 6, 'backward');
  opener.click();
  button(kind + 'CloseBtn').focus();
  button(kind + 'CloseBtn').click();
  expect(doc.activeElement).toBe(field);
  expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
    .toEqual(['A local prompt', 2, 6, 'backward']);
  expect(posted).toEqual([]);
});

it.each(['cancel', 'choose', 'replace'])('isolates search history when a model sheet closes via %s', async action => {
  const { button, row, posted, respondOnce, change } = await mount();
  const browser = frame.contentWindow as Window & typeof globalThis;
  const search = () => browser.document.getElementById('modelSearch') as HTMLInputElement;
  const open = button('modelChip');
  open.click();
  const old = search();
  await vi.waitFor(() => expect(browser.document.activeElement).toBe(old));
  old.value = 'stand';
  old.dispatchEvent(new browser.Event('input', { bubbles: true }));
  expect(row('model-id', 'deep')).toBeNull();
  expect(button('modelSearchClear').hidden).toBe(false);
  await change({ models: initial.models.map(model => ({ ...model, context_window: 8192 })) });
  expect(search()).toBe(old);
  expect(old.value).toBe('stand');
  if (action === 'replace') await change({ session: { id: other, title: 'Next', parent_id: null } });
  else if (action === 'choose') {
    respondOnce({ ...initial, workspace_path: '/unrelated' });
    row('model-id', 'standard').click();
    await vi.waitFor(() => expect(button('modelError').hidden).toBe(false));
    expect(search()).toBe(old);
    expect(old.value).toBe('stand');
    row('model-id', 'standard').click();
  } else button('modelCloseBtn').click();
  await vi.waitFor(() => expect(button('modelOverlay').hidden).toBe(true));
  expect(old.isConnected).toBe(false);
  expect(old.value).toBe('');
  expect(button('modelSearchClear').hidden).toBe(true);
  open.click();
  const fresh = search();
  await vi.waitFor(() => expect(browser.document.activeElement).toBe(fresh));
  expect(fresh).not.toBe(old);
  expect(fresh.value).toBe('');
  expect(fresh.type).toBe('search');
  old.value = 'private query';
  old.dispatchEvent(new browser.InputEvent('input', { inputType: 'historyRedo', bubbles: true }));
  expect(fresh.value).toBe('');
  expect(row('model-id', 'deep')).not.toBeNull();
  fresh.value = 'deep';
  fresh.dispatchEvent(new browser.InputEvent('input', { inputType: 'historyUndo', bubbles: true }));
  expect(row('model-id', 'standard')).toBeNull();
  button('modelSearchClear').click();
  expect(fresh.value).toBe('');
  expect(browser.document.activeElement).toBe(fresh);
  expect(row('model-id', 'standard')).not.toBeNull();
  expect(posted).toHaveLength(action === 'choose' ? 2 : 0);
});

it.each(['model', 'variant'])('keeps the current %s sheet and selection during native background history', async kind => {
  const { button, posted } = await mount();
  const browser = frame.contentWindow as Window & typeof globalThis;
  const prompt = () => browser.document.getElementById('promptInput') as HTMLTextAreaElement;
  const original = prompt();
  original.value = 'A local prompt';
  original.dispatchEvent(new browser.Event('input', { bubbles: true }));
  original.focus();
  original.setSelectionRange(2, 7, 'backward');
  button(kind + 'Chip').click();
  const close = button(kind + 'CloseBtn');
  close.focus();
  expect(prompt()).toBe(original);
  original.dispatchEvent(new browser.InputEvent('input', { inputType: 'historyRedo', bubbles: true }));
  expect(prompt()).not.toBe(original);
  expect(browser.document.activeElement).toBe(close);
  close.click();
  expect(browser.document.activeElement).toBe(prompt());
  expect([prompt().value, prompt().selectionStart, prompt().selectionEnd, prompt().selectionDirection])
    .toEqual(['A local prompt', 2, 7, 'backward']);
  expect(posted).toEqual([]);
});
