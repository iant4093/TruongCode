// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { InstalledHighlights } from '../components/InstalledHighlights';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('displays passive, selectable packaged subjects only after the exact installed version is available', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const items = ['<img src="https://example.org/">', '[notes](file:///tmp/notes)', '<button>Run</button>'];
  vi.stubEnv('PROD', true);
  vi.stubEnv('VITE_TRUONGCODE_INSTALLED', btoa(JSON.stringify({ version: '1.0.7', items })));
  const render = (version: string | null) => act(async () => {
    root.render(createElement(InstalledHighlights, { version }));
  });
  try {
    await render(null);
    expect(host.childElementCount).toBe(0);
    await render('1.0.7');
    const list = host.querySelector('ul')!;
    expect(Array.from(list.querySelectorAll('li'), node => node.textContent)).toEqual(items);
    expect(host.querySelector('img, a, button, script, input, [href], [src]')).toBeNull();
    expect(list.tabIndex).toBe(0);
    list.focus();
    expect(document.activeElement).toBe(list);
    await render('1.0.8');
    expect(host.childElementCount).toBe(0);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    vi.unstubAllEnvs();
  }
});
