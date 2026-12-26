// T59 FileViewer preview helpers: kind detection, mode state, CSV/TSV parsing
// + caps, Markdown/HTML preview models, media data URLs and safe links.
import { describe, expect, it } from 'vitest';
import type { WorkspaceFileContent } from '../contract';
import {
  AUDIO_PLAYBACK_ERROR,
  HTML_SANDBOX_NOTICE,
  MALFORMED_TABLE_NOTICE,
  MAX_TABLE_COLUMNS,
  MAX_TABLE_ROWS,
  PDF_VIEWER_NOTICE,
  PREVIEW_AUDIO_MIMES,
  PREVIEW_PDF_MIMES,
  PREVIEW_VIDEO_MIMES,
  QUICKTIME_MIME,
  TRUNCATED_PREVIEW_NOTICE,
  VIDEO_PLAYBACK_ERROR,
  autoRefreshAllowed,
  classifyPreviewLink,
  previewDestination,
  defaultFileViewMode,
  formatMediaDuration,
  htmlPreviewModel,
  imagePreviewMeta,
  isMediaPreviewKind,
  isPreviewAudioMime,
  isPreviewImageMime,
  isPreviewMediaMime,
  isPreviewPdfMime,
  isPreviewVideoMime,
  markdownPreviewModel,
  mediaDataUrl,
  mediaKindForMime,
  mediaPreviewMeta,
  parseDelimitedTable,
  quicktimeBlobUrl,
  previewKindForFile,
  previewKindLabel,
  previewToggleVisible,
  resolveFileViewMode,
  tableDelimiterForExtension,
  tablePreviewModel,
  tableShapeLabel,
  tableTruncationNotice,
} from '../lib/filePreview';

const file = (overrides: Partial<WorkspaceFileContent> = {}): WorkspaceFileContent => ({
  path: 'README.md',
  name: 'README.md',
  dir: '',
  extension: 'md',
  language: 'Markdown',
  size: 128,
  mtime_ms: 1_700_000_000_000,
  truncated: false,
  binary: false,
  content: '# Demo\n',
  ...overrides,
});

function csvFile(name: string, content: string, overrides: Partial<WorkspaceFileContent> = {}) {
  return file({
    path: name,
    name,
    dir: '',
    extension: name.split('.').pop() ?? null,
    language: null,
    size: content.length,
    content,
    ...overrides,
  });
}

describe('T59 preview kind detection', () => {
  it('maps Markdown extensions to the Markdown preview', () => {
    for (const name of ['README.md', 'notes.markdown', 'page.mdx', 'UPPER.MD']) {
      expect(previewKindForFile(csvFile(name, '# x'))).toBe('markdown');
    }
  });

  it('maps CSV/TSV to the table preview and HTML to the sandboxed preview', () => {
    expect(previewKindForFile(csvFile('data.csv', 'a,b\n1,2\n'))).toBe('table');
    expect(previewKindForFile(csvFile('data.tsv', 'a\tb\n1\t2\n'))).toBe('table');
    expect(previewKindForFile(csvFile('data.tab', 'a\tb\n1\t2\n'))).toBe('table');
    expect(previewKindForFile(csvFile('index.html', '<p>x</p>'))).toBe('html');
    expect(previewKindForFile(csvFile('index.htm', '<p>x</p>'))).toBe('html');
  });

  it('maps every allowlisted image extension to the image preview even when binary', () => {
    for (const name of ['a.png', 'b.jpg', 'c.jpeg', 'd.gif', 'e.webp', 'f.bmp', 'g.svg']) {
      const image = csvFile(name, '', { binary: true, language: null });
      expect(previewKindForFile(image)).toBe('image');
    }
    // SVG is text in read_workspace_file, but the preview kind is still image.
    expect(previewKindForFile(csvFile('icon.svg', '<svg></svg>', { binary: false }))).toBe('image');
  });

  it('keeps unsupported files, binary text files and missing files on the raw Source view', () => {
    for (const name of ['notes.txt', 'main.rs', 'data.json', 'config.toml', 'book.xlsx', 'archive.zip', 'song.aac']) {
      expect(previewKindForFile(csvFile(name, 'plain'))).toBe('none');
    }
    expect(previewKindForFile(file({ name: 'README.md', extension: 'md', binary: true }))).toBe('none');
    expect(previewKindForFile(null)).toBe('none');
  });

  it('T83 maps audio extensions to the audio preview even when binary', () => {
    for (const name of ['song.mp3', 'sound.wav', 'track.m4a', 'clip.ogg', 'lossless.flac', 'SONG.MP3']) {
      const audio = csvFile(name, '', { binary: true, language: null });
      expect(previewKindForFile(audio), name).toBe('audio');
    }
    // A text-ish `.mp3` still asks for the audio preview; the backend then
    // rejects the extension/magic mismatch (Preview error + Source fallback).
    expect(previewKindForFile(csvFile('fake.mp3', 'not audio', { binary: false }))).toBe('audio');
  });

  it('T83 maps video and PDF extensions to their previews even when binary', () => {
    for (const name of ['movie.mp4', 'clip.webm', 'film.mov', 'FILM.MOV']) {
      const video = csvFile(name, '', { binary: true, language: null });
      expect(previewKindForFile(video), name).toBe('video');
    }
    // A PDF is binary for read_workspace_file, but still previews; a UTF-8
    // ASCII PDF is not binary and still gets the PDF preview.
    expect(previewKindForFile(csvFile('doc.pdf', '', { binary: true, language: null }))).toBe('pdf');
    expect(previewKindForFile(csvFile('doc.pdf', '%PDF-1.7', { binary: false }))).toBe('pdf');
    expect(previewKindForFile(csvFile('DOC.PDF', '%PDF-1.7', { binary: false }))).toBe('pdf');
  });

  it('infers the extension from the name when the backend extension is null', () => {
    expect(
      previewKindForFile(file({ name: 'notes.md', extension: null, language: null })),
    ).toBe('markdown');
    expect(
      previewKindForFile(file({ name: 'photo.PNG', extension: null, language: null })),
    ).toBe('image');
    // A dotfile has no extension; a plain name has none either.
    expect(previewKindForFile(file({ name: 'README', extension: null }))).toBe('none');
    expect(previewKindForFile(file({ name: '.md', extension: null }))).toBe('none');
  });

  it('labels preview kinds for accessible controls', () => {
    expect(previewKindLabel('markdown')).toBe('Markdown preview');
    expect(previewKindLabel('table')).toBe('Table preview');
    expect(previewKindLabel('html')).toBe('HTML preview');
    expect(previewKindLabel('image')).toBe('Image preview');
    expect(previewKindLabel('audio')).toBe('Audio preview');
    expect(previewKindLabel('video')).toBe('Video preview');
    expect(previewKindLabel('pdf')).toBe('PDF preview');
    expect(previewKindLabel('none')).toBe('Source');
  });
});

