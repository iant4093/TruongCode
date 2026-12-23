import { expect, it } from 'vitest';
import type { SettingsOverview } from '../contract';
import { languageServerStatus } from '../lib/languageServers';
import { hasOptInState } from '../lib/localFeatures';
import { paletteResults } from '../lib/palette';
import { searchSettings } from '../lib/settingsSearch';

const workspace = 'C:/work/project';
const rust = { id: 'rust-analyzer', extensions: ['rs'], disabled: false };
const python = { id: 'python', extensions: ['py', 'pyi'], disabled: true };
const valid = {
  lsp_navigation: false, lsp_navigation_locked: false, lsp_navigation_blocked: false,
  lsp_navigation_workspace: workspace, language_servers: [rust, python],
};
const parse = (change: Record<string, unknown>, owner = workspace) =>
  languageServerStatus({ ...valid, ...change } as SettingsOverview, owner);

it('projects configured routes, including reserved extensions, from one exact live owner', () => {
  const empty = { id: 'old', extensions: [], disabled: true };
  const route = { id: 'C++', extensions: ['c++', 'cpp', 'c-xx_2'], disabled: false };
  const servers = [{ ...rust, command: '/private', options: { secret: 'private' } }, python, empty, route];
  const result = parse({ language_servers: servers, lsp_navigation_locked: true, lsp_navigation: true });
  expect(result).toEqual({ workspace, enabled: true, blocked: false, locked: true, servers: [rust, python, empty, route] });
  expect(result?.servers[0]?.extensions).not.toBe(rust.extensions);
  expect(parse({ lsp_navigation_workspace: '//files/owner/repo' }, '//files/owner/repo')).not.toBeNull();
  expect(parse({ lsp_navigation_workspace: '/repo' }, '/repo')).not.toBeNull();
  for (const path of ['', '../else', '/tmp/../repo', 'drive', 'C:/different', '//unknown', '/tmp/\u202e']) {
    expect(parse({}, path)).toBeNull();
    if (path !== 'C:/different') expect(parse({ lsp_navigation_workspace: path }, path)).toBeNull();
  }
});

it('a project may veto navigation even with the global switch off', () => {
  const blocked = { ...valid, lsp_navigation_blocked: true };
  expect(hasOptInState(blocked as SettingsOverview, 'lsp_navigation')).toBe(true);
  expect(parse(blocked)).toMatchObject({ enabled: false, blocked: true });
  expect(parse({ ...blocked, language_servers: [python] })).toMatchObject({ servers: [python] });
  expect(parse({ ...blocked, language_servers: [] })).toMatchObject({ servers: [] });
  expect(parse({ language_servers: [python] })).toBeNull();
});

it('requires a complete and consistent overview before advertising language tools', () => {
  expect(languageServerStatus(null, workspace)).toBeNull();
  for (const field of Object.keys(valid)) {
    for (const malformed of [undefined, null, 'false', 1]) expect(parse({ [field]: malformed })).toBeNull();
  }
  for (const field of ['openai_decisions_workspace', 'google_decisions_workspace', 'compatible_skills_workspace']) {
    expect(parse({ [field]: '/else' })).toBeNull();
  }
  for (const invalid of [
    null, {}, rust, { ...rust, id: 'new' }, { ...python, disabled: 'yes' },
    ...['', '../bin', '.rust', 'x:y', 'a\n', 'a ', '字', 'x'.repeat(65)].map((id) => ({ ...python, id })),
    ...[[], {}, null, ['py', 'py'], ['..'], ['.js'], ['A'], [1], ['x'.repeat(65)], ['\u202e']].map((extensions) =>
      ({ ...python, disabled: false, extensions })),
  ]) expect(parse({ language_servers: [rust, invalid] })).toBeNull();
});

it('accepts the bounded native catalog and rejects an extra extension or server', () => {
  const routes = Array.from({ length: 35 }, (_, n) => ({
    id: String(n).padStart(64, 'a'), disabled: false,
    extensions: Array.from({ length: 64 }, (_, i) => [n, i].join('_').padStart(64, 'z')),
  }));
  expect(parse({ language_servers: routes })?.servers).toEqual(routes);
  expect(parse({ language_servers: [...routes, rust] })).toBeNull();
  routes[0]!.extensions.push('extra');
  expect(parse({ language_servers: routes })).toBeNull();
});

it('reveals only the static Preferences target for supported settings and palette searches', () => {
  const setting = { label: 'Language server navigation', tab: 'preferences' };
  for (const query of ['lsp', 'go to definition', 'outline', 'language servers']) {
    expect(searchSettings(query, true).flat()[0]).toMatchObject(setting);
    expect(searchSettings(query).flat()).not.toContainEqual(expect.objectContaining(setting));
    for (const mode of ['all', 'quick'] as const) {
      const options = (showLanguageServers: boolean, settingsBlocked?: string) =>
        paletteResults([], [], query, [], [], { mode, includeSettings: true, showLanguageServers, settingsBlocked })
          .entries.filter((entry) => entry.kind === 'setting');
      expect(options(false)).toEqual([]);
      expect(options(true, 'Busy')[0]).toMatchObject({ setting, disabledReason: 'Busy' });
    }
  }
  expect(searchSettings('rust-analyzer', true)).toEqual([]);
});
