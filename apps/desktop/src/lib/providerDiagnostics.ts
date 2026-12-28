import type { InputMedia, KeySource, ModelDto, SetupInfo, SetupModel, SetupProvider } from '../contract';
import { ALLOWED_IMAGE_TYPES } from './attachments';
import { mediaHints } from './inputMedia';
import type { WorkbenchState } from './workbench';
import { validAccessWorkspace } from './workspaceAccess';
import { setupWorkspaceKey } from './onboarding';
import { validKeyPolicy } from './setupValidation';
import { modelLimits, type ModelLimits } from './modelLimits';

export type ProviderReport = { status: 'changed' | 'unavailable' } | {
  status: 'ready';
  key: KeySource;
  required: boolean;
  custom: boolean;
  tools: boolean | null;
  thinking: boolean;
  caching: boolean;
  fast: boolean;
  media: ReturnType<typeof mediaHints>;
  limits?: ModelLimits;
};

type Route = Pick<WorkbenchState, 'workspacePath' | 'modelId' | 'models'>;
const changed = { status: 'changed' } as const;

function matchesMedia(loaded?: InputMedia, current?: InputMedia) {
  if (current != null && (typeof current !== 'object' || Array.isArray(current))) return false;
  const { images, pdf, recordings } = current ?? {};
  return (pdf == null || ['native', 'parsed', 'gateway', 'unsupported'].includes(pdf)) &&
    (recordings == null || recordings === 'audio' || recordings === 'audio_video') &&
    loaded?.pdf === pdf && loaded?.recordings === recordings &&
    loaded?.max_images === current?.max_images &&
    loaded?.max_encoded_image_bytes === current?.max_encoded_image_bytes &&
    (images === undefined ? loaded?.images === undefined :
      Array.isArray(images) && images.length <= ALLOWED_IMAGE_TYPES.length &&
      Array.isArray(loaded?.images) && images.length === loaded.images.length &&
      images.every((mime, index) => ALLOWED_IMAGE_TYPES.includes(mime) && mime === loaded.images?.[index]));
}

/** Compare the declarations shared by the runtime and onboarding projections.
 * Display names, recommendations and provider labels never establish identity. */
export function matchesSetupDeclaration(model: ModelDto, provider: SetupProvider, row: SetupModel) {
  const key = provider.key_source;
  return validKeyPolicy(provider) && model.provider === provider.id && model.id === row.id &&
    (key === 'environment' || key === 'stored' || key === 'missing') &&
    typeof provider.key_required === 'boolean' && typeof provider.custom === 'boolean' &&
    typeof model.supports_thinking === 'boolean' && typeof model.supports_caching === 'boolean' &&
    (model.supports_fast == null || typeof model.supports_fast === 'boolean') &&
    (model.supports_tools == null || typeof model.supports_tools === 'boolean') &&
    Number.isSafeInteger(model.context_window) && model.context_window > 0 &&
    model.context_window === row.context_window &&
    model.max_input === row.max_input && (model.max_input === undefined || !!modelLimits(model)) &&
    (model.supports_tools ?? null) === (row.supports_tools ?? null) &&
    matchesMedia(model.input_media, row.input_media);
}

/** Join the effective route with local setup, never with setup's preferred
 * provider or default model. Neither record, its identifiers, nor any error
 * belongs in the resulting ephemeral report or in a diagnostic capture. */
export function providerReport(board: Route, info: SetupInfo): ProviderReport {
  if (!validAccessWorkspace(board.workspacePath) || board.workspacePath !== setupWorkspaceKey(info) ||
      typeof board.modelId !== 'string' || !board.modelId || !Array.isArray(info.providers)) return changed;
  const matches = board.models.filter((entry) => entry.id === board.modelId);
  const model = matches[0];
  if (matches.length !== 1 || typeof model.provider !== 'string' || !model.provider) return changed;

  const providers = info.providers.filter((entry) => entry?.id === model.provider);
  const provider = providers[0];
  if (providers.length !== 1 || !Array.isArray(provider.models)) return changed;
  const advertised = provider.models.filter((entry) => entry?.id === model.id);
  if (advertised.length !== 1 || info.providers.some((other) => other !== provider &&
      (!Array.isArray(other?.models) || other.models.some((entry) => entry?.id === model.id)))) return changed;

  const row = advertised[0];
  const key = provider.key_source;
  if (!matchesSetupDeclaration(model, provider, row)) return changed;

  const { images, pdf, recordings } = model.input_media ?? {};
  const limits = modelLimits(model);
  return {
    status: 'ready', key, required: provider.key_required, custom: provider.custom,
    ...(limits && { limits }),
    tools: model.supports_tools ?? null, thinking: model.supports_thinking,
    caching: model.supports_caching, fast: model.supports_fast === true,
    media: mediaHints({ images, pdf, recordings }),
  };
}
