import { clusterAt, graphemes } from './grapheme';

// WebKit can return a zero-width or misplaced DOM Range past 10,240
// consecutive units. Keep a margin without changing the logical line.
export const SOURCE_RUN_SIZE = 8192;

export function sourceRuns(line: string): string[] {
  const parts = graphemes?.segment(line);
  if (!parts && /[^\x00-\x7f]/.test(line)) return [line];
  const runs: string[] = [];
  for (let start = 0; start < line.length;) {
    let end = start + SOURCE_RUN_SIZE;
    const cluster = clusterAt(parts, line, end);
    // Leave a crossing grapheme for the next run. An oversized single
    // grapheme must stay intact and consume its own run.
    if (cluster) end = cluster.index > start ? cluster.index : cluster.index + cluster.segment.length;
    runs.push(line.slice(start, end));
    start = end;
  }
  return runs;
}
