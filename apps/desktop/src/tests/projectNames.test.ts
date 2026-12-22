import { describe, expect, it, vi } from 'vitest';
import {
  loadProjectNames, namedProjects, NAME_LIMIT, PROJECT_NAMES_KEY, projectNameError, saveProjectName,
  validProjectNamePath,
} from '../lib/projectNames';

function store(initial: string | null = null) {
  let saved = initial;
  return {
    getItem: vi.fn(() => saved),
    setItem: vi.fn((key: string, value: string) => {
      expect(key).toBe(PROJECT_NAMES_KEY);
      saved = value;
    }),
  };
}

describe('profile-local project names', () => {
  it('keeps exact canonical paths separate, even with the same folder and display name', () => {
    const paths = ['/a/app', '/A/app', 'C:/app', 'D:/app', '//server/share/app'];
    const storage = store();
    const originals = paths.map((path) => ({ path, name: 'app' }));
    for (const path of paths) saveProjectName(path, undefined, '  東京 🔧  ', storage);
    const labels = loadProjectNames(storage);
    expect([...labels.keys()]).toEqual(paths);
    expect(namedProjects(originals, labels)).toEqual(paths.map((path) => ({ path, name: '東京 🔧' })));
    expect(originals.every((row) => row.name === 'app')).toBe(true);
    expect(namedProjects(originals, new Map())).toBe(originals);
    saveProjectName('/A/app', '東京 🔧', undefined, storage);
    expect([...loadProjectNames(storage).keys()]).toEqual(paths.filter((path) => path !== '/A/app'));
  });

  it('rejects unusable, spoofed and oversized labels while accepting a full length Unicode name', () => {
    expect(projectNameError('🔧'.repeat(NAME_LIMIT))).toBeUndefined();
    for (const name of ['', '  ', '\u200d', '\u2066app', 'a\u202eb', 'a\nb', '\u0000', '\ud800', '🔧'.repeat(NAME_LIMIT + 1)]) {
      expect(projectNameError(name)).toBeTruthy();
      const storage = store();
      expect(saveProjectName('/app', undefined, name, storage)).toBe('failed');
      expect(storage.setItem).not.toHaveBeenCalled();
    }
    for (const path of ['app', '..', '/app/', '/a/../app', 'C:\\app', '//host', '/a//b', '/a/\u202eapp', '/app\n']) {
      expect(validProjectNamePath(path)).toBe(false);
    }
  });

  it('does not overwrite malformed storage, a concurrent edit or a full profile', () => {
    for (const raw of ['{', '{}', '[["/a","one"],["/a","two"]]', '[["/a"," "]]', '[["/a",3]]', '[["x","valid"]]']) {
      const storage = store(raw);
      expect(loadProjectNames(storage).size).toBe(0);
      expect(saveProjectName('/app', undefined, 'Beta', storage)).toBe('failed');
      expect(storage.setItem).not.toHaveBeenCalled();
    }
    const newer = store('[["/app","Newer"]]');
    expect(saveProjectName('/app', 'Old', 'Edit', newer)).toBe('changed');
    newer.getItem.mockReturnValueOnce(null);
    expect(saveProjectName('/app', undefined, 'Edit', newer)).toBe('changed');
    expect(newer.setItem).not.toHaveBeenCalled();
    const full = store(JSON.stringify(Array.from({ length: 256 }, (_, i) => ['/project' + i, 'Name'])));
    expect(saveProjectName('/app', undefined, 'Edit', full)).toBe('full');
    expect(full.setItem).not.toHaveBeenCalled();
    expect(saveProjectName('/project0', 'Name', 'Edit', full)).toBeInstanceOf(Map);
    expect(saveProjectName('/project1', 'Name', undefined, full)).toBeInstanceOf(Map);
  });

  it('leaves the original name intact if local storage is blocked or out of space', () => {
    expect(loadProjectNames(null).size).toBe(0);
    expect(saveProjectName('/a', undefined, 'Edit', null)).toBe('failed');
    const blocked = store('[["/a","Previous"]]');
    blocked.setItem.mockImplementation(() => { throw new Error('Quota exceeded'); });
    expect(saveProjectName('/a', 'Previous', 'Edit', blocked)).toBe('failed');
    expect(loadProjectNames(blocked).get('/a')).toBe('Previous');
  });
});
