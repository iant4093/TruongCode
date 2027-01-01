// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ContextMenuHost, getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { focusedDialogText } from '../lib/dialogText';
import { selectElementText } from '../lib/fieldEdit';

const write = vi.fn<(value: string) => Promise<void>>();
const fallback = vi.fn(() => true);
const clipboard = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
const exec = Object.getOwnPropertyDescriptor(document, 'execCommand');
let root: Root, host: HTMLElement, fixture: HTMLElement, dialog: HTMLElement;
const find = (query: string) => fixture.querySelector<HTMLElement>(query)!;
const selected = () => document.getSelection()!;
const item = (id: string) => document.querySelector<HTMLButtonElement>('[data-menu-item="' + id + '"]')!;
const context = (target: HTMLElement) => {
  const event = new MouseEvent('contextmenu', { bubbles: true, cancelable: true });
  act(() => { target.dispatchEvent(event); });
  expect(event.defaultPrevented).toBe(true);
  return getContextMenuRequest();
};
const choose = (id: string) => act(async () => item(id).click());

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  write.mockReset().mockResolvedValue(undefined);
  fallback.mockClear();
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: write } });
  Object.defineProperty(document, 'execCommand', { configurable: true, value: fallback });
  fixture = document.body.appendChild(document.createElement('div'));
  fixture.innerHTML = `
    <main inert><div class="transcript-content">PRIVATE transcript</div><textarea class="composer-input">draft</textarea></main>
    <div class="modal-backdrop"><section role="dialog" aria-modal="true">
      <h3>Review goal</h3>
      <p>Use <strong dir="auto">نموذج</strong> now</p>
      <pre tabindex="0">line one
  line two</pre>
      <button>Approve</button><label>Secret <input type="password" value="PRIVATE"></label>
      <p id="mixed">Visible <span hidden>PRIVATE</span></p>
      <a href="https://example.invalid/">Help</a>
    </section></div>`;
  dialog = find('section');
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
  act(() => root.render(createElement(ContextMenuHost)));
});

