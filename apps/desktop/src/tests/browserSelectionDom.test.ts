// @vitest-environment jsdom
// Exercise the exact page-side scripts with synthetic, offline documents.
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import source from '../../src-tauri/src/browser/selection.rs?raw';

function script(name: 'READ' | 'CLEAR', capture: string) {
  const start = 'const ' + name + ': &str = r#"';
  const body = source.split(start)[1].split('"#;')[0];
  return body.replaceAll('$capture', capture).replaceAll('$limit', '1201');
}
function read(capture = 'capture') {
  return JSON.parse(window.eval(script('READ', capture))) as { text?: string; blocked?: string };
}
function clear(capture = 'capture') {
  window.eval(script('CLEAR', capture));
}
function select(id: string) {
  const el = document.getElementById(id)!;
  const selection = window.getSelection()!;
  selection.removeAllRanges();
  selection.selectAllChildren(el);
  return selection;
}

beforeEach(() => {
  document.title = 'DEMO_PRIVATE_TITLE';
  document.body.innerHTML = '<p id="early">Ordinary <em>words</em></p>' +
    '<input id="input" value="DEMO_INPUT"><textarea id="area">DEMO_EDIT</textarea>' +
    '<div contenteditable><span id="edit">DEMO_EDIT</span></div>' +
    '<div role="textbox"><span id="custom">DEMO_EDIT</span></div>' +
    '<div data-private><span id="private">DEMO_PRIVATE</span></div>' +
    '<p id="late">Later words</p>';
});

afterEach(() => {
  window.dispatchEvent(new Event('pagehide'));
  window.getSelection()?.removeAllRanges();
  document.body.replaceChildren();
  document.title = '';
  vi.useRealTimers();
  vi.restoreAllMocks();
});

it('does not stringify a field, editable subtree, or range that crosses one', () => {
  const selection = select('early');
  const stringify = vi.spyOn(selection, 'toString');
  for (const id of ['area', 'edit', 'custom', 'private']) {
    select(id);
    expect(read()).toEqual({ url: location.href, blocked: 'private' });
  }
  const whole = document.createRange();
  whole.setStartBefore(document.getElementById('early')!);
  whole.setEndAfter(document.getElementById('late')!);
  selection.removeAllRanges();
  selection.addRange(whole);
  expect(read().blocked).toBe('private');
  const input = document.getElementById('input') as HTMLInputElement;
  input.focus();
  input.select();
  expect(read().blocked).toBe('private');
  expect(stringify).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(input);
});

it('clears an accepted ordinary quote only once and never copies page title metadata', () => {
  const selection = select('early');
  expect(read()).toEqual({ url: location.href, text: 'Ordinary words' });
  clear('other');
  expect(selection.toString()).toBe('Ordinary words');
  clear();
  expect(selection.rangeCount).toBe(0);
  select('early');
  clear();
  expect(selection.toString()).toBe('Ordinary words');
});

it('preserves replacement and identical reselections, newer captures, edits and moved focus', () => {
  const selection = select('early');
  read();
  select('late');
  clear();
  expect(selection.toString()).toBe('Later words');
  read();
  select('late');
  clear();
  expect(selection.toString()).toBe('Later words');
  read('before');
  read('after');
  clear('before');
  expect(selection.toString()).toBe('Later words');
  document.getElementById('late')!.firstChild!.textContent = 'Updated';
  clear('after');
  expect(selection.toString()).toBe('Updated');
  read();
  document.getElementById('input')!.focus();
  clear();
  expect(document.activeElement?.id).toBe('input');
});

it('retires abandoned captures and bounds the passage before native transport', () => {
  vi.useFakeTimers();
  document.getElementById('early')!.textContent = '🧪'.repeat(2400);
  const selection = select('early');
  expect(read().text).toBe('🧪'.repeat(1201));
  vi.advanceTimersByTime(5001);
  clear();
  expect(selection.rangeCount).toBe(1);
  expect(vi.getTimerCount()).toBe(0);
  document.getElementById('early')!.textContent = '🧪'.repeat(150000);
  select('early');
  expect(read()).toEqual({ url: location.href, blocked: 'large' });
});