describe('T59 preview mode state', () => {
  it('defaults to Preview for previewable kinds and Source otherwise', () => {
    expect(defaultFileViewMode('markdown')).toBe('preview');
    expect(defaultFileViewMode('table')).toBe('preview');
    expect(defaultFileViewMode('html')).toBe('preview');
    expect(defaultFileViewMode('image')).toBe('preview');
    expect(defaultFileViewMode('audio')).toBe('preview');
    expect(defaultFileViewMode('video')).toBe('preview');
    expect(defaultFileViewMode('pdf')).toBe('preview');
    expect(defaultFileViewMode('none')).toBe('source');
    expect(previewToggleVisible('markdown')).toBe(true);
    expect(previewToggleVisible('image')).toBe(true);
    expect(previewToggleVisible('audio')).toBe(true);
    expect(previewToggleVisible('video')).toBe(true);
    expect(previewToggleVisible('pdf')).toBe(true);
    expect(previewToggleVisible('none')).toBe(false);
  });

  it('follows the default on auto and lets an explicit choice win for previewable files', () => {
    expect(resolveFileViewMode('markdown', 'auto')).toBe('preview');
    expect(resolveFileViewMode('markdown', 'source')).toBe('source');
    expect(resolveFileViewMode('markdown', 'preview')).toBe('preview');
    expect(resolveFileViewMode('image', 'auto')).toBe('preview');
    expect(resolveFileViewMode('image', 'source')).toBe('source');
    expect(resolveFileViewMode('html', 'source')).toBe('source');
    expect(resolveFileViewMode('table', 'auto')).toBe('preview');
    expect(resolveFileViewMode('audio', 'auto')).toBe('preview');
    expect(resolveFileViewMode('video', 'source')).toBe('source');
    expect(resolveFileViewMode('pdf', 'auto')).toBe('preview');
    expect(resolveFileViewMode('pdf', 'source')).toBe('source');
    // A non-previewable file always stays on Source, even with a stale choice.
    expect(resolveFileViewMode('none', 'auto')).toBe('source');
    expect(resolveFileViewMode('none', 'preview')).toBe('source');
  });
});

