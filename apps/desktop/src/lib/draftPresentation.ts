import type { SessionDto } from '../contract';
import type { PendingAttachment } from './attachments';

export interface DraftCounts {
  imageCount: number;
  fileCount?: number;
  quoteCount: number;
}

/** A draft preview only needs media types. Never pass names, bytes or excerpts to navigation. */
export function draftCounts(files: readonly Pick<PendingAttachment, 'media_type'>[], quoteCount: number) {
  let imageCount = 0;
  for (const file of files) if (file.media_type.startsWith('image/')) imageCount++;
  return { imageCount, fileCount: files.length - imageCount, quoteCount };
}

export function draftCountLabels(counts?: DraftCounts | null) {
  const labels: string[] = [];
  if (counts) {
    const { imageCount, fileCount = 0, quoteCount } = counts;
    if (imageCount > 0) labels.push(`${imageCount} image${imageCount === 1 ? '' : 's'}`);
    if (fileCount > 0) labels.push(`${fileCount} file${fileCount === 1 ? '' : 's'}`);
    if (quoteCount > 0) labels.push(`${quoteCount} quote${quoteCount === 1 ? '' : 's'}`);
  }
  return labels;
}

export type SessionAttachments = ReadonlyMap<string, DraftCounts & { workspace: string; created: number }>;

export function attachmentSummary(counts?: DraftCounts | null) {
  if (!counts) return;
  const total = counts.imageCount + (counts.fileCount ?? 0) + counts.quoteCount;
  if (total > 0) return { total, label: draftCountLabels(counts).join(' · ') };
}

export function draftDetailsForSession(
  counts: SessionAttachments | undefined, workspace: string, session: SessionDto,
) {
  const tray = counts?.get(session.id);
  return tray && session.parent_id === null && tray.workspace === workspace && tray.created === session.created_at
    ? attachmentSummary(tray) : undefined;
}
