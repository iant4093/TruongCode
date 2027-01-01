import {
  PARKED_BUDGET, PARKED_LIMIT, reconcileAttachments, retainSavedSubmission, stillSaved, type ParkedFiles,
} from './parkedAttachments';

type Inputs = Parameters<typeof reconcileAttachments>;
type View = Inputs[0] & { inactiveAttachments: readonly ParkedFiles[] };

function owned(view: View, row: ParkedFiles) {
  return retainSavedSubmission(view, {
    activeSessionId: row.session, workspacePath: row.workspace, sessionCreatedAt: row.created,
  });
}

/** Outside the active table these rows can only consume budget. Revalidate
 * the original draft and the host's fresh workspace inventory before making
 * a tray eligible for the existing, explicit Restore action. */
export function reconcileProjectTrays(
  previous: View, next: View, saved: Inputs[2], marks: Inputs[3],
): Pick<View, 'parkedAttachments' | 'inactiveAttachments'> {
  const workspace = next.board.workspacePath;
  const switching = previous.board.workspacePath !== workspace;
  const inactive = next.inactiveAttachments;
  const returning = switching ? inactive.filter(row =>
    row.workspace === workspace && owned(next, row) && stillSaved(row)) : [];
  const parkedAttachments = reconcileAttachments(previous,
    returning.length ? { ...next, parkedAttachments: returning } : next, saved, marks);
  const leaving = switching ? next.parkedAttachments.filter(row =>
    row.workspace === previous.board.workspacePath && previous.parkedAttachments.includes(row) &&
    owned(previous, row) && saved(row.session) === row.draft && stillSaved(row)) : [];
  if (!inactive.length && !leaving.length) return { parkedAttachments, inactiveAttachments: inactive };

  // Keep the current trays first, then the projects visited most recently.
  // A new capture never creates a second six-tray or twenty-MiB allowance.
  const seen = new Set(parkedAttachments.map(row => row.session));
  let bytes = parkedAttachments.reduce((total, row) => total + row.bytes, 0);
  const kept: ParkedFiles[] = [];
  for (const row of [...leaving, ...inactive]) {
    if (seen.size >= PARKED_LIMIT) break;
    if (row.workspace === workspace || seen.has(row.session) || !owned(next, row) ||
        !Number.isSafeInteger(row.bytes) || row.bytes < 0 || bytes + row.bytes > PARKED_BUDGET) continue;
    seen.add(row.session);
    bytes += row.bytes;
    kept.push(row);
  }
  return {
    parkedAttachments,
    inactiveAttachments: kept.length === inactive.length && kept.every((row, i) => row === inactive[i])
      ? inactive : kept,
  };
}