describe('T59 CSV/TSV parser', () => {
  it('parses plain CSV rows and reports shape without truncation', () => {
    const table = parseDelimitedTable('name,age\nAda,36\nLinus,54\n', ',');
    expect(table.rows).toEqual([
      ['name', 'age'],
      ['Ada', '36'],
      ['Linus', '54'],
    ]);
    expect(table.totalRows).toBe(3);
    expect(table.totalColumns).toBe(2);
    expect(table.rowsTruncated).toBe(false);
    expect(table.columnsTruncated).toBe(false);
    expect(table.malformed).toBe(false);
    expect(tableTruncationNotice(table)).toBeNull();
    expect(tableShapeLabel(table)).toBe('3 rows × 2 columns');
  });

  it('handles quoted delimiters, escaped quotes, embedded newlines and CRLF', () => {
    const source =
      'name,note,value\r\n' +
      '"Ada","says ""hi"", ok",1\r\n' +
      '"Linus","line one\r\nline two",2\r\n';
    const table = parseDelimitedTable(source, ',');
    expect(table.malformed).toBe(false);
    expect(table.rows).toEqual([
      ['name', 'note', 'value'],
      ['Ada', 'says "hi", ok', '1'],
      ['Linus', 'line one\nline two', '2'],
    ]);
    expect(table.totalRows).toBe(3);
    expect(table.totalColumns).toBe(3);
    // A comma inside quotes never splits a field; a quote inside quotes is escaped.
    expect(table.rows[1]![1]).toBe('says "hi", ok');
  });

  it('parses TSV with tabs, quoted tabs and embedded newlines', () => {
    const source = 'id\ttitle\n1\tHello, world\n2\t"tab\tinside"\n3\t"two\nlines"\n';
    const table = parseDelimitedTable(source, '\t');
    expect(table.delimiter).toBe('\t');
    expect(table.rows).toEqual([
      ['id', 'title'],
      ['1', 'Hello, world'],
      ['2', 'tab\tinside'],
      ['3', 'two\nlines'],
    ]);
    expect(table.totalColumns).toBe(2);
    expect(tableTruncationNotice(table)).toBeNull();
  });

  it('keeps ragged rows, skips blank lines and ignores a trailing newline', () => {
    const table = parseDelimitedTable('a,b,c\n\n1,2\n3,4,5,6\n\n', ',');
    expect(table.rows).toEqual([
      ['a', 'b', 'c'],
      ['1', '2'],
      ['3', '4', '5', '6'],
    ]);
    expect(table.totalRows).toBe(3);
    expect(table.totalColumns).toBe(4);
    expect(table.rowsTruncated).toBe(false);
    expect(table.columnsTruncated).toBe(false);
  });

  it('handles empty input, whitespace-only input and a UTF-8 BOM', () => {
    expect(parseDelimitedTable('', ',')).toMatchObject({
      rows: [],
      totalRows: 0,
      totalColumns: 0,
      malformed: false,
    });
    expect(parseDelimitedTable('\n\n', ',').rows).toEqual([]);
    const bom = parseDelimitedTable('\uFEFFa,b\n1,2\n', ',');
    expect(bom.rows).toEqual([
      ['a', 'b'],
      ['1', '2'],
    ]);
    // A single header row with no data rows is still a valid table.
    const headerOnly = parseDelimitedTable('a,b\r\n', ',');
    expect(headerOnly.rows).toEqual([['a', 'b']]);
    expect(tableShapeLabel(headerOnly)).toBe('1 row × 2 columns');
  });

  it('tolerates literal quotes in unquoted fields and junk after a closing quote', () => {
    const literal = parseDelimitedTable('a,b\nHe said "hi",ok\n', ',');
    expect(literal.malformed).toBe(false);
    expect(literal.rows[1]).toEqual(['He said "hi"', 'ok']);
    const junk = parseDelimitedTable('a,b\n"ab"cd,ok\n', ',');
    expect(junk.malformed).toBe(false);
    expect(junk.rows[1]).toEqual(['abcd', 'ok']);
  });

  it('flags an unterminated quoted field as malformed and keeps the parsed prefix', () => {
    const unterminated = parseDelimitedTable('a,b\n"unterminated,1\n', ',');
    expect(unterminated.malformed).toBe(true);
    expect(unterminated.rows[0]).toEqual(['a', 'b']);
    const lone = parseDelimitedTable('"a,b', ',');
    expect(lone.malformed).toBe(true);
    expect(lone.rows).toEqual([['a,b']]);
    // A balanced quote is not malformed.
    expect(parseDelimitedTable('"a,b"\n', ',').malformed).toBe(false);
  });

  it('caps rows at 500 and reports how many were omitted', () => {
    const source = Array.from({ length: 505 }, (_, index) => `row${index},v${index}`).join('\n');
    const table = parseDelimitedTable(source, ',');
    expect(table.rows).toHaveLength(MAX_TABLE_ROWS);
    expect(MAX_TABLE_ROWS).toBe(500);
    expect(table.totalRows).toBe(505);
    expect(table.rowsTruncated).toBe(true);
    expect(table.columnsTruncated).toBe(false);
    expect(table.rows[0]).toEqual(['row0', 'v0']);
    expect(table.rows[499]).toEqual(['row499', 'v499']);
    expect(tableTruncationNotice(table)).toBe('Showing the first 500 of 505 rows.');
    expect(tableShapeLabel(table)).toBe('500 rows × 2 columns');
  });

  it('caps columns at 50 and reports how many were omitted', () => {
    const header = Array.from({ length: 55 }, (_, column) => `c${column}`).join(',');
    const values = Array.from({ length: 55 }, (_, column) => `v${column}`).join(',');
    const table = parseDelimitedTable(`${header}\n${values}\n`, ',');
    expect(table.rows).toHaveLength(2);
    expect(table.rows[0]).toHaveLength(MAX_TABLE_COLUMNS);
    expect(table.rows[1]).toHaveLength(MAX_TABLE_COLUMNS);
    expect(table.rows[0]!.at(-1)).toBe('c49');
    expect(table.totalRows).toBe(2);
    expect(table.totalColumns).toBe(55);
    expect(table.columnsTruncated).toBe(true);
    expect(table.rowsTruncated).toBe(false);
    expect(tableTruncationNotice(table)).toBe('Showing the first 50 of 55 columns.');
    expect(tableShapeLabel(table)).toBe('2 rows × 50 columns');
  });

  it('reports both row and column truncation in one label', () => {
    const source = Array.from({ length: 505 }, (_, row) =>
      Array.from({ length: 55 }, (_, column) => `r${row}c${column}`).join(','),
    ).join('\n');
    const table = parseDelimitedTable(source, ',');
    expect(table.rows).toHaveLength(MAX_TABLE_ROWS);
    expect(table.rows[0]).toHaveLength(MAX_TABLE_COLUMNS);
    expect(table.totalRows).toBe(505);
    expect(table.totalColumns).toBe(55);
    expect(table.rowsTruncated).toBe(true);
    expect(table.columnsTruncated).toBe(true);
    expect(tableTruncationNotice(table)).toBe(
      'Showing the first 500 of 505 rows and the first 50 of 55 columns.',
    );
  });

  it('picks the delimiter from the file extension', () => {
    expect(tableDelimiterForExtension('csv')).toBe(',');
    expect(tableDelimiterForExtension('CSV')).toBe(',');
    expect(tableDelimiterForExtension('tsv')).toBe('\t');
    expect(tableDelimiterForExtension('TSV')).toBe('\t');
    expect(tableDelimiterForExtension('tab')).toBe('\t');
    expect(tableDelimiterForExtension(null)).toBe(',');
    expect(tableDelimiterForExtension(undefined)).toBe(',');
    expect(previewKindForFile(csvFile('data.tsv', 'a\tb\n'))).toBe('table');
  });
});

