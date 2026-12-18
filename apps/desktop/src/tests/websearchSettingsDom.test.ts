// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { WebSearchSettings, type WebSearchPreferencesProps } from '../components/WebSearchSettings';
import { testWebsearch } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { validateWebsearchQuery } from '../lib/websearch';

vi.mock('../contract', () => ({ testWebsearch: vi.fn() }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let host: HTMLDivElement;
const save = vi.fn();
function render(props: Partial<WebSearchPreferencesProps> = {}) {
  act(() => root.render(createElement(WebSearchSettings, {
    provider: 'auto', ready: true, pending: false, providerError: null,
    tavilyKeySet: true, exaKeySet: false, locked: false, onSetProvider: save, ...props,
  })));
}
beforeEach(() => {
  vi.resetAllMocks();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  render();
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});
function input() { return host.querySelector('input')!; }
function button() { return host.querySelector<HTMLButtonElement>('button[type=submit]')!; }

it('shows key presence and saves the selection only on change', () => {
  expect(host.querySelector('[data-key="TAVILY_API_KEY"]')?.getAttribute('data-key-set')).toBe('true');
  expect(host.querySelector('[data-key="EXA_API_KEY"]')?.getAttribute('data-key-set')).toBe('false');
  const select = host.querySelector('select')!;
  expect(save).not.toHaveBeenCalled();
  act(() => {
    select.value = 'exa';
    select.dispatchEvent(new Event('change', { bubbles: true }));
  });
  expect(save).toHaveBeenCalledWith('exa');
  act(() => setFieldValue(input(), 'test', 4));
  render({ pending: true });
  expect(select.disabled && button().disabled).toBe(true);
  render({ locked: true });
  expect(select.disabled && button().disabled).toBe(true);
  expect(testWebsearch).not.toHaveBeenCalled();
});

it('tests explicitly, shows fallback as text and clears stale results', async () => {
  vi.mocked(testWebsearch).mockResolvedValue({
    provider: 'exa', fallback: true, fallback_note: 'Tavily unavailable',
    results_count: 1, top: [{ title: '<img src=x>', url: 'https://example.org' }], latency_ms: 45,
  });
  expect(button().disabled).toBe(true);
  act(() => setFieldValue(input(), '  topic  ', 9));
  await act(async () => button().click());
  expect(testWebsearch).toHaveBeenCalledWith('topic', 'auto');
  expect(host.textContent).toContain('Fallback used');
  expect(host.textContent).toContain('45 ms');
  expect(host.textContent).toContain('<img src=x>');
  expect(host.querySelector('img')).toBeNull();
  render({ provider: 'tavily' });
  expect(host.querySelector('[data-testid=websearch-test-result]')).toBeNull();
});

it('validates Unicode by code point and retries a failed test', async () => {
  expect(validateWebsearchQuery('🦀'.repeat(200)).ok).toBe(true);
  expect(validateWebsearchQuery('a\u0085b').ok).toBe(false);
  vi.mocked(testWebsearch).mockRejectedValueOnce('Offline').mockResolvedValueOnce({
    provider: 'tavily', fallback: false, fallback_note: null, results_count: 0, top: [], latency_ms: 1,
  });
  act(() => setFieldValue(input(), '🦀'.repeat(201), 402));
  expect(input().value).toBe('🦀'.repeat(200));
  await act(async () => button().click());
  expect(host.textContent).toContain('Offline');
  await act(async () => host.querySelector<HTMLButtonElement>('[data-testid=websearch-test-retry]')!.click());
  expect(host.textContent).toContain('No results found');
  expect(testWebsearch).toHaveBeenCalledTimes(2);
});
