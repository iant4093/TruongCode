import { describe, it, expect } from 'vitest';
import type { WorkspaceFileContent } from '../contract';
import { canPreviewSource, sourceFromRead } from '../lib/fileSnapshot';

const workspace = 'C:\\work\\demo';
const path = 'src/日本語 café.rs';
const file: WorkspaceFileContent = {
  path, name: '日本語 café.rs', dir: 'src', extension: 'rs', language: 'Rust',
  size: 4, mtime_ms: 74, binary: false, truncated: false, content: 'abc\n',
  copy_ticket: 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee', outline_ticket: 'dddddddd-dddd-4ddd-8ddd-dddddddddddd',
};

describe('explicit source previews', () => {
  it('requires an exact path in the displayed project and a bounded native source', () => {
    expect(canPreviewSource(workspace, path)).toBe(true);
    expect(sourceFromRead(workspace, path, file)).toEqual({
      line: 1, file: {
        name: file.name, dir: 'src', path, content: file.content, binary: false, truncated: false,
        extension: null, language: null, size: 4, mtime_ms: 74,
      },
    });
    expect(sourceFromRead(workspace, 'other.rs', file)).toBeNull();
    for (const patch of [
      { name: 'other' }, { dir: '' }, { copy_ticket: undefined }, { extension: 'md' }, { extension: 123 },
      { binary: true }, { size: 2 }, { truncated: true }, { mtime_ms: 0 }, { content: '\n'.repeat(8193), size: 8193 },
    ]) expect(sourceFromRead(workspace, path, { ...file, ...patch } as WorkspaceFileContent)).toBeNull();
  });

  it('does not offer source preview for unsafe paths or viewer-only formats', () => {
    for (const name of [
      '', '.', '/absolute.rs', 'C:/work/demo/saved.rs', 'src\\file.rs', '../file.rs',
      './file.rs', 'bad/../file.rs', 'nul.rs', 'x.txt:stream', 'a\u202eb.rs', 'https://example.test/x.rs',
      'app.pdf', 'assets/test.PNG', 'clips/movie.mp4', 'voice.ogg', 'slide.pptx', 'book.XLSX', 'icon.svg',
    ]) expect(canPreviewSource(workspace, name), name).toBe(false);
    expect(canPreviewSource('', path)).toBe(false);
    for (const name of [path, 'GUIDE.MD', 'graph.mmd', 'name.html', 'table.tsv', '.gitignore']) {
      expect(canPreviewSource('/work/demo', name), name).toBe(true);
    }
  });
});
