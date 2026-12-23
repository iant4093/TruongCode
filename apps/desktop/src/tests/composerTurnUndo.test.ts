import { expect, it } from 'vitest';
import { buildDesktopCommands, desktopAction, filterCommandPopup, turnCommand } from '../lib/composer';

it.each(['undo', 'redo'])('keeps /%s file-specific and requires an unambiguous turn argument', name => {
  const cmd = '/' + name;
  expect(desktopAction(cmd)).toEqual({ name, words: '' });
  expect(turnCommand(cmd + ' ')).toBeNull();
  const list = buildDesktopCommands(null);
  const results = filterCommandPopup(list, name);
  expect(results[0]?.name).toBe(name);
  expect(results[1]?.name).toBe(name + ' turn');
  expect(filterCommandPopup(list, '').some(row => row.name === name + ' turn')).toBe(false);
  const custom = list.map(row => row.name === name ? { ...row, builtin: false, template: 'custom' } : row);
  expect(filterCommandPopup(custom, name).map(row => row.name)).not.toContain(name + ' turn');
  for (const input of [cmd + ' turn', cmd + '   turn ', cmd.toUpperCase() + ' TURN']) {
    expect(turnCommand(input)).toBe(name);
    expect(desktopAction(input)).toEqual({ name, words: 'turn' });
  }
  for (const suffix of [' turns', ' turn 2', '=turn', ' turn\n', '\tturn', ' t\u200burn', ' turn\u202e']) {
    expect(desktopAction(cmd + suffix)?.error).toBeTruthy();
    expect(turnCommand(cmd + suffix)).toBeNull();
  }
  for (const input of ['explain ' + cmd + ' turn', cmd + '-turn', cmd + 'turn', '/rename turn']) {
    expect(turnCommand(input)).toBeNull();
  }
});
