import { describe, expect, it } from 'vitest';
import { edgeScope, type QuickScope } from '../lib/quickSwitch';

function move(scope: QuickScope, key: string, value = '', start = value.length, end = start, rtl = false, repeat = false) {
  return edgeScope(scope, key, { selectionStart: start, selectionEnd: end, value }, rtl, repeat);
}

describe('Quick switcher caret edges', () => {
  it('moves between public scopes, avoiding archive exposure and repeated wraps', () => {
    expect(move('quick', 'ArrowRight')).toBe('sessions');
    expect(move('quick', 'ArrowLeft')).toBe('commands');
    expect(move('commands', 'ArrowRight')).toBe('quick');
    expect(move('archived', 'ArrowLeft')).toBe('commands');
    expect(move('archived', 'ArrowRight')).toBe('quick');
    expect(move('quick', 'ArrowRight', '', 0, 0, false, true)).toBe('sessions');
    expect(move('quick', 'ArrowLeft', '', 0, 0, false, true)).toBeNull();
    expect(move('commands', 'ArrowRight', '', 0, 0, false, true)).toBeNull();
  });

  it('leaves edits, selected text, mixed writing directions and held arrows in the query alone', () => {
    expect(move('sessions', 'ArrowRight', 'file')).toBe('projects');
    expect(move('sessions', 'ArrowLeft', 'file', 0)).toBe('quick');
    expect(move('sessions', 'ArrowLeft', 'file', 0, 3)).toBeNull();
    expect(move('sessions', 'ArrowRight', 'file', 3)).toBeNull();
    expect(move('sessions', 'ArrowRight', 'file', 4, 4, false, true)).toBeNull();
    expect(move('sessions', 'ArrowRight', 'UI مرحبا')).toBeNull();
    expect(move('sessions', 'ArrowRight', 'demo\u202e')).toBeNull();
    expect(move('sessions', 'ArrowLeft', 'مرحبا', 5, 5, true)).toBe('projects');
    expect(move('sessions', 'ArrowRight', 'אבג', 0, 0, true)).toBe('quick');
    expect(move('sessions', 'Home')).toBeNull();
  });
});
