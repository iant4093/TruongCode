import { describe, expect, it } from 'vitest';
import cases from '../../../../tests/cassettes/ui/outlines.json';
import { parseUiOutline } from '../lib/uiOutline';

describe('assistant interface sketches', () => {
  it.each(cases)('shares validation with the CLI for $name', ({ source, error }) => {
    expect(parseUiOutline(source) === null).toBe(error > 0);
  });

  it('does not treat tone, URLs, or prose in a message as control instructions', () => {
    const [parent] = parseUiOutline('screen Profile\n  kv Home: {proposal} https://example.org · docs\n' +
      '  say Jo {voice}: Feedback: yes · later\n    tools read, grep\n  toggle {on} Go')!;
    expect(parent.label).toBe('Profile');
    expect(parent.children[0]).toEqual({
      kind: 'kv', key: 'Home', label: 'https://example.org', detail: 'docs', tone: 'proposal', children: [],
    });
    expect(parent.children[1]).toMatchObject({
      key: 'Jo', tone: 'voice', label: 'Feedback: yes · later', children: [{ kind: 'tools', label: 'read, grep' }],
    });
    expect(parent.children[2]).toMatchObject({ kind: 'toggle', tone: 'on', label: 'Go' });
  });

  it('bounds work in words, nodes and UTF-8 bytes, including blanks', () => {
    const words = 'text ' + '😀 '.repeat(32);
    expect(parseUiOutline(words)).toHaveLength(1);
    expect(parseUiOutline(words + 'one')).toBeNull();
    expect(parseUiOutline('rule\n'.repeat(120))).toHaveLength(120);
    expect(parseUiOutline('rule\n'.repeat(121))).toBeNull();
    const line = 'text ' + '界'.repeat(681);
    expect(parseUiOutline(line)).toHaveLength(1);
    expect(parseUiOutline(line + '界')).toBeNull();
    expect(parseUiOutline((line + '\n').repeat(33))).toBeNull();
    expect(parseUiOutline(' '.repeat(2000000) + 'text x')).toBeNull();
    expect(parseUiOutline('\n'.repeat(65535) + 'box')).toBeNull();
  });
});
