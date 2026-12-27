// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { pinnedToolHeading, revealFocusedTool } from '../lib/toolTimelinePosition';

afterEach(() => document.body.replaceChildren());

function fixture() {
  const scroll = document.createElement('div');
  scroll.className = 'workbench-scroll';
  document.body.append(scroll);
  const group = scroll.appendChild(document.createElement('section'));
  const row = group.appendChild(document.createElement('div'));
  row.className = 'tool-summary-row';
  const button = row.appendChild(document.createElement('button'));
  row.style.position = 'sticky';
  const bounds = (element: HTMLElement, y: number, h: number) => {
    element.getBoundingClientRect = () => new DOMRect(0, y, 500, h);
  };
  bounds(scroll, 50, 400);
  bounds(group, -100, 800);
  bounds(row, 50, 28);
  scroll.scrollTop = 300;
  return { scroll, group, row, button, bounds };
}

it('leaves unpinned, inactive, and offscreen headings alone', () => {
  const { button, bounds, row, group } = fixture();
  row.style.position = 'static';
  expect(pinnedToolHeading(button)).toBeNull();
  row.style.position = 'sticky';
  bounds(row, 20, 28);
  expect(pinnedToolHeading(button)).toBeNull();
  bounds(row, 460, 28);
  expect(pinnedToolHeading(button)).toBeNull();
  bounds(group, 120, 800);
  bounds(row, 120, 28);
  expect(pinnedToolHeading(button)).toBeNull();
});

it.each(['removed', 'hidden', 'inert', 'still open', 'reparented'])('ignores a %s run after capture', reason => {
  const { scroll, button, bounds, row, group } = fixture();
  const restore = pinnedToolHeading(button)!;
  bounds(row, -100, 28);
  button.setAttribute('aria-expanded', 'false');
  if (reason === 'removed') group.remove();
  if (reason === 'hidden' || reason === 'inert') scroll.setAttribute(reason, '');
  if (reason === 'still open') button.setAttribute('aria-expanded', 'true');
  if (reason === 'reparented') document.body.append(group);
  restore();
  expect(scroll.scrollTop).toBe(300);
});

it('keeps an outgoing partially clipped trigger reachable after collapse', () => {
  const { scroll, button, bounds, row } = fixture();
  Object.defineProperty(scroll, 'currentCSSZoom', { value: 1.2 });
  bounds(row, 35, 28);
  const restore = pinnedToolHeading(button)!;
  button.setAttribute('aria-expanded', 'false');
  bounds(row, -100, 28);
  restore();
  expect(scroll.scrollTop).toBe(175);
});

it('reveals only the keyboard control obscured by the heading and then leaves manual scrolling alone', () => {
  const { scroll, group, bounds, row } = fixture();
  Object.defineProperty(scroll, 'currentCSSZoom', { value: 1.2 });
  const steps = group.appendChild(document.createElement('ol'));
  const item = steps.appendChild(document.createElement('button'));
  bounds(item, 54, 28);
  revealFocusedTool(steps, item);
  expect(scroll.scrollTop).toBe(300);
  item.focus();
  revealFocusedTool(steps, item);
  expect(scroll.scrollTop).toBe(276);
  scroll.scrollTop = 290;
  scroll.dispatchEvent(new Event('scroll'));
  expect(scroll.scrollTop).toBe(290);
  bounds(item, 81, 28);
  revealFocusedTool(steps, item);
  expect(scroll.scrollTop).toBe(290);
  bounds(item, 54, 28);
  row.style.position = 'static';
  revealFocusedTool(steps, item);
  expect(scroll.scrollTop).toBe(290);
});
