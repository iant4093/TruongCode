import { afterEach, expect, it, vi } from 'vitest';
import { trackDictationHold } from '../lib/dictationHold';

const first = { key: 'M', code: 'KeyM', timeStamp: 10, isTrusted: true, repeat: false };
const last = { ...first, key: 'm', timeStamp: 310 };

function listen(down = first) {
  const on = vi.fn();
  const off = vi.fn();
  vi.stubGlobal('window', { addEventListener: on, removeEventListener: off });
  const finish = vi.fn();
  const abort = vi.fn();
  const detach = trackDictationHold(down, finish, abort);
  const listener = (type: string) => on.mock.calls.find(([key]) => key === type)?.[1];
  const release = listener('keyup');
  const blur = listener('blur');
  const removed = () => {
    expect(off).toHaveBeenCalledWith('keyup', release, true);
    expect(off).toHaveBeenCalledWith('blur', blur);
  };
  return { finish, abort, detach, release, blur, removed, on };
}

afterEach(() => vi.unstubAllGlobals());

it('only tracks an original trusted dictation press', () => {
  for (const other of [{ isTrusted: false }, { key: 'N' }, { repeat: true }]) {
    const t = listen({ ...first, ...other });
    expect(t.on).not.toHaveBeenCalled();
    t.detach();
    expect(t.finish).not.toHaveBeenCalled();
    expect(t.abort).not.toHaveBeenCalled();
  }
});

it('preserves tap to toggle, even if the next release is delayed', () => {
  const t = listen();
  t.release({ ...last, timeStamp: 309.99 });
  t.removed();
  t.release({ ...last, timeStamp: 900 });
  t.blur();
  expect(t.finish).not.toHaveBeenCalled();
  expect(t.abort).not.toHaveBeenCalled();
});

it('releases exactly at 300ms on the same physical key, independent of modifier or layout changes', () => {
  const t = listen();
  for (const other of [
    { isTrusted: false }, { code: 'KeyN' }, { key: 'Shift', code: 'ShiftLeft' },
    { code: '', key: 'q' }, { repeat: true },
  ]) t.release({ ...last, ...other });
  expect(t.finish).not.toHaveBeenCalled();
  t.release({ ...last, key: 'µ' });
  t.removed();
  t.release(last);
  t.blur();
  expect(t.finish).toHaveBeenCalledTimes(1);
  expect(t.abort).not.toHaveBeenCalled();
});

it('matches the logical key when either physical code is missing', () => {
  for (const [down, up] of [['', 'KeyM'], ['KeyM', ''], ['Unidentified', 'KeyM'], ['KeyM', 'Unidentified']]) {
    const t = listen({ ...first, code: down });
    t.release({ ...last, key: 'n', code: up });
    expect(t.finish).not.toHaveBeenCalled();
    t.release({ ...last, code: up });
    expect(t.finish).toHaveBeenCalledTimes(1);
    t.removed();
  }
});

it('cancels a lost hold and detaches on cancellation, explicit finish or owner change', () => {
  for (const lost of [false, true]) {
    const t = listen();
    if (lost) t.blur();
    else t.detach();
    t.removed();
    t.blur();
    t.release(last);
    expect(t.abort).toHaveBeenCalledTimes(lost ? 1 : 0);
    expect(t.finish).not.toHaveBeenCalled();
  }
});
