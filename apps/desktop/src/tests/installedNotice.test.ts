// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { HIDE_HIGHLIGHTS, INSTALLED_VERSION, recordInstalledVersion } from '../lib/installedNotice';

function native(label = 'main') {
  vi.stubGlobal('__TAURI_INTERNALS__', {
    metadata: { currentWindow: { label }, currentWebview: { label } },
  });
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

it('records a first stable run and announces only a newer installed release once', () => {
  native();
  for (const bad of ['1.2.3-alpha', 'v1.2.3', '0.01.2', '', '3.9999999999.2']) {
    expect(recordInstalledVersion(bad)).toBe(false);
    expect(localStorage.getItem(INSTALLED_VERSION)).toBeNull();
  }
  expect(recordInstalledVersion('0.1.9')).toBe(false);
  expect(localStorage.getItem(INSTALLED_VERSION)).toBe('0.1.9');
  expect(recordInstalledVersion('0.1.10')).toBe(true);
  expect(recordInstalledVersion('0.2.0')).toBe(true);
  expect(recordInstalledVersion('1.0.0')).toBe(true);
  expect(recordInstalledVersion('1.0.0')).toBe(false);
  expect(recordInstalledVersion('0.1.19')).toBe(false);
  expect(localStorage.getItem(INSTALLED_VERSION)).toBe('1.0.0');
  expect(recordInstalledVersion('1.0.0')).toBe(false);
});

it('stays quiet after opting out, on inconsistent storage and for non-main windows', () => {
  for (const role of ['settings', 'child', 'main-preview']) {
    native(role);
    expect(recordInstalledVersion('1.0.0')).toBe(false);
    expect(localStorage.getItem(INSTALLED_VERSION)).toBeNull();
  }
  native();
  localStorage.setItem(INSTALLED_VERSION, 'old');
  expect(recordInstalledVersion('1.0.0')).toBe(false);
  localStorage.setItem(HIDE_HIGHLIGHTS, 'off');
  expect(recordInstalledVersion('1.2.3')).toBe(false);
  localStorage.removeItem(HIDE_HIGHLIGHTS);
  expect(recordInstalledVersion('1.2.3')).toBe(false);
  const blocked = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {});
  expect(recordInstalledVersion('1.2.4')).toBe(false);
  blocked.mockImplementation(() => { throw Error('unavailable'); });
  expect(recordInstalledVersion('1.2.4')).toBe(false);
  expect(localStorage.getItem(INSTALLED_VERSION)).toBe('1.2.3');
});
