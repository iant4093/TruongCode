// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { bindFieldPaste, pasteIntoField } from '../lib/fieldEdit';

const clipboard = vi.hoisted(() => ({ readClipboardText: vi.fn(), copyToClipboard: vi.fn() }));
vi.mock('../lib/clipboard', () => clipboard);

afterEach(() => {
  document.body.replaceChildren();
  vi.resetAllMocks();
});

it.each(['owner', 'field', 'edit', 'modal', 'composing'])('drops a delayed menu paste after a change to %s', async (reason) => {
  let finish!: (text: string) => void;
  clipboard.readClipboardText.mockReturnValue(new Promise<string>((resolve) => { finish = resolve; }));
  const field = document.createElement('textarea');
  document.body.append(field);
  field.value = 'keep';
  const handle = vi.fn(() => false);
  bindFieldPaste(field, { owner: {}, handle });
  const result = pasteIntoField(field, { start: 0, end: 4 });
  if (reason === 'owner') bindFieldPaste(field, { owner: {}, handle });
  if (reason === 'field') field.remove();
  if (reason === 'edit') field.value = 'new';
  if (reason === 'modal') field.setAttribute('inert', '');
  if (reason === 'composing') field.dataset.composing = 'true';
  finish('Never insert this');
  expect(await result).toBe('failed');
  expect(field.value).toBe(reason === 'edit' ? 'new' : 'keep');
  expect(handle).not.toHaveBeenCalled();
});

it('uses one current handler for a delayed read and never manufactures clipboard ownership', async () => {
  const field = document.createElement('textarea');
  document.body.append(field);
  field.value = 'keep';
  const owner = {};
  const first = vi.fn(() => false);
  const last = vi.fn(() => true);
  const range = { start: 1, end: 3 };
  const release = bindFieldPaste(field, { owner, handle: first });
  clipboard.readClipboardText.mockResolvedValue('late');
  const result = pasteIntoField(field, range);
  const unbind = bindFieldPaste(field, { owner, handle: last });
  release();
  expect(await result).toBe('ok');
  expect(first).not.toHaveBeenCalled();
  expect(last.mock.calls).toEqual([['late', range, null]]);
  expect(field.value).toBe('keep');
  unbind();
  await pasteIntoField(field, range, 'yes');
  expect(field.value).toBe('kyesp');
  expect(last).toHaveBeenCalledOnce();
});