describe('T59 table preview model', () => {
  it('builds a normal table without notices', () => {
    const model = tablePreviewModel('a,b\n1,2\n3,4\n', 'csv', false);
    expect(model.malformed).toBe(false);
    expect(model.fallbackText).toBeNull();
    expect(model.notices).toEqual([]);
    expect(model.empty).toBe(false);
    expect(model.table.rows).toEqual([
      ['a', 'b'],
      ['1', '2'],
      ['3', '4'],
    ]);
  });

  it('falls back to raw text with a notice for malformed input', () => {
    const content = 'a,b\n"unterminated,1\n';
    const model = tablePreviewModel(content, 'csv', false);
    expect(model.malformed).toBe(true);
    expect(model.fallbackText).toBe(content);
    expect(model.notices).toEqual([MALFORMED_TABLE_NOTICE]);
    expect(model.notices[0]).toContain('showing the raw source instead');
    expect(model.empty).toBe(false);
  });

  it('adds the cap notice and the truncated-source notice when relevant', () => {
    const source = Array.from({ length: 503 }, (_, index) => `r${index},v${index}`).join('\n');
    const model = tablePreviewModel(source, 'csv', false);
    expect(model.notices).toEqual(['Showing the first 500 of 503 rows.']);
    const cappedAndTruncated = tablePreviewModel(source, 'csv', true);
    expect(cappedAndTruncated.notices).toEqual([
      TRUNCATED_PREVIEW_NOTICE,
      'Showing the first 500 of 503 rows.',
    ]);
    // A malformed truncated file shows the fallback notice + truncation notice
    // but never a table-cap label (no table is rendered).
    const malformed = tablePreviewModel('a,b\n"oops', 'csv', true);
    expect(malformed.notices).toEqual([MALFORMED_TABLE_NOTICE, TRUNCATED_PREVIEW_NOTICE]);
  });

  it('marks empty and blank-only CSVs as empty', () => {
    const empty = tablePreviewModel('', 'csv', false);
    expect(empty.empty).toBe(true);
    expect(empty.malformed).toBe(false);
    expect(empty.notices).toEqual([]);
    expect(tablePreviewModel('\n\n', 'csv', false).empty).toBe(true);
    // A header row alone is not empty.
    expect(tablePreviewModel('a,b\n', 'csv', false).empty).toBe(false);
  });
});

