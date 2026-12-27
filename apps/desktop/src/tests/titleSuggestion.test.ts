import { beforeEach, describe, expect, it, vi } from 'vitest';
import { generateTitle, type TitleTarget } from '../contract';
import { TitleSuggestions } from '../lib/titleSuggestion';

vi.mock('../contract', () => ({ generateTitle: vi.fn() }));

const target: TitleTarget = { workspace: '/work/project', session_id: 'first', title: 'Review this' };
const generate = vi.mocked(generateTitle);

describe('title suggestion ownership', () => {
  beforeEach(() => { generate.mockReset(); });

  it('reserves one request per chat and workspace without handing the previous result to a reopened dialog', async () => {
    const titles = new TitleSuggestions();
    let finish!: (title: string) => void;
    let current = true;
    generate.mockImplementationOnce(() => new Promise<string>(resolve => { finish = resolve; }))
      .mockResolvedValue('Other answer');
    const first = titles.request(target, () => current);
    const pending = titles.waitingFor(target);
    expect(pending).toBeDefined();
    await expect(titles.request({ ...target, title: 'Renamed' }, () => true)).resolves.toBeNull();
    expect(generate).toHaveBeenCalledTimes(1);
    expect(generate).toHaveBeenCalledWith(target);
    current = false;
    for (const other of [{ ...target, session_id: 'second' }, { ...target, workspace: '/work/other' }]) {
      await expect(titles.request(other, () => true)).resolves.toBe('Other answer');
      expect(titles.waitingFor(other)).toBeUndefined();
      expect(titles.waitingFor(target)).toBe(pending);
    }
    finish('Late suggestion');
    await expect(first).resolves.toBeNull();
    await expect(pending).resolves.toBeUndefined();
    expect(titles.waitingFor(target)).toBeUndefined();
    await expect(titles.request(target, () => true)).resolves.toBe('Other answer');
    expect(generate).toHaveBeenCalledTimes(4);
  });

  it('refuses a stale owner before reserving or dispatching a request', async () => {
    const titles = new TitleSuggestions();
    await expect(titles.request(target, () => false)).resolves.toBeNull();
    let current = true;
    const request = titles.request(target, () => current);
    current = false;
    await expect(request).resolves.toBeNull();
    expect(generate).not.toHaveBeenCalled();
    expect(titles.waitingFor(target)).toBeUndefined();
  });

  it('clears the reservation after provider failure, allowing a deliberate retry', async () => {
    const titles = new TitleSuggestions();
    const title = '🧭'.repeat(120);
    generate.mockRejectedValueOnce(new Error('private detail')).mockResolvedValueOnce(title);
    await expect(titles.request(target, () => true)).resolves.toBeNull();
    expect(titles.waitingFor(target)).toBeUndefined();
    await expect(titles.request(target, () => true)).resolves.toBe(title);
  });

  it.each(['  ', 'a\nb', 'x\u200by', 'x\u202ey', 'a'.repeat(121), '🧭'.repeat(121), null, {}])(
    'rejects invalid title reply %# without retaining the result', async value => {
      const titles = new TitleSuggestions();
      generate.mockResolvedValueOnce(value as string);
      await expect(titles.request(target, () => true)).resolves.toBeNull();
      expect(titles.waitingFor(target)).toBeUndefined();
    },
  );
});
