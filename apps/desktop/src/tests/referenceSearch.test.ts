import { describe, expect, it } from 'vitest';
import { selectedFileQuery } from '../lib/referenceSearch';

describe('searching for a moved workspace file', () => {
  it.each(['/work/project', 'D:\\Work\\Project', '\\\\host\\share\\project'])(
    'uses only the displayed stem in %s', workspace => {
      expect(selectedFileQuery('src/engine/router.ts', workspace)).toBe('router');
      expect(selectedFileQuery('old/kitten 🐈.spec.ts', workspace)).toBe('kitten 🐈.spec');
      expect(selectedFileQuery('Dockerfile', workspace)).toBe('Dockerfile');
    },
  );

  it.each([
    '', '.', '..', 'a/../keys.rs', 'a//keys.rs', '/work/project/main.rs', 'C:/demo/main.rs', 'a\\file.rs',
    'src/.hidden/main.rs', 'src/node_modules/main.rs', 'src/auth.json', 'src/auth.json.rs', 'src/secrets.ts',
    'src/main.rs:42', 'src/a:2:4.rs', 'src/guide#L4', 'src/guide#L4C3.rs', 'src/ spaced.ts', 'src/item .rs',
    'src/line\nbreak.ts', 'src/label\u202e.rs', 'src/\ud800.rs', 'src/' + 'x'.repeat(509),
  ])('never offers a seed for unsafe or ambiguous %j', path => {
    expect(selectedFileQuery(path, '/work/project')).toBeUndefined();
  });

  it('requires a valid host workspace for the current platform', () => {
    expect(selectedFileQuery('src/name.rs', '')).toBeUndefined();
    expect(selectedFileQuery('src/name.rs', 'relative')).toBeUndefined();
    expect(selectedFileQuery('src/wild*.rs', 'D:\\Work\\Project')).toBeUndefined();
  });
});