describe('T59 Markdown / HTML preview models', () => {
  it('keeps Markdown content verbatim and adds the truncation notice', () => {
    const source = '# Title\n\n<script>alert(1)</script>\n\n```ts\nconst x = 1;\n```\n';
    const model = markdownPreviewModel(source, false);
    expect(model.content).toBe(source);
    expect(model.empty).toBe(false);
    expect(model.truncated).toBe(false);
    expect(model.notices).toEqual([]);
    const truncated = markdownPreviewModel(source, true);
    expect(truncated.notices).toEqual([TRUNCATED_PREVIEW_NOTICE]);
    expect(markdownPreviewModel('', false).empty).toBe(true);
  });

  it('builds a sandboxed HTML preview with an empty allow-list and the script notice', () => {
    const source =
      '<!doctype html><html><body><h1>Hello</h1><script>localStorage.setItem("x","1")</script></body></html>';
    const model = htmlPreviewModel(source, false);
    expect(model.srcDoc).toBe(source);
    expect(model.sandbox).toBe('');
    expect(model.empty).toBe(false);
    expect(model.notices).toEqual([HTML_SANDBOX_NOTICE]);
    expect(model.notices[0]).toBe('Scripts are disabled in preview.');
    const truncated = htmlPreviewModel(source, true);
    expect(truncated.sandbox).toBe('');
    expect(truncated.notices).toEqual([HTML_SANDBOX_NOTICE, TRUNCATED_PREVIEW_NOTICE]);
    expect(htmlPreviewModel('', true)).toMatchObject({ empty: true, sandbox: '' });
  });
});

describe('T59 image media helpers', () => {
  it('allows only the backend image MIME allowlist', () => {
    for (const mime of [
      'image/png',
      'image/jpeg',
      'image/gif',
      'image/webp',
      'image/bmp',
      'image/svg+xml',
    ]) {
      expect(isPreviewImageMime(mime)).toBe(true);
      expect(isPreviewImageMime(mime.toUpperCase())).toBe(true);
    }
    for (const mime of ['text/html', 'image/jpg', 'image/tiff', 'application/octet-stream', '']) {
      expect(isPreviewImageMime(mime)).toBe(false);
    }
  });

  it('builds data URLs only for allowlisted MIME types and valid base64', () => {
    expect(mediaDataUrl('image/png', 'iVBORw0KGgo=')).toBe(
      'data:image/png;base64,iVBORw0KGgo=',
    );
    expect(mediaDataUrl(' IMAGE/SVG+XML ', 'PHN2Zz48L3N2Zz4=')).toBe(
      'data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=',
    );
    expect(mediaDataUrl('image/jpeg', 'YQ==')).toBe('data:image/jpeg;base64,YQ==');
    // MIME must be allowlisted — never text/html or an arbitrary data URL.
    expect(mediaDataUrl('text/html', 'PHNjcmlwdD4=')).toBeNull();
    expect(mediaDataUrl('image/jpg', 'YQ==')).toBeNull();
    // Base64 must be non-empty, correctly padded and made of standard chars.
    expect(mediaDataUrl('image/png', '')).toBeNull();
    expect(mediaDataUrl('image/png', 'abc')).toBeNull();
    expect(mediaDataUrl('image/png', 'abc$')).toBeNull();
    expect(mediaDataUrl('image/png', 'YWJj\n')).toBeNull();
    expect(mediaDataUrl('image/png', '====')).toBeNull();
  });

  it('formats image metadata with size, MIME and dimensions when loaded', () => {
    expect(imagePreviewMeta({ mime: 'image/png', bytes: 1536 }, { width: 640, height: 480 })).toBe(
      '1.5 KB · image/png · 640 × 480 px',
    );
    expect(imagePreviewMeta({ mime: 'image/png', bytes: 1536 }, null)).toBe('1.5 KB · image/png');
    // Zero/NaN dimensions (before the image loads or a broken load) are omitted.
    expect(imagePreviewMeta({ mime: 'image/gif', bytes: 0 }, { width: 0, height: 0 })).toBe(
      '0 B · image/gif',
    );
    expect(
      imagePreviewMeta({ mime: 'image/webp', bytes: 2048 }, { width: Number.NaN, height: 10 }),
    ).toBe('2.0 KB · image/webp');
    expect(imagePreviewMeta({ mime: 'image/jpeg', bytes: 100 }, { width: 10.6, height: 20.2 })).toBe(
      '100 B · image/jpeg · 11 × 20 px',
    );
  });
});

