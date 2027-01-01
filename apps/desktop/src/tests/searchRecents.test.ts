import { describe, expect, it } from 'vitest';
import type { HomeOverview } from '../contract';
import { adjacentRecents, recentPage } from '../lib/searchRecents';
import { session } from './fixtures';

const home = 'C:/work/α';
const other = 'D:/work/α';
const primary = Array.from({ length: 401 }, (_, i) => ({
  ...session({ id: String(90000000 + i) + '-1111-4111-8111-111111111111' }),
  workspace_path: home,
}));
const at = (offset: number) => ({ offset, stamp: offset.toString(16).padStart(16, 'a') });
const reply = (offset: number): HomeOverview => ({
  workspace_path: home, projects: [{ path: home, name: 'α', session_count: primary.length, updated_at: 0 }],
  sessions: primary.slice(offset, offset + 200),
  page: { ...at(offset), newer: offset ? at(offset - 200) : undefined, older: offset < 400 ? at(offset + 200) : undefined },
});

describe('recent session pages', () => {
  const start = recentPage(reply(0), home, '')!;
  it('keeps tied timestamps in native ID order across full and partial pages', () => {
    const middle = adjacentRecents(start, 'older', reply(200))!;
    const end = adjacentRecents(middle, 'older', reply(400))!;
    expect([...start.sessions, ...middle.sessions, ...end.sessions]).toEqual(primary);
    expect(adjacentRecents(end, 'older', reply(400))).toBeNull();
    expect(adjacentRecents(end, 'newer', reply(200))).toEqual(middle);
    expect(adjacentRecents(middle, 'newer', reply(0))).toEqual(start);
  });

  it('requires the exact project anchor when reusing a global first page', () => {
    const data = reply(0);
    expect(recentPage(data, home, home, true)).toBeNull();
    data.projects.push({ path: other, name: 'α', session_count: 100, updated_at: 0 });
    const project = { offset: 200, stamp: 'b'.repeat(16) };
    data.page!.project_older = project;
    const projected = recentPage(data, home, home, true)!;
    expect(projected.older).toEqual(project);
    expect(projected.total).toBe(401);
    expect(adjacentRecents(projected, 'older', reply(200))).toBeNull();
    const scoped = reply(200);
    scoped.page!.stamp = project.stamp;
    expect(adjacentRecents(projected, 'older', scoped)?.sessions).toEqual(scoped.sessions);
    data.sessions[1] = { ...data.sessions[1]!, workspace_path: other };
    expect(recentPage(data, home, home, true)).toBeNull();
    expect(recentPage(data, home, other, true)).toBeNull();
  });

  it('rejects edited, missing or crossed receipts, stale owners and malformed rows', () => {
    const corruptions: ((data: HomeOverview) => void)[] = [
      data => { data.workspace_path = other; },
      data => { data.projects = []; },
      data => { data.projects[0]!.session_count++; },
      data => { data.projects.push(data.projects[0]!); },
      data => { data.page = undefined; },
      data => { data.page!.stamp = 'b'.repeat(16); },
      data => { data.page!.offset = 201; },
      data => { data.page!.newer!.stamp = 'c'.repeat(16); },
      data => { data.page!.older = undefined; },
      data => { data.page!.older!.offset = 401; },
      data => { data.sessions.pop(); },
      data => { data.sessions[0] = primary[199]!; },
      data => { data.sessions[1] = data.sessions[0]!; },
      data => { data.sessions.reverse(); },
      data => { data.sessions[1] = { ...data.sessions[1]!, parent_id: primary[0]!.id }; },
      data => { data.sessions[1] = { ...data.sessions[1]!, workspace_path: other }; },
      data => { data.sessions[0] = { ...data.sessions[0]!, id: 'invalid' }; },
      data => { data.sessions[0] = { ...data.sessions[0]!, updated_at: Number.MAX_VALUE }; },
    ];
    for (const corrupt of corruptions) {
      const data = reply(200);
      corrupt(data);
      expect(adjacentRecents(start, 'older', data)).toBeNull();
    }
    expect(adjacentRecents(start, 'older', reply(400))).toBeNull();
  });
});
