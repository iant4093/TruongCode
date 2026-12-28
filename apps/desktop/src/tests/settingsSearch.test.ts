import { expect, it } from 'vitest';
import { paletteSettings, searchSettings } from '../lib/settingsSearch';

it('finds empty Enter queue review independently from queued follow-up behavior', () => {
  const hit = { group: 'Preferences', tab: 'preferences', label: 'Review queued prompt with Enter' };
  expect(searchSettings('empty enter steer').flat()).toEqual([hit]);
  expect(paletteSettings('settings queued enter')).toContainEqual(hit);
  expect(searchSettings('follow-up behavior')[0][0].label).toBe('Follow-up behavior');
});