describe('T83 audio / video / PDF media helpers', () => {
  it('allows only the backend audio, video and PDF MIME allowlists', () => {
    const audio = [...PREVIEW_AUDIO_MIMES];
    expect(audio).toEqual(['audio/mpeg', 'audio/wav', 'audio/mp4', 'audio/ogg', 'audio/flac']);
    for (const mime of audio) {
      expect(isPreviewAudioMime(mime), mime).toBe(true);
      expect(isPreviewAudioMime(mime.toUpperCase()), mime).toBe(true);
      expect(isPreviewMediaMime(mime), mime).toBe(true);
      expect(mediaKindForMime(mime)).toBe('audio');
      expect(isPreviewImageMime(mime)).toBe(false);
    }
    const video = [...PREVIEW_VIDEO_MIMES];
    expect(video).toEqual(['video/mp4', 'video/webm', 'video/quicktime']);
    for (const mime of video) {
      expect(isPreviewVideoMime(mime), mime).toBe(true);
      expect(isPreviewMediaMime(mime), mime).toBe(true);
      expect(mediaKindForMime(mime)).toBe('video');
    }
    expect([...PREVIEW_PDF_MIMES]).toEqual(['application/pdf']);
    expect(isPreviewPdfMime('application/pdf')).toBe(true);
    expect(isPreviewPdfMime(' APPLICATION/PDF ')).toBe(true);
    expect(isPreviewMediaMime('application/pdf')).toBe(true);
    expect(mediaKindForMime('application/pdf')).toBe('pdf');
    expect(mediaKindForMime('image/png')).toBe('image');
    // Near-misses and non-allowlisted MIME types stay rejected.
    for (const mime of [
      'audio/mp3',
      'audio/x-wav',
      'audio/aac',
      'audio/x-m4a',
      'video/x-matroska',
      'video/ogg',
      'application/x-pdf',
      'text/html',
      'application/javascript',
      'image/jpg',
      '',
    ]) {
      expect(isPreviewMediaMime(mime), mime).toBe(false);
      expect(mediaKindForMime(mime), mime).toBeNull();
    }
  });

  it('builds data URLs for allowlisted audio/video/PDF MIME types and valid base64 only', () => {
    expect(mediaDataUrl('audio/mpeg', 'SUQz')).toBe('data:audio/mpeg;base64,SUQz');
    expect(mediaDataUrl('AUDIO/WAV', 'UklGRg==')).toBe('data:audio/wav;base64,UklGRg==');
    expect(mediaDataUrl('audio/mp4', 'AAAA')).toBe('data:audio/mp4;base64,AAAA');
    expect(mediaDataUrl('audio/ogg', 'T2dnUw==')).toBe('data:audio/ogg;base64,T2dnUw==');
    expect(mediaDataUrl('audio/flac', 'ZkxhQw==')).toBe('data:audio/flac;base64,ZkxhQw==');
    expect(mediaDataUrl('video/mp4', 'AAAA')).toBe('data:video/mp4;base64,AAAA');
    expect(mediaDataUrl('video/webm', 'GkXfow==')).toBe('data:video/webm;base64,GkXfow==');
    expect(mediaDataUrl('video/quicktime', 'AAAA')).toBe(
      'data:video/quicktime;base64,AAAA',
    );
    expect(mediaDataUrl('application/pdf', 'JVBERg==')).toBe(
      'data:application/pdf;base64,JVBERg==',
    );
    // An arbitrary/HTML payload can never become a data URL.
    expect(mediaDataUrl('text/html', 'PHNjcmlwdD4=')).toBeNull();
    expect(mediaDataUrl('application/octet-stream', 'AAAA')).toBeNull();
    // Base64 must be non-empty, correctly padded and made of standard chars.
    expect(mediaDataUrl('audio/mpeg', '')).toBeNull();
    expect(mediaDataUrl('audio/mpeg', 'abc')).toBeNull();
    expect(mediaDataUrl('audio/mpeg', 'abc$')).toBeNull();
    expect(mediaDataUrl('application/pdf', 'YWJj\n')).toBeNull();
    expect(mediaDataUrl('video/mp4', '====')).toBeNull();
  });

  it('formats media durations and size/MIME captions', () => {
    expect(formatMediaDuration(0)).toBe('0:00');
    expect(formatMediaDuration(7.4)).toBe('0:07');
    expect(formatMediaDuration(65)).toBe('1:05');
    expect(formatMediaDuration(3599)).toBe('59:59');
    expect(formatMediaDuration(3600)).toBe('1:00:00');
    expect(formatMediaDuration(3725)).toBe('1:02:05');
    // HTMLMediaElement reports NaN/Infinity for unknown durations; omit them.
    expect(formatMediaDuration(Number.NaN)).toBeNull();
    expect(formatMediaDuration(Number.POSITIVE_INFINITY)).toBeNull();
    expect(formatMediaDuration(-1)).toBeNull();
    expect(mediaPreviewMeta({ mime: 'audio/mpeg', bytes: 1536 }, 7.4)).toBe(
      '1.5 KB · audio/mpeg · 0:07',
    );
    expect(mediaPreviewMeta({ mime: 'video/mp4', bytes: 2048 }, null)).toBe(
      '2.0 KB · video/mp4',
    );
    expect(mediaPreviewMeta({ mime: 'video/webm', bytes: 2048 }, Number.NaN)).toBe(
      '2.0 KB · video/webm',
    );
    expect(mediaPreviewMeta({ mime: 'application/pdf', bytes: 1024 }, null)).toBe(
      '1.0 KB · application/pdf',
    );
  });

  it('exposes explicit PDF and playback-error notice copy', () => {
    expect(PDF_VIEWER_NOTICE).toContain('built-in viewer');
    expect(PDF_VIEWER_NOTICE).toContain('isolated data URL');
    expect(PDF_VIEWER_NOTICE).toContain('never run in the app origin');
    expect(AUDIO_PLAYBACK_ERROR).toContain('audio file could not be played');
    expect(VIDEO_PLAYBACK_ERROR).toContain('video file could not be played');
  });

  it('uses a blob URL for QuickTime only (Chromium rejects data:video/quicktime)', () => {
    expect(QUICKTIME_MIME).toBe('video/quicktime');
    const url = quicktimeBlobUrl('AAAA');
    expect(url).not.toBeNull();
    expect(url!.startsWith('blob:')).toBe(true);
    URL.revokeObjectURL(url!);
    // Invalid base64 never reaches createObjectURL.
    expect(quicktimeBlobUrl('')).toBeNull();
    expect(quicktimeBlobUrl('abc')).toBeNull();
    expect(quicktimeBlobUrl('abc$')).toBeNull();
    expect(quicktimeBlobUrl('YWJj\n')).toBeNull();
  });
});

