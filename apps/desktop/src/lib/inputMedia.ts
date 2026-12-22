import type { CommandOverrides, InputMedia } from '../contract';
import { ALLOWED_IMAGE_TYPES, isPendingContext, isPendingDocument, type ImageMime, type PendingAttachment } from './attachments';
import type { WorkbenchState } from './workbench';

const formats: Record<ImageMime, string> = {
  'image/png': 'PNG', 'image/jpeg': 'JPEG', 'image/gif': 'GIF', 'image/webp': 'WebP',
};

const pdfModes = {
  native: 'Native PDF',
  parsed: 'Provider-parsed PDF',
  gateway: 'Gateway PDF · OCR fees may apply',
  unsupported: 'No PDF support',
};

function formatLimit(value: number) {
  return value.toLocaleString('en-US');
}

export function mediaHints(media?: InputMedia) {
  const allowed = media?.images;
  const parts = [];
  if (allowed) {
    parts.push(!allowed.length ? 'No image support' :
      ALLOWED_IMAGE_TYPES.filter((type) => allowed.includes(type)).map((type) => formats[type]).join(', '));
  }
  if (media?.max_images) {
    parts.push(formatLimit(media.max_images) + (media.max_images === 1 ? ' image' : ' images') + ' max');
  }
  if (media?.max_encoded_image_bytes) {
    parts.push(formatLimit(media.max_encoded_image_bytes) + ' encoded bytes max');
  }
  return { images: parts.join(' · '), pdf: media?.pdf ? pdfModes[media.pdf] : '' };
}

export function mediaLabel(media?: InputMedia) {
  const { images, pdf } = mediaHints(media);
  return [images, pdf].filter(Boolean).join(' · ');
}

/** Search only explicitly supported formats. "No PDF support" must not
 * count as a positive result when the user searches for a PDF route. */
export function mediaSearchTerms(media?: InputMedia) {
  const images = media?.images;
  const pdf = media?.pdf;
  return [
    ...(images?.length ? ['images', ...images.map((type) => formats[type]),
      ...(images.includes('image/jpeg') ? ['jpg'] : [])] : []),
    ...(pdf && pdf !== 'unsupported' ? ['pdf', pdf, ...(pdf === 'gateway' ? ['ocr'] : [])] : []),
  ].join(' ').toLowerCase();
}

/** Body-free summary for the picker and checks. The request budget applies
 * to the actual encoded image lengths after optimization, excluding PDFs. */
export interface StagedMedia {
  images: ImageMime[];
  encodedBytes: number;
  documents: number;
  context?: number;
}

export function stagedMedia(files: readonly PendingAttachment[]): StagedMedia {
  const result: StagedMedia = { images: [], encodedBytes: 0, documents: 0 };
  for (const file of files) {
    if (isPendingContext(file)) result.context = (result.context ?? 0) + 1;
    else if (isPendingDocument(file)) result.documents++;
    else {
      result.images.push(file.media_type);
      result.encodedBytes += file.data.length;
    }
  }
  return result;
}

/** Validate the staged part only. Native code also checks the final resolved
 * route, the full request budget and previously stored media. */
export function mediaConflict(media: InputMedia | undefined, files: StagedMedia): string | null {
  if (!media) return null;
  if (files.documents && media.pdf === 'unsupported') return 'PDF documents are unsupported.';
  const allowed = media.images;
  if (files.images.length && allowed) {
    if (!allowed.length) return 'Images are unsupported.';
    const invalid = files.images.find((type) => !allowed.includes(type));
    if (invalid) return formats[invalid] + ' images are unsupported.';
  }
  if (media.max_images !== undefined && files.images.length > media.max_images) {
    return 'Maximum ' + formatLimit(media.max_images) + (media.max_images === 1 ? ' image' : ' images') + ' per request.';
  }
  const limit = media.max_encoded_image_bytes;
  if (limit !== undefined && files.encodedBytes > limit) {
    return 'Images need ' + formatLimit(files.encodedBytes) + ' encoded bytes. The limit is ' + formatLimit(limit) + '.';
  }
  return null;
}

export interface MediaReview {
  input?: InputMedia;
  command: boolean;
  blocked: string | null;
  warning: string | null;
}

type Catalog = Pick<WorkbenchState, 'models' | 'modelId' | 'draftModelId' | 'agents' | 'activeSession' | 'turns'>;

/** The chat reports its effective selected model. For one-shot commands an
 * explicit model wins over a custom agent, which in turn can override the
 * chat's recorded model. Do not infer capabilities from a provider name. */
export function reviewMedia(
  board: Catalog,
  files: StagedMedia,
  overrides?: CommandOverrides | null,
): MediaReview {
  const agent = overrides?.agent;
  const agentModel = agent ? board.agents.find((entry) => entry.name === agent)?.model : null;
  const target = overrides?.model ?? agentModel ??
    (agent ? board.activeSession?.model_id ?? board.draftModelId : null) ?? board.modelId;
  const command = !!(overrides?.model || agent || overrides?.subtask);
  const model = board.models.find((entry) => entry.id === target);
  const input = model?.input_media;
  let blocked: string | null = null;
  if (files.documents || files.images.length || files.context) {
    if (overrides?.subtask) {
      blocked = 'Subtask commands are text-only. Remove the attachments or use a different command.';
    } else if (!model && (overrides?.model || agentModel)) {
      blocked = 'The command model is unavailable. Remove the attachments or change the command.';
    } else {
      const issue = mediaConflict(input, files);
      if (issue) blocked = issue + (command
        ? ' Remove the incompatible files or change the command.'
        : ' Remove the incompatible files or choose another model.');
    }
  }
  const gateway = input?.pdf === 'gateway' && !overrides?.subtask;
  const history = gateway && board.turns.some((turn) =>
    turn.request?.attachments?.some((file) => 'kind' in file && file.kind === 'pdf'));
  const warning = gateway && (files.documents || history)
    ? 'The gateway may charge for PDF parsing or OCR on each request that includes a PDF, including chat history.'
    : null;
  return { input, command, blocked, warning };
}
