import { expect, it } from 'vitest';
import { splitMarkdownFrontmatter as split } from '../lib/markdownFrontmatter';

it('splits only leading column-zero fences, preserving the exact Markdown body', () => {
  const body = '\r\n# Résumé\r\n\r\n---\r\n---\r\n';
  expect(split('\uFEFF---  \t\r\ntitle: "Résumé"\r\n---  \r\n' + body))
    .toEqual({ properties: [{ key: 'title', value: 'Résumé' }], body });
  expect(split('---\n---\n' + body)).toEqual({ body });
  expect(split('---\r\n \r\n---\r\n')).toEqual({ body: '' });
  expect(split('---\nt: ""\n---\t')).toEqual({ properties: [{ key: 't', value: '' }], body: '' });
  expect(split('---\nkey: |\n  ---\n  value\n---\nBody'))
    .toEqual({ properties: [{ key: 'key', value: '---\nvalue' }], body: 'Body' });
});

it('leaves thematic breaks, incomplete documents and markers inside code fences alone', () => {
  for (const text of [
    '\n---\nkey: value\n---', 'Body\n---\nkey: value\n---', '---\nkey: value\n...', '---\n# Intro',
    ' ---\ntitle: value\n---\n', '---text\na: b\n---', '----\na: b\n---', '---\na: b\n----',
    '---\na: b\n  ---', '---\na: b\n--- next', '~~~yaml\n---\nname: example\n---\n~~~',
  ]) expect(split(text)).toEqual({ body: text });
  const partial = '---\nurl: [text](https://example.test)\nnotes: long';
  expect(split(partial, true)).toEqual({ body: '', literal: partial });
  expect(split('---\na: b\n---\nBody', true)).toEqual({ properties: [{ key: 'a', value: 'b' }], body: 'Body' });
});

it('shows scalar and nested values as inert text, including duplicate and reserved keys', () => {
  const source = [
    '# comment', 'title: "A # note"', "title: 'Another: title'", 'enabled: true', 'version: 001',
    'empty:', 'link: https://example.test/#a', 'details: |-',
    '  First', '    more', '', '  Last', 'folded: >2', '  folded', '  line',
    'summary: plain', '  text wraps', 'nested:', '  admin: true', '  nested:', '    - tag',
    'tags:', '- one', '- two', '__proto__: !!custom &token', 'constructor: *token',
  ].join('\n');
  expect(split('---\n' + source + '\n---\n')).toEqual({ body: '', properties: [
    { key: 'title', value: 'A # note' }, { key: 'title', value: 'Another: title' },
    { key: 'enabled', value: 'true' }, { key: 'version', value: '001' },
    { key: 'empty', value: '' }, { key: 'link', value: 'https://example.test/#a' },
    { key: 'details', value: 'First\n  more\n\nLast' }, { key: 'folded', value: 'folded line' },
    { key: 'summary', value: 'plain text wraps' },
    { key: 'nested', value: 'admin: true\nnested:\n  - tag', nested: true },
    { key: 'tags', value: '- one\n- two', nested: true },
    { key: '__proto__', value: '!!custom &token' }, { key: 'constructor', value: '*token' },
  ] });
});

it('keeps the complete literal header if any property is ambiguous, invalid or over budget', () => {
  const many = Array.from({ length: 257 }, (_, index) => 'key' + index + ': ok');
  expect(split('---\n' + many.slice(0, 256).join('\n') + '\n---').properties).toHaveLength(256);
  for (const header of [
    'ok: yes\nbroken', 'title:note', 'title: one # inline', 'a: one\n  more # note',
    'title: "unfinished', 'a: "quoted"\n  extra', "name: 'escaped''name'", 'a: "escaped\\n"',
    '  child: entry\nkey: b', '- entry\nkey: b', '# comment only', ': empty', 'foo\nbar',
    'key: ' + 'a'.repeat(64 * 1024), many.join('\n'), 'key: ok\n' + '# skip\n'.repeat(2048),
  ]) {
    const body = '[Skip](#read)\r\n\r\n# Read';
    expect(split('---\r\n' + header.replaceAll('\n', '\r\n') + '\r\n---\r\n' + body))
      .toEqual({ literal: header, body });
  }
});
