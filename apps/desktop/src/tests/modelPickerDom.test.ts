// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { effectiveKeymap } from '../lib/keymap';
import { ModelPickerDialog } from '../components/ModelPickerDialog';
import { model } from './fixtures';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const alias = model({ id: 'openai/gpt-6.3-sol', provider: 'openrouter',
  input_media: { images: ['image/png', 'image/jpeg'], pdf: 'gateway' }, supports_fast: true,
  input_cost_per_mtok: 0.125, output_cost_per_mtok: 2 });
const exact = model({ id: 'gpt-6.3-sol', provider: 'openai', input_media: { pdf: 'native' } });
const other = model({ id: 'claude-opus-4-6' });
const models = [alias, other, exact];
const select = vi.fn();
const star = vi.fn();
const dismiss = vi.fn();
const apply = vi.fn();
const manage = vi.fn();
let root: Root;
let host: HTMLDivElement;
const scroll = vi.fn<Element['scrollIntoView']>();
const oldScroll = Element.prototype.scrollIntoView;
const slot = (n: number) => '[data-preset-slot="' + n + '"] .preset-use';
const search = () => host.querySelector<HTMLInputElement>('[role="combobox"]')!;
const active = () => host.querySelector<HTMLElement>('[role="option"][aria-selected="true"]')?.dataset.modelId;
const details = () => host.querySelector<HTMLElement>('.model-details-content')!;
const button = (selector: string) => host.querySelector<HTMLButtonElement>(selector)!;

function show(overrides: Partial<ComponentProps<typeof ModelPickerDialog>> = {}) {
  act(() => root.render(createElement(ModelPickerDialog, {
    models, currentModelId: alias.id, currentEffort: 'high',
    favouriteIds: [alias.id], hiddenModelIds: [], onSelect: select, onToggleFavourite: star,
    onDismiss: dismiss, onManageModels: manage, onConnectProvider: vi.fn(),
    presets: {
      currentLabel: 'GPT-6.3 Sol · high', canSave: true, save: vi.fn(), apply, remove: vi.fn(),
      shortcut: (id) => 'Alt+' + id,
      choices: [
        { preset: { slot: 1, modelId: alias.id, provider: alias.provider, effort: 'low' },
          label: 'Alias · low', shortcut: 'Alt+1' },
        { preset: { slot: 3, modelId: exact.id, provider: 'unavailable', effort: null },
          label: 'Prior route', shortcut: 'Alt+3' },
        { preset: { slot: 5, modelId: other.id, provider: other.provider, effort: 'max' },
          label: 'Opus · max', shortcut: 'Alt+5' },
        { preset: { slot: 9, modelId: exact.id, provider: exact.provider, effort: 'persistent' },
          label: 'Saved · persistent', shortcut: 'Alt+9' },
      ],
    },
    ...overrides,
  })));
}

const serving = () => host.querySelector<HTMLSelectElement>('#model-serving-provider')!;
const fold = (provider: string) => button('[data-model-fold="provider:' + provider + '"]');
const toggle = (provider: string) => act(() => fold(provider).click());

function filterBy(provider: string) {
  act(() => {
    serving().focus();
    serving().value = provider;
    serving().dispatchEvent(new Event('change', { bubbles: true }));
  });
}

function key(key: string, options: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
  act(() => { document.activeElement?.dispatchEvent(event); });
  return event;
}

function type(query: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(search(), query);
    search().dispatchEvent(new Event('input', { bubbles: true }));
  });
}

function hover(selector: string, x: number) {
  act(() => {
    host.querySelector(selector)!.dispatchEvent(new MouseEvent('mousemove', { bubbles: true, clientX: x }));
  });
}

beforeEach(() => {
  vi.clearAllMocks();
  Element.prototype.scrollIntoView = scroll;
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Element.prototype.scrollIntoView = oldScroll;
});

