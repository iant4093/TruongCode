import type {
  EffortTarget, ModelDto, ProviderModelCandidate, ProviderModelResult, ProviderModelReview, SetupInfo, SetupProvider,
} from '../contract';
import { ALLOWED_IMAGE_TYPES } from './attachments';
import { reviewId } from './modelSetup';
import { matchesSetupDeclaration } from './providerDiagnostics';
import { providerModelLinks } from './settings';
import { validKeyPolicy } from './setupValidation';

/** A successful append can offer one explicit follow-up in its original
 * Providers visit. The native review has already been consumed. */
export interface AddedProviderModel {
  id: string;
  provider: string;
  hidden: boolean;
  current: () => boolean;
  show: () => void;
}

export type AddModelStatus = 'saved' | 'changed' | 'failed' | 'refresh' | AddedProviderModel;

export interface ProviderModelControl {
  target: EffortTarget;
  models: readonly ModelDto[];
  locked: boolean;
  pending: string | null;
  current: (provider: SetupProvider) => boolean;
  add: (provider: SetupProvider, review: ProviderModelReview, model: ProviderModelCandidate) => Promise<AddModelStatus>;
}

/** This is a display label only. The native host verifies the actual route
 * and makes the public request without accepting a key or URL from the UI. */
export function publicCatalogOrigin(provider: SetupProvider): string | null {
  if (provider.public_models !== true || provider.custom !== false || provider.key_required !== true ||
      !validKeyPolicy(provider) || (provider.key_source !== 'stored' && provider.key_source !== 'environment')) return null;
  if (provider.id === 'openrouter') return 'https://openrouter.ai';
  if (provider.id === 'vercel') return 'https://ai-gateway.vercel.sh';
  return null;
}

const efforts = new Set(['minimal', 'low', 'medium', 'high', 'xhigh', 'max']);

function identifier(id: string) {
  return typeof id === 'string' && id.length <= 200 && id.includes('/') && !id.endsWith('/') &&
    /^[A-Za-z0-9][A-Za-z0-9._:/+@~-]*$/.test(id) &&
    !/\/\/|\.\.|(?:^|\/)(?:sk[-_]|ghp_|github_pat_|xoxb-|AIza)/.test(id);
}

function tokens(value: number | null, limit: number): value is number {
  return value !== null && Number.isSafeInteger(value) && value > 0 && value <= limit;
}

function candidate(row: ProviderModelCandidate, provider: string) {
  const rolling = provider === 'openrouter' && typeof row?.id === 'string' &&
    /^~[A-Za-z0-9][A-Za-z0-9._-]*\/[A-Za-z0-9][A-Za-z0-9._+-]*-latest(?::tee|:free)?$/.test(row.id) &&
    identifier(row.id.slice(1)) && row.localId === 'openrouter/' + row.id;
  if ((!rolling && !identifier(row?.id)) || !identifier(row.localId) || row.upstream !== null || row.tools !== true ||
      (row.localId !== row.id && row.localId !== provider + '/' + row.id) ||
      !tokens(row.contextWindow, 10_000_000) || row.contextWindow < 1024 ||
      !tokens(row.maxOutput, row.contextWindow) ||
      (row.maxInput != null && !tokens(row.maxInput, 10_000_000)) ||
      [row.vision, row.pdf, row.reasoning].some(value => value !== null && typeof value !== 'boolean')) return false;
  if (row.efforts !== null && (!Array.isArray(row.efforts) || row.efforts.length > efforts.size ||
      row.efforts.length !== new Set(row.efforts).size || !row.efforts.every(level => efforts.has(level)) ||
      (row.reasoning === false && row.efforts.length))) return false;
  const { inputCostPerMtok: input, outputCostPerMtok: output } = row;
  return (input === null && output === null) ||
    (input !== null && output !== null && Number.isFinite(input) && Number.isFinite(output) &&
      input >= 0 && output >= 0 && (input > 0 || output > 0));
}

/** Refuse a mismatched receipt or a partial/ambiguous list as a whole.
 * Compare local selectors independently of the exact remote ID used for Add. */