describe('T83 live-refresh auto-refresh policy', () => {
  it('auto-refreshes text previews and Source, never media previews', () => {
    for (const kind of ['markdown', 'table', 'html'] as const) {
      expect(autoRefreshAllowed(kind, 'preview'), kind).toBe(true);
    }
    for (const kind of ['image', 'audio', 'video', 'pdf'] as const) {
      expect(autoRefreshAllowed(kind, 'preview'), kind).toBe(false);
      // Source for a media file is only the binary/size hint, so replacing it
      // in place cannot interrupt playback and is safe to auto-refresh.
      expect(autoRefreshAllowed(kind, 'source'), kind).toBe(true);
    }
    expect(autoRefreshAllowed('none', 'source')).toBe(true);
    expect(isMediaPreviewKind('image')).toBe(true);
    expect(isMediaPreviewKind('audio')).toBe(true);
    expect(isMediaPreviewKind('video')).toBe(true);
    expect(isMediaPreviewKind('pdf')).toBe(true);
    expect(isMediaPreviewKind('markdown')).toBe(false);
    expect(isMediaPreviewKind('table')).toBe(false);
    expect(isMediaPreviewKind('html')).toBe(false);
    expect(isMediaPreviewKind('none')).toBe(false);
  });
});

describe('Markdown preview destinations', () => {
  const path = 'docs/guide #1.md';

  it('never treats literal trailing slashes or their ambiguous aliases as files', () => {
    expect(previewDestination('./images/', path)).toEqual({ kind: 'folder', path: 'docs/images' });
    expect(previewDestination('../資料%20new/', path)).toEqual({ kind: 'folder', path: '資料 new' });
    expect(previewDestination('./', path)).toEqual({ kind: 'folder', path: 'docs' });
    for (const raw of ['../../lost/', 'dir//child/', 'images/#L2', 'images/?v=1', 'x/../folder/',
      'docs%2f', '%2e%2e/src/', 'docs%5cfile/', 'docs%252f/', 'dir / ', './data:foo/', 'dir/\u200d/']) {
      expect(previewDestination(raw, path), raw).toEqual({ kind: 'blocked' });
    }
    expect(previewDestination('https://example.org/', path)).toEqual({ kind: 'external', url: 'https://example.org/' });
  });

  it('decodes each component once and keeps a literal hash or question mark in the filename', () => {
    expect(previewDestination('#%C3%9Cber%20API', path)).toEqual({ kind: 'heading', path, heading: 'Über API' });
    expect(previewDestination('./guide%20%231.md#usage-1', path)).toEqual({ kind: 'heading', path, heading: 'usage-1' });
    expect(previewDestination('sub/a%3Fb%23c.md?raw=true#%E6%BC%A2%E5%AD%97', path)).toEqual({
      kind: 'heading', path: 'docs/sub/a?b#c.md', heading: '漢字',
    });
    expect(previewDestination('../ref%2523.md#%2520', path)).toEqual({
      kind: 'heading', path: 'ref%23.md', heading: '%20',
    });
    expect(previewDestination('../file.md', path)).toEqual({ kind: 'file', path: 'file.md' });
    expect(previewDestination('#', path)).toEqual({ kind: 'anchor' });
    expect(previewDestination('https://project.example/doc#L3', path)).toEqual({
      kind: 'external', url: 'https://project.example/doc#L3',
    });
  });

  it('routes source lines and ranges without confusing ordinary headings', () => {
    expect(previewDestination('#L0', path)).toEqual({ kind: 'line', path, line: 1 });
    for (const suffix of ['#L17', '#L17-L17', '?view=raw#L17']) {
      expect(previewDestination('../src.rs' + suffix, path)).toEqual({ kind: 'line', path: 'src.rs', line: 17 });
    }
    for (const suffix of ['#L17-L23', '#L17-23', '?view=raw#L17%2DL23']) {
      expect(previewDestination('../src.rs' + suffix, path)).toEqual({
        kind: 'line', path: 'src.rs', line: 17, endLine: 23,
      });
    }
    for (const suffix of ['#L0-L3', '#L17-L1', '#L3-4294967296']) {
      expect(previewDestination('../src.rs' + suffix, path)).toEqual({ kind: 'blocked' });
    }
    expect(previewDestination('#L1-introduction', path)).toEqual({ kind: 'heading', path, heading: 'L1-introduction' });
    expect(previewDestination('#L4294967296', path)).toEqual({ kind: 'heading', path, heading: 'L4294967296' });
  });

  it('does not grant a local route to encoded traversal, separators, control text or schemes', () => {
    for (const raw of ['%2fother.md', '%2F%2Fhost/a', '%2e%2E/%2E%2e/out', 'sub%5C..%5Cout', '%00a',
      'file%3A%2F%2Fother', '%43%3A%2Fwork%2Fout', 'javascript%3Aalert(1)', 'data%3Atext', '//example.org']) {
      expect(previewDestination(raw + '#inside', path), raw).toEqual({ kind: 'blocked' });
    }
    for (const fragment of ['#%00', '#%0a', '#%E0%A4%A', '#%ED%A0%80']) {
      expect(previewDestination('safe.md' + fragment, path), fragment).toEqual({ kind: 'blocked' });
    }
  });
});

