import { beforeEach, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { clearBrowserSelection } from '../contract';

vi.mock('@tauri-apps/api/core', async (original) => ({
  ...await original<typeof import('@tauri-apps/api/core')>(),
  invoke: vi.fn(),
}));

const page = { tab_id: 'tab_selection', navigation: 14, url: 'https://example.test/' };

beforeEach(() => { vi.mocked(invoke).mockReset().mockResolvedValue(undefined); });

it('never sends an unowned clear to a legacy browser', async () => {
  await clearBrowserSelection();
  await clearBrowserSelection(page);
  await clearBrowserSelection({ ...page, capture: '' });
  expect(invoke).not.toHaveBeenCalled();
});

it('sends the exact selection capture separately from the unchanged page owner', async () => {
  const capture = 'f96855e2-3b03-4fc2-813a-6f2af63e490c';
  await clearBrowserSelection({ ...page, capture });
  expect(invoke).toHaveBeenCalledExactlyOnceWith('browser_clear_selection', { page, capture });
});
