import { expect, it } from 'vitest';
import { paletteSettings, searchSettings } from '../lib/settingsSearch';

it('finds empty Enter queue review independently from queued follow-up behavior', () => {
  const hit = { group: 'Preferences', tab: 'preferences', label: 'Review queued prompt with Enter' };
  expect(searchSettings('empty enter steer').flat()).toEqual([hit]);
  expect(paletteSettings('settings queued enter')).toContainEqual(hit);
  expect(searchSettings('follow-up behavior')[0][0].label).toBe('Follow-up behavior');
});

it('finds the Inbox attention control by request and unread terms from either settings surface', () => {
  const hit = { group: 'Preferences', tab: 'preferences', label: 'Needs attention' };
  for (const query of ['needs attention', 'inbox unread', 'approvals questions', 'permission requests']) {
    expect(searchSettings(query).flat()).toContainEqual(hit);
    expect(paletteSettings('settings ' + query)).toContainEqual(hit);
    expect(searchSettings(query, false, 'inbox').flat()).toContainEqual({ ...hit, group: 'Layout' });
  }
});

it('indexes only the three display panels and hides Sidebar in the top layout', () => {
  const display = (query: string) => searchSettings(query, false, 'side').flat();
  expect(display('layout').map(hit => [hit.group, hit.label])).toEqual([
    ['Layout', 'Interface layout'], ['Layout', 'Sidebar'], ['Layout', 'Needs attention'],
    ['Layout', 'Remember panels per chat'],
  ]);
  expect(display('timeline').map(hit => hit.label)).toEqual([
    'Timeline detail', 'Timeline width', 'High readability', 'Turn tokens', 'Wrap code blocks',
    'Wrap file lines', 'Wrap prose lines', 'Collapse long messages', 'Find previews',
    'Scroll to bottom on send', 'Remember reading position',
  ]);
  for (const term of ['high readability', 'larger text', 'prose spacing']) {
    const hit = { group: 'Timeline', tab: 'timeline', label: 'High readability' };
    expect(display(term)).toEqual([hit]);
    expect(paletteSettings(term)).toEqual([hit]);
  }
  expect(display('appearance')).toHaveLength(8);
  expect(display('timeline width')[0].label).toBe('Timeline width');
  expect(display('Ｃｏｄｅ ｆｏｎｔ')[0].label).toBe('Code Font');
  for (const query of ['credential', 'shortcut', 'terminal', 'mcp', 'editor cursor', 'snooze', 'tray', 'secrets']) {
    expect(display(query)).toEqual([]);
  }
  expect(searchSettings('sidebar', false, 'inbox').flat()[0].group).toBe('Layout');
  expect(searchSettings('sidebar', false, 'top')).toEqual([]);
  expect(searchSettings('sidebar').flat()[0].group).toBe('Preferences');
});

it('finds installed language formatters through both settings and the command palette', () => {
  const hit = { group: 'Preferences', tab: 'preferences', label: 'Format on edit' };
  for (const program of ['clang-format', 'ktlint', 'terraform', 'ocamlformat', 'nixfmt', 'oxfmt']) {
    expect(searchSettings(program).flat()).toEqual([hit]);
    expect(paletteSettings('settings ' + program)).toContainEqual(hit);
  }
});
