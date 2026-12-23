import { describe, expect, it, vi } from 'vitest';
import { checkedCapture, captureJson, createDiagnosticCapture } from '../lib/diagnostics';
import { searchSettings, paletteSettings } from '../lib/settingsSearch';
import { initialState } from '../lib/workbench';
import { model, session } from './fixtures';

const env = { appVersion: '0.88.3', desktop: true, platform: 'mac' as const, narrow: false, running: 1 };

describe('private diagnostic captures', () => {
  it('projects only approved counters and flags, even from a populated workbench', () => {
    const privateText = 'PRIVATE-API-KEY';
    const location = '/Users/PRIVATE/secret.rs';
    const item = { path: location, line: 2, column: 4, source: privateText, message: privateText };
    const board = {
      ...initialState(),
      workspacePath: location, activeSessionId: privateText,
      agent: privateText, modelId: privateText,
      sessions: [session({ id: privateText, title: privateText })],
      settings: { credentials: privateText }, logs: [privateText],
      draft: privateText, pageUrl: 'https://example.invalid/PRIVATE',
      warnings: [location, privateText],
      models: [model({ id: privateText, provider: privateText, supports_fast: true, supports_caching: false })],
      agents: [{ name: privateText, description: privateText, scope: 'project', mode: 'primary',
        model: privateText, tools: privateText }],
      diagnostics: { [location]: [
        { ...item, severity: 'error' as const }, { ...item, severity: 'warning' as const },
        { ...item, severity: 'hint' as const },
      ] },
    };
    const capture = createDiagnosticCapture(board, env);
    expect(capture).toEqual({
      format: 'truongcode.diagnostics.v1', version: '0.88.3', platform: 'mac', runtime: 'desktop',
      layout: 'regular', activity: 'running', running: 1, warnings: 2, models: 1,
      agents: 1, lsp_errors: 1, lsp_warnings: 1, thinking: true, caching: false, fast: true,
    });
    const json = captureJson(capture);
    expect(json).not.toMatch(/PRIVATE|https:|\/Users|credential|title|session|prompt|logs|provider|model_id/i);
    expect(json.length).toBeLessThan(4096);
    expect(checkedCapture(JSON.parse(json))).toEqual(capture);
    board.warnings.push('late');
    board.models[0]!.supports_fast = false;
    expect(captureJson(capture)).toBe(json);
  });

  it('caps counts and drops build metadata, custom suffixes and out-of-range versions', () => {
    for (const appVersion of ['1.2.3+secret', '1.2.3\n', '1.2.3.4', 'v1.2.3', '01.2.3', '0.0.100000', null]) {
      const capture = createDiagnosticCapture({ ...initialState(), cancelling: true }, {
        ...env, running: 99999, appVersion, narrow: true, desktop: false,
      });
      expect(capture).toMatchObject({ running: 65535, version: 'unavailable', activity: 'cancelling',
        runtime: 'preview', layout: 'compact' });
    }
  });

  it('rejects unknown, missing, nested, inherited or out-of-domain values without evaluating them', () => {
    const capture = createDiagnosticCapture(initialState(), env);
    const injected = vi.fn(() => 'PRIVATE');
    const missing: Partial<Record<keyof typeof capture, unknown>> = { ...capture };
    delete missing.models;
    const getter = Object.defineProperty({ ...capture }, 'models', { enumerable: true, get: injected });
    for (const value of [
      null, 'text', Object.values(capture), missing, getter, Object.create(capture),
      Object.assign(Object.create({ toJSON: injected }), capture),
      { ...capture, toJSON: injected }, { ...capture, [Symbol('other')]: true }, { ...capture, name: 'PRIVATE' },
      { ...capture, format: 'truongcode.diagnostics.v2' }, { ...capture, version: '0.1.2-private' },
      { ...capture, version: ['0.1.2'] }, { ...capture, activity: 'PRIVATE' }, { ...capture, platform: '<img>' },
      { ...capture, layout: { regular: null } }, { ...capture, runtime: false }, { ...capture, thinking: 1 },
      ...[-1, -0, 1.5, NaN, Infinity, 65536, '1', undefined].map((models) => ({ ...capture, models })),
    ]) {
      expect(() => checkedCapture(value)).toThrow('Invalid diagnostics capture.');
    }
    expect(injected).not.toHaveBeenCalled();
    expect(() => captureJson({ ...capture, toJSON: injected } as typeof capture)).toThrow();
    expect(injected).not.toHaveBeenCalled();
  });

  it('leads from settings and palette search to the About inspector', () => {
    for (const query of ['diagnostics', 'tcdiag', 'offline capture', 'provider check', 'key source']) {
      const hit = { group: 'About', tab: 'about', label: 'Diagnostics' };
      expect(searchSettings(query).flat()).toContainEqual(hit);
      expect(paletteSettings(query)).toContainEqual(hit);
    }
  });
});
