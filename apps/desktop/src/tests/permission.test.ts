import { describe, expect, it } from 'vitest';
import {
  PERMISSION_CHOICES,
  choiceForKey,
  permissionActionLabel,
  permissionDecisionLabel,
  permissionDecisionTone,
} from '../lib/permission';

describe('permission choices', () => {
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

  it('maps decisions to tones', () => {
    expect(permissionDecisionTone('allow')).toBe('primary');
    expect(permissionDecisionTone('allow_always')).toBe('secondary');
    expect(permissionDecisionTone('deny')).toBe('danger');
  });
});