describe('T59 safe preview links', () => {
  it('routes http(s) and mailto links to the external opener', () => {
    expect(classifyPreviewLink('https://example.com/a?b=1#c', 'docs/guide.md')).toEqual({
      kind: 'external',
      url: 'https://example.com/a?b=1#c',
    });
    expect(classifyPreviewLink('  http://localhost:3000  ', 'README.md')).toEqual({
      kind: 'external',
      url: 'http://localhost:3000',
    });
    expect(classifyPreviewLink('mailto:hi@example.com', 'README.md')).toEqual({
      kind: 'external',
      url: 'mailto:hi@example.com',
    });
    expect(classifyPreviewLink('HTTPS://EXAMPLE.COM', 'README.md')).toEqual({
      kind: 'external',
      url: 'HTTPS://EXAMPLE.COM',
    });
  });

  it('treats fragment links as anchors and never as navigation', () => {
    expect(classifyPreviewLink('#section', 'docs/guide.md')).toEqual({ kind: 'anchor' });
    expect(classifyPreviewLink('#', 'README.md')).toEqual({ kind: 'anchor' });
    expect(classifyPreviewLink('?view=raw', 'README.md')).toEqual({ kind: 'anchor' });
  });

  it('resolves workspace-relative links against the current file directory', () => {
    expect(classifyPreviewLink('other.md', 'docs/guide.md')).toEqual({
      kind: 'file',
      path: 'docs/other.md',
    });
    expect(classifyPreviewLink('./other.md', 'docs/guide.md')).toEqual({
      kind: 'file',
      path: 'docs/other.md',
    });
    expect(classifyPreviewLink('../README.md', 'docs/guide.md')).toEqual({
      kind: 'file',
      path: 'README.md',
    });
    expect(classifyPreviewLink('sub/dir/page.html#frag', 'docs/guide.md')).toEqual({
      kind: 'file',
      path: 'docs/sub/dir/page.html',
    });
    expect(classifyPreviewLink('image.png?x=1', 'docs/guide.md')).toEqual({
      kind: 'file',
      path: 'docs/image.png',
    });
    expect(classifyPreviewLink('my%20file.md', 'docs/guide.md')).toEqual({
      kind: 'file',
      path: 'docs/my file.md',
    });
    expect(classifyPreviewLink('sub/x.md', 'README.md')).toEqual({
      kind: 'file',
      path: 'sub/x.md',
    });
  });

  it('blocks traversal, absolute, protocol-relative and unsafe-scheme links', () => {
    for (const href of [
      '../../etc/passwd',
      '/etc/passwd',
      '//evil.example/x',
      'a\\b.md',
      'javascript:alert(1)',
      'JAVASCRIPT:alert(1)',
      'data:text/html,<script>alert(1)</script>',
      'file:///etc/passwd',
      'vbscript:msgbox(1)',
      '',
      '   ',
      '%E0%A4%A',
    ]) {
      expect(classifyPreviewLink(href, 'docs/guide.md'), href).toEqual({ kind: 'blocked' });
    }
    expect(classifyPreviewLink('../outside.md', 'docs/guide.md')).toEqual({
      kind: 'file',
      path: 'outside.md',
    });
    // Redundant `..` segments that still land inside the root are allowed.
    expect(classifyPreviewLink('docs/../../outside.md', 'docs/guide.md')).toEqual({
      kind: 'file',
      path: 'outside.md',
    });
    expect(classifyPreviewLink('../README.md', 'README.md')).toEqual({ kind: 'blocked' });
    expect(classifyPreviewLink('docs/../..', 'docs/guide.md')).toEqual({ kind: 'blocked' });
  });
});
