import { describe, expect, it } from 'vitest';
import {
  ACCEPT_ALL_IN_CHAT_HINT,
  PERMISSION_CHOICES,
  choiceForKey,
  classificationRoute,
  isAcceptAllInChatKey,
  isProjectRulePattern,
  isProjectRuleTarget,
  permissionActionLabel,
  permissionDecisionLabel,
  permissionDecisionTone,
} from '../lib/permission';

describe('permission choices', () => {
  it('limits project rule previews to ordinary unmasked targets within the native UTF-8 limit', () => {
    const request = { id: 'r', session_id: 's', target: 'src/a  *[unit]?\t\n\u202e ' };
    for (const action of ['read', 'glob', 'grep', 'shell', 'edit', 'webfetch'] as const) {
      expect(isProjectRuleTarget({ ...request, action })).toBe(true);
    }
    for (const action of ['subagent', 'mcp', 'browser'] as const) {
      expect(isProjectRuleTarget({ ...request, action })).toBe(false);
    }
    const full = 'Ω'.repeat(32768);
    expect(isProjectRuleTarget({ ...request, action: 'read', target: full })).toBe(true);
    for (const target of ['', ' *\t • * \n', '[hidden]', 'src/<HIDDEN>/test', 'a [Redacted]', '<redacted>…', full + 'a']) {
      expect(isProjectRuleTarget({ ...request, action: 'read', target })).toBe(false);
    }
  });

  it('accepts quoted host display text with Rust escapes and rejects missing, raw or malformed replies', () => {
    expect(isProjectRulePattern('"src/a  [*][[]unit[]][?]\\t\\n\\u{202e} 資料 "')).toBe(true);
    for (const reply of [null, undefined, false, {}, ['foo'], '', '""', '"foo', 'raw', '"raw\n"', '"raw\u202e"']) {
      expect(isProjectRulePattern(reply)).toBe(false);
    }
    expect(choiceForKey('p')).toBeNull();
    expect(choiceForKey('P')).toBeNull();
  });

  it('offers exactly the three wire decisions in order', () => {
    expect(PERMISSION_CHOICES.map((choice) => choice.decision)).toEqual([
      'allow',
      'allow_always',
      'deny',
    ]);
    expect(PERMISSION_CHOICES.map((choice) => choice.label)).toEqual([
      'Allow once',
      'Always allow',
      'Deny',
    ]);
    expect(PERMISSION_CHOICES.map((choice) => choice.tone)).toEqual([
      'primary',
      'secondary',
      'danger',
    ]);
    expect(PERMISSION_CHOICES[1]?.description).toContain('across chats in the requesting project');
  });

  it('maps keyboard shortcuts: y → allow, a → allow_always, n/Esc → deny', () => {
    expect(choiceForKey('y')?.decision).toBe('allow');
    expect(choiceForKey('Y')?.decision).toBe('allow');
    expect(choiceForKey('a')?.decision).toBe('allow_always');
    expect(choiceForKey('A')?.decision).toBe('allow_always');
    expect(choiceForKey('n')?.decision).toBe('deny');
    expect(choiceForKey('n')?.decision).toBe('deny');
    expect(choiceForKey('Escape')?.decision).toBe('deny');
    expect(choiceForKey('Esc')?.decision).toBe('deny');
    expect(choiceForKey('Enter')).toBeNull();
    expect(choiceForKey('q')).toBeNull();
    expect(choiceForKey('')).toBeNull();
  });

  it('T60: maps c to the separate "Accept all in this chat" action without changing the wire choices', () => {
    expect(ACCEPT_ALL_IN_CHAT_HINT).toBe('C');
    expect(isAcceptAllInChatKey('c')).toBe(true);
    expect(isAcceptAllInChatKey('C')).toBe(true);
    expect(isAcceptAllInChatKey('y')).toBe(false);
    expect(isAcceptAllInChatKey('a')).toBe(false);
    expect(isAcceptAllInChatKey('n')).toBe(false);
    expect(isAcceptAllInChatKey('')).toBe(false);
    expect(isAcceptAllInChatKey('cc')).toBe(false);
    // `c` is not a wire decision: the three choices stay allow / allow_always / deny.
    expect(choiceForKey('c')).toBeNull();
    expect(PERMISSION_CHOICES.map((choice) => choice.decision)).toEqual([
      'allow',
      'allow_always',
      'deny',
    ]);
  });

  it('labels resolved decisions for ledger notices', () => {
    expect(permissionDecisionLabel('allow')).toBe('Allowed once');
    expect(permissionDecisionLabel('allow_always')).toBe('Always allowed');
    expect(permissionDecisionLabel('deny')).toBe('Denied');
  });

  it('labels permission actions', () => {
    expect(permissionActionLabel('read')).toBe('Read');
    expect(permissionActionLabel('edit')).toBe('Edit');
    expect(permissionActionLabel('glob')).toBe('Glob');
    expect(permissionActionLabel('grep')).toBe('Grep');
    expect(permissionActionLabel('shell')).toBe('Shell');
    expect(permissionActionLabel('webfetch')).toBe('Web fetch');
    expect(permissionActionLabel('subagent')).toBe('Subagent');
    expect(permissionActionLabel('mcp')).toBe('MCP');
  });

  it('identifies a paid route only by the exact permission action and native target', () => {
    for (const target of ['classify:openai/gpt-6-luna', 'classify:google/gemini-decision-1',
      'classify:google/gemini-decision-2']) {
      expect(classificationRoute('subagent', target)).not.toBeNull();
      for (const action of ['edit', 'shell', 'mcp', 'browser'] as const) {
        expect(classificationRoute(action, target)).toBeNull();
      }
      for (const other of [target.toUpperCase(), target + ' ', target + '\n', ' ' + target,
        target.replace('/', '\\'), target.replace(':', '：'), target + '/extra', target + '?model=other']) {
        expect(classificationRoute('subagent', other)).toBeNull();
      }
    }
    expect(classificationRoute('subagent', 'classify:google/gemini-decision-3')).toBeNull();
    expect(classificationRoute('subagent', 'classify:openai/gemini-decision-2')).toBeNull();
  });

  it('maps decisions to tones', () => {
    expect(permissionDecisionTone('allow')).toBe('primary');
    expect(permissionDecisionTone('allow_always')).toBe('secondary');
    expect(permissionDecisionTone('deny')).toBe('danger');
  });
});
