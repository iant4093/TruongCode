import { expect, it } from 'vitest';
import { fileWrapLabel, fileWrapPreference } from '../lib/fileWrap';
import { paletteSettings } from '../lib/settingsSearch';

it('chooses wrap by the final filename including extensionless project documents and Windows paths', () => {
  for (const path of [
    'Readme.md', 'dir.with.dots/File.MARKDOWN', 'draft.MdX', 'path/to/日本語.txt', '.a.rst', 'notes.ADOC',
    'LICENSE', 'Licence', 'license-MIT', 'README_en', 'COPYING', 'Notice', 'authors', 'changelog',
    'c:\\work\\docs\\contributors', 'src/PATENTS', '\\\\share\\mount\\README-today',
  ]) {
    expect(fileWrapPreference(path), path).toBe('wrapProseLines');
    expect(fileWrapLabel(path), path).toBe('Wrap prose lines');
    expect(fileWrapLabel(path, true), path).toBe('Stop wrapping prose lines');
  }
  for (const path of [
    '', 'src/main.rs', '.md', 'README.txt.ts', 'main.mdx.js', 'docs.md/README.rs', 'LICENSE.js', 'README.',
    'copyingOld', 'Makefile', 'readme\\src.css', 'manual.pdf', 'test.xml', 'page.html', 'README-1.1',
  ]) {
    expect(fileWrapPreference(path), path).toBe('wrapFileLines');
    expect(fileWrapLabel(path), path).toBe('Wrap file lines');
    expect(fileWrapLabel(path, true), path).toBe('Stop wrapping file lines');
  }
  expect(paletteSettings('wrap prose')[0]?.label).toBe('Wrap prose lines');
  expect(paletteSettings('source wrapping')[0]?.label).toBe('Wrap file lines');
});
