import type { ProjectApprovalPreview } from '../contract';
import { classificationRoute } from './permission';
import { PERMISSION_ACTION_META } from './settings';

export interface ProjectApprovalControls {
  workspace: string;
  owner: string;
  locked: boolean;
  pending: boolean;
  preview: () => Promise<ProjectApprovalPreview | null>;
  forget: (id: string, group: string) => Promise<{ removed: number } | null>;
}

export interface ApprovalCategory {
  group: string;
  count: number;
  label: string;
}

export interface ApprovalReview {
  id: string;
  started: number;
  categories: ApprovalCategory[];
}

const ticket = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
export const APPROVAL_LIFETIME = 5 * 60_000;

/** The native ticket is authoritative. Start the local clock before IPC and
 * check again on each user gesture, including after system sleep. */
export function reviewCurrent(started: number): boolean {
  const age = Date.now() - started;
  return age >= 0 && age < APPROVAL_LIFETIME;
}

function categoryName(group: string): string | undefined {
  const route = classificationRoute('subagent', group);
  if (route) return 'Paid classifications · ' + route.provider + ' ' + route.model;
  if (group === 'subagent') return 'Subagents (excluding paid classifications)';
  return PERMISSION_ACTION_META.find((entry) => entry.action === group)?.label;
}

function record(value: unknown, size: number): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value) && Object.keys(value).length === size;
}

/** Never display raw targets, even if an incompatible host sends them. A
 * partial or ambiguous inventory cannot authorize a category removal. */
export function readApprovalReview(value: unknown, started: number): ApprovalReview | null {
  if (!reviewCurrent(started) || !record(value, 2) || typeof value.review_id !== 'string' ||
      !ticket.test(value.review_id) || value.review_id === '00000000-0000-0000-0000-000000000000' ||
      !Array.isArray(value.groups) || value.groups.length > PERMISSION_ACTION_META.length + 3) return null;
  const categories: ApprovalCategory[] = [];
  for (const row of value.groups) {
    if (!record(row, 2)) return null;
    const { group, count } = row;
    if (typeof group !== 'string' || typeof count !== 'number' || !Number.isSafeInteger(count) ||
        count < 1 || categories.some((item) => item.group === group)) return null;
    const label = categoryName(group);
    if (!label) return null;
    categories.push({ group, count, label });
  }
  return { id: value.review_id, categories, started };
}

export function removalConfirmed(value: unknown, category: ApprovalCategory): boolean {
  return record(value, 1) && value.removed === category.count;
}
