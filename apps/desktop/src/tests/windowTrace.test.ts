// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import probe from '../../src-tauri/src/window_trace.js?raw';

// Exercise the exact script embedded in the native installer, including
// its origin boundary. jsdom has no layout engine, so model hit-testing.
function setup() {
  document.body.innerHTML = '<div id="root"><main class="onboarding-provider-view">' +
    '<input id="onboarding-provider-search" value="private" />' +
    '<button class="provider-row" data-provider="private"><span>name</span></button></main></div>';
  const input = document.querySelector('input')!;
  const button = document.querySelector('button')!;
  const label = document.querySelector('span')!;
  input.getBoundingClientRect = () => new DOMRect(100, 50, 200, 36);
  button.getBoundingClientRect = () => new DOMRect(100, 100, 200, 50);
  const run = new Function('window', 'document', 'location', 'innerWidth', 'innerHeight', 'getComputedStyle',
    'return (' + probe + ')');
  let covered = false;
  const page = {
    readyState: 'complete',
    querySelector: document.querySelector.bind(document),
    elementFromPoint: (_: number, y: number) => covered ? document.body : y < 90 ? input : label,
  };
  const check = (url = 'tauri://localhost/', frame = window) =>
    run(frame, page, new URL(url), 940, 620, (el: HTMLElement) => ({
      visibility: 'visible', opacity: el.style.opacity || '1', display: el.style.display || 'block',
    }));
  return { check, input, button, page, cover: () => { covered = true; } };
}

afterEach(() => document.body.replaceChildren());

it('checks only a local top-level provider chooser after startup', () => {
  const { check, page, input } = setup();
  for (const url of ['tauri://localhost/', 'http://tauri.localhost/', 'https://tauri.localhost/']) {
    expect(check(url)).toBe(true);
  }
  for (const url of ['tauri://foreign/', 'http://localhost/', 'https://tauri.localhost.example/', 'file:///']) {
    expect(check(url)).toBe(false);
  }
  expect(check(undefined, {} as typeof window)).toBe(false);
  page.readyState = 'loading';
  expect(check()).toBe(false);
  page.readyState = 'complete';
  input.disabled = true;
  expect(check()).toBe(false);
  input.remove();
  expect(check()).toBe(false);
});

it('rejects covered, hidden, missing and off-screen provider actions without clicking or typing', () => {
  const { check, button, input, cover } = setup();
  let activated = false;
  button.onclick = () => { activated = true; };
  expect(check()).toBe(true);
  for (const name of ['inert', 'hidden']) {
    button.setAttribute(name, '');
    expect(check()).toBe(false);
    button.removeAttribute(name);
  }
  button.parentElement!.style.opacity = '0';
  expect(check()).toBe(false);
  button.parentElement!.style.opacity = '1';
  const visible = button.getBoundingClientRect;
  button.getBoundingClientRect = () => new DOMRect(10, 700, 60, 50);
  expect(check()).toBe(false);
  button.getBoundingClientRect = visible;
  expect(check()).toBe(true);
  cover();
  expect(check()).toBe(false);
  button.remove();
  expect(check()).toBe(false);
  expect(activated).toBe(false);
  expect(input.value).toBe('private');
});