export function validProviderReview(
  review: ProviderModelReview, provider: SetupProvider, catalog: readonly ModelDto[],
): boolean {
  if (!publicCatalogOrigin(provider) || !reviewId(review?.review_id) || review.provider !== provider.id ||
      !Array.isArray(review.models) || !Number.isSafeInteger(review.omitted) || review.omitted < 0 ||
      review.models.length + review.omitted > 4096) return false;
  const existing = new Set(catalog.flatMap(row => [row.id, row.provider + '/' + row.id]));
  const remote = new Set<string>();
  const local = new Set<string>();
  for (const row of review.models) {
    if (!candidate(row, provider.id) || remote.has(row.id) || local.has(row.localId) ||
        existing.has(row.localId) || existing.has(provider.id + '/' + row.id)) return false;
    remote.add(row.id);
    local.add(row.localId);
  }
  return true;
}

export function publicRates({ inputCostPerMtok: input, outputCostPerMtok: output }: ProviderModelCandidate) {
  return input === null || output === null ? 'Base rates unknown'
    : 'Estimated base rates per million tokens · $' + input + ' input · $' + output + ' output';
}

function matchesCapabilities(model: ModelDto, row: ProviderModelCandidate) {
  const variants = model.reasoning_variants;
  const wanted = new Set(['default', ...(row.efforts ?? [])]);
  const images = model.input_media?.images;
  return model.supports_tools === true && model.context_window === row.contextWindow &&
    model.max_output === row.maxOutput &&
    model.max_input === (row.maxInput == null ? undefined : Math.min(row.maxInput, model.context_window)) &&
    model.supports_thinking === (row.reasoning ?? wanted.size > 1) &&
    Array.isArray(variants) && variants.length === wanted.size && variants.every(item => wanted.delete(item?.id)) &&
    model.input_media?.pdf === (row.pdf ? 'gateway' : 'unsupported') && !model.input_media.recordings &&
    Array.isArray(images) && (row.vision
      ? images.length === ALLOWED_IMAGE_TYPES.length && ALLOWED_IMAGE_TYPES.every(type => images.includes(type))
      : images.length === 0);
}

/** Only accept an append to both projections. An old or incomplete reply
 * cannot replace rows used by existing chats, shortcuts or provider links. */
export function matchesAddedModel(
  result: ProviderModelResult, candidate: ProviderModelCandidate, provider: SetupProvider,
  setup: SetupInfo, catalog: readonly ModelDto[], workspace: string,
): boolean {
  const id = candidate.localId;
  if (result?.added_model_id !== id || !Array.isArray(result.models) || result.models.length !== catalog.length + 1 ||
      !Array.isArray(result.setup?.providers) || result.setup.providers.length !== setup.providers.length ||
      !result.setup.providers.every(row => Array.isArray(row?.models))) return false;
  const fresh = result.setup.providers.find(row => row.id === provider.id);
  const declared = fresh?.models.find(row => row?.id === id);
  const model = result.models.find(row => row?.id === id);
  if (!fresh || !declared || !model || !publicCatalogOrigin(fresh) ||
      model.provider !== provider.id || !matchesCapabilities(model, candidate) ||
      !matchesSetupDeclaration(model, fresh, declared) || declared.free === true ||
      declared.reasoning !== !!candidate.efforts?.length ||
      (candidate.inputCostPerMtok === null
        ? model.pricing_unknown !== true || model.input_cost_per_mtok !== 0 || model.output_cost_per_mtok !== 0
        : model.pricing_unknown === true || model.input_cost_per_mtok !== candidate.inputCostPerMtok ||
          model.output_cost_per_mtok !== candidate.outputCostPerMtok)) return false;
  const previous = result.setup.providers.map(row => row !== fresh ? row :
    { ...row, models: row.models.filter(entry => entry?.id !== id) });
  return JSON.stringify({ ...result.setup, providers: previous }) === JSON.stringify(setup) &&
    JSON.stringify(result.models.filter(row => row?.id !== id)) === JSON.stringify(catalog) &&
    providerModelLinks(result.setup, workspace, result.models).get(provider.id)?.includes(id) === true;
}