afterEach(() => {
  act(() => { hideContextMenu(); root.unmount(); });
  selected().removeAllRanges();
  host.remove();
  fixture.remove();
  if (clipboard) Object.defineProperty(navigator, 'clipboard', clipboard);
  else Reflect.deleteProperty(navigator, 'clipboard');
  if (exec) Object.defineProperty(document, 'execCommand', exec);
  else Reflect.deleteProperty(document, 'execCommand');
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it.each(['h3', 'strong', 'pre'])('selects only the visible %s block and restores focus without adding a tab stop', async tag => {
  const region = find(tag === 'strong' ? 'p' : tag);
  const previous = region.getAttribute('tabindex');
  selectElementText(find('main'));
  expect(context(find(tag))?.label).toBe('Dialog actions');
  expect(item('generic-copy').disabled).toBe(true);
  await choose('generic-select-all');
  expect(document.activeElement).toBe(region);
  expect(focusedDialogText()?.region).toBe(region);
  expect(selected().toString()).toBe(region.textContent);
  expect(region.contains(selected().anchorNode) && region.contains(selected().focusNode)).toBe(true);
  context(region);
  await act(async () => {
    document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  });
  expect(document.activeElement).toBe(region);
  await act(async () => find('button').focus());
  expect(region.getAttribute('tabindex')).toBe(previous);
  expect(focusedDialogText()).toBeUndefined();
  expect(write).not.toHaveBeenCalled();
});

it.each(['button', 'label', '#mixed', '#mixed span', 'section', '.modal-backdrop', 'main'])(
  'does not offer page actions through %s while the dialog is open', tag => {
    expect(context(find(tag))).toBeNull();
    expect(write).not.toHaveBeenCalled();
  },
);

it('leaves active transcript, field and external link menus intact', async () => {
  expect(context(find('a'))?.label).toBe('Link actions');
  act(() => hideContextMenu());
  const field = find('input') as HTMLInputElement;
  field.focus();
  field.select();
  expect(context(field)?.textActions?.selectAll).toBe('select-all');
  expect(item('copy')).toBeNull();
  expect(item('cut')).toBeNull();
  expect(getContextMenuRequest()!.textActions!.nativeCopy()).toBeUndefined();
  act(() => hideContextMenu());
  dialog.remove();
  find('main').removeAttribute('inert');
  expect(context(find('main'))?.label).toBe('Page actions');
  await choose('generic-select-all');
  expect(selected().toString()).toBe('PRIVATE transcript');
  expect(write).not.toHaveBeenCalled();
});

it('copies a current partial selection from the dialog with its direction and whitespace intact', async () => {
  const region = find('pre');
  const text = region.firstChild!;
  selected().setBaseAndExtent(text, text.textContent!.length, text, 8);
  const expected = selected().toString();
  context(region);
  expect(item('generic-copy').disabled).toBe(false);
  await choose('generic-copy');
  expect(write).toHaveBeenCalledExactlyOnceWith(expected);
  expect(document.activeElement).toBe(region);
  expect(selected().anchorOffset).toBeGreaterThan(selected().focusOffset);
  expect(fallback).not.toHaveBeenCalled();
});

it.each(['text', 'hidden', 'replaced', 'closed', 'inert', 'other dialog', 'cleared', 'blur'])(
  'rejects a stale dialog selection after %s and never restores into a replacement', async reason => {
    const source = find('p');
    selectElementText(source);
    const old = context(source)!;
    expect(item('generic-copy').disabled).toBe(false);
    await act(async () => {
      if (reason === 'text') source.textContent = 'Changed';
      if (reason === 'hidden') source.hidden = true;
      if (reason === 'replaced') source.replaceWith(source.cloneNode(true));
      if (reason === 'closed') dialog.remove();
      if (reason === 'inert') dialog.setAttribute('inert', '');
      if (reason === 'other dialog') fixture.append(dialog.cloneNode(true));
      if (reason === 'cleared') selected().removeAllRanges();
      if (reason === 'blur') window.dispatchEvent(new Event('blur'));
    });
    if (reason === 'cleared') await choose('generic-copy');
    expect(getContextMenuRequest()).toBeNull();
    expect(old.textActions!.nativeCopy()).toBeUndefined();
    if (['text', 'hidden', 'replaced'].includes(reason)) expect(document.activeElement).toBe(dialog);
    expect(document.activeElement?.closest('main')).toBeNull();
    expect(write).not.toHaveBeenCalled();
    expect(fallback).not.toHaveBeenCalled();
  },
);

it('does not let a retired selection or late clipboard rejection take over a later dialog', async () => {
  let fail!: () => void;
  write.mockReturnValueOnce(new Promise((_, reject) => { fail = () => reject(new Error('refused')); }));
  selectElementText(find('p'));
  const old = context(find('p'))!;
  await choose('generic-copy');
  expect(write).toHaveBeenCalledExactlyOnceWith('Use نموذج now');
  dialog.replaceWith(dialog.cloneNode(true));
  const next = find('pre');
  next.focus();
  selectElementText(next);
  const current = context(next);
  await act(async () => {
    fail();
    await old.sections.flatMap(section => section.items).find(row => row.id === 'generic-select-all')!.onSelect();
  });
  expect(getContextMenuRequest()).toBe(current);
  expect(selected().toString()).toBe(next.textContent);
  expect(write).toHaveBeenCalledOnce();
  expect(fallback).not.toHaveBeenCalled();
});

it('restores focus to noninteractive text after a guarded copy fallback', async () => {
  write.mockRejectedValueOnce(new Error('use fallback'));
  const paragraph = find('p');
  selectElementText(paragraph);
  context(paragraph);
  await choose('generic-copy');
  expect(fallback).toHaveBeenCalledExactlyOnceWith('copy');
  expect(document.activeElement).toBe(paragraph);
  expect(focusedDialogText()?.region).toBe(paragraph);
  expect(document.querySelector('textarea[readonly]')).toBeNull();
});

it('returns to the still-open panel on same-text replacement, leaving the replacement unselected', async () => {
  const heading = find('h3');
  selectElementText(heading);
  const old = context(heading)!;
  await act(async () => { heading.textContent = heading.textContent; });
  expect(getContextMenuRequest()).toBeNull();
  expect(document.activeElement).toBe(dialog);
  expect(selected().isCollapsed).toBe(true);
  await old.sections.flatMap(section => section.items).find(row => row.id === 'generic-select-all')!.onSelect();
  expect(selected().isCollapsed).toBe(true);
  expect(old.textActions!.nativeCopy()).toBeUndefined();
  expect(write).not.toHaveBeenCalled();
});

it('uses the exact live selection for native Copy and retires it after selection changes', async () => {
  const region = find('pre');
  selectElementText(region);
  const request = context(region)!;
  let value: string | undefined;
  await act(async () => {
    hideContextMenu();
    value = request.textActions!.nativeCopy();
  });
  expect(value).toBe(region.textContent);
  expect(document.activeElement).toBe(region);
  const next = context(region)!;
  await act(async () => {
    selected().removeAllRanges();
    hideContextMenu();
    expect(next.textActions!.nativeCopy()).toBeUndefined();
  });
  expect(write).not.toHaveBeenCalled();
});

it('leaves a handled preview menu alone and does not adopt an unrelated selected field', () => {
  const paragraph = find('p');
  paragraph.addEventListener('contextmenu', event => event.preventDefault(), { once: true });
  expect(context(paragraph)).toBeNull();
  const field = find('input') as HTMLInputElement;
  field.focus();
  field.select();
  expect(context(paragraph)?.label).toBe('Dialog actions');
  expect(item('generic-copy').disabled).toBe(true);
  expect(write).not.toHaveBeenCalled();
});

it.each(['same', 'replaced', 'hidden'])('keeps an unrelated toolbar click out of a %s table selection', async state => {
  const table = dialog.appendChild(document.createElement('div'));
  table.tabIndex = 0;
  table.className = 'file-preview-table-scroll';
  table.textContent = '=2+2';
  const trigger = find('button');
  trigger.focus();
  selectElementText(table);
  const request = context(trigger)!;
  expect(request.label).toBe('Table selection');
  expect(request.suppressTextActions).toBe(true);
  expect(item('generic-copy').disabled).toBe(true);
  expect(item('generic-select-all')).toBeNull();
  if (state === 'same') {
    await choose('return-to-table');
    expect(document.activeElement).toBe(table);
  } else {
    await act(async () => {
      if (state === 'replaced') table.replaceWith(table.cloneNode(true));
      else table.hidden = true;
    });
    expect(getContextMenuRequest()).toBeNull();
    await request.sections[0].items.find(row => row.id === 'return-to-table')!.onSelect();
    expect(document.activeElement).not.toBe(find('.file-preview-table-scroll'));
  }
  expect(write).not.toHaveBeenCalled();
  expect(fallback).not.toHaveBeenCalled();
});
