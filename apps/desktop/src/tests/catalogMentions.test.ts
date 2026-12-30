import { expect, it } from 'vitest';
import {
  catalogMatches, currentCatalogModel, currentCatalogProject, modelCatalog, projectCatalog,
} from '../lib/catalogMentions';
import { model } from './fixtures';

const release = { name: 'Atlas Pro', released: '2025-05-03' };
const atlas = model({ id: 'atlas-v2', provider: 'sample', release });
const alias = model({ id: 'vendor/atlas-v2:free', provider: 'gateway', release });
const sonnet = model();
const entries = modelCatalog([atlas, alias, sonnet]);

const demo = { path: '/private/host/hidden-folder', name: 'Café Nova' };
const other = { path: 'C:/work/private', name: 'Nova client' };

it('matches only displayed project names, never their path, basename or host', () => {
  const labels = projectCatalog([demo, other, { path: '//server/share/opaque', name: 'A B' }]);
  expect(catalogMatches(labels, 'cafe\u0301n')).toEqual([
    { kind: 'project', id: demo.path, text: 'Project “Café Nova”' },
  ]);
  expect(catalogMatches(labels, 'NOVA').map(item => item.text))
    .toEqual(['Project “Nova client”', 'Project “Café Nova”']);
  for (const term of [demo.path, other.path, 'private', 'server', 'host', 'hidden-folder', 'opaque', 'a/b', 'a:b']) {
    expect(catalogMatches(labels, term), term).toEqual([]);
  }
});

it('omits ambiguous projects across the entire listing, including normalized names beyond the displayed limit', () => {
  const rows = Array.from({ length: 500 }, (_, i) => ({ path: '/local/' + i, name: 'Atlas ' + i }));
  const catalog = projectCatalog([demo, other, ...rows, { path: '/elsewhere', name: 'CAFE\u0301 NOVA' }]);
  expect(catalogMatches(catalog, '')).toHaveLength(6);
  expect(catalogMatches(catalog, 'nova').map(item => item.id)).toEqual([other.path]);
  expect(catalogMatches(catalog, 'atlas499')[0]?.id).toBe('/local/499');
  expect(projectCatalog([demo, { ...demo, name: 'Alias' }])).toEqual([]);
  expect(projectCatalog([other, { path: '/elsewhere', name: 'Ｎova client' }])).toEqual([]);
});

it('requires the exact current project behind a name, with no cross-kind reuse', () => {
  const item = projectCatalog([demo])[0].item;
  expect(currentCatalogProject(item, [other, { ...demo }])).toBe(true);
  expect(currentCatalogProject(item)).toBe(false);
  expect(currentCatalogProject(item, [other])).toBe(false);
  expect(currentCatalogProject(item, [{ ...demo, name: 'Café Nova 2' }])).toBe(false);
  expect(currentCatalogProject(item, [{ ...demo, path: '/elsewhere' }])).toBe(false);
  expect(currentCatalogProject(item, [demo, { ...other, name: demo.name }])).toBe(false);
  expect(currentCatalogProject({ ...item, kind: 'model' }, [demo])).toBe(false);
});

it('excludes directories, malformed identifiers, control characters and protected labels from the visible rows', () => {
  for (const path of ['', 'global', '/tmp/../other', '/two//separators', '//bare', '/bad\u202e', '/x'.repeat(3000)]) {
    expect(projectCatalog([{ ...demo, path }]), path).toEqual([]);
  }
  for (const name of ['', ' ', 'name\nnext', 'name\u202e', 'name\u200b', 'x'.repeat(129), '/dir/name',
    'C:/dir', '\\\\server\\share', '$HOME', '%USERPROFILE%', '../name', '@root', '/cd', '!cmd', 'foo#1',
    'sk-synthetic-only', 'Test ghp_sample', 'https://private', '.env', 'name   changed']) {
    expect(projectCatalog([{ ...demo, name }]), name).toEqual([]);
  }
});

it('keeps distinct visible routes even with identical names, with no command or mention syntax', () => {
  expect(catalogMatches(entries, 'atlaspro')).toEqual([
    { kind: 'model', id: atlas.id, text: 'Model Atlas Pro (sample · atlas-v2)' },
    { kind: 'model', id: alias.id, text: 'Model Atlas Pro (gateway · vendor/atlas-v2:free)' },
  ]);
  expect(catalogMatches(entries, 'GATEWAY/vendor/atlas-v2:free')[0]?.id).toBe(alias.id);
  expect(catalogMatches(entries, 'gateway')[0]?.id).toBe(alias.id);
  expect(catalogMatches(entries, 'snnt')[0]?.text).toBe('Model Claude Sonnet 4.5 (anthropic · claude-sonnet-4-5)');
  expect(catalogMatches(entries, '')).toHaveLength(3);
  expect(catalogMatches(entries, 'Atlas Pro')).toEqual(catalogMatches(entries, 'AtlasPro'));
});

it('caps the group but finds a later exact ID first and keeps stable ranking for equal names', () => {
  const pool = Array.from({ length: 5000 }, (_, i) => model({ id: 'atlas-' + i, release }));
  const catalog = modelCatalog([...pool, atlas, { ...atlas, provider: 'second' }]);
  expect(catalogMatches(catalog, 'atlas').map(item => item.id)).toEqual(pool.slice(0, 6).map(m => m.id));
  expect(catalogMatches(catalog, 'atlas-v2')).toEqual([entries[0].item]);
  expect(catalogMatches(catalog, 'second')).toEqual([]);
});

it('rechecks identity and the full visible text against the live first route before insertion', () => {
  const item = entries[0].item;
  expect(currentCatalogModel(item, [alias, atlas])).toBe(true);
  expect(currentCatalogModel(item, [alias])).toBe(false);
  expect(currentCatalogModel(item, [{ ...atlas, provider: 'new' }, atlas])).toBe(false);
  const edited = { ...atlas, release: { ...release } };
  expect(currentCatalogModel(item, [edited])).toBe(true);
  edited.release.name = 'Atlas XL';
  expect(currentCatalogModel(item, [edited])).toBe(false);
});

it('excludes malformed, ambiguous or protected route labels and rejects action-like queries', () => {
  const invalid = [
    '', ' ', '../path', 'file:///private', 'https://example.test', 'line\nnext', 'test @file', 'bad\u202etext',
    'bad\u200btext', 'sk-synthetic-only', 'foo#1', 'x'.repeat(150), '/switch', '@session:other', '!run',
  ];
  for (const raw of invalid) {
    expect(modelCatalog([
      { ...atlas, provider: raw }, { ...atlas, id: raw },
      { ...alias, release: { ...release, name: raw } },
    ]), raw).toEqual([]);
    if (raw) expect(catalogMatches(entries, raw), raw).toEqual([]);
  }
  for (const query of ['#2', 'session:atlas', '/atlas', '~/', '../atlas', '@atlas', 'x'.repeat(161)]) {
    expect(catalogMatches(entries, query), query).toEqual([]);
  }
});
