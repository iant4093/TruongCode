import { describe, expect, it, vi } from 'vitest';
import { iconNames, loadProjectIcons, PROJECT_ICONS_KEY, projectTile, saveProjectIcon } from '../lib/projectIcons';

function store(initial: string | null = null) {
  let value = initial;
  return {
    getItem: vi.fn(() => value),
    setItem: vi.fn((key: string, next: string) => {
      expect(key).toBe(PROJECT_ICONS_KEY);
      value = next;
    }),
  };
}

describe('profile project icons', () => {
  it('distinguishes equal folder names by path and resets just one choice', () => {
    const storage = store();
    saveProjectIcon('D:/app', undefined, 'terminal', storage);
    saveProjectIcon('C:/app', undefined, 'flask', storage);
    saveProjectIcon('/app', undefined, 'mosaic', storage);
    saveProjectIcon('D:/app', 'terminal', undefined, storage);
    expect([...loadProjectIcons(storage)]).toEqual([['C:/app', 'flask'], ['/app', 'mosaic']]);
    expect(loadProjectIcons(store()).size).toBe(0);
    expect(loadProjectIcons(null).size).toBe(0);
    expect(saveProjectIcon('/app', 'mosaic', undefined, null)).toBe('failed');
  });

  it('rejects spoofed paths, unknown symbols, inherited keys and oversized or malformed maps', () => {
    for (const id of ['icon.svg', 'https://e.test/i.png', ' palette ', '', 'toString', 'constructor', '__proto__', 1]) {
      const storage = store(JSON.stringify([['/app', id]]));
      expect(loadProjectIcons(storage).size).toBe(0);
      expect(saveProjectIcon('/app', undefined, 'layers', storage)).toBe('failed');
      expect(storage.setItem).not.toHaveBeenCalled();
    }
    for (const raw of ['{}', 'x', '[["/a","cloud"],["/a","code"]]', '[["/a/../b","phone"]]',
      JSON.stringify(Array.from({ length: 257 }, (_, i) => ['/p' + i, 'book']))]) {
      const storage = store(raw);
      expect(loadProjectIcons(storage).size).toBe(0);
      expect(saveProjectIcon('/a', undefined, 'game', storage)).toBe('failed');
      expect(storage.setItem).not.toHaveBeenCalled();
    }
    expect(saveProjectIcon('../app', undefined, 'code', store())).toBe('failed');
  });

  it('refuses stale writes and detects changes before and after storage commits', () => {
    const storage = store('[["/a","code"]]');
    expect(saveProjectIcon('/a', 'book', 'music', storage)).toBe('changed');
    storage.getItem.mockReturnValueOnce(null);
    expect(saveProjectIcon('/a', undefined, 'game', storage)).toBe('changed');
    expect(storage.setItem).not.toHaveBeenCalled();
    storage.setItem.mockImplementationOnce(() => {});
    expect(saveProjectIcon('/a', 'code', 'music', storage)).toBe('changed');
    storage.setItem.mockImplementationOnce(() => { throw new Error('quota'); });
    expect(saveProjectIcon('/a', 'code', 'music', storage)).toBe('failed');
    expect(loadProjectIcons(storage).get('/a')).toBe('code');
    const full = store(JSON.stringify(Array.from({ length: 256 }, (_, i) => ['/p' + i, 'book'])));
    expect(saveProjectIcon('/a', undefined, 'mosaic', full)).toBe('full');
    expect(saveProjectIcon('/p0', 'book', 'game', full)).toBeInstanceOf(Map);
  });

  it('renders a stable mirrored pattern without incorporating input text in SVG commands', () => {
    const path = 'D:/dev/app';
    const draw = projectTile(path);
    expect(draw).toBe(projectTile(path));
    expect(draw).not.toBe(projectTile('C:/dev/app'));
    expect(projectTile('"/><script>')).toMatch(/^(M[0-9]+ [0-9]+h2\.5v2\.5h-2\.5Z){5,25}$/u);
    const points = [...draw.matchAll(/M(\d+) (\d+)/g)].map(([, x, y]) => [Number(x), Number(y)]);
    for (const [x, y] of points) expect(points).toContainEqual([14 - x!, y]);
    expect(Object.keys(iconNames)).toHaveLength(14);
  });
});