it('uses Mac navigation in the search field only and preserves IME, selection, providers and bindings', () => {
  show({ pickerKeymap: effectiveKeymap({}, true) });
  type('gpt');
  search().setSelectionRange(0, 2, 'backward');
  const start = active();
  expect(key('т', { ctrlKey: true, code: 'KeyN' }).defaultPrevented).toBe(true);
  expect(active()).not.toBe(start);
  expect(key('p', { ctrlKey: true }).defaultPrevented).toBe(true);
  expect(active()).toBe(start);
  expect(key('P', { ctrlKey: true, shiftKey: true }).defaultPrevented).toBe(false);
  expect([search().selectionStart, search().selectionEnd, search().selectionDirection]).toEqual([0, 2, 'backward']);
  act(() => { search().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  expect(key('n', { ctrlKey: true }).defaultPrevented).toBe(false);
  act(() => { search().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  act(() => serving().focus());
  expect(key('n', { ctrlKey: true }).defaultPrevented).toBe(false);
  expect(document.activeElement).toBe(serving());
  show({ pickerKeymap: effectiveKeymap({ toggleSidebar: ['Ctrl+P'] }, true) });
  act(() => search().focus());
  expect(search().getAttribute('aria-keyshortcuts')).toBe('Control+N');
  expect(key('p', { ctrlKey: true }).defaultPrevented).toBe(false);
  expect(key('n', { code: 'KeyP', ctrlKey: true }).defaultPrevented).toBe(false);
  expect(active()).toBe(start);
  type('missing-entry');
  expect(key('n', { ctrlKey: true }).defaultPrevented).toBe(false);
  expect(search().hasAttribute('aria-keyshortcuts')).toBe(false);
  show({ pickerKeymap: effectiveKeymap({}, false) });
  type('gpt');
  expect(key('n', { ctrlKey: true }).defaultPrevented).toBe(false);
  expect(select).not.toHaveBeenCalled();
  expect(star).not.toHaveBeenCalled();
});

it('reads separate prompt and reply limits from the exact highlighted model and drops them on a route refresh', () => {
  const capped = { ...alias, context_window: 400_000, max_input: 272_000, max_output: 128_000 };
  show({ models: [capped, exact] });
  const option = () => host.querySelector<HTMLElement>('[aria-selected=true][role=option]')!;
  expect(option().getAttribute('aria-description')).toContain('400k context · Input limit 272,000 tokens');
  expect(option().querySelector('.model-picker-context > span')?.textContent).toBe('272k input');
  expect(details().textContent).toContain('Context400,000 tokensInput limit272,000 tokensOutput limit128,000 tokens');
  expect(details().textContent).toContain('Input and output share the context window.');
  type(exact.id);
  expect(active()).toBe(exact.id);
  expect(details().textContent).not.toMatch(/Input limit|272,000/);
  expect(option().getAttribute('aria-description')).not.toContain('Input limit');
  show({ models: [alias, { ...exact, max_input: 96_000 }] });
  expect(details().textContent).toContain('Input limit96,000 tokens');
  show({ models: [alias, { ...exact, max_input: 1.5 }] });
  expect(details().textContent).not.toContain('Input limit');
  expect(select).not.toHaveBeenCalled();
});

it('keeps the serving provider on favourites, separates route costs and uses actual effort and media metadata', () => {
  show();
  expect(document.activeElement).toBe(search());
  expect(active()).toBe(alias.id);
  expect(host.querySelector('.model-picker-provider')?.textContent).toContain('OpenRouter');
  expect(details().textContent).toContain('Served byOpenRouter');
  expect(details().textContent).toContain('$0.125');
  expect(details().textContent).toContain('200,000 tokens');
  expect(details().textContent).toContain('16,384 tokens');
  expect(details().textContent).toContain('Gateway PDF');
  expect(details().textContent).toContain('Fast mode');
  expect(details().querySelector('li[aria-current]')?.textContent).toBe('High');
  type('gpt-6.3-sol');
  expect(active()).toBe(exact.id);
  expect(host.querySelector('[role="option"]')?.getAttribute('data-model-id')).toBe(alias.id);
  expect(details().textContent).toContain('Served byOpenAI');
  expect(details().textContent).toContain('Native PDF');
  expect(details().textContent).not.toContain('Fast mode');
  expect(details().querySelector('li[aria-current]')).toBeNull();
  key('Enter', { isComposing: true });
  expect(select).not.toHaveBeenCalled();
  key('Enter');
  expect(select).toHaveBeenCalledExactlyOnceWith(exact.id);
});

it('requires motion after a wheel, gaps or dragging and never scrolls the list on hover', () => {
  show();
  type('sol6');
  key('End');
  expect(active()).toBe(exact.id);
  const row = '[data-model-id="' + alias.id + '"]';
  const target = host.querySelector(row)!;
  const panel = host.querySelector('.model-picker-panel')!;
  scroll.mockClear();
  act(() => {
    panel.dispatchEvent(new WheelEvent('wheel', { bubbles: true, clientX: 18, deltaY: 50 }));
  });
  hover(row, 18);
  expect(active()).toBe(exact.id);
  hover('.model-picker-search', 25);
  hover(row, 25);
  expect(active()).toBe(exact.id);
  act(() => {
    target.dispatchEvent(new MouseEvent('mousemove', { bubbles: true, buttons: 1, clientX: 26 }));
  });
  hover(row, 26);
  expect(active()).toBe(exact.id);
  const invalid = new MouseEvent('mousemove', { bubbles: true, clientX: 23 });
  Object.defineProperty(invalid, 'clientY', { value: NaN });
  act(() => { target.dispatchEvent(invalid); });
  expect(active()).toBe(exact.id);
  hover(row, 27);
  expect(active()).toBe(alias.id);
  expect(scroll).not.toHaveBeenCalled();
  key('End');
  expect(active()).toBe(exact.id);
  expect(scroll).toHaveBeenCalledOnce();
  hover(row, 27);
  key('Enter');
  expect(select).toHaveBeenCalledExactlyOnceWith(exact.id);
});

it('keeps the cursor visible across keyboard and favourite changes and ignores a stationary pointer', () => {
  show();
  type('sol6');
  hover('[data-model-id="' + alias.id + '"]', 5);
  key('End');
  expect(active()).toBe(exact.id);
  hover('[data-model-id="' + alias.id + '"]', 5);
  expect(active()).toBe(exact.id);
  expect(key('f', { ctrlKey: true }).defaultPrevented).toBe(true);
  expect(star).toHaveBeenCalledExactlyOnceWith(exact.id);
  show({ favouriteIds: [exact.id] });
  expect(active()).toBe(exact.id);
  expect(document.getElementById(search().getAttribute('aria-activedescendant')!)?.dataset.modelId).toBe(exact.id);
  key('PageDown');
  expect(active()).toBe(alias.id);
  key('PageUp');
  expect(active()).toBe(exact.id);
  expect(scroll).toHaveBeenCalledWith({ block: 'nearest', inline: 'nearest' });
  expect(select).not.toHaveBeenCalled();
  key('Escape');
  expect(dismiss).toHaveBeenCalledOnce();
});

it('combines a serving provider with text and resets the controls independently', () => {
  show();
  type('gpt-6.3-sol');
  expect(active()).toBe(exact.id);
  filterBy('openrouter');
  expect(search().value).toBe('gpt-6.3-sol');
  expect(active()).toBe(alias.id);
  expect(host.querySelectorAll('[role="option"]')).toHaveLength(1);
  expect(details().textContent).toContain('Served byOpenRouter');
  expect(details().querySelector('li[aria-current]')?.textContent).toBe('High');
  expect(select).not.toHaveBeenCalled();
  act(() => button('[aria-label="Clear model search"]').click());
  expect(serving().value).toBe('openrouter');
  type('opus46');
  expect(active()).toBeUndefined();
  expect(host.querySelector('.model-picker-empty-hint')?.textContent).toContain('served by OpenRouter');
  key('Enter');
  expect(select).not.toHaveBeenCalled();
  act(() => button('[aria-label="Clear provider filter"]').click());
  expect(document.activeElement).toBe(search());
  expect(search().value).toBe('opus46');
  expect(serving().value).toBe('');
  expect(active()).toBe(other.id);
  key('Enter');
  expect(select).toHaveBeenCalledExactlyOnceWith(other.id);
});

it('keeps the provider scoped through star changes and a catalog with only hidden routes left', () => {
  show();
  filterBy('openrouter');
  act(() => search().focus());
  key('f', { ctrlKey: true });
  expect(star).toHaveBeenCalledExactlyOnceWith(alias.id);
  show({ favouriteIds: [] });
  expect(serving().value).toBe('openrouter');
  expect(active()).toBe(alias.id);
  expect(host.querySelector('[data-group="OpenRouter"]')).not.toBeNull();
  show({ hiddenModelIds: [alias.id, other.id, exact.id] });
  expect(serving().value).toBe('openrouter');
  expect(active()).toBeUndefined();
  key('Enter');
  expect(select).not.toHaveBeenCalled();
  filterBy('');
  expect(serving()).toBeNull();
  expect(document.activeElement).toBe(search());
  expect(host.querySelector('.model-picker-empty-hint')?.textContent).toContain('All models are hidden');
});

it('lets the native provider menu handle keyboard and IME inside the focus trap', () => {
  show();
  button('.model-picker-close').focus();
  key('Tab');
  expect(document.activeElement).toBe(serving());
  filterBy('openai');
  for (const keyName of ['Enter', 'Home', 'End', 'ArrowUp', 'ArrowDown', 'PageDown']) {
    expect(key(keyName).defaultPrevented).toBe(false);
  }
  key('f', { ctrlKey: true });
  key('Escape', { isComposing: true });
  expect(dismiss).not.toHaveBeenCalled();
  expect(star).not.toHaveBeenCalled();
  expect(select).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(serving());
  key('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(button('.model-picker-close'));
  key('Escape');
  expect(dismiss).toHaveBeenCalledOnce();
});

it('keeps an unavailable provider selected until explicitly reset, even after a preset visit', () => {
  show();
  filterBy('openai');
  type('gpt-6.3-sol');
  act(() => button('.model-picker-action').click());
  act(() => button('[aria-label="Back to models"]').click());
  expect(serving().value).toBe('openai');
  expect(search().value).toBe('gpt-6.3-sol');
  expect(active()).toBe(exact.id);
  show({ models: [alias, { ...exact, provider: 'replacement' }] });
  expect(serving().value).toBe('openai');
  expect(serving().selectedOptions[0]?.disabled).toBe(true);
  expect(active()).toBeUndefined();
  expect(host.querySelector('.model-picker-empty-title')?.textContent).toContain('No visible models from OpenAI');
  key('Enter');
  expect(select).not.toHaveBeenCalled();
  act(() => button('.model-picker-empty-clear').click());
  expect(document.activeElement).toBe(search());
  expect(search().value).toBe('gpt-6.3-sol');
  expect(active()).toBe(exact.id);
  expect(details().textContent).toContain('Served byReplacement');
  expect(select).not.toHaveBeenCalled();
});

it('keeps the highlighted route and filter when clearing recent choices, including hidden history', () => {
  const onClearRecent = vi.fn();
  const recentModels = [alias, exact, other];
  show({ recentModels, onClearRecent });
  expect(host.querySelectorAll('.model-picker-group--recent .model-picker-row')).toHaveLength(2);
  expect(host.querySelector('.model-picker-group--recent .model-picker-provider')?.textContent).toContain('OpenAI');
  expect(active()).toBe(alias.id);
  key('ArrowDown');
  expect(active()).toBe(exact.id);
  filterBy('openai');
  expect(active()).toBe(exact.id);
  act(() => button('[aria-label="Clear recent models"]').click());
  expect(onClearRecent).toHaveBeenCalledOnce();
  show({ recentModels: [], onClearRecent });
  expect(host.querySelector('.model-picker-group--recent')).toBeNull();
  expect(host.querySelector('.model-picker-clear-recent')).toBeNull();
  expect(active()).toBe(exact.id);
  expect(serving().value).toBe('openai');
  expect(document.activeElement).toBe(search());
  expect(select).not.toHaveBeenCalled();
  expect(star).not.toHaveBeenCalled();
  show({ recentModels: [other], hiddenModelIds: [other.id], onClearRecent });
  expect(host.querySelector('.model-picker-group--recent')).toBeNull();
  expect(button('[aria-label="Clear recent models"]')).not.toBeNull();
});

it('reveals matching folded providers without changing the browsing folds or redirecting Enter', () => {
  show({ currentModelId: exact.id });
  const control = fold('openai');
  const group = host.querySelector<HTMLElement>('#' + control.getAttribute('aria-controls'))!;
  expect(group.hidden).toBe(false);
  toggle('openai');
  expect(control.getAttribute('aria-expanded')).toBe('false');
  expect(document.activeElement).toBe(control);
  expect(group.hidden).toBe(true);
  expect(active()).toBeUndefined();
  expect(search().hasAttribute('aria-activedescendant')).toBe(false);
  expect(details().textContent).toContain('Expand a provider');
  act(() => search().focus());
  key('Enter');
  expect(select).not.toHaveBeenCalled();
  type(exact.id);
  expect(active()).toBe(exact.id);
  expect(host.querySelector('.model-picker-fold')).toBeNull();
  act(() => button('[aria-label="Clear model search"]').click());
  expect(active()).toBeUndefined();
  expect(fold('openai').getAttribute('aria-expanded')).toBe('false');
  filterBy('openai');
  expect(active()).toBe(exact.id);
  expect(host.querySelector('.model-picker-fold')).toBeNull();
  act(() => button('[aria-label="Clear provider filter"]').click());
  expect(active()).toBeUndefined();
  expect(fold('openai').getAttribute('aria-expanded')).toBe('false');
  toggle('openai');
  expect(active()).toBe(exact.id);
  expect(select).not.toHaveBeenCalled();
});

it('uses one keyboard stop for the provider headings and preserves IME and modifier input', () => {
  show();
  const first = fold('anthropic');
  const last = fold('openai');
  expect(first.tabIndex).toBe(0);
  expect(last.tabIndex).toBe(-1);
  act(() => first.focus());
  key('ArrowDown');
  expect(document.activeElement).toBe(last);
  expect(first.tabIndex).toBe(-1);
  expect(last.tabIndex).toBe(0);
  key('Home');
  expect(document.activeElement).toBe(first);
  key('End');
  expect(document.activeElement).toBe(last);
  key('ArrowLeft', { isComposing: true });
  key('ArrowLeft', { shiftKey: true });
  key('ArrowLeft', { repeat: true });
  expect(last.getAttribute('aria-expanded')).toBe('true');
  key('ArrowLeft');
  expect(last.getAttribute('aria-expanded')).toBe('false');
  expect(key('Enter', { repeat: true }).defaultPrevented).toBe(true);
  expect(key(' ', { repeat: true }).defaultPrevented).toBe(true);
  key('ArrowRight');
  expect(last.getAttribute('aria-expanded')).toBe('true');
  expect(document.activeElement).toBe(last);
  key('ArrowRight');
  expect(document.activeElement).toBe(search());
  expect(active()).toBe(exact.id);
  expect(select).not.toHaveBeenCalled();
  key('Enter');
  expect(select).toHaveBeenCalledExactlyOnceWith(exact.id);
});

it('preserves recent and favourite routes, skipping folded providers during row navigation', () => {
  const recentModels = [exact];
  show({ recentModels });
  expect(host.querySelectorAll('.model-picker-fold')).toHaveLength(1);
  toggle('anthropic');
  expect(active()).toBe(alias.id);
  act(() => search().focus());
  key('ArrowUp');
  expect(active()).toBe(exact.id);
  key('ArrowDown');
  expect(active()).toBe(alias.id);
  act(() => fold('anthropic').focus());
  show({ recentModels, models: [exact, alias] });
  expect(document.activeElement).toBe(search());
  expect(active()).toBe(alias.id);
  expect(select).not.toHaveBeenCalled();
});

it('keeps all provider headings when folded and refuses to follow a stale route after expansion', () => {
  show({ favouriteIds: [] });
  for (const provider of ['openrouter', 'openai', 'anthropic']) toggle(provider);
  expect(host.querySelectorAll('.model-picker-fold')).toHaveLength(3);
  expect(host.querySelector('.model-picker-empty')).toBeNull();
  expect(host.querySelectorAll('.model-picker-row')).toHaveLength(0);
  act(() => search().focus());
  key('ArrowDown');
  key('Enter');
  expect(select).not.toHaveBeenCalled();
  show({ favouriteIds: [], models: [{ ...alias, provider: 'replacement' }, exact, other] });
  expect(active()).toBeUndefined();
  expect(details().textContent).toContain('This model changed');
  key('Enter');
  expect(select).not.toHaveBeenCalled();
  key('ArrowDown');
  expect(active()).toBe(alias.id);
  expect(details().textContent).toContain('Served byReplacement');
});

it('requires a fresh highlighted choice after removal or reassignment while filtering', () => {
  show();
  type('sol6');
  key('End');
  expect(active()).toBe(exact.id);
  show({ models: [alias, { ...exact, provider: 'another' }] });
  expect(active()).toBeUndefined();
  expect(search().getAttribute('aria-activedescendant')).toBeNull();
  expect(details().textContent).toContain('Choose another result');
  key('Enter');
  expect(select).not.toHaveBeenCalled();
  key('ArrowUp');
  expect(details().textContent).toContain('Another');
  show({ models: [alias] });
  key('Enter');
  expect(select).not.toHaveBeenCalled();
  key('ArrowDown');
  key('Enter');
  expect(select).toHaveBeenCalledExactlyOnceWith(alias.id);
});

it('skips disabled presets, compares their real routes and restores the model search on Back', () => {
  show();
  type('opus46');
  act(() => button('.model-picker-action').click());
  expect(document.activeElement).toBe(button('[aria-label="Back to models"]'));
  expect(host.querySelector('.preset-current')?.textContent).toContain('OpenRouter / GPT-6.3 Sol · high');
  expect(button(slot(3)).disabled).toBe(true);
  expect(button(slot(9)).disabled).toBe(true);
  key('ArrowDown');
  expect(document.activeElement).toBe(button(slot(1)));
  expect(details().querySelector('li[aria-current]')?.textContent).toBe('Low');
  key('ArrowDown');
  expect(document.activeElement).toBe(button(slot(5)));
  expect(details().querySelector('li[aria-current]')?.textContent).toBe('Max');
  hover('[data-preset-slot="3"]', 42);
  expect(details().textContent).toContain('Model or provider unavailable');
  expect(details().textContent).not.toContain('Served by');
  act(() => button(slot(3)).click());
  expect(apply).not.toHaveBeenCalled();
  show({ models: [alias, exact] });
  expect(button(slot(5)).disabled).toBe(true);
  key('End');
  expect(document.activeElement).toBe(button(slot(1)));
  act(() => button(slot(1)).click());
  expect(apply).toHaveBeenCalledExactlyOnceWith(1);
  act(() => button('[aria-label="Back to models"]').click());
  expect(document.activeElement).toBe(search());
  expect(search().value).toBe('opus46');
  expect(active()).toBeUndefined();
  expect(host.querySelector('.model-picker-empty')).not.toBeNull();
});

it('refreshes picker and detail titles when the same free-tier ID changes route or rates', () => {
  const id = 'google/gemma-4-31b-it:free';
  const entry = model({ id, provider: 'openrouter', input_cost_per_mtok: 0, output_cost_per_mtok: 0,
    pricing_unknown: false });
  let provider = entry.provider;
  for (const [updated, title, free] of [
    [entry, 'Gemma 4 31B (free)', true],
    [{ ...entry, output_cost_per_mtok: 3 }, 'Gemma 4 31B', false],
    [{ ...entry, provider: 'proxy', pricing_unknown: true }, 'Gemma 4 31B', false],
    [entry, 'Gemma 4 31B (free)', true],
  ] as const) {
    show({ models: [updated], currentModelId: id, favouriteIds: [] });
    if (updated.provider !== provider) {
      expect(active()).toBeUndefined();
      expect(details().textContent).toContain('This model changed');
      key('ArrowDown');
      provider = updated.provider;
    }
    expect(active()).toBe(id);
    const row = host.querySelector('[role="option"]')!;
    expect(row.querySelector('.model-picker-row-name')?.textContent).toBe(title);
    expect(row.getAttribute('aria-label')).toBe(title + ' — ' + (updated.provider === 'proxy' ? 'Proxy' : 'OpenRouter'));
    expect(row.getAttribute('aria-description')).toContain(id);
    expect(Boolean(row.querySelector('[data-free]'))).toBe(free);
    expect(details().querySelector('strong')?.textContent).toBe(title);
    expect(details().querySelector('.model-details-id')?.textContent).toBe(id);
    if (updated.pricing_unknown) expect(details().textContent).toContain('PricingUnknown');
    if (updated.output_cost_per_mtok) expect(details().textContent).toContain('$3');
  }
});

it('shows exact rates and refuses malformed numbers and pricing flags in the model details', () => {
  const rates = () => Array.from(details().querySelectorAll('[aria-label="Price per million tokens"] dd'),
    (price) => price.textContent);
  show({ models: [{ ...alias, input_cost_per_mtok: 1e-12, output_cost_per_mtok: 0.1234567890123456 }] });
  expect(rates()).toEqual(['$0.000000000001', '$0.1234567890123456']);
  expect(host.querySelector('[data-free]')).toBeNull();
  show({ models: [{ ...alias, input_cost_per_mtok: 0, output_cost_per_mtok: Number.MIN_VALUE }] });
  expect(rates()).toEqual(['$0', '$5e-324']);
  expect(host.querySelector('[data-free]')).toBeNull();
  for (const invalid of [
    { input_cost_per_mtok: NaN }, { output_cost_per_mtok: -0.00001 }, { output_cost_per_mtok: Infinity },
    { pricing_unknown: true }, { pricing_unknown: null }, { pricing_unknown: 0 },
    { pricing_unknown: null, input_cost_per_mtok: 0, output_cost_per_mtok: 0 },
  ]) {
    show({ models: [{ ...alias, ...invalid } as typeof alias] });
    expect(rates()).toEqual([]);
    expect(details().textContent).toContain('PricingUnknown');
    expect(host.querySelector('[data-free]')).toBeNull();
  }
  show({ models: [{ ...alias, input_cost_per_mtok: 0, output_cost_per_mtok: 0 }] });
  expect(rates()).toEqual(['$0', '$0']);
  expect(host.querySelector('[data-free]')).toBeTruthy();
});

it('describes chat-only aliases without pricing claims or lost media labels', () => {
  const gateway = { ...alias, supports_tools: false, pricing_unknown: true,
    input_cost_per_mtok: 0, output_cost_per_mtok: 0 };
  show({ models: [gateway] });
  const row = host.querySelector('[role="option"]')!;
  expect(row.getAttribute('aria-description')).toContain('Chat only');
  expect(row.textContent).toContain('Chat only');
  expect(row.textContent).toContain('PDF');
  expect(row.querySelector('[data-free]')).toBeNull();
  expect(details().textContent).toContain('Chat only');
  expect(details().textContent).toContain('PricingUnknown');
  expect(details().textContent).not.toContain('$0');
  expect(details().textContent).not.toContain('/ 1M');
  show({ models: [{ ...gateway, supports_tools: null, pricing_unknown: undefined }] });
  expect(host.querySelector('[role="option"]')?.textContent).not.toContain('Chat only');
  expect(host.querySelector('[data-free]')).not.toBeNull();
  expect(details().textContent).toContain('/ 1M');
});

it('distinguishes no results from hidden or missing models without inventing plan prices', () => {
  const plan = model({ id: 'big-pickle', provider: 'opencode', input_cost_per_mtok: 0, output_cost_per_mtok: 0,
    reasoning_variants: [], supports_caching: false, supports_thinking: false });
  show({ models: [plan] });
  expect(details().textContent).not.toContain('/ 1M');
  expect(details().textContent).not.toContain('Thinking');
  expect(details().textContent).not.toContain('PDF');
  expect(details().textContent).not.toContain('Reasoning effort');
  type('unavailable unknown');
  key('Enter');
  expect(select).not.toHaveBeenCalled();
  expect(host.querySelector('.model-picker-empty-title')?.textContent).toContain('No models match');
  act(() => button('.model-picker-empty-clear').click());
  expect(search().value).toBe('');
  expect(document.activeElement).toBe(search());
  show({ models: [plan], hiddenModelIds: [plan.id] });
  expect(host.querySelector('.model-picker-empty-hint')?.textContent).toContain('All models are hidden');
  act(() => button('.model-picker-empty-clear').click());
  expect(manage).toHaveBeenCalledOnce();
  const connect = vi.fn();
  show({ models: [], onConnectProvider: connect });
  expect(host.querySelector('.model-picker-empty-hint')?.textContent).toContain('Connect a provider');
  act(() => button('.model-picker-empty-clear').click());
  expect(connect).toHaveBeenCalledOnce();
});

it('keeps a preset unavailable when its old provider reappears behind a different owner of the same id', () => {
  show({ models: [...models, { ...exact, provider: 'unavailable' }] });
  act(() => button('.model-picker-action').click());
  expect(button(slot(3)).disabled).toBe(true);
  hover('[data-preset-slot="3"]', 131);
  expect(details().textContent).toContain('Model or provider unavailable');
  expect(details().textContent).not.toContain('Served by');
  act(() => button(slot(3)).click());
  expect(apply).not.toHaveBeenCalled();
  show({ models: [{ ...exact, provider: 'unavailable' }, ...models] });
  expect(button(slot(3)).disabled).toBe(false);
  act(() => button(slot(3)).click());
  expect(apply).toHaveBeenCalledExactlyOnceWith(3);
});

const bigCatalog = (n = 1200) => Array.from({ length: n }, (_, i) => model({
  provider: 'local', id: 'model-' + String(i).padStart(4, '0'),
  input_media: i % 2 ? { images: ['image/png'], pdf: 'native' } : undefined,
}));
const modelList = () => host.querySelector<HTMLDivElement>('.model-picker-list')!;
const option = (id: string) => host.querySelector<HTMLElement>('[data-model-id="' + id + '"]')!;
const entry = (id: string) => option(id).closest<HTMLElement>('.model-picker-entry')!;
const mounted = () => modelList().querySelectorAll('[role=option]').length;
const scrollModels = (top: number) => act(() => {
  modelList().scrollTop = top;
  modelList().dispatchEvent(new Event('scroll'));
});

it.each([24, 1200])('keeps shortcuts and arrow navigation on a focused action after hovering another of %i models', count => {
  const all = bigCatalog(count);
  show({ models: all, currentModelId: all[0].id, favouriteIds: [] });
  const focused = all[0].id;
  const control = button('[data-favourite-for="' + focused + '"]');
  act(() => control.focus());
  hover('[data-model-id="' + all[3].id + '"]', 15);
  expect(document.activeElement).toBe(control);
  expect(active()).toBe(all[3].id);
  key('f', { ctrlKey: true });
  expect(star).toHaveBeenCalledExactlyOnceWith(focused);
  expect(document.activeElement).toBe(search());
  expect(active()).toBe(focused);
  expect(control.tabIndex).toBe(0);
  act(() => control.focus());
  hover('[data-model-id="' + all[4].id + '"]', 16);
  expect(document.activeElement).toBe(control);
  expect(active()).toBe(all[4].id);
  key('ArrowDown');
  expect(document.activeElement).toBe(search());
  expect(active()).toBe(all[1].id);
  expect(search().getAttribute('aria-activedescendant')).toBe(option(all[1].id).id);
  expect(select).not.toHaveBeenCalled();
});

it('never redirects a clipped focused action to a visible hovered model', () => {
  const all = bigCatalog();
  show({ models: all, currentModelId: all[0].id, favouriteIds: [] });
  const control = button('[data-favourite-for="' + all[0].id + '"]');
  act(() => control.focus());
  scrollModels(52_000);
  hover('[data-model-id="model-1000"]', 42);
  expect(document.activeElement).toBe(control);
  expect(active()).toBe('model-1000');
  vi.spyOn(option(all[0].id), 'getBoundingClientRect').mockReturnValue(new DOMRect(0, -12, 180, 44));
  expect(key('f', { metaKey: true }).defaultPrevented).toBe(true);
  expect(star).not.toHaveBeenCalled();
  expect(select).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(search());
  expect(active()).toBeUndefined();
  key('Enter');
  expect(select).not.toHaveBeenCalled();
});

it.each([true, false])('keeps the action shortcut accessible without nesting buttons in the option (Mac %s)', mac => {
  show({ pickerKeymap: effectiveKeymap({}, mac) });
  const choice = option(alias.id);
  const control = button('[data-favourite-for="' + alias.id + '"]');
  const route = entry(alias.id);
  expect(choice.querySelector('button')).toBeNull();
  expect(route.querySelectorAll('[role="option"]')).toHaveLength(1);
  expect(route.querySelectorAll('.model-picker-star')).toHaveLength(1);
  expect(control.getAttribute('aria-label')).toContain(alias.id);
  expect(entry(exact.id).querySelector('.model-picker-star')?.getAttribute('aria-label')).toContain(exact.id);
  expect(route.querySelector('.model-picker-row-name')?.textContent).toBe(
    option(exact.id).querySelector('.model-picker-row-name')?.textContent);
  expect(choice.getAttribute('aria-description')).toContain((mac ? 'Command' : 'Control') + '+F to remove');
  expect(control.getAttribute('aria-keyshortcuts')).toBe('Control+F Meta+F');
  expect(control.getAttribute('aria-pressed')).toBe('true');
  act(() => control.focus());
  hover('[data-model-id="' + other.id + '"]', 50);
  expect(control.tabIndex).toBe(0);
  expect(button('[data-favourite-for="' + other.id + '"]').tabIndex).toBe(-1);
  const keys = mac ? { metaKey: true } : { ctrlKey: true };
  expect(key('f', { ...keys, isComposing: true }).defaultPrevented).toBe(false);
  expect(key('f', { ...keys, repeat: true }).defaultPrevented).toBe(true);
  expect(star).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(control);
  expect(key('f', keys).defaultPrevented).toBe(true);
  expect(star).toHaveBeenCalledExactlyOnceWith(alias.id);
  expect(document.activeElement).toBe(search());
  expect(active()).toBe(alias.id);
  expect(select).not.toHaveBeenCalled();
});

it.each([24, 1200])('requires a visible choice after scrolling a %i-model list', count => {
  const all = bigCatalog(count);
  show({ models: all, currentModelId: all[0].id, favouriteIds: [], pickerKeymap: effectiveKeymap({}, true) });
  const list = modelList();
  Object.defineProperty(list, 'clientHeight', { value: 208 });
  vi.spyOn(list, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 100, 300, 208));
  const first = count === 24 ? 10 : 1000;
  const point = { bubbles: true, clientX: 45 };
  act(() => { list.dispatchEvent(new WheelEvent('wheel', point)); });
  scrollModels(first * 52);
  expect(active()).toBeUndefined();
  expect(search().hasAttribute('aria-activedescendant')).toBe(false);
  for (let i = first; i < first + 4; i++) {
    const y = (i - first) * 52;
    vi.spyOn(option(all[i].id), 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 100 + y, 300, 52));
  }
  hover('[data-model-id="' + all[first].id + '"]', point.clientX);
  expect(key('Enter').defaultPrevented).toBe(true);
  expect(key('f', { metaKey: true }).defaultPrevented).toBe(true);
  expect(select).not.toHaveBeenCalled();
  expect(star).not.toHaveBeenCalled();
  expect(active()).toBeUndefined();
  key('ArrowDown', { isComposing: true });
  expect(active()).toBeUndefined();
  const next = count === 24 ? first : first + 3;
  if (count === 24) key('ArrowDown');
  else key('p', { ctrlKey: true });
  expect(active()).toBe(all[next].id);
  expect(search().getAttribute('aria-activedescendant')).toBe(option(all[next].id).id);
  key('Enter', { repeat: true });
  expect(select).not.toHaveBeenCalled();
  key('Enter');
  expect(select).toHaveBeenCalledExactlyOnceWith(all[next].id);
});

it('rechecks a clipped favourite before scroll delivery and starts fresh on filtering', () => {
  show({ recentModels: [exact] });
  const selected = option(alias.id);
  vi.spyOn(selected, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, -12, 180, 44));
  act(() => button('[data-favourite-for="' + alias.id + '"]').focus());
  expect(key(' ').defaultPrevented).toBe(true);
  expect(document.activeElement).toBe(search());
  expect(key('Enter').defaultPrevented).toBe(true);
  show({ recentModels: [other, exact] });
  key('f', { ctrlKey: true });
  key('Enter');
  expect(active()).toBeUndefined();
  expect(select).not.toHaveBeenCalled();
  expect(star).not.toHaveBeenCalled();
  type(exact.id);
  expect(active()).toBe(exact.id);
  key('Enter');
  expect(select).toHaveBeenCalledExactlyOnceWith(exact.id);
});

it('mounts a bounded large list and keeps the active descendant through scroll, filter, End and Home', () => {
  const all = bigCatalog();
  show({ models: all, currentModelId: all[0].id, favouriteIds: [] });
  Object.defineProperty(modelList(), 'clientHeight', { value: 350 });
  scrollModels(0);
  expect(mounted()).toBeLessThan(30);
  expect(entry(all[0].id).style.height).toBe('44px');
  expect(entry(all[1].id).style.height).toBe('60px');
  expect(option(all[1].id).querySelector('.model-media-label')?.textContent).toContain('Native PDF');
  key('PageDown');
  expect(active()).toBe(all[5].id);
  key('PageUp');
  expect(active()).toBe(all[0].id);
  scrollModels(52_000);
  expect(mounted()).toBeLessThan(30);
  expect(entry(all[1000].id).style.top).toBe('52000px');
  expect(option(all[1000].id).getAttribute('aria-posinset')).toBe('1001');
  expect(option(all[1000].id).getAttribute('aria-setsize')).toBe('1200');
  expect(option(all[0].id).id).toBe(search().getAttribute('aria-activedescendant'));
  expect(option(all[12].id)).toBeNull();
  scroll.mockClear();
  show({ models: all.map((item) => ({ ...item })), currentModelId: all[0].id, favouriteIds: [] });
  expect(scroll).not.toHaveBeenCalled();
  expect(entry(all[1000].id).style.top).toBe('52000px');
  expect(key('End').defaultPrevented).toBe(true);
  expect(active()).toBe(all[1199].id);
  expect(option(all[1199].id).id).toBe(search().getAttribute('aria-activedescendant'));
  expect(entry(all[1199].id).style.top).toBe('62340px');
  key('Enter', { isComposing: true });
  expect(select).not.toHaveBeenCalled();
  type('model-0576');
  expect(mounted()).toBe(1);
  expect(modelList().hasAttribute('data-windowed')).toBe(false);
  expect(active()).toBe('model-0576');
  type('');
  expect(active()).toBe(all[1199].id);
  key('Home');
  expect(active()).toBe(all[0].id);
  key('Enter');
  expect(select).toHaveBeenCalledWith(all[0].id);
});

it('keeps the focused star across scrolling and retires a reassigned catalog route before activation', () => {
  const all = bigCatalog();
  const selected = all[3].id;
  const props = { models: all, currentModelId: selected, favouriteIds: [selected] };
  show(props);
  const control = button('[data-favourite-for="' + selected + '"]');
  act(() => control.focus());
  scrollModels(52_000);
  hover('[data-model-id="model-1000"]', 42);
  expect(active()).toBe('model-1000');
  expect(control.isConnected).toBe(true);
  expect(document.activeElement).toBe(control);
  expect(mounted()).toBeLessThan(35);
  act(() => control.click());
  expect(star).toHaveBeenCalledExactlyOnceWith(selected);
  expect(select).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(search());
  act(() => control.focus());
  const replaced = all.map((row) => row.id === selected ? { ...row, provider: 'other' } : row);
  show({ ...props, models: replaced });
  expect(document.activeElement).toBe(search());
  expect(control.isConnected).toBe(false);
  expect(active()).toBeUndefined();
  expect(search().hasAttribute('aria-activedescendant')).toBe(false);
  key('Enter');
  expect(select).not.toHaveBeenCalled();
  key('ArrowDown');
  expect(active()).toBe(selected);
  key('Enter');
  expect(select).toHaveBeenCalledExactlyOnceWith(selected);
});

it('reserves a third line for recording conflicts on releases without explicit media support', () => {
  const all = bigCatalog(260).map((item) => ({
    ...item, release: { name: 'Star Light', family: 'night-sky', released: '2026-03-17' },
  }));
  const props = { models: all, currentModelId: all[0].id, favouriteIds: [] };
  show(props);
  expect(entry(all[0].id).style.height).toBe('44px');
  show({ ...props, staged: { images: [], documents: 0, encodedBytes: 0, recordings: ['audio/mpeg'] } });
  expect(entry(all[0].id).style.height).toBe('60px');
  expect(option(all[0].id).textContent).toContain('Audio is unsupported.');
  expect(entry(all[1].id).style.top).toBe('60px');
  type('night-sky');
  key('End');
  expect(active()).toBe(all[259].id);
  expect(mounted()).toBeLessThan(20);
  expect(entry(all[259].id).style.top).toBe(259 * 60 + 'px');
  expect(details().querySelector('time')?.dateTime).toBe('2026-03-17');
  show(props);
  expect(entry(all[0].id).style.height).toBe('44px');
});

it('keeps the full list in reading mode and restores the cursor across model folds and mode changes', () => {
  const all = bigCatalog(192);
  const props = { models: all, currentModelId: all[191].id, favouriteIds: [] };
  show({ ...props, readingKeys: true });
  expect(mounted()).toBe(192);
  expect(modelList().hasAttribute('data-windowed')).toBe(false);
  expect(active()).toBe(all[191].id);
  show(props);
  expect(mounted()).toBeLessThan(20);
  expect(active()).toBe(all[191].id);
  act(() => fold('local').focus());
  key('ArrowLeft');
  expect(mounted()).toBe(0);
  expect(search().hasAttribute('aria-activedescendant')).toBe(false);
  expect(document.activeElement).toBe(fold('local'));
  key('ArrowRight');
  expect(mounted()).toBeLessThan(20);
  expect(active()).toBe(all[191].id);
  key('ArrowRight');
  expect(document.activeElement).toBe(search());
  expect(active()).toBe(all[0].id);
  show({ ...props, readingKeys: true });
  expect(mounted()).toBe(192);
  expect(active()).toBe(all[0].id);
  show({ ...props, models: all.slice(0, 128) });
  expect(mounted()).toBe(128);
  expect(entry(all[0].id).style.height).toBe('');
  expect(star).not.toHaveBeenCalled();
  expect(select).not.toHaveBeenCalled();
});

it('shows release details while keeping equal published names on separate actionable routes', () => {
  const release = { name: 'Nébuleuse 3.2', released: '2024-02-29', family: 'night-sky' };
  const first = { ...exact, id: 'opaque-first', release };
  const second = { ...first, id: 'opaque-second', release: { ...release, released: '2025-10-02' } };
  const named = { ...exact, id: 'night-sky' };
  show({ models: [first, second, named], currentModelId: first.id, favouriteIds: [second.id] });
  type('3.2 NÉBULEUSE');
  expect(active()).toBe(first.id);
  expect(option(first.id).querySelector('.model-picker-row-name')?.textContent).toBe(release.name);
  expect(option(first.id).getAttribute('aria-label')).toBe(release.name + ' — OpenAI');
  expect(option(first.id).getAttribute('aria-description')).toContain(first.id);
  expect(option(second.id).getAttribute('aria-description')).toContain(second.id);
  expect(entry(first.id).querySelector('.model-picker-star')?.getAttribute('aria-label')).toContain(first.id);
  expect(entry(second.id).querySelector('.model-picker-star')?.getAttribute('aria-label')).toContain(second.id);
  expect(modelList().querySelector('[role="option"] button')).toBeNull();
  expect(details().textContent).toContain('Familynight-sky');
  expect(details().querySelector('time')?.dateTime).toBe('2024-02-29');
  expect(details().querySelector('.model-details-id')?.textContent).toBe(first.id);
  key('Home');
  expect(active()).toBe(second.id);
  expect(details().querySelector('time')?.textContent).toBe('2025-10-02');
  key('f', { ctrlKey: true });
  expect(star).toHaveBeenCalledExactlyOnceWith(second.id);
  type('night-sky');
  expect(active()).toBe(named.id);
  expect(details().querySelector('time')).toBeNull();
  expect(details().textContent).not.toContain('Family');
  key('Enter');
  expect(select).toHaveBeenCalledExactlyOnceWith(named.id);
});

it('never redirects a lost release match to a different provider and honors a fresh query', () => {
  const release = { name: '星雲 2', released: '2025-05-15', family: '蒼穹' };
  const a = { ...exact, release };
  const b = { ...alias, release };
  show({ models: [a, b] });
  type('蒼穹');
  expect(active()).toBe(a.id);
  expect(details().textContent).toContain('星雲 2');
  show({ models: [{ ...a, release: undefined }, b] });
  expect(active()).toBeUndefined();
  key('Enter');
  expect(select).not.toHaveBeenCalled();
  type('星雲');
  expect(active()).toBe(b.id);
  key('Enter');
  expect(select).toHaveBeenCalledExactlyOnceWith(b.id);
});

it('keeps the active model name short and exposes route, state and capability details separately', () => {
  show();
  const option = host.querySelector('[data-model-id="openai/gpt-6.3-sol"]')!;
  expect(option.getAttribute('role')).toBe('option');
  const name = option.querySelector('.model-picker-row-name')!.textContent;
  expect(option.getAttribute('aria-label')).toBe(name + ' — OpenRouter');
  const detail = option.getAttribute('aria-description');
  expect(detail).toContain(alias.id);
  expect(detail).toContain('Current model');
  expect(detail).toContain('Favourite');
  expect(detail).toContain('200k context');
  expect(detail).toContain(option.querySelector('.model-media-label')!.textContent);
  expect(detail).not.toContain('Remove');
});

const effort = (id: string) => button('.model-details-effort [data-effort="' + id + '"]');

it('chooses the highlighted route and effort together without taking edits, IME or ordinary Enter', () => {
  show();
  type(exact.id);
  search().setSelectionRange(0, 2, 'backward');
  expect(key('ArrowRight').defaultPrevented).toBe(false);
  search().setSelectionRange(exact.id.length, exact.id.length);
  expect(key('ArrowRight', { ctrlKey: true }).defaultPrevented).toBe(false);
  expect(key('ArrowRight', { isComposing: true }).defaultPrevented).toBe(false);
  key('ArrowRight', { repeat: true });
  expect(document.activeElement).toBe(search());
  expect(key('ArrowRight').defaultPrevented).toBe(true);
  expect(document.activeElement).toBe(effort('default'));
  expect(key('Enter', { isComposing: true }).defaultPrevented).toBe(true);
  expect(key('Enter', { repeat: true }).defaultPrevented).toBe(true);
  expect(key(' ', { altKey: true }).defaultPrevented).toBe(true);
  key('ArrowDown');
  expect(document.activeElement).toBe(effort('low'));
  key('End');
  expect(document.activeElement).toBe(effort('max'));
  key('ArrowRight');
  expect(document.activeElement).toBe(effort('default'));
  key('Escape');
  expect(document.activeElement).toBe(search());
  expect(dismiss).not.toHaveBeenCalled();
  expect(select).not.toHaveBeenCalled();
  type(exact.id);
  act(() => button('.model-picker-effort').click());
  hover('[data-model-id="' + alias.id + '"]', 98);
  expect(active()).toBe(exact.id);
  const route = { id: exact.id, provider: exact.provider };
  act(() => effort('high').click());
  expect(select).toHaveBeenCalledExactlyOnceWith(exact.id,
    { query: exact.id, providerFilter: null, cursor: route, collapsed: new Set() },
    { modelId: exact.id, provider: exact.provider, effort: 'high' });
  expect(star).not.toHaveBeenCalled();
  expect(apply).not.toHaveBeenCalled();
});

it('shows only a current-model marker, supports Default and keeps preset previews read-only', () => {
  show();
  key('ArrowRight');
  expect(document.activeElement).toBe(effort('high'));
  expect(effort('high').getAttribute('aria-current')).toBe('true');
  expect(effort('default').getAttribute('aria-label')).toContain(alias.id);
  act(() => effort('default').click());
  expect(select).toHaveBeenCalledExactlyOnceWith(alias.id, expect.anything(),
    { provider: alias.provider, modelId: alias.id, effort: null });
  act(() => button('.model-picker-action').click());
  expect(effort('high')).toBeNull();
  expect(details().querySelector('li[aria-current]')?.textContent).toBe('Low');
});

it('offers only the advertised Default and never manufactures a missing variant', () => {
  const only = { ...exact, reasoning_variants: [exact.reasoning_variants[0]] };
  show({ models: [only], favouriteIds: [] });
  key('ArrowRight');
  expect(document.activeElement).toBe(effort('default'));
  expect(effort('low')).toBeNull();
  act(() => effort('default').click());
  expect(select).toHaveBeenCalledExactlyOnceWith(exact.id, expect.anything(),
    { provider: exact.provider, modelId: exact.id, effort: null });
  show({ models: [{ ...only, reasoning_variants: [] }], favouriteIds: [] });
  expect(effort('default')).toBeNull();
  expect(button('.model-picker-effort')).toBeNull();
});

it('preserves the highlighted route while crossing rows toward effort, but honours a deliberate pause', () => {
  show();
  const menu = details();
  const origin = option(alias.id);
  const next = option(exact.id);
  const move = (el: Element, x: number, y: number) => act(() => {
    el.dispatchEvent(new MouseEvent('mousemove', { bubbles: true, clientX: x, clientY: y }));
  });
  vi.spyOn(menu, 'getBoundingClientRect').mockReturnValue(new DOMRect(440, 0, 260, 480));
  const original = Object.getOwnPropertyDescriptor(document, 'elementFromPoint');
  Object.defineProperty(document, 'elementFromPoint', { configurable: true, value: () => next });
  vi.useFakeTimers();
  try {
    move(origin, 20, 40);
    move(next, 345, 120);
    expect(active()).toBe(alias.id);
    move(menu, 471, 150);
    act(() => { vi.advanceTimersByTime(450); });
    expect(active()).toBe(alias.id);
    move(origin, 100, 40);
    move(next, 330, 125);
    act(() => { vi.advanceTimersByTime(100); });
    expect(active()).toBe(alias.id);
    act(() => { vi.advanceTimersByTime(250); });
    expect(active()).toBe(exact.id);
    expect(select).not.toHaveBeenCalled();
  } finally {
    vi.useRealTimers();
    if (original) Object.defineProperty(document, 'elementFromPoint', original);
    else Reflect.deleteProperty(document, 'elementFromPoint');
  }
});

it.each([24, 1200])('does not choose an effort for a stale or scrolled route among %i models', count => {
  const all = bigCatalog(count);
  const props = { models: all, currentModelId: all[0].id, favouriteIds: [] };
  show(props);
  const high = effort('high');
  act(() => high.focus());
  vi.spyOn(option(all[0].id), 'getBoundingClientRect').mockReturnValue(new DOMRect(0, -9, 190, 44));
  act(() => high.click());
  expect(select).not.toHaveBeenCalled();
  expect(active()).toBeUndefined();
  expect(document.activeElement).toBe(search());
  type(all[1].id);
  const old = effort('low');
  expect(old).toBeTruthy();
  show({ ...props, models: [all[0], { ...all[1], provider: 'replacement' }] });
  expect(old.isConnected).toBe(false);
  act(() => old.click());
  expect(effort('low')).toBeNull();
  show({ ...props, models: [...all, { ...all[1], provider: 'replacement' }] });
  expect(effort('low')).toBeNull();
  show(props);
  const hidden = effort('high');
  act(() => hidden.focus());
  vi.spyOn(hidden, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, -2, 50, 27));
  expect(key('Enter').defaultPrevented).toBe(true);
  act(() => hidden.click());
  expect(select).not.toHaveBeenCalled();
  show({ ...props, hiddenModelIds: [all[1].id] });
  expect(hidden.isConnected).toBe(false);
  act(() => hidden.click());
  expect(select).not.toHaveBeenCalled();
});
